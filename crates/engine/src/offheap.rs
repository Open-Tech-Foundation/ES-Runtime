//! Wasm memory against an agent's `memory` ceiling (DECISIONS D273).
//!
//! An agent given `memory` holds its `ArrayBuffer`s to it through a counting
//! allocator (`buffers.rs`). A `WebAssembly.Memory` is an `ArrayBuffer` to
//! the program — `memory.buffer` — but V8 backs it from a page reservation of
//! its own, which that allocator never sees, and no hook lets an embedder
//! refuse it. What V8 does do is count it: the isolate's external-memory
//! counter rises by a wasm memory's size when it is made and on every `grow`,
//! from JavaScript or from the `memory.grow` instruction alike. The counter
//! also holds the `ArrayBuffer` bytes, which [`v8::HeapStatistics`] reports
//! as `external_memory`; what is left is the wasm memory, and V8's estimate of
//! the agent's compiled wasm code.
//!
//! So the ceiling is checked rather than enforced at allocation: buffers the
//! allocator holds plus that remainder, against `memory`, and over it the agent
//! ends as it would at its heap ceiling. The check reads the isolate, so it runs
//! on the isolate's own thread — at the end of each turn, and in an interrupt
//! that a watchdog asks for every [`INTERVAL`] once a turn has run that long.
//! A shorter turn is held at its end, so an agent whose loop ticks quickly
//! is never interrupted; an agent waiting between turns is not asked at all;
//! and with none running, the watchdog parks, as the isolate pool's CPU
//! watchdog does.
//! V8 runs an interrupt at its next check, which a wasm loop reaches at every
//! back edge, so a guest touching memory past the ceiling is ended within an
//! interval of passing it. A reservation it never touches costs address space,
//! not memory, and is ended at the next check all the same.
//!
//! The interrupt carries the guard's id, not the guard, for the reason
//! `cpu.rs` gives: an isolate disposed with a request pending drops it,
//! callback and all, and an owned reference handed over with it would leak.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use crate::InterruptHandle;
use crate::buffers::BufferBudget;

/// How often a running agent is asked to check. Short enough that what a guest
/// can fault in past the ceiling between two checks is small against any
/// ceiling worth setting; long enough that a process of idle workers wakes the
/// watchdog a hundred times a second and does nothing else.
pub(crate) const INTERVAL: Duration = Duration::from_millis(2);

/// One agent's ceiling on what it holds outside its heap.
pub(crate) struct Guard {
    id: u64,
    budget: Arc<BufferBudget>,
    /// Set by a trip, read to label the agent's end as reaching its ceiling:
    /// the same flag the heap guard sets.
    tripped: Arc<AtomicBool>,
    /// An interrupt is asked for and has not run. One at a time, so an agent
    /// that is not running does not collect them.
    pending: AtomicBool,
    /// The agent's code may be running: from its start, and from each turn's
    /// beginning to its end.
    running: AtomicBool,
    /// When the current turn began, as nanoseconds since [`EPOCH`].
    since: AtomicU64,
    interrupt: InterruptHandle,
}

impl Guard {
    pub(crate) fn new(
        budget: Arc<BufferBudget>,
        tripped: Arc<AtomicBool>,
        interrupt: InterruptHandle,
    ) -> Arc<Guard> {
        let guard = Arc::new(Guard {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            budget,
            tripped,
            pending: AtomicBool::new(false),
            running: AtomicBool::new(true),
            since: AtomicU64::new(now()),
            interrupt,
        });
        let mut guards = GUARDS.guards.lock().unwrap_or_else(|e| e.into_inner());
        guards.insert(guard.id, Arc::downgrade(&guard));
        drop(guards);
        start_watchdog();
        wake_watchdog();
        guard
    }

    /// The agent is about to run code: watch it.
    pub(crate) fn running(&self) {
        if !self.running.load(Ordering::SeqCst) {
            self.since.store(now(), Ordering::SeqCst);
            self.running.store(true, Ordering::SeqCst);
            wake_watchdog();
        }
    }

    /// The agent's turn is over: stop watching it.
    pub(crate) fn idle(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    /// Checks the ceiling now. On the isolate's thread, with it entered.
    pub(crate) fn check(&self, isolate: &mut v8::Isolate) {
        if self.tripped.load(Ordering::SeqCst) {
            return;
        }
        let held = held(&self.budget, isolate);
        if held > self.budget.limit() {
            self.tripped.store(true, Ordering::SeqCst);
            self.interrupt.terminate();
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let mut guards = GUARDS.guards.lock().unwrap_or_else(|e| e.into_inner());
        guards.remove(&self.id);
    }
}

/// What the agent holds outside its heap: its buffers, to the ceiling, and
/// what V8 counts beyond them.
///
/// The buffers count only up to the ceiling: during V8's retry after a refused
/// allocation the allocator lets them borrow past it (`buffers.rs`), against
/// frees V8 has made and not yet returned. That is the allocator's to bound,
/// and counting it here would end an agent for a collection running late.
pub(crate) fn held(budget: &BufferBudget, isolate: &mut v8::Isolate) -> usize {
    // A zero adjustment returns the counter and never starts a collection
    // (`Heap::UpdateExternalMemory` returns before it looks at limits).
    let counted = isolate.adjust_amount_of_external_allocated_memory(0);
    let counted = usize::try_from(counted).unwrap_or(0);
    let buffers_held = budget.used().min(budget.limit());
    // What lies beyond the buffers is at most the whole counter, so when even
    // that fits, the agent is inside its ceiling without the statistics — which
    // walk the heap's spaces, and this runs at the end of every turn.
    if buffers_held.saturating_add(counted) <= budget.limit() {
        return buffers_held.saturating_add(counted);
    }
    let buffers = isolate.get_heap_statistics().external_memory();
    let beyond_buffers = counted.saturating_sub(buffers);
    buffers_held.saturating_add(beyond_buffers)
}

struct Guards {
    guards: Mutex<HashMap<u64, Weak<Guard>>>,
}

static GUARDS: LazyLock<Guards> = LazyLock::new(|| Guards {
    guards: Mutex::new(HashMap::new()),
});

/// The watchdog, for an agent that starts running to wake it.
static WATCHDOG_THREAD: std::sync::OnceLock<std::thread::Thread> = std::sync::OnceLock::new();

/// The watchdog is parked, or about to be. An agent starting a turn wakes it
/// only then: a turn starts on every tick of the loop, and a wake is a syscall.
static PARKED: AtomicBool = AtomicBool::new(false);

fn wake_watchdog() {
    if PARKED.swap(false, Ordering::SeqCst) {
        WATCHDOG_THREAD.get().inspect(|t| t.unpark());
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

static EPOCH: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);

fn now() -> u64 {
    u64::try_from(EPOCH.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// [`INTERVAL`], in the unit of [`now`].
fn interval_nanos() -> u64 {
    u64::try_from(INTERVAL.as_nanos()).unwrap_or(u64::MAX)
}

static WATCHDOG: std::sync::Once = std::sync::Once::new();

/// One thread for the process, parked while no agent has a ceiling.
fn start_watchdog() {
    WATCHDOG.call_once(|| {
        // Without the thread the end-of-turn check still holds the ceiling,
        // a turn later; nothing to do but carry on.
        if let Ok(handle) = std::thread::Builder::new()
            .name("esrun-offheap-watchdog".into())
            .spawn(watch)
        {
            let _ = WATCHDOG_THREAD.set(handle.thread().clone());
        }
    });
}

fn watch() {
    loop {
        let due: Vec<Arc<Guard>> = {
            let guards = GUARDS.guards.lock().unwrap_or_else(|e| e.into_inner());
            guards
                .values()
                .filter_map(Weak::upgrade)
                .filter(|g| g.running.load(Ordering::SeqCst))
                .collect()
        };
        if due.is_empty() {
            // Announce the park, then look once more: an agent that started
            // running after the scan above either is seen now or saw `PARKED`
            // and will unpark us. A spurious wake only looks again.
            PARKED.store(true, Ordering::SeqCst);
            let started = GUARDS
                .guards
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .filter_map(Weak::upgrade)
                .any(|g| g.running.load(Ordering::SeqCst));
            if started {
                PARKED.store(false, Ordering::SeqCst);
            } else {
                std::thread::park();
            }
            continue;
        }
        let now = now();
        for guard in due {
            // A turn not yet an interval long is held at its end instead.
            let long = now.saturating_sub(guard.since.load(Ordering::SeqCst)) >= interval_nanos();
            if !long
                || guard.tripped.load(Ordering::SeqCst)
                || guard.pending.swap(true, Ordering::SeqCst)
            {
                continue;
            }
            // The id, as the pointer-sized value V8 hands back: never
            // dereferenced, so a request V8 drops owns nothing.
            let data = usize::try_from(guard.id).unwrap_or(usize::MAX) as *mut std::ffi::c_void;
            if !guard.interrupt.isolate.request_interrupt(interrupted, data) {
                guard.pending.store(false, Ordering::SeqCst);
            }
        }
        std::thread::sleep(INTERVAL);
    }
}

/// Runs on the isolate's own thread, at an interrupt point.
unsafe extern "C" fn interrupted(isolate: v8::UnsafeRawIsolatePtr, data: *mut std::ffi::c_void) {
    let id = data as usize as u64;
    let Some(guard) = GUARDS
        .guards
        .lock()
        .ok()
        .and_then(|guards| guards.get(&id).and_then(Weak::upgrade))
    else {
        return;
    };
    guard.pending.store(false, Ordering::SeqCst);
    if isolate.is_null() {
        return;
    }
    // SAFETY: V8 runs an interrupt on the isolate's thread with it entered;
    // `Isolate` is a borrowed view of that same isolate and owns nothing, so
    // nothing is released when it goes out of scope.
    let mut isolate = unsafe { v8::Isolate::from_raw_isolate_ptr(isolate) };
    guard.check(&mut isolate);
}

#[cfg(test)]
mod tests {
    use crate::{Engine, Error, V8Engine, Value};
    use es_runtime_common::Limits;

    const MB: usize = 1024 * 1024;

    fn engine(memory_mb: usize) -> V8Engine {
        let limits = Limits::default()
            .with_heap_limit_bytes(64 * MB)
            .with_buffer_limit_bytes(memory_mb * MB);
        V8Engine::new(limits).expect("engine")
    }

    fn assert_ended_at_the_ceiling(result: crate::Result<Value>) {
        match result {
            Err(Error::Terminated { reason }) => {
                assert!(reason.contains("limit"), "{reason}");
            }
            other => panic!("expected the agent to end at its ceiling, got {other:?}"),
        }
    }

    /// `(memory 1)` and `f`, which grows it by 16 pages at a time forever —
    /// the `memory.grow` instruction, which never re-enters JavaScript.
    const GROW_FOREVER: &str = "new Uint8Array([
        0x00,0x61,0x73,0x6d, 0x01,0x00,0x00,0x00,
        0x01,0x04,0x01,0x60,0x00,0x00,
        0x03,0x02,0x01,0x00,
        0x05,0x03,0x01,0x00,0x01,
        0x07,0x05,0x01,0x01,0x66,0x00,0x00,
        0x0a,0x0e,0x01,0x0c,0x00,0x03,0x40,0x41,0x10,0x40,0x00,0x1a,0x0c,0x00,0x0b,0x0b])";

    /// Review F26: 512 MiB of wasm memory under a 16 MiB ceiling, touched
    /// page by page in one turn. The watchdog's interrupt ends it there.
    #[test]
    fn touching_wasm_memory_past_the_ceiling_ends_the_agent() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine(16);
        let result = engine.eval(
            "const m = new WebAssembly.Memory({ initial: 8192, maximum: 8192 });
             const v = new Uint8Array(m.buffer);
             for (;;) { for (let i = 0; i < v.length; i += 4096) v[i] = 1; }",
        );
        assert_ended_at_the_ceiling(result);
        assert!(engine.heap_limit_exceeded());
    }

    /// Growing from inside wasm is counted the same way, and the loop that
    /// does it reaches the interrupt at its back edge.
    #[test]
    fn growing_from_inside_wasm_past_the_ceiling_ends_the_agent() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine(16);
        let result = engine.eval(&format!(
            "new WebAssembly.Instance(new WebAssembly.Module({GROW_FOREVER})).exports.f()"
        ));
        assert_ended_at_the_ceiling(result);
    }

    /// A memory made and left untouched is caught at the end of the turn,
    /// without waiting for the next interrupt.
    #[test]
    fn a_turn_that_leaves_wasm_memory_past_the_ceiling_ends_at_its_end() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine(16);
        engine
            .eval("globalThis.m = new WebAssembly.Memory({ initial: 1024 });")
            .expect("a reservation is not refused when it is made");
        engine.run_microtasks();
        assert!(engine.heap_limit_exceeded());
        assert!(engine.interrupt_handle().is_terminating());
    }

    /// Buffers and wasm memory share the ceiling: each alone is inside it,
    /// together they are not.
    #[test]
    fn buffers_and_wasm_memory_are_held_to_the_ceiling_together() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine(16);
        engine
            .eval(
                "globalThis.b = new Uint8Array(10 * 1024 * 1024);
                 globalThis.m = new WebAssembly.Memory({ initial: 160 });",
            )
            .unwrap();
        engine.run_microtasks();
        assert!(engine.heap_limit_exceeded(), "20 MiB held under 16");
    }

    /// Inside the ceiling nothing changes: a wasm memory and buffers that fit,
    /// grown and used across turns, and a module compiled and run.
    #[test]
    fn wasm_memory_inside_the_ceiling_is_left_alone() {
        let _v8 = crate::v8_test_guard();
        let mut engine = engine(32);
        for _ in 0..3 {
            engine
                .eval(
                    "globalThis.m ??= new WebAssembly.Memory({ initial: 16, maximum: 256 });
                     m.grow(16);
                     new Uint8Array(m.buffer).fill(1);
                     globalThis.b = new Uint8Array(4 * 1024 * 1024).fill(2);",
                )
                .unwrap();
            engine.run_microtasks();
        }
        let pages = engine.eval("m.buffer.byteLength / 65536").unwrap();
        assert_eq!(pages, Value::Number(64.0));
        assert!(!engine.heap_limit_exceeded());
    }

    /// An agent without a ceiling has no guard: the main agent's promise is
    /// its heap and nothing else.
    #[test]
    fn an_agent_without_a_ceiling_is_not_checked() {
        let _v8 = crate::v8_test_guard();
        let mut engine = V8Engine::new(Limits::default()).unwrap();
        engine
            .eval("globalThis.m = new WebAssembly.Memory({ initial: 1024 });")
            .unwrap();
        engine.run_microtasks();
        assert!(!engine.heap_limit_exceeded());
    }
}
