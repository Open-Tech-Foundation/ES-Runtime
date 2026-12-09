//! The op system: the bridge between JS and Rust host functionality
//! (ARCHITECTURE.md §4), plus the V8-side machinery the driven loop needs
//! (async-op promise resolution, timers, unhandled-rejection tracking).
//!
//! All of this is V8-coupled and therefore lives in `engine`, behind the
//! [`Engine`](crate::Engine) trait. The orchestration — *when* to poll, fire
//! timers, and run microtasks — lives in `runtime` (ARCHITECTURE.md §5); this
//! module only provides the primitives.
//!
//! Dispatch uses a single non-capturing callback ([`op_dispatch`]) installed for
//! every op, distinguished by the op id carried in the function's `data`. The op
//! table and pending-work registries live in [`OpState`], stored in an isolate
//! slot as `Rc<RefCell<…>>` so the callback can reach them without borrowing the
//! isolate (which it is already holding as the scope).

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use es_runtime_common::{
    Capability, CapabilitySet, Error as CommonError, ErrorCode, ExceptionClass, IntoException,
    UncaughtError,
};

use crate::convert::{build_exception, marshal, throw, value_to_js};
use crate::error::{Error, Result};
use crate::value::Value;

/// Identifier for a scheduled timer, returned by `setTimeout`/`setInterval`.
pub type TimerId = u64;

/// A rejected promise, the reason it rejected with — the two values an
/// `unhandledrejection` event carries — and the async-context mapping that was
/// current **where the rejection happened**.
///
/// The mapping is captured here rather than at dispatch because this callback
/// runs synchronously inside the rejecting code, while the dispatch happens a
/// tick later with nothing of the request left on the stack. Reporting an error
/// against the tenant and request that produced it is the whole point; the
/// mapping at the point of *observation* would be the loop's, which is empty.
type Rejection = (
    v8::Global<v8::Promise>,
    v8::Global<v8::Value>,
    crate::async_context::Capture,
);

/// The result a host op produces: a [`Value`] or an [`OpError`] to throw.
pub type OpResult = std::result::Result<Value, OpError>;

/// A pending async op: a future resolving to an [`OpResult`], polled on tick.
pub type AsyncOp = Pin<Box<dyn Future<Output = OpResult>>>;

/// An error a host op raises, carrying the JS exception class it surfaces as
/// and, when one exists, the stable guest-facing [`ErrorCode`] set as the JS
/// exception's `code` property (SPEC §6 Phase 13).
#[derive(Debug, Clone)]
pub struct OpError {
    class: ExceptionClass,
    message: String,
    code: Option<ErrorCode>,
}

impl OpError {
    /// Constructs an op error with an explicit JS exception class.
    pub fn new(class: ExceptionClass, message: impl Into<String>) -> Self {
        OpError {
            class,
            message: message.into(),
            code: None,
        }
    }

    /// Attaches a stable guest-facing code (builder style).
    #[must_use]
    pub fn with_code(mut self, code: ErrorCode) -> Self {
        self.code = Some(code);
        self
    }

    /// Attaches a code when one is present (builder style) — the common shape
    /// when forwarding a [`ProviderError`]'s optional classification.
    #[must_use]
    pub fn with_code_opt(mut self, code: Option<ErrorCode>) -> Self {
        self.code = code;
        self
    }

    /// The stable code attached to this error, if it has one.
    pub fn code(&self) -> Option<ErrorCode> {
        self.code
    }

    /// A `TypeError` — the usual class for a bad argument from JS.
    pub fn type_error(message: impl Into<String>) -> Self {
        OpError::new(ExceptionClass::TypeError, message)
    }

    /// A `RangeError`.
    pub fn range_error(message: impl Into<String>) -> Self {
        OpError::new(ExceptionClass::RangeError, message)
    }
}

impl std::fmt::Display for OpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OpError {}

impl IntoException for OpError {
    fn exception_class(&self) -> ExceptionClass {
        self.class
    }

    fn exception_code(&self) -> Option<ErrorCode> {
        self.code
    }
}

/// A host handler invoked when JS calls an op.
///
/// Handlers receive marshaled arguments and are `FnMut` so they may own and
/// mutate host state across calls. A sync handler returns immediately; an async
/// handler returns a future tracked as pending work.
pub enum OpHandler {
    /// Executes and returns immediately.
    Sync(Box<dyn FnMut(Vec<Value>) -> OpResult>),
    /// Returns a future; the op's JS `Promise` resolves when it completes.
    Async(Box<dyn FnMut(Vec<Value>) -> AsyncOp>),
    /// Takes and returns Rust types, read straight off the call (DECISIONS
    /// D228). Built by [`OpDecl::typed`] and [`OpDecl::typed_async`].
    Typed(crate::typed::TypedHandler),
}

/// A registration request for one op: its JS name, the capabilities it requires
/// (if any), and its handler.
pub struct OpDecl {
    /// The name the op is exposed as: `globalThis.__ops.<name>`.
    pub name: String,
    /// Every capability checked before dispatch (ARCHITECTURE.md §4); empty for
    /// pure, non-side-effecting ops. **All** must be held — an op that both
    /// reads and writes (a file copy, say) is only as available as its
    /// scarcer grant, and gating it on one of the two would be a hole.
    pub required_capabilities: Vec<Capability>,
    /// The handler to invoke.
    pub handler: OpHandler,
    /// Whether a call to this op that is still in flight should keep the
    /// embedder's loop running. See [`unref`](Self::unref).
    pub keeps_loop_alive: bool,
    /// Which argument names the thing this op acts on, for the `target`
    /// attribute a `diagnostics:detail` subscriber sees. See
    /// [`target_arg`](Self::target_arg).
    pub target_arg: Option<usize>,
}

impl OpDecl {
    /// Declares a synchronous op.
    pub fn sync(
        name: impl Into<String>,
        handler: impl FnMut(Vec<Value>) -> OpResult + 'static,
    ) -> Self {
        OpDecl {
            name: name.into(),
            required_capabilities: Vec::new(),
            handler: OpHandler::Sync(Box::new(handler)),
            keeps_loop_alive: true,
            target_arg: None,
        }
    }

    /// Declares an asynchronous op.
    pub fn r#async(
        name: impl Into<String>,
        handler: impl FnMut(Vec<Value>) -> AsyncOp + 'static,
    ) -> Self {
        OpDecl {
            name: name.into(),
            required_capabilities: Vec::new(),
            handler: OpHandler::Async(Box::new(handler)),
            keeps_loop_alive: true,
            target_arg: None,
        }
    }

    /// Declares a synchronous op over Rust types (DECISIONS D228):
    /// `OpDecl::typed("add", |a: u32, b: u32| Ok(a + b))`.
    ///
    /// Each argument is read as its declared [`OpArg`](crate::typed::OpArg)
    /// type, and one that is not that type throws a `TypeError` naming the op
    /// and the argument rather than reaching the handler; so does a call with
    /// more arguments than the closure takes. A trailing `Option` argument may
    /// be left out. The result is any [`OpRet`](crate::typed::OpRet).
    pub fn typed<M>(name: impl Into<String>, handler: impl crate::typed::TypedSync<M>) -> Self {
        OpDecl {
            name: name.into(),
            required_capabilities: Vec::new(),
            handler: OpHandler::Typed(handler.into_handler()),
            keeps_loop_alive: true,
            target_arg: None,
        }
    }

    /// Declares an asynchronous op over Rust types: the closure takes
    /// [`OpArg`](crate::typed::OpArg)s, checked as [`typed`](Self::typed)'s
    /// are, and returns a future of `Result<R, OpError>`.
    pub fn typed_async<M>(
        name: impl Into<String>,
        handler: impl crate::typed::TypedAsync<M>,
    ) -> Self {
        OpDecl {
            name: name.into(),
            required_capabilities: Vec::new(),
            handler: OpHandler::Typed(handler.into_handler()),
            keeps_loop_alive: true,
            target_arg: None,
        }
    }

    /// Adds a capability required before this op may dispatch (builder style).
    ///
    /// Additive: calling it twice demands both. An op is expected to name every
    /// authority it actually exercises, so a call that reads one path and writes
    /// another says so rather than picking whichever gate is convenient.
    #[must_use]
    pub fn requires(mut self, capability: Capability) -> Self {
        if !self.required_capabilities.contains(&capability) {
            self.required_capabilities.push(capability);
        }
        self
    }

    /// Names the argument that identifies what this op acts on — the path, the
    /// URL, the statement — for the `target` attribute a `diagnostics:detail`
    /// subscriber sees (DECISIONS.md D89).
    ///
    /// The default is "the first string argument", which is right for almost
    /// every op because that is how they are written. `fetch` is the exception
    /// that proves the rule: its first string is the *method*, so without this
    /// its span would carry `url.full: "GET"` — a field that is not merely
    /// unhelpful but wrong, which is worse than absent.
    #[must_use]
    pub fn target_arg(mut self, index: usize) -> Self {
        self.target_arg = Some(index);
        self
    }

    /// Marks this op as **not** keeping the loop alive on its own — Node's
    /// `unref`.
    ///
    /// An in-flight call is still polled and still resolves; it simply stops
    /// counting towards [`has_pending_async_ops`](crate::Engine::has_pending_async_ops),
    /// so a loop with nothing else to do may finish rather than waiting on it
    /// forever.
    ///
    /// For a receive that only something *inside this agent* could satisfy. A
    /// `MessagePort` whose peer is in this isolate is the case: with the loop
    /// otherwise idle there is no code left to post to it, so waiting is
    /// provably futile, and a program that merely opened a channel would
    /// otherwise never exit. Do **not** use it where the sender is elsewhere —
    /// another agent, a socket, a timer — because there the wait is exactly the
    /// point.
    #[must_use]
    pub fn unref(mut self) -> Self {
        self.keeps_loop_alive = false;
        self
    }
}

struct OpEntry {
    /// See [`OpDecl::target_arg`].
    target_arg: Option<usize>,
    /// The name the op is registered under. Kept rather than dropped after the
    /// JS shell is installed, because a capability trace has to be able to say
    /// *what* asked for a grant, and this is the only place that knows.
    name: String,
    required_capabilities: Vec<Capability>,
    handler: OpHandler,
    keeps_loop_alive: bool,
}

struct PendingAsync {
    future: AsyncOp,
    resolver: v8::Global<v8::PromiseResolver>,
    /// Copied from the op's declaration; see [`OpDecl::unref`].
    keeps_loop_alive: bool,
    /// The diagnostics span opened at dispatch, closed when the future settles,
    /// with the recorder it belongs to. `None` whenever nothing was subscribed,
    /// which is the ordinary case and costs one `Option` write.
    span: Option<(
        Rc<RefCell<crate::diagnostics::Recorder>>,
        crate::diagnostics::OpenSpan,
    )>,
    /// The `target` attribute for that span, when detail was on at dispatch.
    target: Option<Rc<str>>,
    /// The op's name and where it was called from, when something asked what
    /// keeps the loop alive ([`OpState::track_origins`]).
    origin: Option<(Rc<str>, Rc<str>)>,
}

struct TimerEntry {
    callback: v8::Global<v8::Function>,
    repeat: bool,
    /// Arguments after `delay`, forwarded to the callback on every firing
    /// (`setTimeout(fn, ms, a, b)` calls `fn(a, b)`).
    args: Vec<v8::Global<v8::Value>>,
    /// Milliseconds requested, kept so each firing can compute the next
    /// deadline the way the driver re-anchors a repeating timer.
    delay_ms: u64,
    /// When this firing becomes **due**, on the diagnostics clock.
    ///
    /// A timer's queue delay is lag past its deadline, not the delay it asked
    /// for — so this, rather than the arming time, is what a span records as
    /// `scheduled_at`. `None` until a diagnostics clock exists.
    due_at: Option<f64>,
    /// Where it was scheduled from, when [`OpState::track_origins`] is on.
    origin: Option<Rc<str>>,
    /// Whether it holds the event loop open. A timer starts referenced;
    /// `unrefTimer` lets the program end while it is still scheduled.
    referenced: bool,
    /// The async-context mapping current when the timer was *scheduled*,
    /// reinstalled around every firing.
    ///
    /// A repeating timer reuses the one capture rather than taking a fresh one
    /// per firing: the callback was written once, in one scope, and an interval
    /// whose mapping drifted with whatever happened to be current when the loop
    /// got round to it would be the least predictable thing in the module.
    context: crate::async_context::Capture,
}

/// Op table and pending-work registries, shared with the in-isolate dispatch
/// and reject callbacks via an isolate slot.
/// A capability denial with the agent's note after it: the same class and
/// code as the bare one, so code that tests `code === "ERR_CAPABILITY_DENIED"`
/// is unaffected, and a sentence a reader can act on.
struct NotedDenial {
    missing: es_runtime_common::Capability,
    note: std::rc::Rc<str>,
}

impl std::fmt::Display for NotedDenial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} — {}",
            CommonError::CapabilityDenied(self.missing),
            self.note
        )
    }
}

impl es_runtime_common::IntoException for NotedDenial {
    fn exception_class(&self) -> es_runtime_common::ExceptionClass {
        CommonError::CapabilityDenied(self.missing).exception_class()
    }

    fn exception_code(&self) -> Option<es_runtime_common::ErrorCode> {
        CommonError::CapabilityDenied(self.missing).exception_code()
    }
}

pub(crate) struct OpState {
    ops: Vec<OpEntry>,
    /// Capabilities granted to ops; deny-by-default (DECISIONS.md D7).
    pub capabilities: CapabilitySet,
    /// What every capability denial in this agent adds after the bare
    /// refusal, when the usual remedy — a flag, a grant — is not one this
    /// agent can take (an `Isolate`, D227).
    pub denial_note: Option<std::rc::Rc<str>>,
    pending_async: Vec<PendingAsync>,
    timers: HashMap<TimerId, TimerEntry>,
    /// Timers created since the last [`take_new_timers`](Self::take_new_timers),
    /// reported to `runtime` for scheduling: `(id, delay_ms, repeat)`.
    new_timers: Vec<(TimerId, u64, bool)>,
    next_timer_id: TimerId,
    /// Promises rejected without a handler, keyed by identity hash so a later
    /// "handler added" event can revoke the entry. The promise is kept
    /// alongside the reason because the `unhandledrejection` event carries both.
    unhandled_rejections: HashMap<i32, Rejection>,
    /// Identity hashes of rejections already dispatched *and* reported, so that
    /// attaching a handler afterwards can fire `rejectionhandled` — the spec's
    /// retraction of a report that has already gone out. Only the key is kept
    /// (four bytes): V8 hands the promise itself back in the callback, so
    /// nothing needs to be retained alive for it.
    reported_rejections: std::collections::HashSet<i32>,
    /// Promises whose earlier unhandled report has just been retracted, awaiting
    /// a `rejectionhandled` dispatch on the next drain.
    rejections_handled: Vec<v8::Global<v8::Promise>>,
    /// Exceptions that escaped a host-invoked callback (a timer) and that no
    /// `error` listener claimed, described for the embedder to report.
    uncaught_errors: Vec<UncaughtError>,
    /// Upper bound on concurrently pending async ops (DECISIONS.md D7 / SPEC §4).
    /// Dispatching a new async op past this throws, so adversarial JS can't pile
    /// up unbounded host work. `usize::MAX` until set from the engine's limits.
    max_pending_ops: usize,
    /// Waker used to poll pending async-op futures. An embedder with a reactor
    /// (e.g. the standalone driver) injects a real waker so a future signals
    /// readiness the instant its backing task makes progress, instead of being
    /// re-polled on a blind interval. `None` ⇒ a no-op waker (poll-on-tick).
    async_waker: Option<Waker>,
    /// `WebAssembly` async compiles/instantiates currently in flight, reported by
    /// the prelude wrappers. V8 runs these on its own threads with no op-future
    /// to poll, so this count is what keeps the driver's loop alive until they
    /// settle (see [`Engine::has_pending_wasm`](crate::Engine::has_pending_wasm)).
    pub pending_wasm: u32,
    /// Compiled WebAssembly modules awaiting instantiation by the JS wrapper the
    /// ESM integration generates, keyed by the handle baked into that wrapper.
    /// Read back through the `__wasm_module` builtin.
    pub wasm_modules: HashMap<u32, v8::Global<v8::WasmModuleObject>>,
    /// Next handle handed out by [`Engine::compile_wasm`](crate::Engine::compile_wasm).
    pub next_wasm_handle: u32,
    /// Told about every capability check, when something asked to watch them
    /// (`esdev --trace-permissions`). `None` in every production run, which is
    /// what the check below costs then: one `Option` read per dispatch.
    pub(crate) observer: Option<crate::trace::SharedObserver>,
    /// Record where each timer and async op was started, for
    /// `__esdev_pending_work`. Off unless the embedder asked
    /// ([`Engine::track_pending_work`](crate::Engine::track_pending_work)): it
    /// captures a stack on every `setTimeout` and every async op.
    pub(crate) track_origins: bool,
    /// The isolate's span recorder, the one in its slot. Held here too so
    /// dispatch, which already holds this state, need not look the slot up
    /// again on every call (~5 ns, D228). Set once, when the isolate is made.
    pub(crate) recorder: Option<Rc<RefCell<crate::diagnostics::Recorder>>>,
}

impl OpState {
    pub(crate) fn new() -> Self {
        OpState {
            ops: Vec::new(),
            capabilities: CapabilitySet::none(),
            denial_note: None,
            pending_async: Vec::new(),
            timers: HashMap::new(),
            new_timers: Vec::new(),
            next_timer_id: 1,
            unhandled_rejections: HashMap::new(),
            reported_rejections: std::collections::HashSet::new(),
            rejections_handled: Vec::new(),
            uncaught_errors: Vec::new(),
            max_pending_ops: usize::MAX,
            async_waker: None,
            pending_wasm: 0,
            wasm_modules: HashMap::new(),
            next_wasm_handle: 1,
            observer: None,
            track_origins: false,
            recorder: None,
        }
    }

    /// Sets the bound on concurrently pending async ops (from engine limits).
    pub(crate) fn set_max_pending_ops(&mut self, max: usize) {
        self.max_pending_ops = max;
    }

    /// Injects the waker used when polling pending async ops (see the field).
    pub(crate) fn set_async_waker(&mut self, waker: Waker) {
        self.async_waker = Some(waker);
    }

    /// Adds an op to the table and returns its id (its index).
    /// Each op's name and required capabilities, in registration order.
    pub(crate) fn requirements(&self) -> Vec<(String, Vec<Capability>)> {
        self.ops
            .iter()
            .map(|op| (op.name.clone(), op.required_capabilities.clone()))
            .collect()
    }

    pub(crate) fn add_op(
        &mut self,
        name: String,
        required_capabilities: Vec<Capability>,
        handler: OpHandler,
        keeps_loop_alive: bool,
        target_arg: Option<usize>,
    ) -> i32 {
        let id = self.ops.len() as i32;
        self.ops.push(OpEntry {
            name,
            required_capabilities,
            handler,
            keeps_loop_alive,
            target_arg,
        });
        id
    }

    /// Whether any async op is still awaiting completion.
    /// Whether any in-flight async op should hold the loop open. An unref'd op
    /// is still pending and still polled — it just does not, by itself, stop
    /// the embedder finishing (see [`OpDecl::unref`]).
    pub(crate) fn has_pending_async(&self) -> bool {
        self.pending_async.iter().any(|op| op.keeps_loop_alive)
    }

    /// Drains timers created since the previous call.
    pub(crate) fn take_new_timers(&mut self) -> Vec<(TimerId, u64, bool)> {
        std::mem::take(&mut self.new_timers)
    }

    /// Whether timer `id` is still active (not cleared).
    pub(crate) fn timer_is_active(&self, id: TimerId) -> bool {
        self.timers.contains_key(&id)
    }

    /// Whether anything is still pending that could run JavaScript when it
    /// completes — an async op or an active timer, referenced or not.
    pub(crate) fn has_unsettled_work(&self) -> bool {
        !self.pending_async.is_empty() || !self.timers.is_empty()
    }

    /// Whether any active timer holds the event loop open.
    pub(crate) fn has_referenced_timers(&self) -> bool {
        self.timers.values().any(|timer| timer.referenced)
    }
}

/// Clones the `Rc<RefCell<OpState>>` out of the isolate slot, if present. The
/// clone decouples op-state access from the isolate borrow held by the scope.
fn op_state(scope: &v8::PinScope<'_, '_>) -> Option<Rc<RefCell<OpState>>> {
    scope.get_slot::<Rc<RefCell<OpState>>>().cloned()
}

/// The op callback V8 invokes. Wraps [`op_dispatch_inner`] in `catch_unwind` so
/// a panic in a host op handler (or in marshaling) is contained as a JS
/// exception instead of unwinding across V8's C++ frames, which is undefined
/// behaviour (DECISIONS.md D15). Containment assumes `panic = "unwind"`; under
/// `panic = "abort"` the process aborts, which is then the chosen policy.
fn op_dispatch(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    rv: v8::ReturnValue<v8::Value>,
) {
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        op_dispatch_inner(&mut *scope, args, rv);
    }));
    if caught.is_err() && !scope.is_execution_terminating() {
        throw(
            scope,
            &OpError::new(ExceptionClass::Error, "internal error in host op"),
        );
    }
}

fn op_dispatch_inner(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    // The id is the `Int32` `install_op` stored. Read as one, not through
    // `int32_value`, which is a full JS `ToInt32` — it enters the context and
    // checks for exceptions — at ~7 ns of every call (D228).
    let op_id = v8::Local::<v8::Int32>::try_from(args.data()).map_or(-1, |id| id.value());

    let Some(state_rc) = op_state(scope) else {
        throw(
            scope,
            &OpError::new(ExceptionClass::Error, "op state unavailable"),
        );
        return;
    };

    // A `Value` op's arguments are marshaled before the op table is borrowed:
    // marshaling reads object properties, which runs JS, which may call
    // another op. A typed op reads its own later, with the table released
    // (`typed.rs`), so a denied call never reads its arguments at all.
    let idx = op_id as usize;
    let mut state = state_rc.borrow_mut();
    let legacy = match state.ops.get(idx) {
        Some(entry) => !matches!(entry.handler, OpHandler::Typed(_)),
        None => {
            drop(state);
            throw(
                scope,
                &OpError::new(ExceptionClass::Error, format!("unknown op id {op_id}")),
            );
            return;
        }
    };
    let mut argv = Vec::new();
    if legacy {
        // Released while marshaling, which may run JS that calls an op.
        drop(state);
        let argc = args.length();
        argv.reserve(argc.max(0) as usize);
        for i in 0..argc {
            // A cyclic or overly deep argument is refused here rather than being
            // descended into: the descent runs on the native stack, and
            // overflowing it aborts the isolate instead of throwing.
            match marshal(scope, args.get(i)) {
                Ok(value) => argv.push(value),
                Err(err) => {
                    throw(scope, &err);
                    return;
                }
            }
        }
        state = state_rc.borrow_mut();
    }

    // Anything watching capability checks hears about them here, before the
    // refusal below rather than after it: a denial is the most interesting thing
    // a trace can record, and reporting only the first missing one would hide
    // the rest of what the op wanted (D59).
    if let Some(observer) = &state.observer {
        let entry = &state.ops[idx];
        for capability in &entry.required_capabilities {
            observer.observed(
                &entry.name,
                *capability,
                state.capabilities.contains(*capability),
            );
        }
    }

    // Capability check first: a denial is a clean exception, never a partial
    // effect (ARCHITECTURE.md §4).
    // Every named capability must be held: the first one missing is the one
    // reported, so the message names something the caller can act on.
    if let Some(missing) = state.ops[idx]
        .required_capabilities
        .iter()
        .copied()
        .find(|cap| !state.capabilities.contains(*cap))
    {
        let note = state.denial_note.clone();
        drop(state);
        match note {
            None => throw(scope, &CommonError::CapabilityDenied(missing)),
            Some(note) => throw(scope, &NotedDenial { missing, note }),
        }
        return;
    }

    // Compute the outcome under the field borrow, then release it before using
    // the scope to marshal results / build the promise.
    enum Outcome {
        /// A typed op that has already set its result.
        Done,
        Ok(Value),
        Err(OpError),
        Async(AsyncOp),
    }
    // Read before the handler borrow, so it is available when the pending entry
    // is built below.
    let keeps_loop_alive = state.ops[idx].keeps_loop_alive;
    let origin = state
        .track_origins
        .then(|| (Rc::from(state.ops[idx].name.as_str()), caller(scope)));

    // The gate: one mask test, false for every program nothing is watching, and
    // the op's name is not even cloned unless it comes back true.
    let span = state
        .recorder
        .as_ref()
        .filter(|recorder| recorder.borrow().wants(crate::diagnostics::SpanKind::Op))
        .cloned()
        .and_then(|recorder| {
            let name = state.ops[idx].name.as_str();
            // The diagnostics module's own ops are not recorded. They exist only
            // because something is watching, so recording them would put the cost of
            // observing into the thing being observed — `span()` would contain the
            // op that opened it, and every subscription would show itself working.
            if name.starts_with("diagnostics_") {
                return None;
            }
            crate::diagnostics::OpenSpan::open(
                &recorder,
                crate::diagnostics::SpanKind::Op,
                // Copied only once `open` has decided the span is wanted.
                || std::rc::Rc::from(name),
                || {
                    (
                        crate::async_context::current_span(scope),
                        crate::async_context::current_trace(scope),
                    )
                },
                // An op has no observable gap between becoming runnable and
                // starting, so its queue delay is reported as zero rather than
                // invented (see `diagnostics::SpanKind::Op`).
                None,
            )
            .map(|span| (recorder, span))
        });
    // Under `diagnostics:detail`, the thing the op is acting *on* — which for
    // every op that has one is its first string argument: a path for the
    // filesystem, a URL for fetch and net, the statement for a query. Taken
    // generically rather than threaded through each ops module one attribute at
    // a time, because the convention already holds across all of them and a
    // per-op list is a list that goes stale.
    //
    // Only under detail: this is a copy of guest data, and `observe` deliberately
    // does not carry one.
    let target = span.as_ref().and_then(|(recorder, _)| {
        if !recorder.borrow().wants_detail() {
            return None;
        }
        let target_arg = state.ops[idx].target_arg;
        if !legacy {
            return typed_target(scope, &args, target_arg);
        }
        match target_arg {
            // Named explicitly, for an op whose first string is not what it acts
            // on (see `OpDecl::target_arg`).
            Some(index) => argv.get(index),
            // The default: the first string argument, which is how almost every
            // op is written.
            None => argv.iter().find(|value| matches!(value, Value::String(_))),
        }
        .and_then(Value::as_str)
        .map(std::rc::Rc::from)
    });

    let typed = match &state.ops[idx].handler {
        OpHandler::Typed(handler) => Some(handler.clone()),
        _ => None,
    };
    let outcome = if let Some(handler) = typed {
        // Released first: reading the arguments may run JS (see above).
        drop(state);
        let called = match &handler.0 {
            crate::typed::TypedKind::Sync(op) => {
                op.call(scope, &args, &mut rv).map(|()| Outcome::Done)
            }
            crate::typed::TypedKind::Async(op) => op.call(scope, &args).map(Outcome::Async),
        };
        match called {
            Ok(outcome) => outcome,
            Err(crate::typed::sealed::CallError::Op(err)) => Outcome::Err(err),
            Err(crate::typed::sealed::CallError::Args(err)) => {
                Outcome::Err(err.into_op_error(&state_rc.borrow().ops[idx].name))
            }
        }
    } else {
        let outcome = match &mut state.ops[idx].handler {
            OpHandler::Sync(handler) => match handler(argv) {
                Ok(value) => Outcome::Ok(value),
                Err(err) => Outcome::Err(err),
            },
            OpHandler::Async(handler) => Outcome::Async(handler(argv)),
            OpHandler::Typed(_) => unreachable!("typed ops are dispatched above"),
        };
        drop(state);
        outcome
    };

    match outcome {
        Outcome::Done => {
            close_span(
                span,
                crate::diagnostics::SpanStatus::Ok,
                target,
                None,
                Vec::new(),
            );
        }
        Outcome::Ok(value) => {
            close_span(
                span,
                crate::diagnostics::SpanStatus::Ok,
                target,
                None,
                Vec::new(),
            );
            let js = value_to_js(scope, value);
            rv.set(js);
        }
        Outcome::Err(err) => {
            close_span(
                span,
                crate::diagnostics::SpanStatus::Error,
                target,
                Some(&err),
                Vec::new(),
            );
            throw(scope, &err);
        }
        Outcome::Async(mut future) => {
            let mut state = state_rc.borrow_mut();
            // Poll once before registering. Plenty of "async" ops are only async
            // in shape: a provider that answers from memory, or one whose work is
            // a single fast syscall, hands back `std::future::ready(..)` — the
            // filesystem's `exists` is exactly that. Registering such a future
            // costs it a full trip out to the driver and back before its promise
            // can settle, so a guest awaiting them in sequence pays one loop
            // round trip per call: 11.4µs each on the bench's `exists` row,
            // against a `try_exists` syscall of well under one.
            //
            // This does not make the op synchronous. The promise is resolved, not
            // its reactions run — those still wait for the microtask checkpoint,
            // so `await` suspends and resumes exactly as before. What goes away is
            // only the wait for a loop turn that had nothing left to do.
            //
            // Polled with the driver's waker (not a no-op one): a future that
            // registers the waker and *then* returns `Pending` must still be able
            // to wake the loop, or it would sit until the fallback timer.
            let eager = {
                let waker = state
                    .async_waker
                    .clone()
                    .unwrap_or_else(|| Waker::noop().clone());
                let mut cx = Context::from_waker(&waker);
                crate::diagnostics::begin_op_annotations(
                    span.as_ref()
                        .is_some_and(|(recorder, _)| recorder.borrow().wants_detail()),
                );
                let polled = future.as_mut().poll(&mut cx);
                let annotations = crate::diagnostics::end_op_annotations();
                match polled {
                    Poll::Ready(result) => Some((result, annotations)),
                    Poll::Pending => None,
                }
            };
            if let Some((result, annotations)) = eager {
                drop(state);
                close_span(
                    span,
                    match &result {
                        Ok(_) => crate::diagnostics::SpanStatus::Ok,
                        Err(_) => crate::diagnostics::SpanStatus::Error,
                    },
                    target,
                    result.as_ref().err(),
                    annotations,
                );
                let Some(resolver) = v8::PromiseResolver::new(scope) else {
                    throw(
                        scope,
                        &OpError::new(ExceptionClass::Error, "could not create promise"),
                    );
                    return;
                };
                let promise = resolver.get_promise(scope);
                match result {
                    Ok(value) => {
                        let js = value_to_js(scope, value);
                        resolver.resolve(scope, js);
                    }
                    Err(err) => {
                        let exception = build_exception(scope, &err);
                        resolver.reject(scope, exception);
                    }
                }
                rv.set(promise.into());
                return;
            }

            // Bound in-flight async work so adversarial JS can't pile up
            // unbounded pending ops (SPEC §4).
            if state.pending_async.len() >= state.max_pending_ops {
                drop(state);
                close_span(
                    span,
                    crate::diagnostics::SpanStatus::Error,
                    target,
                    None,
                    Vec::new(),
                );
                throw(
                    scope,
                    &OpError::range_error("too many concurrent async operations"),
                );
                return;
            }
            let Some(resolver) = v8::PromiseResolver::new(scope) else {
                drop(state);
                close_span(
                    span,
                    crate::diagnostics::SpanStatus::Error,
                    target,
                    None,
                    Vec::new(),
                );
                throw(
                    scope,
                    &OpError::new(ExceptionClass::Error, "could not create promise"),
                );
                return;
            };
            let promise = resolver.get_promise(scope);
            let resolver = v8::Global::new(scope, resolver);
            state.pending_async.push(PendingAsync {
                future,
                resolver,
                keeps_loop_alive,
                // Closed in `poll_async_ops` when the future settles — which is
                // what makes an op span cover the wait and not just the call.
                span,
                target,
                origin,
            });
            // Wake the driver so it re-ticks and polls this future now, rather
            // than parking first: the future hasn't been polled yet, so it has
            // registered no waker and nothing else would wake the loop until a
            // blind fallback — the per-op latency that dominates sequential I/O.
            if let Some(waker) = &state.async_waker {
                waker.wake_by_ref();
            }
            drop(state);
            rv.set(promise.into());
        }
    }
}

/// The `target` attribute for a typed op's span: argument `target_arg` if it
/// is a string, else the first string argument — the same rule a `Value` op
/// follows, read off the call because a typed op has no marshaled arguments.
fn typed_target(
    scope: &v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments,
    target_arg: Option<usize>,
) -> Option<Rc<str>> {
    let value = match target_arg {
        Some(index) => Some(args.get(index as i32)),
        None => (0..args.length())
            .map(|i| args.get(i))
            .find(|v| v.is_string()),
    }?;
    let string = v8::Local::<v8::String>::try_from(value).ok()?;
    Some(Rc::from(string.to_rust_string_lossy(scope)))
}

/// Closes an op span, if one was opened. A no-op — and not even a borrow — when
/// nothing was subscribed, which is the ordinary case.
fn close_span(
    span: Option<(
        Rc<RefCell<crate::diagnostics::Recorder>>,
        crate::diagnostics::OpenSpan,
    )>,
    status: crate::diagnostics::SpanStatus,
    target: Option<Rc<str>>,
    reason: Option<&OpError>,
    annotations: Vec<(Rc<str>, crate::diagnostics::AttrValue)>,
) {
    if let Some((recorder, span)) = span {
        let mut attributes = match target {
            Some(target) => vec![(
                Rc::from("target"),
                crate::diagnostics::AttrValue::Str(target),
            )],
            None => Vec::new(),
        };
        // What the op added as it completed (D281), after its target.
        attributes.extend(annotations);
        // Collected on the same terms as `target`: a failure message routinely
        // names what failed, so it is payload and follows `detail`.
        let message = reason
            .filter(|_| recorder.borrow().wants_detail())
            .map(|error| Rc::from(error.to_string()));
        span.close(&recorder, status, message, attributes);
    }
}

/// The canonical list of native callbacks that may be embedded in a snapshotted
/// heap, in a **fixed order**. V8 matches external references by index (not by
/// address), so the same list — built fresh each call, which is correct under
/// ASLR — must be supplied at both snapshot creation and restore
/// (DECISIONS.md D8). Every native callback reachable from a `v8::Function`
/// that can survive into a snapshot belongs here: the op dispatcher and the two
/// timer setters/clearers. (The promise-reject callback is isolate-level
/// configuration re-applied at restore, not a heap-embedded reference.)
pub(crate) fn external_references() -> std::borrow::Cow<'static, [v8::ExternalReference]> {
    use v8::MapFnTo;
    let mut refs = vec![
        v8::ExternalReference {
            function: op_dispatch.map_fn_to(),
        },
        v8::ExternalReference {
            function: timer_set.map_fn_to(),
        },
        v8::ExternalReference {
            function: timer_clear.map_fn_to(),
        },
        v8::ExternalReference {
            function: wasm_pending.map_fn_to(),
        },
        v8::ExternalReference {
            function: wasm_module.map_fn_to(),
        },
    ];
    // Appended last so the indices above are unchanged; the two
    // structured-clone builtins are heap-reachable from a snapshot the same way
    // the timer setters are.
    refs.extend(crate::serialize::external_references());
    // Appended after those, for the same reason they were appended after the
    // originals: an index that already exists must not move.
    refs.extend(crate::async_context::external_references());
    refs.extend(crate::diagnostics::span_external_references());
    refs.push(v8::ExternalReference {
        function: heap_bytes.map_fn_to(),
    });
    refs.push(v8::ExternalReference {
        function: timer_ref.map_fn_to(),
    });
    refs.extend(crate::text::external_references());
    refs.extend(crate::bson::external_references());
    refs.extend(crate::json::external_references());
    // Last, so no index above moves: installed on the global a snapshot
    // captures, so heap-reachable from one like the rest (D240).
    refs.push(v8::ExternalReference {
        function: report_uncaught_builtin.map_fn_to(),
    });
    std::borrow::Cow::Owned(refs)
}

/// The name of the private key the op table is held under (D253).
const OPS_KEY: &str = "es_runtime.ops";

/// The op table: the object every op's JS function is a property of.
///
/// It is held on the global object under a V8 *private* key, which JavaScript
/// cannot name, enumerate, reflect on or reach through a proxy, so guest code
/// can neither call an op directly nor replace one the prelude and the
/// `runtime:` modules call (D253). Internal code receives the table instead:
/// prelude source as the `__ops` parameter of
/// [`Engine::eval_internal`](crate::Engine::eval_internal), and `runtime:`
/// modules as the default export of `runtime:internal/ops`. A private key, not a
/// Rust-side handle, so the table survives a snapshot like the rest of the
/// global. Created on first use.
pub(crate) fn ops_table<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Context>,
) -> Result<v8::Local<'s, v8::Object>> {
    let global = context.global(scope);
    let name = string(scope, OPS_KEY)?;
    let key = v8::Private::for_api(scope, Some(name));
    if let Some(existing) = global.get_private(scope, key)
        && let Ok(table) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Ok(table);
    }
    let table = v8::Object::new(scope);
    global
        .set_private(scope, key, table.into())
        .ok_or_else(|| Error::Internal("could not install the op table".into()))?;
    Ok(table)
}

/// Installs op `op_id` as `<name>` on the [op table](ops_table).
pub(crate) fn install_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Context>,
    name: &str,
    op_id: i32,
) -> Result<()> {
    let ops_obj = ops_table(scope, context)?;

    let data = v8::Integer::new(scope, op_id);
    let func = v8::Function::builder(op_dispatch)
        .data(data.into())
        .build(scope)
        .ok_or_else(|| Error::Internal("could not build op function".into()))?;
    let name_key = string(scope, name)?;
    ops_obj.set(scope, name_key.into(), func.into());
    Ok(())
}

/// Polls every pending async op once; resolves/rejects the promises of those
/// that completed and returns how many were settled (ARCHITECTURE.md §5).
pub(crate) fn poll_async_ops(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    op_state: &Rc<RefCell<OpState>>,
) -> usize {
    // Poll with the embedder's waker if one was injected (a driver with a
    // reactor wires this so a ready future wakes it immediately); otherwise a
    // no-op waker, and readiness is observed only on the next tick.
    let waker = op_state
        .borrow()
        .async_waker
        .clone()
        .unwrap_or_else(|| Waker::noop().clone());
    let mut cx = Context::from_waker(&waker);

    let mut ready: Vec<(v8::Global<v8::PromiseResolver>, OpResult)> = Vec::new();
    {
        let mut state = op_state.borrow_mut();
        let mut i = 0;
        while i < state.pending_async.len() {
            // An op adds to its own span only while its future is polled, and
            // only when that span collects attributes (D281).
            let collect = state.pending_async[i]
                .span
                .as_ref()
                .is_some_and(|(recorder, _)| recorder.borrow().wants_detail());
            crate::diagnostics::begin_op_annotations(collect);
            let polled = state.pending_async[i].future.as_mut().poll(&mut cx);
            let annotations = crate::diagnostics::end_op_annotations();
            match polled {
                Poll::Ready(result) => {
                    let done = state.pending_async.remove(i);
                    // Closed here rather than at dispatch, so an op span covers
                    // the wait and not merely the call that started it.
                    close_span(
                        done.span,
                        match &result {
                            Ok(_) => crate::diagnostics::SpanStatus::Ok,
                            Err(_) => crate::diagnostics::SpanStatus::Error,
                        },
                        done.target,
                        result.as_ref().err(),
                        annotations,
                    );
                    ready.push((done.resolver, result));
                }
                Poll::Pending => i += 1,
            }
        }
    }

    if ready.is_empty() {
        return 0;
    }
    let settled = ready.len();

    v8::scope!(let scope, isolate);
    let context = v8::Local::new(scope, context);
    let scope = &mut v8::ContextScope::new(scope, context);
    for (resolver, result) in ready {
        let resolver = v8::Local::new(scope, &resolver);
        match result {
            Ok(value) => {
                let js = value_to_js(scope, value);
                resolver.resolve(scope, js);
            }
            Err(err) => {
                let exception = build_exception(scope, &err);
                resolver.reject(scope, exception);
            }
        }
    }
    settled
}

/// Installs the four timer builtins (`setTimeout`, `setInterval`,
/// `clearTimeout`, `clearInterval`) on the global. The repeat flag rides in each
/// setter's `data`.
pub(crate) fn install_timer_builtins(
    scope: &mut v8::PinScope,
    context: v8::Local<v8::Context>,
) -> Result<()> {
    let global = context.global(scope);
    install_global_fn(scope, global, "setTimeout", timer_set, Some(false))?;
    install_global_fn(scope, global, "setInterval", timer_set, Some(true))?;
    install_global_fn(scope, global, "clearTimeout", timer_clear, None)?;
    install_global_fn(scope, global, "clearInterval", timer_clear, None)?;
    Ok(())
}

/// Installs `__timer_ref(id, referenced)`: whether the timer holds the event
/// loop open. Returns whether `id` named an active timer. Read by
/// `runtime:process`'s `refTimer`/`unrefTimer`, and hidden from guest code by
/// the prelude like the other internal builtins.
pub(crate) fn install_timer_ref_builtin(
    scope: &mut v8::PinScope,
    context: v8::Local<v8::Context>,
) -> Result<()> {
    let global = context.global(scope);
    install_global_fn(scope, global, "__timer_ref", timer_ref, None)
}

fn timer_ref(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let id = args.get(0).number_value(scope).unwrap_or(-1.0);
    let referenced = args.get(1).boolean_value(scope);
    let found = op_state(scope).is_some_and(|state| {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a timer id the guest was handed, checked against the table"
        )]
        let id = id as TimerId;
        state
            .borrow_mut()
            .timers
            .get_mut(&id)
            .map(|timer| timer.referenced = referenced)
            .is_some()
    });
    rv.set(v8::Boolean::new(scope, found).into());
}

/// Where the running JavaScript is: its innermost frames, one `at …` line
/// each, as an error's stack would show them.
fn caller(scope: &mut v8::PinScope) -> Rc<str> {
    let mut lines = Vec::new();
    if let Some(trace) = v8::StackTrace::current_stack_trace(scope, 12) {
        for index in 0..trace.get_frame_count() {
            let Some(frame) = trace.get_frame(scope, index) else {
                continue;
            };
            let script = frame
                .get_script_name_or_source_url(scope)
                .map(|name| name.to_rust_string_lossy(scope))
                .unwrap_or_default();
            let place = format!(
                "{script}:{}:{}",
                frame.get_line_number(),
                frame.get_column()
            );
            match frame.get_function_name(scope) {
                Some(name) if name.length() > 0 => {
                    lines.push(format!(
                        "    at {} ({place})",
                        name.to_rust_string_lossy(scope)
                    ));
                }
                _ => lines.push(format!("    at {place}")),
            }
        }
    }
    Rc::from(lines.join("\n"))
}

/// Installs `__esdev_pending_work(release)` — what keeps the event loop alive:
/// `[{ kind, origin }]`, a timer as `Timeout` or `Interval` and an async op by
/// its name, with where each was started. Given `true`, it then lets all of it
/// go: timers are cleared and every pending op stops holding the loop open, so
/// the run can end once it has been reported.
///
/// Installed only on request ([`Engine::track_pending_work`](crate::Engine::track_pending_work)),
/// by `esdev test --detect-async-leaks`, and never in a production run: a
/// program has no business releasing its own pending work.
pub(crate) fn install_pending_work_builtin(
    scope: &mut v8::PinScope,
    context: v8::Local<v8::Context>,
) -> Result<()> {
    let global = context.global(scope);
    install_global_fn(scope, global, "__esdev_pending_work", pending_work, None)
}

fn pending_work(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let release = args.get(0).boolean_value(scope);
    let Some(state_rc) = op_state(scope) else {
        return;
    };
    let mut found: Vec<(String, Option<Rc<str>>)> = Vec::new();
    {
        let mut state = state_rc.borrow_mut();
        let mut timers: Vec<_> = state.timers.iter().collect();
        timers.sort_by_key(|(id, _)| **id);
        // An unreferenced timer holds nothing open, so it is not pending work.
        for (_, timer) in timers.into_iter().filter(|(_, timer)| timer.referenced) {
            let kind = if timer.repeat { "Interval" } else { "Timeout" };
            found.push((kind.to_string(), timer.origin.clone()));
        }
        for op in state.pending_async.iter().filter(|op| op.keeps_loop_alive) {
            let (name, origin) = match &op.origin {
                Some((name, origin)) => (name.to_string(), Some(origin.clone())),
                None => ("async operation".to_string(), None),
            };
            found.push((name, origin));
        }
        if release {
            state.timers.clear();
            for op in &mut state.pending_async {
                op.keeps_loop_alive = false;
            }
        }
    }
    let items: Vec<v8::Local<v8::Value>> = found
        .into_iter()
        .map(|(kind, origin)| {
            let object = v8::Object::new(scope);
            if let (Some(key), Some(value)) = (
                v8::String::new(scope, "kind"),
                v8::String::new(scope, &kind),
            ) {
                object.set(scope, key.into(), value.into());
            }
            if let (Some(key), Some(origin)) = (v8::String::new(scope, "origin"), origin)
                && let Some(value) = v8::String::new(scope, &origin)
            {
                object.set(scope, key.into(), value.into());
            }
            object.into()
        })
        .collect();
    let array = v8::Array::new_with_elements(scope, &items);
    rv.set(array.into());
}

/// Installs `__heap_bytes()` → `[used, limit, external]` for this isolate.
///
/// A builtin rather than an op for the same reason the timer setters are: it
/// reads the isolate, which an op handler — a plain closure over provider state —
/// cannot reach.
///
/// **Ungated**, by the rule `runtime:process` already applies to `platform` and
/// `args`: it reports only what the guest could discover anyway. A program can
/// already find its own ceiling by allocating until the heap guard stops it, and
/// its own usage by watching when that happens. What it cannot discover — the
/// process's resident set, which is about *other* agents — is not here.
pub(crate) fn install_heap_builtin(
    scope: &mut v8::PinScope,
    context: v8::Local<v8::Context>,
) -> Result<()> {
    let global = context.global(scope);
    install_global_fn(scope, global, "__heap_bytes", heap_bytes, None)
}

fn heap_bytes(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    rv: v8::ReturnValue<v8::Value>,
) {
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        heap_bytes_inner(&mut *scope, args, rv);
    }));
    if caught.is_err() && !scope.is_execution_terminating() {
        throw(
            scope,
            &OpError::new(ExceptionClass::Error, "internal error in __heap_bytes"),
        );
    }
}

fn heap_bytes_inner(
    scope: &mut v8::PinScope,
    _args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let stats = scope.get_heap_statistics();
    let values = [
        v8::Number::new(scope, stats.used_heap_size() as f64).into(),
        v8::Number::new(scope, stats.heap_size_limit() as f64).into(),
        v8::Number::new(scope, stats.external_memory() as f64).into(),
    ];
    rv.set(v8::Array::new_with_elements(scope, &values).into());
}

/// Installs `__report_uncaught(error)`: records `error` for the embedder as an
/// uncaught exception, exactly as one escaping a timer callback is (D240).
///
/// The prelude's `reportError` calls it once the `error` event it dispatched
/// went unclaimed, so a failure reported from JavaScript — a signal handler's
/// throw, an event listener's, `reportError()` itself — reaches the embedder
/// the way any other uncaught exception does, instead of only the console. It
/// dispatches nothing itself: the event has already been offered to the guest.
/// A builtin rather than an op because the error's stack lives on the JS
/// value, which the op boundary would flatten.
pub(crate) fn install_report_builtin(
    scope: &mut v8::PinScope,
    context: v8::Local<v8::Context>,
) -> Result<()> {
    let global = context.global(scope);
    install_global_fn(
        scope,
        global,
        "__report_uncaught",
        report_uncaught_builtin,
        None,
    )
}

fn report_uncaught_builtin(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue<v8::Value>,
) {
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(state) = op_state(scope) else { return };
        let described = crate::convert::exception_details(scope, args.get(0));
        state.borrow_mut().uncaught_errors.push(described);
    }));
    if caught.is_err() && !scope.is_execution_terminating() {
        throw(
            scope,
            &OpError::new(ExceptionClass::Error, "internal error in __report_uncaught"),
        );
    }
}

/// Installs `__wasm_pending(delta)`, through which the prelude's `WebAssembly`
/// wrappers report async compiles entering (+1) and leaving (-1) flight.
///
/// This is a builtin rather than a regular op because the count lives in
/// [`OpState`], which op handlers (plain closures over their provider) cannot
/// reach — the same reason the timer builtins are installed here.
pub(crate) fn install_wasm_builtins(
    scope: &mut v8::PinScope,
    context: v8::Local<v8::Context>,
) -> Result<()> {
    let global = context.global(scope);
    install_global_fn(scope, global, "__wasm_pending", wasm_pending, None)?;
    install_global_fn(scope, global, "__wasm_module", wasm_module, None)
}

/// `__wasm_module(handle)`: hands back the compiled module the host stashed for
/// the WebAssembly ES-module integration, so the generated wrapper can
/// instantiate it without the bytes making a round trip through JS.
///
/// Guest-reachable but not a capability: the only thing it can return is a
/// module the guest's own `import` already caused to be compiled.
fn wasm_module(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    rv: v8::ReturnValue<v8::Value>,
) {
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wasm_module_inner(&mut *scope, args, rv);
    }));
    if caught.is_err() && !scope.is_execution_terminating() {
        throw(
            scope,
            &OpError::new(ExceptionClass::Error, "internal error in __wasm_module"),
        );
    }
}

fn wasm_module_inner(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let handle = args.get(0).number_value(scope).unwrap_or(-1.0);
    if !handle.is_finite() || handle < 0.0 {
        throw(scope, &OpError::type_error("invalid wasm module handle"));
        return;
    }
    let Some(state_rc) = op_state(scope) else {
        throw(
            scope,
            &OpError::new(ExceptionClass::Error, "op state unavailable"),
        );
        return;
    };
    let found = state_rc
        .borrow()
        .wasm_modules
        .get(&(handle as u32))
        .cloned();
    match found {
        Some(global) => {
            let local = v8::Local::new(scope, &global);
            rv.set(local.into());
        }
        None => throw(
            scope,
            &OpError::new(ExceptionClass::Error, "unknown wasm module handle"),
        ),
    }
}

/// `__wasm_pending(delta)`: adjusts the in-flight async-WebAssembly count.
/// Contains panics as a JS exception rather than unwinding across V8 (D15).
fn wasm_pending(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    rv: v8::ReturnValue<v8::Value>,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wasm_pending_inner(&mut *scope, args, rv);
    }));
}

fn wasm_pending_inner(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue<v8::Value>,
) {
    let Some(delta) = args.get(0).number_value(scope) else {
        return;
    };
    let Some(state_rc) = op_state(scope) else {
        return;
    };
    let mut state = state_rc.borrow_mut();
    // Saturating both ways: a forged or unbalanced call from guest code must not
    // wrap the counter — the worst it can do is keep the loop alive, never make
    // it exit early on work that is still in flight.
    if delta > 0.0 {
        state.pending_wasm = state.pending_wasm.saturating_add(1);
    } else if delta < 0.0 {
        state.pending_wasm = state.pending_wasm.saturating_sub(1);
    }
}

pub(crate) fn install_global_fn(
    scope: &mut v8::PinScope,
    global: v8::Local<v8::Object>,
    name: &str,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
    repeat_data: Option<bool>,
) -> Result<()> {
    let mut builder = v8::Function::builder(callback);
    if let Some(repeat) = repeat_data {
        let data = v8::Boolean::new(scope, repeat);
        builder = builder.data(data.into());
    }
    let func = builder
        .build(scope)
        .ok_or_else(|| Error::Internal(format!("could not build builtin {name}")))?;
    let key = string(scope, name)?;
    global.set(scope, key.into(), func.into());
    Ok(())
}

/// `setTimeout(cb, delay)` / `setInterval(cb, delay)`: stores the callback and
/// reports the new timer to `runtime` for scheduling. Returns the timer id.
/// Contains panics as a JS exception rather than unwinding across V8 (D15).
fn timer_set(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    rv: v8::ReturnValue<v8::Value>,
) {
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        timer_set_inner(&mut *scope, args, rv);
    }));
    if caught.is_err() && !scope.is_execution_terminating() {
        throw(
            scope,
            &OpError::new(ExceptionClass::Error, "internal error in setTimeout"),
        );
    }
}

fn timer_set_inner(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let callback = args.get(0);
    if !callback.is_function() {
        throw(
            scope,
            &OpError::type_error("timer callback must be a function"),
        );
        return;
    }
    let callback: v8::Local<v8::Function> = callback.try_into().expect("checked is_function");
    let delay = args.get(1).number_value(scope).unwrap_or(0.0);
    // A delay past the 32-bit signed millisecond ceiling is an overflow, not a
    // wait: every timer API underneath (and `setTimeout`'s own history) carries
    // it in an `i32`. Browsers and Node both clamp it to "next turn" rather than
    // arming a timer no program outlives — Node warns and uses 1 ms. Without
    // this, `setTimeout(fn, 2 ** 40)` pins the loop open forever and the process
    // never exits, because a pending timer is pending work.
    const MAX_DELAY_MS: f64 = 2_147_483_647.0;
    let delay_ms = if !delay.is_finite() || delay <= 0.0 {
        0
    } else if delay > MAX_DELAY_MS {
        1
    } else {
        delay as u64
    };
    let repeat = args.data().boolean_value(scope);
    // Everything after `delay` is forwarded to the callback on each firing.
    let extra: Vec<v8::Global<v8::Value>> = (2..args.length())
        .map(|i| v8::Global::new(scope, args.get(i)))
        .collect();

    let Some(state_rc) = op_state(scope) else {
        throw(
            scope,
            &OpError::new(ExceptionClass::Error, "op state unavailable"),
        );
        return;
    };
    let callback = v8::Global::new(scope, callback);
    // Taken here — at *schedule* time — not when the timer fires. A callback
    // belongs to the scope that armed it.
    let context = crate::async_context::capture(scope);
    // The first deadline. Read only when something is watching timers: this is
    // on the path of every `setTimeout` in the process.
    let due_at = crate::diagnostics::recorder(scope).and_then(|recorder| {
        let recorder = recorder.borrow();
        recorder
            .wants(crate::diagnostics::SpanKind::Timer)
            .then(|| recorder.now() + delay_ms as f64)
    });
    let origin = state_rc.borrow().track_origins.then(|| caller(scope));
    let id = {
        let mut state = state_rc.borrow_mut();
        let id = state.next_timer_id;
        state.next_timer_id += 1;
        state.timers.insert(
            id,
            TimerEntry {
                callback,
                repeat,
                args: extra,
                delay_ms,
                due_at,
                origin,
                referenced: true,
                context,
            },
        );
        state.new_timers.push((id, delay_ms, repeat));
        id
    };
    rv.set(v8::Number::new(scope, id as f64).into());
}

/// `clearTimeout(id)` / `clearInterval(id)`: deactivates the timer. A later
/// `fire_timer`/`timer_is_active` for it then reports inactive, so `runtime`
/// stops scheduling it. Best-effort; a panic is contained, never an unwind
/// across V8 (D15).
fn timer_clear(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    rv: v8::ReturnValue<v8::Value>,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        timer_clear_inner(&mut *scope, args, rv);
    }));
}

fn timer_clear_inner(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue<v8::Value>,
) {
    let Some(id) = args.get(0).number_value(scope) else {
        return;
    };
    if !id.is_finite() || id < 0.0 {
        return;
    }
    if let Some(state_rc) = op_state(scope) {
        state_rc.borrow_mut().timers.remove(&(id as TimerId));
    }
}

/// Invokes the JS callback for timer `id`. One-shot timers are removed first.
/// Returns `false` if the timer is no longer active (cleared).
/// Fires timer `id`, returning `(terminated, fired)` — whether the callback's
/// execution was *terminated* (`process.exit()`, a watchdog, the heap guard),
/// and whether there was a timer to fire at all.
///
/// The termination has to be reported rather than left in the isolate: the
/// TryCatch below absorbs it, and the caller re-raises it. Without that the
/// embedder's loop sees a runnable isolate with work that can never finish.
pub(crate) fn fire_timer(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    op_state: &Rc<RefCell<OpState>>,
    id: TimerId,
) -> (bool, bool) {
    if !op_state.borrow().timers.contains_key(&id) {
        return (false, false);
    }

    v8::scope!(let scope, isolate);
    let context = v8::Local::new(scope, context);
    let scope = &mut v8::ContextScope::new(scope, context);
    v8::tc_scope!(let scope, scope);

    let (callback, repeat, args, context, due_at, delay_ms) = {
        let state = op_state.borrow();
        let entry = state.timers.get(&id).expect("checked above");
        let args: Vec<v8::Local<v8::Value>> = entry
            .args
            .iter()
            .map(|a| v8::Local::new(scope, a))
            .collect();
        (
            v8::Local::new(scope, &entry.callback),
            entry.repeat,
            args,
            entry.context.clone(),
            entry.due_at,
            entry.delay_ms,
        )
    };
    if !repeat {
        op_state.borrow_mut().timers.remove(&id);
    }

    // The span covers the callback, and its `scheduled_at` is the deadline this
    // firing was due at — so `started_at - scheduled_at` is timer lag, the
    // number a loop's health is actually read from.
    let span = crate::diagnostics::recorder(scope).and_then(|recorder| {
        crate::diagnostics::OpenSpan::open(
            &recorder,
            crate::diagnostics::SpanKind::Timer,
            || std::rc::Rc::from(if repeat { "setInterval" } else { "setTimeout" }),
            || {
                (
                    crate::async_context::current_span(scope),
                    crate::async_context::current_trace(scope),
                )
            },
            due_at,
        )
        .map(|span| (recorder, span))
    });
    // A repeating timer's next deadline is re-anchored on this firing, matching
    // how the driver reschedules it — an interval that fell behind does not then
    // owe a burst of catch-up firings.
    if repeat && due_at.is_some() {
        let next = span
            .as_ref()
            .map(|(recorder, _)| recorder.borrow().now() + delay_ms as f64);
        if let (Some(next), Some(entry)) = (next, op_state.borrow_mut().timers.get_mut(&id)) {
            entry.due_at = Some(next);
        }
    }

    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();

    // The async-context mapping the timer was *armed* in, put back for the
    // duration of the callback — including the `error` dispatch below, which is
    // part of the callback's failure and belongs in the same mapping. Entered as
    // a *new task* within it: the callback is not the code that armed the timer,
    // so it gets an id of its own with the scheduler as its parent.
    let previous = crate::async_context::enter_child(scope, context);
    // The timer's own span is open while its callback runs, so an op the
    // callback issues nests under the timer rather than beside it.
    let previous_span = span
        .as_ref()
        .and_then(|(_, open)| crate::async_context::swap_span(scope, Some(open.id)));

    // A throw inside the callback is caught by the TryCatch (no host unwind).
    // It is *not* swallowed: there is no caller left to propagate it to, so the
    // platform reports it — an `error` event on the global scope, then the
    // embedder's report if no listener claimed it. Silently dropping it, as this
    // used to, loses the failure entirely.
    let mut terminated = false;
    if callback.call(scope, recv, &args).is_none() {
        // A termination is not a throw and has no exception to report: the
        // callback called `process.exit()`, or a watchdog or the heap guard
        // fired. The TryCatch has absorbed it, which would leave the isolate
        // looking runnable to the embedder's loop — so it is re-raised below,
        // once this scope is gone.
        terminated = scope.has_terminated();
        if !terminated && let Some(error) = scope.exception() {
            report_uncaught(scope, op_state, error);
        }
    }
    if span.is_some() {
        crate::async_context::restore_span(scope, previous_span);
    }
    crate::async_context::leave(scope, previous);
    close_span(
        span,
        if terminated {
            crate::diagnostics::SpanStatus::Cancelled
        } else {
            crate::diagnostics::SpanStatus::Ok
        },
        None,
        None,
        Vec::new(),
    );
    (terminated, true)
}

/// Installs the promise-reject callback that records unhandled rejections.
pub(crate) fn install_promise_reject_callback(isolate: &mut v8::OwnedIsolate) {
    isolate.set_promise_reject_callback(promise_reject_callback);
}

extern "C" fn promise_reject_callback(message: v8::PromiseRejectMessage) {
    // Contain any panic: this is invoked by V8, so an unwind here would cross
    // C++ frames (UB). The body only touches op state, but stay safe (D15).
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        promise_reject_callback_inner(message);
    }));
}

fn promise_reject_callback_inner(message: v8::PromiseRejectMessage) {
    // SAFETY: `message` is valid for the duration of this callback; the macro
    // builds a CallbackScope over it, which is exactly its intended use.
    v8::callback_scope!(unsafe scope, &message);
    v8::scope!(let scope, scope);

    let Some(state_rc) = op_state(scope) else {
        return;
    };
    let promise = message.get_promise();
    let key = promise.get_identity_hash().get();

    match message.get_event() {
        v8::PromiseRejectEvent::PromiseRejectWithNoHandler => {
            if let Some(value) = message.get_value() {
                // Captured *here*: this callback runs synchronously inside the
                // code that rejected, so this is the mapping the failure
                // happened in. By dispatch time (next tick) it is long gone.
                let context = crate::async_context::capture(scope);
                let value = v8::Global::new(scope, value);
                let promise = v8::Global::new(scope, promise);
                state_rc
                    .borrow_mut()
                    .unhandled_rejections
                    .insert(key, (promise, value, context));
            }
        }
        v8::PromiseRejectEvent::PromiseHandlerAddedAfterReject => {
            let mut state = state_rc.borrow_mut();
            state.unhandled_rejections.remove(&key);
            // A handler arriving *after* the rejection was already reported
            // retracts that report: the spec fires `rejectionhandled`. A handler
            // arriving before the drain simply cancels the pending entry above,
            // and nothing was ever announced.
            if state.reported_rejections.remove(&key) {
                let promise = v8::Global::new(scope, promise);
                state.rejections_handled.push(promise);
            }
        }
        // Resolve-after-resolved / reject-after-resolved: not unhandled.
        _ => {}
    }
}

/// Calls a prelude-installed dispatch hook, if the guest realm has one.
///
/// This is the seam that lets the *engine* — which knows nothing of `Event`,
/// `ErrorEvent` or `PromiseRejectionEvent` — hand a failure to the JS layer that
/// does. The prelude installs these functions and `harden.js` locks the
/// bindings; a realm without a prelude (the engine's own tests) simply has none,
/// and the caller falls back to reporting directly.
///
/// Returns `Some(true)` when the hook ran and the guest **claimed** the failure
/// (a listener called `preventDefault`), `Some(false)` when it ran and nothing
/// claimed it, and `None` when there is no hook.
pub(crate) fn call_dispatch_hook(
    scope: &mut v8::PinScope<'_, '_>,
    name: &str,
    args: &[v8::Local<'_, v8::Value>],
) -> Option<bool> {
    let global = scope.get_current_context().global(scope);
    let key = v8::String::new(scope, name)?;
    let hook = global.get(scope, key.into())?;
    let hook = v8::Local::<v8::Function>::try_from(hook).ok()?;

    // The hook is prelude code, but it dispatches to *guest* listeners, which
    // may throw. A throw here must not escape into V8's callback frames.
    v8::tc_scope!(let scope, scope);
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
    let handled = hook.call(scope, recv, args);
    Some(handled.is_some_and(|v| v.is_true()))
}

/// Routes an exception that escaped a host-invoked callback to the guest's
/// `error` listeners, and records it for the embedder if nothing claimed it.
fn report_uncaught(
    scope: &mut v8::PinScope<'_, '_>,
    state_rc: &Rc<RefCell<OpState>>,
    error: v8::Local<'_, v8::Value>,
) {
    let handled = call_dispatch_hook(scope, "__dispatch_error_event", &[error]);
    if handled == Some(true) {
        return;
    }
    let described = crate::convert::exception_details(scope, error);
    state_rc.borrow_mut().uncaught_errors.push(described);
}

/// Fires `unhandledrejection` for each rejection that is still unclaimed, then
/// drains and describes the ones no listener took responsibility for.
///
/// A listener calling `preventDefault()` is the spec's way for guest code to say
/// "this rejection is mine, do not report it" — so a prevented rejection is
/// dropped here and never reaches the embedder. Anything left is remembered by
/// identity hash, so attaching a handler later can retract the report with
/// `rejectionhandled`.
pub(crate) fn take_unhandled_rejections(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    op_state: &Rc<RefCell<OpState>>,
) -> Vec<UncaughtError> {
    let (rejections, handled) = {
        let mut state = op_state.borrow_mut();
        let rejections: Vec<(i32, Rejection)> = state.unhandled_rejections.drain().collect();
        let handled: Vec<v8::Global<v8::Promise>> = std::mem::take(&mut state.rejections_handled);
        (rejections, handled)
    };
    if rejections.is_empty() && handled.is_empty() {
        return Vec::new();
    }

    v8::scope!(let scope, isolate);
    let context = v8::Local::new(scope, context);
    let scope = &mut v8::ContextScope::new(scope, context);

    for promise in &handled {
        let promise = v8::Local::new(scope, promise);
        call_dispatch_hook(scope, "__dispatch_rejection_handled", &[promise.into()]);
    }

    let mut reported = Vec::new();
    for (key, (promise, value, context)) in &rejections {
        let value = v8::Local::new(scope, value);
        let promise = v8::Local::new(scope, promise);
        // The listener runs where the rejection was *created*, so an error
        // reporter can still read the tenant and request that produced it.
        let previous = crate::async_context::enter(scope, context.clone());
        let claimed = call_dispatch_hook(
            scope,
            "__dispatch_unhandled_rejection",
            &[value, promise.into()],
        ) == Some(true);
        crate::async_context::leave(scope, previous);
        if claimed {
            continue;
        }
        op_state.borrow_mut().reported_rejections.insert(*key);
        reported.push(crate::convert::exception_details(scope, value));
    }
    reported
}

/// Drains exceptions that escaped a host-invoked callback and were not claimed
/// by an `error` listener.
pub(crate) fn take_uncaught_errors(op_state: &Rc<RefCell<OpState>>) -> Vec<UncaughtError> {
    std::mem::take(&mut op_state.borrow_mut().uncaught_errors)
}

/// Builds a V8 string, mapping the (vanishingly rare) over-length failure to a
/// typed internal error rather than panicking.
fn string<'s>(scope: &mut v8::PinScope<'s, '_>, s: &str) -> Result<v8::Local<'s, v8::String>> {
    v8::String::new(scope, s).ok_or_else(|| Error::Internal("string exceeds V8 maximum".into()))
}
