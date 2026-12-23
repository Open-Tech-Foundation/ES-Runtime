//! Isolate + context lifecycle and script evaluation.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use es_runtime_common::{CapabilitySet, IntoException, Limits, UncaughtError};

use crate::convert::{describe_exception, marshal};
use crate::error::{Error, Result};
use crate::module::{ModuleEvalState, ModuleId, ModuleRegistry, ModuleRequest};
use crate::op::{NewTimer, OpDecl, OpState, TimerClock, TimerId, install_op};
use crate::value::Value;

/// Calls a `WebAssembly.Module` reflection static (`imports`/`exports`) on
/// `module` and pulls `fields` off each descriptor object it returns, one row per
/// descriptor.
fn wasm_reflect(
    scope: &mut v8::PinnedRef<'_, v8::TryCatch<v8::HandleScope>>,
    func: &v8::Global<v8::Function>,
    module: v8::Local<v8::WasmModuleObject>,
    fields: &[&str],
) -> Result<Vec<Vec<String>>> {
    let func = v8::Local::new(scope, func);
    let undefined: v8::Local<v8::Value> = v8::undefined(scope).into();
    let result = func
        .call(scope, undefined, &[module.into()])
        .ok_or_else(|| Error::Internal("WebAssembly reflection call failed".into()))?;
    let array: v8::Local<v8::Array> = result
        .try_into()
        .map_err(|_| Error::Internal("WebAssembly reflection did not yield an array".into()))?;

    let mut rows = Vec::with_capacity(array.length() as usize);
    for i in 0..array.length() {
        let entry = array
            .get_index(scope, i)
            .ok_or_else(|| Error::Internal("missing WebAssembly descriptor".into()))?;
        let entry: v8::Local<v8::Object> = entry
            .try_into()
            .map_err(|_| Error::Internal("WebAssembly descriptor is not an object".into()))?;
        let mut row = Vec::with_capacity(fields.len());
        for field in fields {
            let key = v8::String::new(scope, field)
                .ok_or_else(|| Error::Internal("could not intern field name".into()))?;
            let value = entry
                .get(scope, key.into())
                .and_then(|v| v.to_string(scope))
                .ok_or_else(|| {
                    Error::Internal(format!("WebAssembly descriptor lacks {field:?}"))
                })?;
            row.push(value.to_rust_string_lossy(scope));
        }
        rows.push(row);
    }
    Ok(rows)
}

/// Looks up `WebAssembly.Module.<name>` (the `imports`/`exports` reflection
/// statics). `None` when there is no `WebAssembly` namespace — a snapshot-builder
/// isolate.
fn wasm_module_static(
    scope: &mut v8::PinScope,
    context: v8::Local<v8::Context>,
    name: &str,
) -> Option<v8::Global<v8::Function>> {
    let global = context.global(scope);
    let wasm = v8::String::new(scope, "WebAssembly")
        .and_then(|k| global.get(scope, k.into()))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let module = v8::String::new(scope, "Module")
        .and_then(|k| wasm.get(scope, k.into()))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let func = v8::String::new(scope, name)
        .and_then(|k| module.get(scope, k.into()))
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    Some(v8::Global::new(scope, func))
}

/// What a compiled WebAssembly module needs from the host to join a module
/// graph, produced by [`Engine::compile_wasm`].
///
/// Names no V8 type (DECISIONS.md D3): the compiled module itself stays inside
/// the engine, reachable from JS only through `handle`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmModuleInfo {
    /// Identifies the stashed compiled module; the generated wrapper passes it
    /// to `__wasm_module(handle)` to instantiate without re-reading the bytes.
    pub handle: u32,
    /// The module's imports as `(module specifier, field name)`, in declaration
    /// order. Per the ES-module integration the *module* half is an ordinary
    /// import specifier, resolved like any other.
    pub imports: Vec<(String, String)>,
    /// The module's export names, in declaration order.
    pub exports: Vec<String>,
}

/// A thread-safe handle for interrupting a running engine — typically held by a
/// watchdog thread that bounds execution time (SPEC §4). Calling
/// [`terminate`](Self::terminate) stops the engine's currently running
/// JavaScript as soon as V8 reaches an interruption point; the in-flight
/// [`Engine::eval`] then returns [`Error::Terminated`] rather than hanging.
///
/// Names no V8 type, so it stays within the engine boundary (DECISIONS.md D3).
/// It is `Send + Sync` (V8's `IsolateHandle` is), so the watchdog can live on
/// another thread while the engine is driven on its own.
#[derive(Clone)]
pub struct InterruptHandle {
    pub(crate) isolate: v8::IsolateHandle,
    /// Latches that a termination was asked for.
    ///
    /// V8's own flag answers a narrower question than it appears to: it reports
    /// whether *currently running* JavaScript is unwinding, so it reads false
    /// again the moment the stack returns to the host. A `process.exit()` at the
    /// end of a timer callback is exactly that shape — the op requests the
    /// termination, the callback then returns normally with nothing left to
    /// reach an interrupt check, and by the time the embedder looks there is
    /// nothing to see. The request is still live and will terminate the next
    /// entry into JS, so the embedder must be able to learn about it. Hence a
    /// latch, shared by every clone of the handle for one isolate.
    requested: Arc<AtomicBool>,
}

impl InterruptHandle {
    /// Terminates the engine's currently executing JavaScript. Safe to call from
    /// any thread and idempotent; a no-op if nothing is running.
    pub fn terminate(&self) {
        self.requested.store(true, Ordering::SeqCst);
        self.isolate.terminate_execution();
    }

    /// Whether execution has been terminated — a `terminate` was requested, or
    /// JavaScript is unwinding from one right now. Lets a driver stop ticking a
    /// runtime that has been interrupted. Safe to call from any thread.
    ///
    /// Deliberately sticky: a termination is not something an engine recovers
    /// from on its own, and the two questions a driver could ask instead ("is
    /// JS unwinding?", "is there pending work?") are both false in exactly the
    /// case that matters.
    pub fn is_terminating(&self) -> bool {
        self.requested.load(Ordering::SeqCst) || self.isolate.is_execution_terminating()
    }
}

/// Applies a [`Limits`]' heap ceiling to `params`, returning them alongside the
/// ceiling that actually took effect.
///
/// A fixed ceiling is installed as given. `None` asks V8 for the sizing it does
/// for itself, from the memory this process may use — which is Node's and
/// Deno's default behaviour, and lands near 4 GiB on a 16 GiB host rather than
/// at the embeddable 256 MiB.
///
/// The ceiling is returned rather than re-derived because the guard needs the
/// real number: with `None`, V8 chose it, and reading it back off the configured
/// constraints is the only way to know what it chose. Should V8 answer nothing
/// usable, the fixed default stands in — a guard on a wrong ceiling is worse
/// than a conservative one.
fn sized_params(limits: &Limits, params: v8::CreateParams) -> (v8::CreateParams, usize) {
    let (params, ceiling) = heap_sized_params(limits, params);
    let young = params
        .max_young_generation_size_in_bytes()
        .min(MAX_YOUNG_GENERATION_BYTES);
    (
        params.set_max_young_generation_size_in_bytes(young),
        ceiling,
    )
}

/// The most V8's young generation may grow to (DECISIONS.md D146): three
/// 16 MiB semi-spaces.
///
/// V8 sizes the young generation from the heap ceiling — a semi-space is a
/// thirty-second of it, capped at 32 MiB — so the ceiling taken from system
/// memory above puts it at the cap on any ordinary host. A program that makes
/// garbage quickly then grows it that far and keeps it: a Postgres pool under
/// load held 64 MiB of heap committed against 26 MiB used. Measured across the
/// benchmark rows, 48 MiB never cost memory and bought 24–62 MiB where it
/// mattered, for at most a few percent of time on the most allocation-heavy
/// row; half of it made that row slower *and* bigger, because survivors that
/// no longer fit are promoted to the old generation instead of dying young.
///
/// A smaller ceiling (`--max-heap`) already gives a smaller young generation,
/// and keeps it: this lowers V8's choice, never raises it.
const MAX_YOUNG_GENERATION_BYTES: usize = 48 << 20;

fn heap_sized_params(limits: &Limits, params: v8::CreateParams) -> (v8::CreateParams, usize) {
    let Some(bytes) = limits.heap_limit_bytes else {
        let available = crate::sysmem::available_bytes();
        let params = params.heap_limits_from_system_memory(available, 0);
        let chosen = params.max_old_generation_size_in_bytes();
        if let Some(half) = within_half(available, chosen) {
            return (params.heap_limits(0, half), half);
        }
        let ceiling = if chosen == 0 {
            Limits::DEFAULT_HEAP_LIMIT_BYTES
        } else {
            chosen
        };
        return (params, ceiling);
    };
    (params.heap_limits(0, bytes), bytes)
}

/// Half of `available`, when V8's own choice would take more than that.
///
/// V8 gives the heap about half of the memory it is told about, but never less
/// than its floor of roughly 256 MiB. On a host that floor is nothing; in a
/// small container it is the whole container: a 256 MiB limit got a 262 MiB
/// heap, so a program that grew its heap was killed by the kernel instead of
/// stopped by the heap guard. Half keeps V8's ratio above the floor, and leaves
/// the rest for everything that is not the JS heap — the runtime, its threads,
/// buffers outside the heap.
fn within_half(available: u64, chosen: usize) -> Option<usize> {
    let half = usize::try_from(available / 2).ok()?;
    (half > 0 && chosen > half).then_some(half)
}

/// Data for the near-heap-limit callback. Kept behind a stable (boxed) address
/// for the isolate's lifetime so the raw `*mut c_void` we hand V8 stays valid.
struct HeapGuard {
    handle: v8::IsolateHandle,
    /// The same latch [`InterruptHandle`] carries: a heap-limit termination is
    /// a termination, and the driver has to stop for it too.
    requested: Arc<AtomicBool>,
    /// Set when the guard trips, read by `eval` to label the termination reason.
    tripped: Arc<AtomicBool>,
    /// Extra bytes granted to the callback's returned limit so V8 has room to
    /// unwind to the termination instead of hard-OOMing the process.
    headroom: usize,
}

/// Near-heap-limit callback: terminate execution (so the host never OOMs) and
/// grant a little headroom so V8 can unwind to that termination cleanly.
unsafe extern "C" fn near_heap_limit(
    data: *mut c_void,
    current_limit: usize,
    _initial_limit: usize,
) -> usize {
    // SAFETY: `data` is the `&HeapGuard` registered in `wire`, which lives in a
    // box owned by the `V8Engine` for at least as long as this isolate.
    let guard = unsafe { &*(data as *const HeapGuard) };
    guard.tripped.store(true, Ordering::SeqCst);
    guard.requested.store(true, Ordering::SeqCst);
    guard.handle.terminate_execution();
    current_limit.saturating_add(guard.headroom)
}

/// The engine abstraction `runtime` depends on (ARCHITECTURE.md §3, DECISIONS.md
/// D3).
///
/// This is the boundary that lets a second engine be slotted in without editing
/// `runtime`: every method is expressed in plain Rust and [`es_runtime_common`]
/// types — no V8 type appears. [`V8Engine`] is the V8 implementation; a future
/// JavaScriptCore engine would implement the same trait.
///
/// The trait is object-safe so embedders can hold a `Box<dyn Engine>`.
pub trait Engine {
    /// Compiles and runs `source` in the engine's context, returning the
    /// marshaled result. A compile failure is [`Error::Compile`]; an uncaught JS
    /// exception is [`Error::Execution`] — never an unwind across the boundary.
    fn eval(&mut self, source: &str) -> Result<Value>;

    /// Registers a host op on the op table, where internal code calls it as
    /// `__ops.<name>` (ARCHITECTURE.md §4). Guest code cannot reach the table
    /// (D253): see [`eval_internal`](Self::eval_internal) and
    /// [`internal_ops_module`](Self::internal_ops_module).
    fn register_op(&mut self, op: OpDecl) -> Result<()>;

    /// Runs `source` — the runtime's own JavaScript, never a guest's — as the
    /// body of a function whose one parameter, `__ops`, is the op table (D253).
    ///
    /// This is how the prelude reaches the ops: the table is not on the global
    /// object, so a bare `__ops` in prelude source resolves to this parameter,
    /// and every closure the source creates keeps it. Declarations at the top
    /// of `source` are local to that function, not globals. The function's
    /// return value is discarded.
    fn eval_internal(&mut self, source: &str) -> Result<()>;

    /// Compiles `runtime:internal/ops`: a synthetic module whose `default`
    /// export is the op table (D253). The `runtime:` modules import it; the
    /// caller must let nothing else resolve to it. Each call compiles a new
    /// module, so the caller keeps the id.
    fn internal_ops_module(&mut self) -> Result<ModuleId>;

    /// Puts the op table on the global object as `__ops`, as it was before
    /// D253, for a test that calls an op directly. Never in a release build:
    /// the feature exists for tests and nothing enables it otherwise.
    #[cfg(any(test, feature = "test-hooks"))]
    fn expose_ops_for_testing(&mut self) -> Result<()>;

    /// Marks the end of the ops the snapshot baked JS shells for.
    ///
    /// Restoring a snapshot rebinds handlers without re-creating their shells,
    /// because the shells are already in the restored context (D8). That is only
    /// true of the ops that were present when the snapshot was taken — an op
    /// registered *afterwards* by an embedder is new, and would otherwise get a
    /// handler no JS function reaches. Called once, immediately after the baked
    /// set has been rebound; a no-op on an engine built without a snapshot.
    fn finish_baked_ops(&mut self) {}

    /// Replaces the capability set checked before capability-gated ops dispatch
    /// (DECISIONS.md D7). Deny-by-default: the initial set grants nothing.
    fn set_capabilities(&mut self, capabilities: CapabilitySet);

    /// A sentence every capability denial in this engine ends with, for an
    /// agent whose remedy is not a flag or a grant (an `Isolate`, D227).
    fn set_denial_note(&mut self, note: &str) {
        let _ = note;
    }

    /// Polls pending async ops once; resolves/rejects the JS promises of any
    /// that completed and returns how many were settled. Poll-on-tick: there is
    /// no reactor, so readiness is observed only when this is called
    /// (ARCHITECTURE.md §5).
    fn poll_async_ops(&mut self) -> usize;

    /// Injects the [`Waker`](std::task::Waker) used to poll pending async-op
    /// futures. A driver with a reactor wires this to its own wakeup so a future
    /// signals readiness the instant its backing task progresses, instead of
    /// being re-polled on a blind interval. Default: a no-op waker (poll-on-tick).
    fn set_async_waker(&mut self, waker: std::task::Waker) {
        let _ = waker;
    }

    /// Whether any async op is still awaiting completion.
    fn has_pending_async_ops(&self) -> bool;

    /// Whether any active timer holds the event loop open: one not cleared,
    /// and not let go with `unrefTimer`.
    fn has_referenced_timers(&self) -> bool;

    /// Whether anything pending could still run JavaScript: an async op or an
    /// active timer, *including* the ones that do not hold the loop open. Not
    /// "is the program alive" but "can a waiting promise still settle" (D254).
    fn has_unsettled_work(&self) -> bool;

    /// Attaches a debugger to this isolate, speaking the Chrome DevTools
    /// Protocol over `transport` (DECISIONS.md D59).
    ///
    /// Off by default and unavailable unless the build asked for it: an
    /// inspector port is a total bypass of the capability model, so the default
    /// answer — and the only answer a binary built without
    /// `ES_RUNTIME_INSPECTOR=1` can give — is
    /// [`Error::Unsupported`](crate::Error::Unsupported). See
    /// [`crate::inspector`].
    ///
    /// With [`InspectorOptions::wait_for_debugger`] set, this **blocks** until a
    /// client has attached and released the program, and arranges for it to stop
    /// on the first statement that runs.
    fn attach_inspector(
        &mut self,
        transport: std::rc::Rc<dyn crate::InspectorTransport>,
        options: &crate::InspectorOptions,
    ) -> Result<()> {
        let _ = (transport, options);
        Err(Error::Unsupported(
            crate::inspector::NO_INSPECTOR_MESSAGE.into(),
        ))
    }

    /// Watches every capability check this engine makes (DECISIONS.md D59).
    ///
    /// Unlike the inspector this can only observe, so it is a plain runtime hook
    /// with no build-time switch behind it — `esrun` carries the `Option` and
    /// never sets it. See [`crate::trace`].
    fn set_capability_observer(&mut self, observer: crate::trace::SharedObserver) {
        let _ = observer;
    }

    /// Delivers whatever an attached debugger has sent since the last tick.
    ///
    /// A no-op when nothing is attached, which is every run of the production
    /// binary. Called once per tick by the driver, so a debugger's commands are
    /// answered between the program's own work rather than only when it happens
    /// to stop.
    fn poll_inspector(&mut self) {}

    /// Runs the V8 microtask checkpoint (drains the microtask queue, e.g.
    /// promise reactions). Microtasks are explicit, never auto-run mid-eval.
    fn run_microtasks(&mut self);

    /// Turns on async-context propagation: the mapping a continuation was
    /// *scheduled* in is made current again when it runs (DECISIONS.md D88).
    ///
    /// Called by `runtime` the first time it serves the `runtime:context`
    /// module, and idempotent thereafter. Deliberately not on by default: it
    /// installs an isolate-wide promise hook that fires for every promise, and
    /// a program with no contexts would pay for propagating nothing. Until it is
    /// called the mapping is empty everywhere — which is what such a program
    /// observes either way, so the laziness is invisible.
    fn enable_async_context(&mut self) {}

    /// From now on, records where each timer and async op is started, for
    /// [`pending_work`](Self::pending_work) to say. Costs a stack capture for
    /// each, so it is off unless something will ask.
    fn track_pending_work(&mut self) {}

    /// What keeps the event loop open. An engine that cannot tell answers with
    /// nothing.
    fn pending_work(&self) -> Vec<crate::op::PendingWork> {
        Vec::new()
    }

    /// Installs the clock `runtime:diagnostics` timestamps spans with, enabling
    /// the module (DECISIONS.md D89).
    ///
    /// The engine owns no clock — D5 puts every reach outside the isolate behind
    /// an injected provider — so the runtime hands one down rather than the
    /// engine reading the host's. A test on a fake clock therefore sees fake
    /// timestamps in its spans too. Called when the module is first served;
    /// recording still costs nothing until something subscribes.
    fn enable_diagnostics(&mut self, clock: std::rc::Rc<dyn Fn() -> f64>) {
        let _ = clock;
    }

    /// The span recorder this engine writes into, or `None` on an engine that
    /// has none.
    ///
    /// Handed out rather than wrapped in a method per operation because the
    /// *ops* that expose diagnostics live in `runtime`, and an op handler is a
    /// closure with no way back to the engine that registered it. The recorder
    /// is plain Rust and names no V8 type, so passing it across the boundary
    /// costs nothing the abstraction was protecting (D3).
    ///
    /// This is deliberately **not** the capability boundary. The handle can do
    /// everything; the gate is on the ops in `runtime` that reach it, which is
    /// where every other gate in this runtime lives (D7).
    fn diagnostics(&self) -> Option<std::rc::Rc<std::cell::RefCell<crate::diagnostics::Recorder>>> {
        None
    }

    /// Opens the next turn of the loop and returns its number. Every span
    /// recorded until [`end_tick`](Self::end_tick) carries it.
    fn begin_tick(&mut self) -> u64 {
        0
    }

    /// Closes the turn, recording its duration and emitting its own span.
    fn end_tick(&mut self) {}

    /// Hands each subscription its pending batch, as one call into JS **per
    /// subscription per tick** — never per record, which is the whole point of
    /// buffering host-side.
    ///
    /// A no-op when nothing is subscribed or nothing was recorded, so a program
    /// that is not being watched never reaches JS here at all.
    fn deliver_diagnostics(&mut self) {}

    /// The identity of the executing task, as `runtime:context` reports it —
    /// `(id, parentId, traceId)`. Lets a guest span join the same lineage the
    /// runtime's own spans use rather than inventing a second one.
    fn current_task_identity(&mut self) -> (u64, Option<u64>, Option<std::rc::Rc<str>>) {
        (0, None, None)
    }

    /// This isolate's heap, in bytes: `(used, limit, external)`.
    ///
    /// **Per isolate, not per process.** A worker is its own isolate with its own
    /// ceiling, so each agent answers for itself — which is what makes "is *this*
    /// worker near its limit?" answerable at all. Resident set is a process fact
    /// and is not here.
    fn heap_bytes(&mut self) -> (usize, usize, usize) {
        (0, 0, 0)
    }

    /// Installs the trace id every task under the root runs in, if none has been
    /// minted yet.
    ///
    /// For a deployment that turned on telemetry without the program asking: a
    /// span must name a trace, and a program that never imported
    /// `runtime:context` has not minted one.
    fn set_root_trace(&mut self, trace: &str) {
        let _ = trace;
    }

    /// Returns async-context propagation to the root mapping.
    ///
    /// Called once per tick by the driver, when no JS is on the stack, so that a
    /// callback *terminated* mid-scope (`process.exit()`, the watchdog, the heap
    /// guard) — which skips the `try/finally` that would have restored it —
    /// cannot leave its mapping current for the next turn. A no-op on an engine
    /// that never enabled propagation.
    fn reset_async_context(&mut self) {}

    /// Drains foreground tasks V8 queued for this isolate, returning whether any
    /// ran. These are how V8 reports back work finished on its own background
    /// threads — async WebAssembly compilation above all — so a driver must pump
    /// before the microtask checkpoint for such promises to settle. Non-blocking.
    fn pump_message_loop(&mut self) -> bool;

    /// Compiles WebAssembly `bytes` and stashes the result for the ES-module
    /// integration, returning the handle plus the module's import and export
    /// names — everything the caller needs to synthesize the JS wrapper that
    /// joins it to the module graph (see [`WasmModuleInfo`]).
    ///
    /// Compilation is synchronous and reports a malformed module as a compile
    /// error, so a bad `.wasm` fails at load like a syntax error would.
    fn compile_wasm(&mut self, bytes: &[u8]) -> Result<WasmModuleInfo>;

    /// Whether a `WebAssembly` async compile/instantiate is still in flight.
    ///
    /// V8 owns these internally, so there is no op-future to poll: the prelude
    /// wrappers report the in-flight count to the host instead, and the driver
    /// folds it into its pending-work check so the loop does not exit while a
    /// module is still compiling.
    fn has_pending_wasm(&self) -> bool;

    /// Drains timers created by `setTimeout`/`setInterval` since the last call.
    /// The embedder/`runtime` owns scheduling; the engine only holds the JS
    /// callbacks (ARCHITECTURE.md §5).
    fn take_new_timers(&mut self) -> Vec<NewTimer>;

    /// Installs the clock that says when each timer was set
    /// ([`NewTimer::set_at_us`]).
    fn set_timer_clock(&mut self, clock: TimerClock);

    /// Invokes the JS callback registered for timer `id`. Returns `false` if no
    /// such timer is active (already cleared). One-shot timers are removed; the
    /// caller is responsible for rescheduling repeating ones.
    fn fire_timer(&mut self, id: TimerId) -> bool;

    /// Whether timer `id` is still active (not cleared).
    fn timer_is_active(&self, id: TimerId) -> bool;

    /// Drains promise rejections that went unhandled since the last call, each
    /// described as an [`UncaughtError`] (ARCHITECTURE.md §5).
    ///
    /// Each is first offered to the guest as an `unhandledrejection` event; one
    /// a listener claims with `preventDefault()` is the guest's responsibility
    /// and is **not** returned here.
    fn take_unhandled_rejections(&mut self) -> Vec<UncaughtError>;

    /// Drains exceptions that escaped a callback the host invoked — today, a
    /// timer callback — and that no `error` listener claimed.
    ///
    /// There is no caller left to propagate such a throw to, so it would
    /// otherwise vanish. The embedder decides what to do with it (`esrun`
    /// reports it and exits non-zero).
    fn take_uncaught_errors(&mut self) -> Vec<UncaughtError>;

    /// Every registered op's name and the capabilities it requires before it
    /// dispatches, in registration order. Read-only introspection: it is how a
    /// test holds the set of ops that check *nothing* to a reviewed list, since
    /// guest code — an `Isolate`'s included — can call every op there is.
    fn op_requirements(&self) -> Vec<(String, Vec<es_runtime_common::Capability>)>;

    /// The ceilings this isolate was built with.
    ///
    /// Read by an agent that is about to start another: a worker's limits are
    /// derived from its parent's, so that a tightened ceiling is inherited
    /// rather than escaped by spawning.
    fn limits(&self) -> Limits;

    /// Whether this isolate was terminated by its heap guard — it reached the
    /// ceiling in [`Limits::heap_limit_bytes`] and was stopped rather than being
    /// allowed to OOM the host.
    ///
    /// Sticky, and the only way to tell this apart from any other termination:
    /// a watchdog interrupt, a `process.exit()` and running out of memory all
    /// look identical from outside, and an agent's supervisor needs to know
    /// which of them ended it.
    fn heap_limit_exceeded(&self) -> bool;

    /// Returns a thread-safe handle for interrupting this engine's execution
    /// (e.g. from a watchdog thread). See [`InterruptHandle`].
    fn interrupt_handle(&self) -> InterruptHandle;

    /// Leaves this engine's isolate on the current thread, so another engine
    /// made on the same thread can run (D227: a pool thread serving many).
    /// Nothing may be asked of this engine until [`enter`](Self::enter) — not
    /// even dropping it is required to wait, since a drop enters it again.
    /// Idempotent.
    ///
    /// An isolate can be left only while it is the innermost one entered on
    /// its thread, which a thread that leaves each engine after its turn always
    /// satisfies. Out of order, this panics.
    fn leave(&mut self) {}

    /// Enters this engine's isolate again on the thread that made it, after
    /// [`leave`](Self::leave). Idempotent.
    fn enter(&mut self) {}

    /// Calls the global hook `hook` with the namespace of `module`, which must
    /// have evaluated. How an isolate's prelude reaches the exports it serves
    /// (D227) without guest code being given a way to reach any module it was
    /// not handed: the host chooses the module, and the hook is a locked
    /// prelude function. An exception from the hook is reported like one from
    /// any host-invoked callback; `false` when the hook is absent.
    fn deliver_module_namespace(&mut self, module: ModuleId, hook: &str) -> Result<bool> {
        let _ = (module, hook);
        Ok(false)
    }

    /// [`leave`](Self::leave) and [`enter`](Self::enter) without a borrow of
    /// the engine, for a pool thread to wrap around a drive that owns it.
    /// `None` for an engine with no isolate to give up.
    fn turn_handle(&self) -> Option<crate::TurnHandle> {
        None
    }

    /// The capabilities currently granted (DECISIONS.md D7). Lets the caller gate
    /// effects it performs itself — e.g. `runtime` checks `FileSystem` before
    /// loading a module graph — using the same deny-by-default set the ops see.
    fn capabilities(&self) -> CapabilitySet;

    /// Compiles `source` as an ES module identified by `specifier`, returning its
    /// [`ModuleId`]. Compilation runs no user code; it only parses and records the
    /// module's imports (read via [`module_requests`](Self::module_requests)).
    fn compile_module(&mut self, specifier: &str, source: &str) -> Result<ModuleId>;

    /// The import specifiers `id` requests, in source order — for the caller to
    /// resolve and load before instantiation (V8 resolves synchronously, so the
    /// whole graph must be compiled first; ARCHITECTURE.md §5).
    fn module_requests(&mut self, id: ModuleId) -> Result<Vec<ModuleRequest>>;

    /// Instantiates `id`, resolving each `(referrer, specifier)` through
    /// `resolved`. Every referenced module must already be compiled. Wires the
    /// import graph; runs no user code.
    fn instantiate_module(
        &mut self,
        id: ModuleId,
        resolved: &HashMap<(ModuleId, String), ModuleId>,
    ) -> Result<()>;

    /// Begins evaluating instantiated module `id`. Evaluation returns a promise
    /// (top-level await); poll [`module_eval_state`](Self::module_eval_state)
    /// across ticks to observe completion or failure.
    fn evaluate_module(&mut self, id: ModuleId) -> Result<()>;

    /// The state of the most recent [`evaluate_module`](Self::evaluate_module):
    /// pending, completed, or failed (with the stringified reason).
    fn module_eval_state(&mut self) -> ModuleEvalState;

    /// Drains the dynamic `import()` requests raised since the last call, as
    /// `(request id, specifier, referrer, type attribute)`. The runtime resolves
    /// then loads each graph and either
    /// [`link_dynamic_import`](Self::link_dynamic_import)s or
    /// [`reject_dynamic_import`](Self::reject_dynamic_import)s it.
    fn take_pending_dynamic_imports(&mut self) -> Vec<(u64, String, String, Option<String>)>;

    /// Links a loaded+instantiated module to dynamic-import request `reqid`,
    /// beginning evaluation; the request's promise resolves with the module
    /// namespace once evaluation settles (driven by
    /// [`settle_dynamic_imports`](Self::settle_dynamic_imports)).
    fn link_dynamic_import(&mut self, reqid: u64, module: ModuleId) -> Result<()>;

    /// Rejects dynamic-import request `reqid` (its graph could not be loaded),
    /// with an exception of `class` (e.g. a module with a syntax error rejects
    /// with a `SyntaxError`, a missing module with an `Error`).
    fn reject_dynamic_import(&mut self, reqid: u64, error: &dyn IntoException) -> Result<()>;

    /// Settles linked dynamic imports whose module evaluation has completed
    /// (resolving with the namespace or rejecting with the error). Call each
    /// tick, and again after a microtask checkpoint until it returns `false`: a
    /// module with a top-level `await` completes inside one. Returns whether it
    /// settled any.
    fn settle_dynamic_imports(&mut self) -> bool;

    /// Whether any dynamic import is in flight (awaiting load, or its module's
    /// evaluation to settle).
    fn has_pending_dynamic_imports(&self) -> bool;
}

/// An embedded V8 instance: one isolate and one persistent context, plus the op
/// table and pending-work registries.
///
/// Created with [`V8Engine::new`] (fresh context) or [`V8Engine::with_snapshot`]
/// (context restored from a startup snapshot). State persists across [`Engine::eval`]
/// calls, since the context is held for the engine's lifetime.
///
/// The isolate is `!Send`/`!Sync` (V8's threading model): a `V8Engine` is driven
/// by a single thread, which is exactly the embedder's drive model
/// (ARCHITECTURE.md §5).
pub struct V8Engine {
    /// Whether the isolate is entered on its thread, so [`Engine::leave`] can
    /// give the thread to another isolate between turns. **Declared first on
    /// purpose**: its drop enters a left isolate again, and everything below
    /// that touches V8 as it drops needs that.
    turn: crate::turn::Turn,
    /// The attached debugger, if this build has one at all and something asked
    /// for it (DECISIONS.md D59). **Declared before `isolate` on purpose**: V8's
    /// inspector and its sessions must be torn down while the isolate they
    /// belong to is still alive, and fields drop in declaration order.
    #[cfg(inspector)]
    inspector: Option<crate::inspector::Inspector>,
    isolate: v8::OwnedIsolate,
    /// The persistent context evaluations run in, held across the isolate's life.
    context: v8::Global<v8::Context>,
    /// Op table + pending-work registries, shared with the in-isolate dispatch
    /// callback via an isolate slot (see [`OpState`]).
    op_state: std::rc::Rc<std::cell::RefCell<OpState>>,
    /// Compiled-module registry, shared with the in-isolate resolve and
    /// import-meta callbacks via an isolate slot (see [`ModuleRegistry`]).
    modules: std::rc::Rc<std::cell::RefCell<ModuleRegistry>>,
    /// Async-context state, shared with the promise hook and the context
    /// builtins via an isolate slot (see [`crate::async_context`]). Present from
    /// construction but inert until [`Engine::enable_async_context`].
    context_state: std::rc::Rc<std::cell::RefCell<crate::async_context::ContextState>>,
    /// Span recorder, shared with the op-dispatch and timer callbacks via an
    /// isolate slot (see [`crate::diagnostics`]). Present from construction but
    /// gated shut until something subscribes.
    recorder: std::rc::Rc<std::cell::RefCell<crate::diagnostics::Recorder>>,
    /// When the engine was restored from a snapshot whose `__ops.<name>` shells
    /// are already baked in, [`register_op`](Engine::register_op) binds only the
    /// Rust handler (the JS function is present), rather than re-creating it. The
    /// caller must register ops in the **same order** used to build the snapshot
    /// so op ids line up (DECISIONS.md D8).
    ops_baked: bool,
    /// The ceilings this isolate was built with, as the caller wrote them —
    /// so an agent that starts another can derive that one's from its own
    /// rather than reaching for a fresh default (see [`Engine::limits`]).
    limits: Limits,
    /// Thread-safe interrupt handle, cloned for [`InterruptHandle`] and used by
    /// `eval` to detect a watchdog/heap termination.
    interrupt: v8::IsolateHandle,
    /// Set by the near-heap-limit callback; lets a termination be labelled a
    /// heap-limit hit rather than a watchdog interrupt. Sticky: an isolate does
    /// not come back from one, and more than one caller asks.
    heap_tripped: Arc<AtomicBool>,
    /// Latch behind [`InterruptHandle::is_terminating`] — see the field on that
    /// type for why V8's own flag is not enough.
    terminate_requested: Arc<AtomicBool>,
    /// `WebAssembly.Module.imports` / `.exports`, captured at construction —
    /// before any guest code can run — so the ES-module integration reflects a
    /// module through pristine functions rather than whatever the global happens
    /// to hold at import time. `None` in a snapshot-builder isolate, which has no
    /// `WebAssembly` namespace at all.
    wasm_imports_fn: Option<v8::Global<v8::Function>>,
    wasm_exports_fn: Option<v8::Global<v8::Function>>,
    /// Keeps the near-heap-limit callback's data alive for the isolate's life
    /// (its address was handed to V8). `None` for snapshot-builder engines,
    /// which install no heap guard. Dropped after `isolate` (field order).
    _heap_guard: Option<Box<HeapGuard>>,
    /// Holds wasm memory to the buffer ceiling (D273); `None` without one.
    offheap: Option<Arc<crate::offheap::Guard>>,
    /// The GC callbacks' state, whose address they were registered with. Held
    /// here as well as by the recorder so it outlives the isolate whatever
    /// order the slots are released in. Dropped after `isolate` (field order).
    _gc_state: Option<std::rc::Rc<crate::diagnostics::GcState>>,
}

impl V8Engine {
    /// The agent's code is about to run: the wasm-memory watchdog watches it
    /// until its turn ends (D273).
    fn running(&self) {
        if let Some(guard) = &self.offheap {
            guard.running();
        }
    }

    /// Creates an engine with a fresh, empty context.
    ///
    /// `limits` are validated up front ([`Limits::validate`]); the heap ceiling
    /// is installed on the isolate so V8 enforces it (ARCHITECTURE.md §7). The
    /// near-limit graceful-termination callback is a later hardening item
    /// (Phase 9) — here the cap simply exists.
    pub fn new(limits: Limits) -> Result<Self> {
        limits.validate()?;
        crate::ensure_v8_initialized();

        let (params, ceiling) = sized_params(&limits, v8::CreateParams::default());
        let (params, budget) = crate::buffers::install(limits.buffer_limit_bytes, params);
        let isolate = v8::Isolate::new(params);
        Self::wire(isolate, false, limits, Some(ceiling), budget)
    }

    /// Restores an engine from a startup snapshot built by
    /// [`snapshot::build`](crate::snapshot::build).
    ///
    /// With a snapshot blob installed, the new context is deserialized from the
    /// snapshot's default context — including any prelude baked into it
    /// (DECISIONS.md D8) — so global state captured at build time is present
    /// immediately.
    ///
    /// The blob is taken as a `Cow`, so a `&'static [u8]` — an `include_bytes!`
    /// snapshot, say — is borrowed rather than copied. That matters once a
    /// process builds many isolates from one blob (every worker agent does).
    pub fn with_snapshot(
        limits: Limits,
        snapshot: impl Into<std::borrow::Cow<'static, [u8]>>,
    ) -> Result<Self> {
        Self::restore(limits, snapshot.into(), false)
    }

    /// Restores an engine from a snapshot whose `globalThis.__ops.<name>` shells
    /// and prelude are already baked in (built via [`V8Engine::build_snapshot`]).
    ///
    /// Unlike [`with_snapshot`](Self::with_snapshot), subsequent
    /// [`register_op`](Engine::register_op) calls bind **only the Rust handler** —
    /// the JS function is already present from the snapshot. Ops must be
    /// registered in the same order used at build time so ids line up
    /// (DECISIONS.md D8).
    pub fn with_snapshot_baked_ops(
        limits: Limits,
        snapshot: impl Into<std::borrow::Cow<'static, [u8]>>,
    ) -> Result<Self> {
        Self::restore(limits, snapshot.into(), true)
    }

    fn restore(
        limits: Limits,
        snapshot: std::borrow::Cow<'static, [u8]>,
        ops_baked: bool,
    ) -> Result<Self> {
        limits.validate()?;
        crate::ensure_v8_initialized();

        // The blob may embed our native callbacks by external-reference index;
        // the same canonical list used at build must be supplied here (D8).
        let (params, ceiling) = sized_params(
            &limits,
            v8::CreateParams::default()
                .external_references(crate::op::external_references())
                .snapshot_blob(snapshot.into()),
        );
        let (params, budget) = crate::buffers::install(limits.buffer_limit_bytes, params);
        let isolate = v8::Isolate::new(params);
        Self::wire(isolate, ops_baked, limits, Some(ceiling), budget)
    }

    /// Builds a V8 startup-snapshot blob with the prelude and op shells baked in
    /// (DECISIONS.md D8).
    ///
    /// `configure` is run against a creator-backed engine — it registers the ops
    /// and evaluates the prelude exactly as a live engine would. Only the JS heap
    /// (the context, the `__ops.<name>` function shells with their op ids, and the
    /// prelude's global state) is serialized; the Rust handler closures are not,
    /// so they are rebound at restore by replaying the same registration order.
    ///
    /// # Concurrency
    ///
    /// V8 forbids snapshot creation concurrent with other isolate creation in the
    /// process; build once at startup before any [`V8Engine`] exists (a D3a note).
    pub fn build_snapshot<F>(limits: Limits, configure: F) -> Result<Vec<u8>>
    where
        F: FnOnce(&mut dyn Engine) -> Result<()>,
    {
        limits.validate()?;
        crate::ensure_v8_initialized();

        let creator = v8::Isolate::snapshot_creator(Some(crate::op::external_references()), None);
        // No heap guard for the short-lived builder isolate — its callback data
        // would dangle through `create_blob` (which itself runs a GC).
        // The builder isolate runs only the prelude, never guest code, and the
        // flag is isolate configuration rather than heap state — so it is not
        // serialized and each restored isolate sets its own in `restore`.
        // No guard and never blocking: a snapshot builder runs only the prelude,
        // and its isolate exists to be serialized rather than to run guest code.
        let mut engine = Self::wire(creator, false, limits.with_can_block(false), None, None)?;
        configure(&mut engine)?;
        engine.into_snapshot_blob()
    }

    /// Consumes a creator-backed engine: marks its context as the snapshot's
    /// default and serializes the blob. All live handles bar the default context
    /// are released first (a V8 requirement for `create_blob`).
    fn into_snapshot_blob(self) -> Result<Vec<u8>> {
        let V8Engine {
            mut isolate,
            context,
            op_state,
            ..
        } = self;
        {
            v8::scope!(let scope, &mut isolate);
            let local = v8::Local::new(scope, &context);
            scope.set_default_context(local);
        }
        // Release the only persistent handles before create_blob: the context
        // Global (the default context is now held by V8 itself) and the op-state
        // Rc (its timer/rejection registries are empty at build time).
        drop(context);
        drop(op_state);

        let blob = isolate.create_blob(v8::FunctionCodeHandling::Keep);
        blob.map(|data| data.to_vec())
            .ok_or_else(|| Error::Internal("V8 returned no snapshot blob".into()))
    }

    /// Common construction: configure the isolate, build the context, install
    /// the timer builtins, and wire the shared [`OpState`] into an isolate slot
    /// so the dispatch and reject callbacks can reach it.
    fn wire(
        mut isolate: v8::OwnedIsolate,
        ops_baked: bool,
        limits: Limits,
        heap_limit: Option<usize>,
        buffer_budget: Option<Arc<crate::buffers::BufferBudget>>,
    ) -> Result<Self> {
        // Entered by its construction, and innermost: the stack starts here.
        let turn = crate::turn::Turn::entered(&isolate);
        let max_pending_ops = limits.max_pending_ops as usize;
        let can_block = limits.can_block;
        // Microtasks run only at our explicit checkpoint, never implicitly when
        // a JS call returns — the embedder owns when reactions fire (D4).
        isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);

        // The ECMAScript agent's [[CanBlock]]. `false` makes `Atomics.wait`
        // throw a `TypeError` rather than park this thread — mandatory on the
        // agent that drives the loop, where parking stops timers, async-op
        // settlement and interrupt delivery alike. HTML makes the same split
        // between the window agent and worker agents, so the spec-required
        // exception and the safe behaviour coincide (`Limits::can_block`).
        isolate.set_allow_atomics_wait(can_block);

        let op_state = std::rc::Rc::new(std::cell::RefCell::new(OpState::new()));
        op_state.borrow_mut().set_max_pending_ops(max_pending_ops);
        // The dispatch callback and reject callback reach this via the slot.
        isolate.set_slot(op_state.clone());
        crate::op::install_promise_reject_callback(&mut isolate);

        // Module registry slot + the import.meta initializer. Both are reached by
        // the in-isolate module callbacks; the initializer is isolate-level config
        // (not serialized), so a snapshot-restored isolate gets it here too.
        let modules = std::rc::Rc::new(std::cell::RefCell::new(ModuleRegistry::new()));
        isolate.set_slot(modules.clone());

        // Async-context state. Slotted now — the builtins below read it, and so
        // do `setTimeout` and the promise-reject callback, which must answer
        // "which mapping?" whether or not `runtime:context` was ever loaded.
        // The promise *hook* is not installed until it is (D88).
        let context_state = std::rc::Rc::new(std::cell::RefCell::new(
            crate::async_context::ContextState::new(),
        ));
        isolate.set_slot(context_state.clone());

        // Span recorder. Slotted alongside, for the same reason: the op
        // dispatcher and the timer callback are static functions with no closure
        // to carry it. Inert — `wants()` is false for every kind — until
        // `runtime:diagnostics` is loaded *and* something subscribes.
        let recorder =
            std::rc::Rc::new(std::cell::RefCell::new(crate::diagnostics::Recorder::new()));
        isolate.set_slot(recorder.clone());
        op_state.borrow_mut().recorder = Some(recorder.clone());
        crate::module::install_import_meta_callback(&mut isolate);
        crate::module::install_dynamic_import_callback(&mut isolate);

        let interrupt = isolate.thread_safe_handle();
        let heap_tripped = Arc::new(AtomicBool::new(false));
        let terminate_requested = Arc::new(AtomicBool::new(false));

        // Install the near-heap-limit guard so a heap-bomb terminates cleanly
        // instead of OOM-ing the host (SPEC §4). Skipped for snapshot builders.
        let _heap_guard = heap_limit.map(|limit| {
            let guard = Box::new(HeapGuard {
                handle: interrupt.clone(),
                tripped: heap_tripped.clone(),
                requested: terminate_requested.clone(),
                // A little room (≥2 MiB) for V8 to unwind to the termination.
                headroom: (limit / 8).max(2 * 1024 * 1024),
            });
            let data = (&*guard as *const HeapGuard) as *mut c_void;
            isolate.add_near_heap_limit_callback(near_heap_limit, data);
            guard
        });

        // Wasm memory against the same ceiling as the buffers (D273): checked
        // here at the end of each turn, and by the watchdog's interrupt while
        // the agent runs.
        let offheap = buffer_budget.map(|budget| {
            crate::offheap::Guard::new(
                budget,
                heap_tripped.clone(),
                InterruptHandle {
                    isolate: interrupt.clone(),
                    requested: terminate_requested.clone(),
                },
            )
        });

        // Count collections and how long each stopped the isolate. Unconditional
        // for the reason the loop histograms are: `metrics()` is pull-only, so a
        // reader asking for the first time still wants what the heap did before
        // it asked. Skipped for snapshot builders, which run no program.
        let gc_state = heap_limit
            .is_some()
            .then(|| crate::diagnostics::install_gc_metrics(&mut isolate, &recorder));

        let context = Self::make_context(&mut isolate);

        // Timer builtins (`setTimeout` &c.) are part of the driven loop, not a
        // user op; install them on the global once.
        {
            v8::scope!(let scope, &mut isolate);
            let context = v8::Local::new(scope, &context);
            let scope = &mut v8::ContextScope::new(scope, context);
            crate::op::install_timer_builtins(scope, context)?;
            // Likewise `__wasm_pending`: loop bookkeeping for async WebAssembly,
            // which V8 runs internally with no op-future for the driver to poll.
            crate::op::install_wasm_builtins(scope, context)?;
            // StructuredSerialize/Deserialize. A builtin rather than an op
            // because it must reach the live JS value before the op boundary
            // flattens it to `Value` (see `serialize`'s module docs).
            crate::serialize::install_structured_clone(scope, context)?;
            // `__ctx_*`: the mapping accessors `runtime:context` is written
            // against. Builtins rather than ops because the mapping is a live JS
            // value whose object identity is load-bearing, and the op boundary
            // flattens values (see `async_context`).
            crate::async_context::install_builtins(scope, context)?;
            // `__span_open`/`__span_close`: how `runtime:http` opens a span per
            // request when the *deployment* asked for telemetry (see
            // `diagnostics::install_span_builtins`).
            crate::diagnostics::install_span_builtins(scope, context)?;
            // `__heap_bytes`: this isolate's heap, which only the isolate knows.
            crate::op::install_heap_builtin(scope, context)?;
            crate::op::install_timer_ref_builtin(scope, context)?;
            // `__report_uncaught`: an unclaimed `reportError` reaches the
            // embedder as an uncaught exception (D240).
            crate::op::install_report_builtin(scope, context)?;
            // `__utf8_decode`: `TextDecoder`'s hot path, which must read the
            // bytes where they lie rather than have the op boundary copy them.
            crate::text::install(scope, context)?;
            // `__bson_encode`/`__bson_decode`: BSON from and to live values,
            // which an op's marshaled arguments could not reach.
            crate::bson::install(scope, context)?;
            // `__json_parse`/`__json_validate`: JSONC and JSON5 straight to
            // live values, as `JSON.parse` builds them.
            crate::json::install(scope, context)?;
        }

        // Capture the WebAssembly reflection functions now, while the global is
        // still exactly what V8 built. Absent in a snapshot-builder isolate,
        // which exposes no `WebAssembly` — `compile_wasm` reports that clearly if
        // it is ever reached there.
        let (wasm_imports_fn, wasm_exports_fn) = {
            v8::scope!(let scope, &mut isolate);
            let context = v8::Local::new(scope, &context);
            let scope = &mut v8::ContextScope::new(scope, context);
            (
                wasm_module_static(scope, context, "imports"),
                wasm_module_static(scope, context, "exports"),
            )
        };

        Ok(V8Engine {
            turn,
            #[cfg(inspector)]
            inspector: None,
            isolate,
            context,
            op_state,
            modules,
            context_state,
            recorder,
            ops_baked,
            limits,
            interrupt,
            heap_tripped,
            terminate_requested,
            wasm_imports_fn,
            wasm_exports_fn,
            _heap_guard,
            offheap,
            _gc_state: gc_state,
        })
    }

    /// Builds a context in `isolate` and globalizes a handle to it. When the
    /// isolate was created with a snapshot blob, this restores the snapshot's
    /// default context rather than an empty one.
    fn make_context(isolate: &mut v8::OwnedIsolate) -> v8::Global<v8::Context> {
        v8::scope!(let scope, isolate);
        let context = v8::Context::new(scope, v8::ContextOptions::default());
        v8::Global::new(scope, context)
    }
}

impl Engine for V8Engine {
    fn eval(&mut self, source: &str) -> Result<Value> {
        self.running();
        // What an evaluation produced, computed inside the scope and acted on
        // after it is dropped (so the isolate is free for `cancel_terminate`).
        enum Outcome {
            Ok(Value),
            Compile(String),
            Execution(String),
            OverlongSource,
            Terminated,
        }

        // Cloned before the scope borrows `self.isolate`; reading the terminating
        // flag this way avoids a second borrow of the isolate.
        let interrupt = self.interrupt.clone();

        let outcome = {
            v8::scope!(let scope, &mut self.isolate);
            let context = v8::Local::new(scope, &self.context);
            let scope = &mut v8::ContextScope::new(scope, context);
            v8::tc_scope!(let scope, scope);

            if let Some(code) = v8::String::new(scope, source) {
                if let Some(script) = v8::Script::compile(scope, code, None) {
                    let run = script.run(scope);
                    // A watchdog/heap termination makes `run` return `None` with
                    // the terminating flag set; distinguish it from a normal throw.
                    if interrupt.is_execution_terminating() {
                        Outcome::Terminated
                    } else if let Some(result) = run {
                        // The script itself succeeded; only rendering its result
                        // as a host value can fail (cyclic or too deep).
                        match marshal(scope, result) {
                            Ok(value) => Outcome::Ok(value),
                            Err(err) => Outcome::Execution(err.to_string()),
                        }
                    } else {
                        Outcome::Execution(describe_exception(scope, "execution failed"))
                    }
                } else if interrupt.is_execution_terminating() {
                    Outcome::Terminated
                } else {
                    Outcome::Compile(describe_exception(scope, "compilation failed"))
                }
            } else {
                Outcome::OverlongSource
            }
        };

        match outcome {
            Outcome::Ok(value) => Ok(value),
            Outcome::Compile(message) => Err(Error::Compile { message }),
            Outcome::Execution(message) => Err(Error::Execution { message }),
            Outcome::OverlongSource => Err(Error::Internal(
                "source string exceeds V8's maximum length".into(),
            )),
            Outcome::Terminated => {
                // Clear the terminating state so the isolate can be dropped (or,
                // in principle, reused) cleanly, and label the cause.
                self.isolate.cancel_terminate_execution();
                let reason = if self.heap_tripped.load(Ordering::SeqCst) {
                    "heap limit exceeded"
                } else {
                    "execution terminated"
                };
                Err(Error::Terminated {
                    reason: reason.into(),
                })
            }
        }
    }

    fn eval_internal(&mut self, source: &str) -> Result<()> {
        self.running();
        enum Outcome {
            Ok,
            Compile(String),
            Execution(String),
            Internal(String),
            Terminated,
        }
        let interrupt = self.interrupt.clone();
        let outcome = {
            v8::scope!(let scope, &mut self.isolate);
            let context = v8::Local::new(scope, &self.context);
            let scope = &mut v8::ContextScope::new(scope, context);
            v8::tc_scope!(let scope, scope);
            match (
                crate::op::ops_table(scope, context),
                v8::String::new(scope, source),
                v8::String::new(scope, "__ops"),
            ) {
                (Ok(table), Some(code), Some(param)) => {
                    let mut src = v8::script_compiler::Source::new(code, None);
                    match v8::script_compiler::compile_function(
                        scope,
                        &mut src,
                        &[param],
                        &[],
                        v8::script_compiler::CompileOptions::NoCompileOptions,
                        v8::script_compiler::NoCacheReason::NoReason,
                    ) {
                        Some(function) => {
                            let receiver = v8::undefined(scope).into();
                            let ran = function.call(scope, receiver, &[table.into()]);
                            if interrupt.is_execution_terminating() {
                                Outcome::Terminated
                            } else if ran.is_some() {
                                Outcome::Ok
                            } else {
                                Outcome::Execution(describe_exception(scope, "execution failed"))
                            }
                        }
                        None if interrupt.is_execution_terminating() => Outcome::Terminated,
                        None => Outcome::Compile(describe_exception(scope, "compilation failed")),
                    }
                }
                (Err(err), _, _) => Outcome::Internal(err.to_string()),
                _ => Outcome::Internal("source string exceeds V8's maximum length".into()),
            }
        };
        match outcome {
            Outcome::Ok => Ok(()),
            Outcome::Compile(message) => Err(Error::Compile { message }),
            Outcome::Execution(message) => Err(Error::Execution { message }),
            Outcome::Internal(message) => Err(Error::Internal(message)),
            Outcome::Terminated => {
                self.isolate.cancel_terminate_execution();
                Err(Error::Terminated {
                    reason: "execution terminated".into(),
                })
            }
        }
    }

    fn internal_ops_module(&mut self) -> Result<ModuleId> {
        crate::module::internal_ops(&mut self.isolate, &self.context, &self.modules)
    }

    #[cfg(any(test, feature = "test-hooks"))]
    fn expose_ops_for_testing(&mut self) -> Result<()> {
        v8::scope!(let scope, &mut self.isolate);
        let context = v8::Local::new(scope, &self.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let table = crate::op::ops_table(scope, context)?;
        let key = v8::String::new(scope, "__ops")
            .ok_or_else(|| Error::Internal("could not name __ops".into()))?;
        context.global(scope).set(scope, key.into(), table.into());
        Ok(())
    }

    fn register_op(&mut self, op: OpDecl) -> Result<()> {
        let op_id = self.op_state.borrow_mut().add_op(
            op.name.clone(),
            op.required_capabilities,
            op.handler,
            op.keeps_loop_alive,
            op.target_arg,
        );
        // When the op shells are baked into a restored snapshot, the JS function
        // already exists — binding the handler (above) is all that is needed, and
        // re-creating the shell would be wasted work (DECISIONS.md D8).
        if self.ops_baked {
            return Ok(());
        }
        v8::scope!(let scope, &mut self.isolate);
        let context = v8::Local::new(scope, &self.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        install_op(scope, context, &op.name, op_id)
    }

    fn finish_baked_ops(&mut self) {
        // Anything from here on is an addition to the snapshot's op table, so it
        // needs the JS shell the snapshot could not contain.
        self.ops_baked = false;
    }

    fn set_capabilities(&mut self, capabilities: CapabilitySet) {
        self.op_state.borrow_mut().capabilities = capabilities;
    }

    fn set_denial_note(&mut self, note: &str) {
        self.op_state.borrow_mut().denial_note = Some(std::rc::Rc::from(note));
    }

    fn poll_async_ops(&mut self) -> usize {
        crate::op::poll_async_ops(&mut self.isolate, &self.context, &self.op_state)
    }

    fn set_capability_observer(&mut self, observer: crate::trace::SharedObserver) {
        self.op_state.borrow_mut().observer = Some(observer);
    }

    fn set_async_waker(&mut self, waker: std::task::Waker) {
        // The debugger's transport gets one too. Its messages arrive on another
        // thread, and without a way to wake the loop a breakpoint set on an idle
        // server would sit undelivered until the next request happened to arrive.
        #[cfg(inspector)]
        if let Some(inspector) = &self.inspector {
            inspector.transport().set_waker(waker.clone());
        }
        self.op_state.borrow_mut().set_async_waker(waker);
    }

    #[cfg(inspector)]
    fn attach_inspector(
        &mut self,
        transport: std::rc::Rc<dyn crate::InspectorTransport>,
        options: &crate::InspectorOptions,
    ) -> Result<()> {
        if self.inspector.is_some() {
            return Err(Error::Internal("an inspector is already attached".into()));
        }
        let mut inspector =
            crate::inspector::Inspector::new(&mut self.isolate, &self.context, transport, options);
        if options.wait_for_debugger {
            inspector.wait_for_debugger();
        }
        self.inspector = Some(inspector);
        Ok(())
    }

    #[cfg(inspector)]
    fn poll_inspector(&mut self) {
        if let Some(inspector) = &mut self.inspector {
            inspector.poll();
        }
    }

    fn has_pending_async_ops(&self) -> bool {
        self.op_state.borrow().has_pending_async()
    }

    fn has_referenced_timers(&self) -> bool {
        self.op_state.borrow().has_referenced_timers()
    }

    fn has_unsettled_work(&self) -> bool {
        self.op_state.borrow().has_unsettled_work()
    }

    fn run_microtasks(&mut self) {
        self.isolate.perform_microtask_checkpoint();
        // The end of a turn: what it left allocated outside the heap is held
        // to the ceiling now, not at the watchdog's next interrupt (D273).
        if let Some(guard) = &self.offheap {
            guard.check(&mut self.isolate);
        }
    }

    fn enable_async_context(&mut self) {
        crate::async_context::enable(&self.context_state);
    }

    fn track_pending_work(&mut self) {
        self.op_state.borrow_mut().track_origins = true;
    }

    fn pending_work(&self) -> Vec<crate::op::PendingWork> {
        self.op_state.borrow().pending_work()
    }

    fn heap_bytes(&mut self) -> (usize, usize, usize) {
        let stats = self.isolate.get_heap_statistics();
        (
            stats.used_heap_size(),
            stats.heap_size_limit(),
            stats.external_memory(),
        )
    }

    fn set_root_trace(&mut self, trace: &str) {
        self.context_state
            .borrow_mut()
            .set_root_trace(std::rc::Rc::from(trace));
    }

    fn reset_async_context(&mut self) {
        v8::scope!(let scope, &mut self.isolate);
        let context = v8::Local::new(scope, &self.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        crate::async_context::reset(scope);
    }

    fn enable_diagnostics(&mut self, clock: std::rc::Rc<dyn Fn() -> f64>) {
        self.recorder.borrow_mut().set_clock(clock);
    }

    fn diagnostics(&self) -> Option<std::rc::Rc<std::cell::RefCell<crate::diagnostics::Recorder>>> {
        Some(self.recorder.clone())
    }

    fn begin_tick(&mut self) -> u64 {
        self.running();
        self.recorder.borrow_mut().begin_tick()
    }

    fn end_tick(&mut self) {
        self.recorder.borrow_mut().end_tick();
        // The turn is over: held to the ceiling as it ends, then not watched
        // until the agent runs again (D273).
        if let Some(guard) = &self.offheap {
            guard.check(&mut self.isolate);
            guard.idle();
        }
    }

    fn deliver_diagnostics(&mut self) {
        let batches = self.recorder.borrow_mut().drain();
        if batches.is_empty() {
            return;
        }
        v8::scope!(let scope, &mut self.isolate);
        let context = v8::Local::new(scope, &self.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        for (id, records, dropped) in batches {
            let records = crate::Value::Array(
                records
                    .iter()
                    .map(crate::diagnostics::record_to_value)
                    .collect(),
            );
            let args = [
                crate::convert::value_to_js(scope, crate::Value::Number(id as f64)),
                crate::convert::value_to_js(scope, records),
                crate::convert::value_to_js(scope, crate::Value::Number(dropped as f64)),
            ];
            crate::op::call_dispatch_hook(scope, "__dispatch_diagnostics", &args);
        }
    }

    fn current_task_identity(&mut self) -> (u64, Option<u64>, Option<std::rc::Rc<str>>) {
        v8::scope!(let scope, &mut self.isolate);
        let context = v8::Local::new(scope, &self.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        crate::async_context::identity(scope)
    }

    fn pump_message_loop(&mut self) -> bool {
        crate::pump_platform(&self.isolate)
    }

    fn compile_wasm(&mut self, bytes: &[u8]) -> Result<WasmModuleInfo> {
        // Cloned out before the isolate is borrowed by the scope below. These
        // were captured at wire time, before any guest code could run, so
        // reassigning `WebAssembly.Module.imports` cannot redirect module
        // loading.
        let (imports_fn, exports_fn) = match (&self.wasm_imports_fn, &self.wasm_exports_fn) {
            (Some(i), Some(e)) => (i.clone(), e.clone()),
            _ => {
                return Err(Error::Internal(
                    "WebAssembly reflection unavailable in this context".into(),
                ));
            }
        };

        v8::scope!(let scope, &mut self.isolate);
        let context = v8::Local::new(scope, &self.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        v8::tc_scope!(let scope, scope);

        let module = match v8::WasmModuleObject::compile(scope, bytes) {
            Some(module) => module,
            None => {
                // V8 reports the reason as a thrown CompileError; surface its
                // message so a malformed `.wasm` reads like any other module
                // compile failure.
                let detail = scope
                    .exception()
                    .and_then(|e| e.to_string(scope))
                    .map(|s| s.to_rust_string_lossy(scope))
                    .unwrap_or_else(|| "invalid WebAssembly module".into());
                return Err(Error::Compile { message: detail });
            }
        };

        let imports = wasm_reflect(scope, &imports_fn, module, &["module", "name"])?
            .into_iter()
            .map(|mut fields| {
                let name = fields.pop().unwrap_or_default();
                let module = fields.pop().unwrap_or_default();
                (module, name)
            })
            .collect();
        let exports = wasm_reflect(scope, &exports_fn, module, &["name"])?
            .into_iter()
            .map(|mut fields| fields.pop().unwrap_or_default())
            .collect();

        let handle = {
            let mut state = self.op_state.borrow_mut();
            let handle = state.next_wasm_handle;
            state.next_wasm_handle += 1;
            state
                .wasm_modules
                .insert(handle, v8::Global::new(scope, module));
            handle
        };

        Ok(WasmModuleInfo {
            handle,
            imports,
            exports,
        })
    }

    fn has_pending_wasm(&self) -> bool {
        self.op_state.borrow().pending_wasm > 0
    }

    fn take_new_timers(&mut self) -> Vec<NewTimer> {
        self.op_state.borrow_mut().take_new_timers()
    }

    fn set_timer_clock(&mut self, clock: TimerClock) {
        self.op_state.borrow_mut().timer_clock = Some(clock);
    }

    fn fire_timer(&mut self, id: TimerId) -> bool {
        let (terminated, fired) =
            crate::op::fire_timer(&mut self.isolate, &self.context, &self.op_state, id);
        // Re-raise what the callback's TryCatch absorbed, now that its scope is
        // gone. A `process.exit()` (or a watchdog, or the heap guard) inside a
        // timer callback is otherwise invisible to the embedder: the isolate
        // looks runnable, and the loop parks on the next timer instead of
        // stopping.
        if terminated {
            self.isolate.terminate_execution();
        }
        fired
    }

    fn timer_is_active(&self, id: TimerId) -> bool {
        self.op_state.borrow().timer_is_active(id)
    }

    fn take_unhandled_rejections(&mut self) -> Vec<UncaughtError> {
        crate::op::take_unhandled_rejections(&mut self.isolate, &self.context, &self.op_state)
    }

    fn op_requirements(&self) -> Vec<(String, Vec<es_runtime_common::Capability>)> {
        self.op_state.borrow().requirements()
    }

    fn take_uncaught_errors(&mut self) -> Vec<UncaughtError> {
        crate::op::take_uncaught_errors(&self.op_state)
    }

    fn limits(&self) -> Limits {
        self.limits
    }

    fn heap_limit_exceeded(&self) -> bool {
        self.heap_tripped.load(Ordering::SeqCst)
    }

    fn leave(&mut self) {
        self.turn.leave();
    }

    fn enter(&mut self) {
        self.turn.enter();
    }

    fn turn_handle(&self) -> Option<crate::TurnHandle> {
        Some(self.turn.handle())
    }

    fn deliver_module_namespace(&mut self, module: ModuleId, hook: &str) -> Result<bool> {
        let module = self.modules.borrow().module(module)?;
        v8::scope!(let scope, &mut self.isolate);
        let context = v8::Local::new(scope, &self.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let module = v8::Local::new(scope, &module);
        if module.get_status() != v8::ModuleStatus::Evaluated {
            return Err(Error::Internal(
                "a module's namespace is delivered only once it has evaluated".into(),
            ));
        }
        let namespace = module.get_module_namespace();
        Ok(crate::op::call_dispatch_hook(scope, hook, &[namespace]).is_some())
    }

    fn interrupt_handle(&self) -> InterruptHandle {
        InterruptHandle {
            isolate: self.interrupt.clone(),
            requested: self.terminate_requested.clone(),
        }
    }

    fn capabilities(&self) -> CapabilitySet {
        self.op_state.borrow().capabilities
    }

    fn compile_module(&mut self, specifier: &str, source: &str) -> Result<ModuleId> {
        crate::module::compile(
            &mut self.isolate,
            &self.context,
            &self.modules,
            &self.interrupt,
            specifier,
            source,
        )
    }

    fn module_requests(&mut self, id: ModuleId) -> Result<Vec<ModuleRequest>> {
        crate::module::requests(&mut self.isolate, &self.context, &self.modules, id)
    }

    fn instantiate_module(
        &mut self,
        id: ModuleId,
        resolved: &HashMap<(ModuleId, String), ModuleId>,
    ) -> Result<()> {
        crate::module::instantiate(
            &mut self.isolate,
            &self.context,
            &self.modules,
            &self.interrupt,
            id,
            resolved,
        )
    }

    fn evaluate_module(&mut self, id: ModuleId) -> Result<()> {
        self.running();
        let started = crate::module::evaluate(
            &mut self.isolate,
            &self.context,
            &self.modules,
            &self.interrupt,
            id,
        );
        // V8 refuses to start evaluation once the isolate is terminating, but
        // by the time it says so its own terminating flag has often cleared —
        // `module::evaluate` then has nothing left to blame and reports an
        // internal error. The latch is what still knows.
        if started.is_err() && self.heap_limit_exceeded() {
            return Err(Error::Terminated {
                reason: "heap limit exceeded".into(),
            });
        }
        started
    }

    fn module_eval_state(&mut self) -> ModuleEvalState {
        crate::module::eval_state(&mut self.isolate, &self.context, &self.modules)
    }

    fn take_pending_dynamic_imports(&mut self) -> Vec<(u64, String, String, Option<String>)> {
        crate::module::take_pending_dynamic(&self.modules)
    }

    fn link_dynamic_import(&mut self, reqid: u64, module: ModuleId) -> Result<()> {
        self.running();
        crate::module::link_dynamic(
            &mut self.isolate,
            &self.context,
            &self.modules,
            &self.interrupt,
            reqid,
            module,
        )
    }

    fn reject_dynamic_import(&mut self, reqid: u64, error: &dyn IntoException) -> Result<()> {
        crate::module::reject_dynamic(
            &mut self.isolate,
            &self.context,
            &self.modules,
            reqid,
            error,
        )
    }

    fn settle_dynamic_imports(&mut self) -> bool {
        crate::module::settle_dynamic(&mut self.isolate, &self.context, &self.modules)
    }

    fn has_pending_dynamic_imports(&self) -> bool {
        crate::module::has_pending_dynamic(&self.modules)
    }
}

#[cfg(test)]
mod young_generation_tests {
    use super::*;

    /// esrun's ceiling comes from system memory, which on any host with a
    /// gigabyte or more puts V8's own choice above the cap — so the cap is what
    /// applies.
    #[test]
    fn a_system_sized_heap_has_its_young_generation_capped() {
        crate::ensure_v8_initialized();
        let limits = Limits::default().with_system_heap_limit();
        let (params, _) = sized_params(&limits, v8::CreateParams::default());
        assert_eq!(
            params.max_young_generation_size_in_bytes(),
            MAX_YOUNG_GENERATION_BYTES
        );
    }

    /// A small heap already gets a small young generation from V8, and the cap
    /// never raises it.
    #[test]
    fn a_small_heap_keeps_its_smaller_young_generation() {
        crate::ensure_v8_initialized();
        let limits = Limits::default().with_heap_limit_bytes(64 << 20);
        let (unclamped, _) = heap_sized_params(&limits, v8::CreateParams::default());
        let expected = unclamped.max_young_generation_size_in_bytes();
        assert!(expected < MAX_YOUNG_GENERATION_BYTES, "{expected}");
        let (params, ceiling) = sized_params(&limits, v8::CreateParams::default());
        assert_eq!(params.max_young_generation_size_in_bytes(), expected);
        assert_eq!(ceiling, 64 << 20, "the heap ceiling is untouched");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use es_runtime_common::ExceptionClass;

    #[test]
    fn a_small_container_gets_half_its_memory_for_the_heap() {
        const MIB: u64 = 1 << 20;
        // V8's floor would have given a 256 MiB container a 262 MiB heap.
        assert_eq!(
            within_half(256 * MIB, 262 << 20),
            Some(128 << 20),
            "capped to half"
        );
        // Above the floor V8 already keeps to about half; its choice stands.
        assert_eq!(within_half(2048 * MIB, 1000 << 20), None);
        // Nothing read: no cap, and the caller keeps its own fallback.
        assert_eq!(within_half(0, 262 << 20), None);
    }

    /// An engine whose tests call ops directly, so the op table is on the
    /// global for them (D253).
    fn engine() -> V8Engine {
        let mut engine = V8Engine::new(Limits::default()).expect("engine construction");
        engine.expose_ops_for_testing().expect("expose ops");
        engine
    }

    fn gc_count(engine: &V8Engine) -> u64 {
        engine
            .diagnostics()
            .expect("recorder")
            .borrow()
            .gc_metrics()
            .count
    }

    /// Two isolates made on one thread both run, in any order, when each is
    /// left after its turn and entered for the next — and drop in any order,
    /// left or not (D227).
    #[test]
    fn isolates_on_one_thread_take_turns() {
        let _v8 = crate::v8_test_guard();
        let mut a = engine();
        a.leave();
        let mut b = engine();
        b.leave();
        fn turn(engine: &mut V8Engine) {
            engine.enter();
            engine
                .eval("globalThis.n = (globalThis.n | 0) + 1")
                .expect("eval");
            engine.leave();
        }
        for _ in 0..3 {
            turn(&mut a);
            turn(&mut b);
            turn(&mut a);
        }
        b.enter();
        assert_eq!(b.eval("n").expect("eval"), Value::Number(3.0));
        b.leave();
        a.enter();
        assert_eq!(a.eval("n").expect("eval"), Value::Number(6.0));
        a.leave();
        // Oldest first, though it was made first: a left isolate is entered
        // again by its drop.
        drop(a);
        drop(b);

        // And an entered one drops as before.
        let c = engine();
        drop(c);
    }

    /// A CPU budget, checked from another thread as the pool's watchdog
    /// checks it, terminates a turn that spins past it — and says so — but
    /// leaves one that finishes inside it alone (D227).
    #[test]
    fn a_cpu_budget_ends_a_turn_that_spins_and_only_that() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let budget = crate::CpuBudget::new(30, engine.interrupt_handle());

        let watching = std::sync::Arc::new(AtomicBool::new(true));
        let watchdog = {
            let (budget, watching) = (budget.clone(), watching.clone());
            std::thread::spawn(move || {
                while watching.load(Ordering::SeqCst) {
                    budget.check();
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            })
        };

        budget.begin_turn();
        let short = engine.eval("let n = 0; for (let i = 0; i < 1000; i++) n += i; n");
        budget.end_turn();
        assert_eq!(short.expect("short turn"), Value::Number(499_500.0));
        assert!(!budget.exceeded(), "a short turn was charged");

        budget.begin_turn();
        let spun = engine.eval("for (;;) {}");
        budget.end_turn();
        watching.store(false, Ordering::SeqCst);
        watchdog.join().expect("watchdog");
        assert!(matches!(spun, Err(Error::Terminated { .. })), "{spun:?}");
        assert!(
            budget.exceeded(),
            "the budget did not say it ended the turn"
        );
    }

    /// A check the isolate never gets to answer holds nothing: an isolate
    /// ended and dropped with an interrupt still pending drops the request
    /// without running it, and when the request owned a reference to the
    /// budget, every isolate a budget ended leaked it and its isolate handle.
    #[test]
    fn a_pending_budget_check_holds_nothing() {
        let _v8 = crate::v8_test_guard();
        let engine = engine();
        let budget = crate::CpuBudget::new(30, engine.interrupt_handle());
        // The isolate is idle, so none of these requests is answered.
        for _ in 0..3 {
            budget.check();
        }
        assert_eq!(
            std::sync::Arc::strong_count(&budget),
            1,
            "a request kept a reference"
        );
        drop(engine);
        let weak = std::sync::Arc::downgrade(&budget);
        drop(budget);
        assert!(
            weak.upgrade().is_none(),
            "the budget outlived its last owner"
        );
    }

    /// A turn handle enters and leaves without borrowing the engine, and does
    /// nothing once the engine is gone — a drive that ends drops its runtime
    /// in the middle of the poll the handle wraps.
    #[test]
    fn a_turn_handle_outlives_its_engine_harmlessly() {
        let _v8 = crate::v8_test_guard();
        let mut a = engine();
        let handle = a.turn_handle().expect("handle");
        handle.leave();
        let mut b = engine();
        b.leave();
        handle.enter();
        assert_eq!(a.eval("1 + 1").expect("eval"), Value::Number(2.0));
        handle.leave();
        b.enter();
        assert_eq!(b.eval("2 + 2").expect("eval"), Value::Number(4.0));
        b.leave();
        handle.enter();
        drop(a);
        handle.leave();
        handle.enter();
        drop(b);
    }

    /// Leaving is refused, by name, unless the isolate is the innermost one
    /// entered: V8 would otherwise unbalance its own stack without a word.
    #[test]
    fn leaving_an_isolate_that_is_not_innermost_panics() {
        let _v8 = crate::v8_test_guard();
        let mut outer = engine();
        let inner = engine();
        let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| outer.leave()));
        let message = refused.expect_err("out-of-order leave");
        let message = message
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| message.downcast_ref::<&str>().copied())
            .unwrap_or_default();
        assert!(message.contains("innermost"), "{message}");
        drop(inner);
        drop(outer);
    }

    /// Collections are counted per isolate, not per thread: a second isolate
    /// made on the thread of one that collected starts from nothing (D227 puts
    /// many isolates on one thread).
    #[test]
    fn gc_metrics_belong_to_the_isolate_not_the_thread() {
        let _v8 = crate::v8_test_guard();
        let mut first = engine();
        first
            .eval("for (let i = 0; i < 200000; i++) globalThis.x = { i, s: 'a'.repeat(64) };")
            .expect("churn");
        assert!(gc_count(&first) > 0, "the churn collected");
        drop(first);

        let second = engine();
        assert_eq!(
            gc_count(&second),
            0,
            "another isolate's collections leaked in"
        );
    }

    /// An unreferenced timer is still a timer — it stays in the table and still
    /// fires — but it is no reason for the loop to stay open, and not pending
    /// work a leak check reports.
    #[test]
    fn an_unreferenced_timer_does_not_hold_the_loop() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        engine
            .eval("globalThis.t = setInterval(() => {}, 1000);")
            .expect("eval");
        assert!(engine.has_referenced_timers());
        let found = engine.eval("__timer_ref(t, false)").expect("eval");
        assert_eq!(found, Value::Bool(true));
        assert!(!engine.has_referenced_timers());
        assert_eq!(engine.pending_work(), []);
        engine.eval("__timer_ref(t, true)").expect("eval");
        assert!(engine.has_referenced_timers());
        // A cleared timer has nothing left to change.
        engine.eval("clearInterval(t)").expect("eval");
        assert_eq!(
            engine.eval("__timer_ref(t, false)").expect("eval"),
            Value::Bool(false)
        );
        assert!(!engine.has_referenced_timers());
    }

    /// Every live timer, by kind; where it was scheduled once that is tracked;
    /// and nothing a program could call to learn the same.
    #[test]
    fn pending_work_names_live_timers() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        engine.eval("setTimeout(() => {}, 10);").expect("eval");
        let kinds = |work: &[crate::PendingWork]| {
            work.iter()
                .map(|w| (w.kind.clone(), w.origin.is_some()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            kinds(&engine.pending_work()),
            [("Timeout".to_string(), false)]
        );

        engine.track_pending_work();
        engine
            .eval(
                "function poll() { return setInterval(() => {}, 1000); }\n\
                 poll();\n\
                 clearTimeout(setTimeout(() => {}, 10));",
            )
            .expect("eval");
        let work = engine.pending_work();
        assert_eq!(
            kinds(&work),
            [
                ("Timeout".to_string(), false),
                ("Interval".to_string(), true)
            ]
        );
        assert!(
            work[1]
                .origin
                .as_ref()
                .expect("tracked")
                .contains("at poll")
        );
        assert_eq!(
            engine.eval("typeof __esdev_pending_work").expect("eval"),
            Value::String("undefined".into())
        );
    }

    #[test]
    fn evaluates_one_plus_one() {
        // The Phase 1 end-to-end acceptance check (SPEC.md §6.1).
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let result = engine.eval("1 + 1").expect("eval");
        assert_eq!(result, Value::Number(2.0));
    }

    /// A delay past the 32-bit signed millisecond ceiling is an overflow, not a
    /// wait: it used to be scheduled verbatim, so `setTimeout(fn, 2 ** 40)`
    /// pinned the loop open and the process never exited. Asserted on the
    /// scheduled delay rather than by waiting, so a regression fails fast
    /// instead of hanging the suite.
    #[test]
    fn an_overlong_timer_delay_clamps_instead_of_hanging_the_loop() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        engine
            .eval(
                "setTimeout(() => {}, 2 ** 40); \
                 setTimeout(() => {}, 2147483648); \
                 setTimeout(() => {}, 2147483647); \
                 setTimeout(() => {}, 1000); \
                 setTimeout(() => {}, Infinity); \
                 setTimeout(() => {}, NaN); \
                 setTimeout(() => {}, -5);",
            )
            .expect("eval");
        let delays: Vec<u64> = engine
            .take_new_timers()
            .iter()
            .map(|timer| timer.delay_ms)
            .collect();
        assert_eq!(
            delays,
            vec![1, 1, 2_147_483_647, 1000, 0, 0, 0],
            "over-range delays clamp to 1ms and the ceiling itself is kept; \
             Infinity/NaN/negative are not delays at all and fire next turn",
        );
    }

    #[test]
    fn marshals_primitive_kinds() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        assert_eq!(engine.eval("undefined").unwrap(), Value::Undefined);
        assert_eq!(engine.eval("null").unwrap(), Value::Null);
        assert_eq!(engine.eval("true").unwrap(), Value::Bool(true));
        assert_eq!(engine.eval("2 + 3").unwrap(), Value::Number(5.0));
        assert_eq!(
            engine.eval("'a' + 'b'").unwrap(),
            Value::String("ab".into())
        );
    }

    #[test]
    fn unsupported_non_primitive_falls_back_to_other() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        match engine.eval("new Promise(() => {})").unwrap() {
            Value::Other(s) => assert_eq!(s, "[object Promise]"),
            other => panic!("expected Other, got {other:?}"),
        }
    }

    #[test]
    fn context_state_persists_across_evals() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        engine.eval("globalThis.counter = 41").unwrap();
        assert_eq!(
            engine.eval("globalThis.counter + 1").unwrap(),
            Value::Number(42.0)
        );
    }

    #[test]
    fn syntax_error_is_typed_compile_error() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let err = engine.eval("function (").unwrap_err();
        assert!(matches!(err, Error::Compile { .. }), "got {err:?}");
    }

    #[test]
    fn thrown_exception_is_typed_execution_error() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let err = engine.eval("throw new Error('boom')").unwrap_err();
        match err {
            Error::Execution { message } => assert!(message.contains("boom"), "{message}"),
            other => panic!("expected Execution, got {other:?}"),
        }
    }

    #[test]
    fn invalid_limits_rejected_before_v8() {
        let bad = Limits::default().with_heap_limit_bytes(0);
        assert!(matches!(V8Engine::new(bad), Err(Error::Common(_))));
    }

    #[test]
    fn marshals_uint8array_to_bytes() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        assert_eq!(
            engine.eval("new Uint8Array([1, 2, 3])").unwrap(),
            Value::Bytes(vec![1, 2, 3])
        );
    }

    /// An engine with one op, `ping`, and the op table where D253 keeps it:
    /// off the global.
    fn engine_with_ping() -> V8Engine {
        let mut engine = V8Engine::new(Limits::default()).expect("engine");
        engine
            .register_op(crate::OpDecl::sync("ping", |_| {
                Ok(Value::String("pong".into()))
            }))
            .expect("register");
        engine
    }

    #[test]
    fn guest_code_cannot_reach_the_op_table() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine_with_ping();
        // Not a global, not under any name or symbol reflection finds.
        let found = engine
            .eval(
                "[typeof globalThis.__ops, \
                  Object.getOwnPropertyNames(globalThis).filter((k) => k.includes('ops')).length, \
                  Object.getOwnPropertySymbols(globalThis).length, \
                  Reflect.ownKeys(globalThis).some((k) => typeof k === 'string' && k.startsWith('es_runtime'))].join()",
            )
            .unwrap();
        assert_eq!(found, Value::String("undefined,0,0,false".into()));
    }

    #[test]
    fn internal_code_gets_the_op_table_as_its_parameter() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine_with_ping();
        engine
            .eval_internal("globalThis.viaPrelude = () => __ops.ping();")
            .unwrap();
        assert_eq!(
            engine.eval("viaPrelude()").unwrap(),
            Value::String("pong".into())
        );
        // Declarations stay local to the internal function.
        engine.eval_internal("const secret = __ops;").unwrap();
        assert_eq!(
            engine.eval("typeof secret").unwrap(),
            Value::String("undefined".into())
        );
        // Failures come back typed, as `eval`'s do.
        assert!(matches!(
            engine.eval_internal("function ("),
            Err(Error::Compile { .. })
        ));
        assert!(matches!(
            engine.eval_internal("throw new Error('x')"),
            Err(Error::Execution { .. })
        ));
    }

    #[test]
    fn the_internal_ops_module_exports_the_op_table() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine_with_ping();
        let table = engine.internal_ops_module().unwrap();
        let user = engine
            .compile_module(
                "file:///m.js",
                "import ops from 'runtime:internal/ops'; globalThis.got = ops.ping();",
            )
            .unwrap();
        let mut resolved = HashMap::new();
        resolved.insert((user, crate::INTERNAL_OPS.to_string()), table);
        engine.instantiate_module(user, &resolved).unwrap();
        engine.evaluate_module(user).unwrap();
        assert_eq!(engine.eval("got").unwrap(), Value::String("pong".into()));
    }

    #[test]
    fn bytes_round_trip_through_an_op() {
        use crate::OpDecl;
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        engine
            .register_op(OpDecl::sync("echo", |mut args| Ok(args.remove(0))))
            .unwrap();
        // Uint8Array → Value::Bytes (in) → Value::Bytes → Uint8Array (out).
        let ok = engine
            .eval(
                "const a = __ops.echo(new Uint8Array([9, 8, 7])); \
                 a instanceof Uint8Array && a.length === 3 && a[0] === 9 && a[2] === 7",
            )
            .unwrap();
        assert_eq!(ok, Value::Bool(true));
    }

    /// Marshaling an op argument descends on the native stack, so a cycle used
    /// to recurse until V8 aborted the process outright (`Check failed:
    /// isolate_->IsOnCentralStack()`) — any op taking an object was a one-line
    /// guest kill switch. It has to be a catchable JS error instead.
    #[test]
    fn a_cyclic_op_argument_throws_instead_of_aborting_the_isolate() {
        use crate::OpDecl;
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        engine
            .register_op(OpDecl::sync("echo", |mut args| Ok(args.remove(0))))
            .unwrap();
        let caught = engine
            .eval(
                "const o = { a: 1 }; o.self = o; \
                 try { __ops.echo(o); 'no throw' } catch (e) { e.constructor.name }",
            )
            .unwrap();
        assert_eq!(caught, Value::String("TypeError".into()));

        // A cycle through an array is the same hazard by a different container.
        let caught = engine
            .eval(
                "const a = [1]; a.push(a); \
                 try { __ops.echo({ a }); 'no throw' } catch (e) { e.constructor.name }",
            )
            .unwrap();
        assert_eq!(caught, Value::String("TypeError".into()));
    }

    /// Nesting deep enough to exhaust the stack aborts the same way a cycle does
    /// without ever repeating a container, so the depth cap is a separate guard
    /// rather than a consequence of cycle detection.
    #[test]
    fn an_overdeep_op_argument_throws_instead_of_aborting_the_isolate() {
        use crate::OpDecl;
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        engine
            .register_op(OpDecl::sync("echo", |mut args| Ok(args.remove(0))))
            .unwrap();
        let caught = engine
            .eval(
                "let d = {}; for (let i = 0; i < 100000; i++) d = { n: d }; \
                 try { __ops.echo(d); 'no throw' } catch (e) { e.constructor.name }",
            )
            .unwrap();
        assert_eq!(caught, Value::String("RangeError".into()));
    }

    /// The cycle check tracks the path from the root, not every value seen, so
    /// one object reachable twice by different routes is still marshaled twice.
    /// A global visited-set would have called this a cycle and rejected the
    /// ordinary shape of a config object with a shared sub-object.
    #[test]
    fn a_value_shared_between_siblings_is_not_mistaken_for_a_cycle() {
        use crate::OpDecl;
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        engine
            .register_op(OpDecl::sync("echo", |mut args| Ok(args.remove(0))))
            .unwrap();
        let ok = engine
            .eval(
                "const shared = { v: 42 }; \
                 const r = __ops.echo({ x: shared, y: shared }); \
                 r.x.v === 42 && r.y.v === 42",
            )
            .unwrap();
        assert_eq!(ok, Value::Bool(true));
    }

    /// `eval` marshals the completion value through the same descent, so a
    /// script *returning* a cycle was an abort even with no op involved.
    #[test]
    fn a_cyclic_eval_result_is_an_error_rather_than_an_abort() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let err = engine
            .eval("const o = {}; o.self = o; o")
            .expect_err("a cyclic completion value cannot be marshaled");
        assert!(
            err.to_string().contains("circular"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn watchdog_terminates_a_runaway_loop() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let handle = engine.interrupt_handle();
        // Interrupt from another thread, like a real execution-time watchdog.
        let watchdog = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            handle.terminate();
        });
        let err = engine.eval("while (true) {}").unwrap_err();
        watchdog.join().unwrap();
        match err {
            Error::Terminated { reason } => assert_eq!(reason, "execution terminated"),
            other => panic!("expected Terminated, got {other:?}"),
        }
        // The flag was cleared, so the engine is usable again.
        assert_eq!(engine.eval("1 + 1").unwrap(), Value::Number(2.0));
    }

    #[test]
    fn atomics_wait_throws_on_an_agent_that_cannot_block() {
        // ECMAScript gates `Atomics.wait` on the agent's [[CanBlock]]; HTML sets
        // it false on the agent that drives the loop. Without this the call
        // parks the driver thread, which stops timers, async-op settlement and
        // interrupt delivery — a hang recoverable only by the watchdog.
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let err = engine
            .eval("Atomics.wait(new Int32Array(new SharedArrayBuffer(8)), 0, 0)")
            .unwrap_err();
        let message = format!("{err}");
        assert!(
            message.contains("Atomics.wait cannot be called in this context"),
            "expected the [[CanBlock]] TypeError, got: {message}"
        );
    }

    #[test]
    fn atomics_wait_is_allowed_on_an_agent_that_owns_its_thread() {
        // A worker agent blocks only itself, which is what `Atomics.wait` is
        // for. `notify` with no waiters returns 0 and does not block, so this
        // exercises the permission without parking the test thread.
        let _v8 = crate::v8_test_guard();
        let mut engine = V8Engine::new(Limits::default().with_can_block(true)).expect("engine");
        assert_eq!(
            engine
                .eval(
                    "const a = new Int32Array(new SharedArrayBuffer(8));
                     Atomics.wait(a, 0, 1)",
                )
                .unwrap(),
            // The value does not match, so `wait` returns immediately rather
            // than blocking — proof the call was permitted, not that it parked.
            Value::String("not-equal".to_string())
        );
    }

    #[test]
    fn deep_recursion_surfaces_as_an_error_not_a_crash() {
        // V8's native stack guard turns unbounded recursion into a catchable
        // RangeError, so a stack-depth bomb is a typed error, never UB or a hang
        // (SPEC §4). No host stack guard is needed on top of this.
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let err = engine
            .eval("function f() { return 1 + f(); } f();")
            .unwrap_err();
        match err {
            Error::Execution { message } => {
                assert!(
                    message.contains("stack"),
                    "expected a stack error, got {message}"
                );
            }
            other => panic!("expected Execution, got {other:?}"),
        }
        // The engine recovers and runs normally afterwards.
        assert_eq!(engine.eval("2 + 2").unwrap(), Value::Number(4.0));
    }

    #[test]
    fn panicking_op_is_contained_as_a_js_exception() {
        // A host op that panics must surface as a catchable JS exception, never
        // unwind across V8's C++ frames or abort the process (DECISIONS.md D15).
        use crate::OpDecl;
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        engine
            .register_op(OpDecl::sync("boom", |_args| panic!("intentional op panic")))
            .unwrap();
        let out = engine
            .eval(
                "try { __ops.boom(); 'no-throw' } \
                 catch (e) { 'caught:' + (e instanceof Error) }",
            )
            .unwrap();
        assert_eq!(out, Value::String("caught:true".into()));
        // The engine is still usable afterwards.
        assert_eq!(engine.eval("1 + 1").unwrap(), Value::Number(2.0));
    }

    #[test]
    fn pending_async_op_bound_is_enforced() {
        use crate::OpDecl;
        let _v8 = crate::v8_test_guard();
        let limits = Limits::default().with_max_pending_ops(2);
        let mut engine = V8Engine::new(limits).expect("engine");
        engine.expose_ops_for_testing().expect("expose ops");
        // An op whose promise never settles, so each call stays pending.
        engine
            .register_op(OpDecl::r#async("pend", |_args| {
                Box::pin(std::future::pending())
            }))
            .unwrap();
        let out = engine
            .eval(
                "__ops.pend(); __ops.pend(); \
                 try { __ops.pend(); 'allowed' } \
                 catch (e) { 'bounded:' + (e instanceof RangeError) }",
            )
            .unwrap();
        assert_eq!(out, Value::String("bounded:true".into()));
    }

    /// Drives the loop to quiescence for a module evaluation: poll async ops +
    /// run microtasks until the evaluation settles or a bounded number of turns
    /// elapse (so a genuinely-stuck graph fails the test rather than hanging).
    fn settle_module(engine: &mut V8Engine) -> ModuleEvalState {
        for _ in 0..100 {
            match engine.module_eval_state() {
                ModuleEvalState::Pending => {
                    engine.poll_async_ops();
                    engine.run_microtasks();
                }
                done => return done,
            }
        }
        engine.module_eval_state()
    }

    #[test]
    fn module_with_no_imports_evaluates_and_runs() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let id = engine
            .compile_module("file:///main.mjs", "globalThis.ran = 7;")
            .expect("compile");
        assert!(engine.module_requests(id).unwrap().is_empty());
        engine
            .instantiate_module(id, &HashMap::new())
            .expect("instantiate");
        engine.evaluate_module(id).expect("evaluate");
        assert_eq!(settle_module(&mut engine), ModuleEvalState::Completed);
        assert_eq!(engine.eval("globalThis.ran").unwrap(), Value::Number(7.0));
    }

    #[test]
    fn two_module_graph_resolves_imports() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let util = engine
            .compile_module("file:///util.mjs", "export const v = 42;")
            .expect("compile util");
        let main = engine
            .compile_module(
                "file:///main.mjs",
                "import { v } from './util.mjs'; globalThis.result = v + 1;",
            )
            .expect("compile main");
        let reqs = engine.module_requests(main).unwrap();
        let specifiers: Vec<&str> = reqs.iter().map(|r| r.specifier.as_str()).collect();
        assert_eq!(specifiers, ["./util.mjs"]);
        assert_eq!(reqs[0].import_type, None);

        let mut resolved = HashMap::new();
        resolved.insert((main, "./util.mjs".to_string()), util);
        engine
            .instantiate_module(main, &resolved)
            .expect("instantiate");
        engine.evaluate_module(main).expect("evaluate");

        assert_eq!(settle_module(&mut engine), ModuleEvalState::Completed);
        assert_eq!(
            engine.eval("globalThis.result").unwrap(),
            Value::Number(43.0)
        );
    }

    #[test]
    fn top_level_await_settles_after_polling() {
        use crate::op::AsyncOp;
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        engine
            .register_op(OpDecl::r#async("answer", |_args| -> AsyncOp {
                Box::pin(async { Ok(Value::Number(99.0)) })
            }))
            .unwrap();
        let id = engine
            .compile_module(
                "file:///tla.mjs",
                "const v = await __ops.answer(); globalThis.tla = v;",
            )
            .expect("compile");
        engine
            .instantiate_module(id, &HashMap::new())
            .expect("instantiate");
        engine.evaluate_module(id).expect("evaluate");
        // The graph is async (TLA), so it is not done the instant evaluate returns.
        assert_eq!(engine.module_eval_state(), ModuleEvalState::Pending);
        assert_eq!(settle_module(&mut engine), ModuleEvalState::Completed);
        assert_eq!(engine.eval("globalThis.tla").unwrap(), Value::Number(99.0));
    }

    #[test]
    fn top_level_throw_surfaces_as_failed() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let id = engine
            .compile_module("file:///boom.mjs", "throw new Error('boom');")
            .expect("compile");
        engine
            .instantiate_module(id, &HashMap::new())
            .expect("instantiate");
        engine.evaluate_module(id).expect("evaluate");
        match settle_module(&mut engine) {
            ModuleEvalState::Failed(error) => {
                assert!(error.to_string().contains("boom"), "{error}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn import_meta_url_is_the_specifier() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let id = engine
            .compile_module(
                "file:///app/main.mjs",
                "globalThis.metaUrl = import.meta.url;",
            )
            .expect("compile");
        engine
            .instantiate_module(id, &HashMap::new())
            .expect("instantiate");
        engine.evaluate_module(id).expect("evaluate");
        assert_eq!(settle_module(&mut engine), ModuleEvalState::Completed);
        assert_eq!(
            engine.eval("globalThis.metaUrl").unwrap(),
            Value::String("file:///app/main.mjs".into())
        );
    }

    #[test]
    fn missing_resolution_fails_instantiation() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let main = engine
            .compile_module("file:///main.mjs", "import './gone.mjs';")
            .expect("compile");
        // No entry for ('./gone.mjs') in the resolve map → resolve callback
        // returns None → V8 throws during instantiation.
        let err = engine
            .instantiate_module(main, &HashMap::new())
            .unwrap_err();
        assert!(matches!(err, Error::Execution { .. }), "got {err:?}");
    }

    #[test]
    fn compiling_invalid_module_is_a_compile_error() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let err = engine
            .compile_module("file:///bad.mjs", "export const = ;")
            .unwrap_err();
        assert!(matches!(err, Error::Compile { .. }), "got {err:?}");
    }

    /// Drives an entry module that uses `import()`, playing the runtime's role:
    /// each turn, fulfil pending dynamic-import requests with `loader`, settle
    /// completed ones, and run microtasks — until quiescent.
    fn drive_with_dynamic_imports(
        engine: &mut V8Engine,
        entry: ModuleId,
        loader: &dyn Fn(&mut V8Engine, &str) -> ModuleId,
    ) {
        engine.instantiate_module(entry, &HashMap::new()).unwrap();
        engine.evaluate_module(entry).unwrap();
        for _ in 0..100 {
            for (reqid, spec, _referrer, _ty) in engine.take_pending_dynamic_imports() {
                let id = loader(engine, &spec);
                engine.instantiate_module(id, &HashMap::new()).unwrap();
                engine.link_dynamic_import(reqid, id).unwrap();
            }
            engine.settle_dynamic_imports();
            engine.run_microtasks();
            if !engine.has_pending_dynamic_imports()
                && engine.module_eval_state() != ModuleEvalState::Pending
            {
                engine.run_microtasks();
                break;
            }
        }
    }

    #[test]
    fn dynamic_import_resolves_with_namespace() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let entry = engine
            .compile_module(
                "file:///entry.mjs",
                "globalThis.ns = null; import('./dep.mjs').then((m) => { globalThis.ns = m.value; });",
            )
            .unwrap();
        drive_with_dynamic_imports(&mut engine, entry, &|e, spec| {
            assert_eq!(spec, "./dep.mjs");
            e.compile_module("file:///dep.mjs", "export const value = 123;")
                .unwrap()
        });
        assert_eq!(engine.eval("globalThis.ns").unwrap(), Value::Number(123.0));
    }

    #[test]
    fn dynamic_import_of_top_level_await_module_waits() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let entry = engine
            .compile_module(
                "file:///entry.mjs",
                "globalThis.tla = 0; import('./tla.mjs').then((m) => { globalThis.tla = m.v; });",
            )
            .unwrap();
        drive_with_dynamic_imports(&mut engine, entry, &|e, _spec| {
            e.compile_module(
                "file:///tla.mjs",
                "export const v = await Promise.resolve(7);",
            )
            .unwrap()
        });
        assert_eq!(engine.eval("globalThis.tla").unwrap(), Value::Number(7.0));
    }

    /// A stand-in for whatever the runtime hands `reject_dynamic_import` — the
    /// engine only ever reads the class, the code and the message off it.
    #[derive(Debug)]
    struct LoadFailure(&'static str);

    impl std::fmt::Display for LoadFailure {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }

    impl std::error::Error for LoadFailure {}

    impl IntoException for LoadFailure {
        fn exception_class(&self) -> ExceptionClass {
            ExceptionClass::Error
        }
    }

    #[test]
    fn dynamic_import_rejection_is_catchable() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine();
        let entry = engine
            .compile_module(
                "file:///entry.mjs",
                "globalThis.err = null; import('./missing.mjs').catch((e) => { globalThis.err = e.message; });",
            )
            .unwrap();
        engine.instantiate_module(entry, &HashMap::new()).unwrap();
        engine.evaluate_module(entry).unwrap();
        for _ in 0..100 {
            for (reqid, _spec, _referrer, _ty) in engine.take_pending_dynamic_imports() {
                engine
                    .reject_dynamic_import(reqid, &LoadFailure("cannot find module"))
                    .unwrap();
            }
            engine.settle_dynamic_imports();
            engine.run_microtasks();
            if !engine.has_pending_dynamic_imports() {
                engine.run_microtasks();
                break;
            }
        }
        assert_eq!(
            engine.eval("globalThis.err").unwrap(),
            Value::String("cannot find module".into())
        );
    }

    #[test]
    fn heap_guard_terminates_a_heap_bomb_without_oom() {
        let _v8 = crate::v8_test_guard();
        // A small heap cap so the bomb trips quickly; the guard must terminate
        // before V8 hard-OOMs the process (SPEC §4).
        let limits = Limits::default().with_heap_limit_bytes(16 * 1024 * 1024);
        let mut engine = V8Engine::new(limits).expect("engine");
        let err = engine
            .eval("const a = []; for (;;) { a.push(new Array(100000).fill(7)); }")
            .unwrap_err();
        match err {
            Error::Terminated { reason } => {
                assert!(
                    reason.contains("heap"),
                    "expected heap reason, got {reason}"
                );
            }
            other => panic!("expected Terminated, got {other:?}"),
        }
    }
}
