//! Host ops behind the `Worker` global and the worker's own global scope.
//!
//! Two halves of one seam. The **parent** half (`worker_spawn`, `worker_post`,
//! `worker_recv`, `worker_terminate`) is routed through the [`WorkerHost`]
//! provider; the **worker** half (`worker_scope_info`, `worker_self_post`,
//! `worker_self_recv`, `worker_self_close`) through [`WorkerScope`], which is
//! installed only on a runtime that *is* a worker.
//!
//! Only `worker_spawn` is capability-checked — on [`Capability::Worker`], and
//! on [`Capability::FileSystem`] for reading the entry it starts. The
//! rest operate by an id a checked spawn produced, so they need no capability
//! of their own — the same reasoning as `net_read` and `ws_send`. The worker
//! half needs none at all: possessing a `WorkerScope` *is* the authority, and
//! the only agent given one is the worker it belongs to.
//!
//! Messages cross as bytes in the engine's structured-clone format. The object
//! graph is flattened on the JS side, before the op, because an op argument is
//! a marshaled [`Value`] and could not carry one — see `engine::serialize`.

use std::sync::Arc;

use es_runtime_common::{
    Capability, CapabilitySet, ErrorCode, ExceptionClass, IntoException, UncaughtError,
};
use es_runtime_engine::{Engine, OpDecl, OpError, Value};
use es_runtime_providers::{
    Message, ProviderError, WorkerHost, WorkerIncoming, WorkerScope, WorkerSpec,
};

use crate::Result;

#[allow(
    clippy::too_many_arguments,
    reason = "each is a distinct provider or piece of agent-scoped bookkeeping, \
              and this only forwards them to the four sub-installs below; a \
              struct would move the list rather than shorten it"
)]
pub(crate) fn install(
    engine: &mut dyn Engine,
    workers: Option<Arc<dyn WorkerHost>>,
    scope: Option<Arc<dyn WorkerScope>>,
    capabilities: std::rc::Rc<std::cell::Cell<CapabilitySet>>,
    loader: crate::module_ops::LoaderSlot,
    entry: crate::EntrySlot,
    handle_refs: std::rc::Rc<std::cell::Cell<u32>>,
    inventory: &crate::handles::Inventory,
) -> Result<()> {
    install_base(engine, entry)?;
    install_parent(
        engine,
        workers,
        capabilities,
        loader,
        handle_refs,
        inventory,
    )?;
    install_scope(engine, scope)
}

/// Resolves a worker's entry module and reads it, through the loader, on the
/// **parent's** authority — returning `(specifier, source)` to the spawn and to
/// nothing else.
///
/// Running the loader means the entry obeys the same root jail and import
/// policy an `import` does, so a worker URL can never reach somewhere an import
/// could not. Doing it before the spawn rather than on the worker's thread is
/// what lets a spawn that cannot find its script fail visibly, instead of
/// inside a thread that already exists.
///
/// **The source never reaches JavaScript.** This was once an op of its own,
/// `worker_read_entry(url) -> { specifier, source }`, gated on `imports`
/// alone, and every op is callable from guest code through `__ops`. So it was
/// a file reader: under `--allow-imports` and nothing else, it handed back any
/// text file in the project — `.env` included — ignoring `--allow-read`'s
/// scope, and without the `workers` grant the read was there to serve. An
/// `import` of the same file runs it or fails to parse it; it never returns
/// its bytes. Reading the entry inside the spawn keeps it that way.
async fn read_entry(
    loader: Option<Arc<dyn es_runtime_providers::ModuleLoader>>,
    url: &str,
) -> std::result::Result<(String, String), OpError> {
    let Some(loader) = loader else {
        return Err(OpError::new(
            ExceptionClass::TypeError,
            format!(
                "cannot start a worker from {url:?}: module loading is not \
                 permitted in this runtime"
            ),
        ));
    };
    // Resolved against itself: a worker URL is absolute by the time it gets
    // here, because the prelude resolves it with the realm's own `URL` first.
    let specifier = loader.resolve(url, url).await.map_err(map_err)?;
    let source = loader.load(&specifier).await.map_err(map_err)?;
    match source {
        es_runtime_providers::ModuleSource::Text(text) => Ok((specifier, text)),
        // A worker entry is a module of source text. Wasm and JSON are modules
        // too, but neither has a top level that can run a worker, so pointing
        // one at them is a mistake worth naming rather than a graph to build.
        _ => Err(OpError::new(
            ExceptionClass::TypeError,
            format!("a worker entry must be a JavaScript module: {specifier}"),
        )),
    }
}

/// `worker_base() -> string`: the entry module's URL, which a relative
/// `new Worker("./w.js")` resolves against — the base a browser would take from
/// the document.
///
/// Ungated: it reports a URL the guest already has, since `import.meta.url` on
/// the entry module is the same string.
///
/// A relative specifier resolving against the *entry* rather than the calling
/// module is the one place this differs from a browser. Reaching the caller's
/// URL would mean walking a stack trace, which is guesswork; the precise form
/// is `new Worker(new URL("./w.js", import.meta.url))`, which is also what
/// Vite, webpack and Deno all recommend writing.
fn install_base(engine: &mut dyn Engine, entry: crate::EntrySlot) -> Result<()> {
    engine.register_op(OpDecl::sync("worker_base", move |_args| {
        Ok(Value::String(entry.borrow().clone().unwrap_or_default()))
    }))?;
    // Args: [megabytes, "worker" | "isolate"]. The `memory` a `Worker` or an
    // `Isolate` asks for, checked against this agent's own ceiling while the
    // constructor runs, so a request that can never be granted throws there
    // rather than arriving later through `onerror` (F32). The spawn checks it
    // again; this only moves the answer to where the mistake is.
    let parent_limits = engine.limits();
    engine.register_op(OpDecl::sync("worker_check_memory", move |args| {
        let memory_mb = arg_u64(&args, 0);
        let agent = match args.get(1).and_then(Value::as_str) {
            Some("isolate") => "an isolate",
            _ => "a worker",
        };
        worker_limits(parent_limits, memory_mb, agent)?;
        Ok(Value::Undefined)
    }))?;
    Ok(())
}

// ---- the parent's half ------------------------------------------------------

fn install_parent(
    engine: &mut dyn Engine,
    workers: Option<Arc<dyn WorkerHost>>,
    capabilities: std::rc::Rc<std::cell::Cell<CapabilitySet>>,
    loader: crate::module_ops::LoaderSlot,
    handle_refs: std::rc::Rc<std::cell::Cell<u32>>,
    inventory: &crate::handles::Inventory,
) -> Result<()> {
    // This agent's own ceilings, read once: they are fixed for the isolate's
    // life, and every worker it starts derives from them.
    let parent_limits = engine.limits();
    // The workers this agent started. The host is shared by every agent in the
    // process and its ids are sequential, so without this a worker could post
    // to — or terminate — a sibling it was never handed (D50).
    let children = inventory.track(crate::handles::Handles::new("worker"));
    let host = workers.clone();
    let owned = children.clone();
    engine.register_op(
        OpDecl::r#async("worker_spawn", move |args| {
            let host = host.clone();
            let owned = owned.clone();
            let loader = loader.borrow().clone();
            let url = arg_str(&args, 0);
            let name = arg_str(&args, 1);
            let requested = arg_str_vec(&args, 2);
            // `null` — the ordinary case — means "read the host environment,
            // if you were granted it". A list of pairs is one the parent built
            // out of values it already held.
            let env = arg_pairs(&args, 3);
            // Megabytes, as Node's `maxOldGenerationSizeMb` is; 0 when the
            // spawn named no ceiling of its own.
            let memory_mb = arg_u64(&args, 4);
            // Read *now*, on the calling thread, rather than inside the future:
            // this is the spawning agent's own grant, and it is the ceiling on
            // what the child can be given.
            let parent = capabilities.get();
            Box::pin(async move {
                let (specifier, source) = read_entry(loader, &url).await?;
                let spec = WorkerSpec {
                    specifier,
                    source,
                    name,
                    env,
                    capabilities: child_capabilities(&requested, parent),
                    // Module loading, and nothing else. The child's static graph
                    // is loaded with the parent's authority to read it (which
                    // the parent had, and used, to read the entry source above),
                    // then narrowed before a line of the worker runs.
                    load_capabilities: load_capabilities(parent),
                    limits: worker_limits(parent_limits, memory_mb, "a worker")?,
                    isolate: false,
                    cpu_time_ms: None,
                };
                let id = require(&host)?.spawn(spec).await.map_err(map_err)?;
                Ok(Value::Number(owned.own(id) as f64))
            })
        })
        // Both: reading the entry is an import, on the parent's authority,
        // and starting it is the `workers` grant. `workers` first: it is the
        // act being refused, so with neither grant it is the one named — and
        // inside an isolate, which can hold neither, the other order sent the
        // reader to `--allow-imports` (D246).
        .requires(Capability::Worker)
        .requires(Capability::FileSystem),
    )?;

    // `worker_ref(delta)`: Node's handle ref-counting. A referenced `Worker` is
    // a reason for this agent's loop to keep running; `unref()` says it is not.
    //
    // A counter rather than the receive's own keep-alive, because the receive
    // cannot be taken back: an idle worker's `worker_recv` is already in flight,
    // so flipping *its* flag would only take effect on the next message — and
    // for an idle worker in a pool, there is no next message. This is asked
    // afresh every time the loop wonders whether to stop.
    //
    // Saturating both ways: a forged or unbalanced call from guest code must not
    // wrap it. The worst it can do is keep this agent alive, never end it while
    // work is outstanding.
    let refs = handle_refs;
    engine.register_op(OpDecl::sync("worker_ref", move |args| {
        let delta = args.first().and_then(Value::as_number).unwrap_or(0.0);
        let current = refs.get();
        refs.set(if delta > 0.0 {
            current.saturating_add(1)
        } else if delta < 0.0 {
            current.saturating_sub(1)
        } else {
            current
        });
        Ok(Value::Undefined)
    }))?;

    install_channel(engine, &WORKER_OPS, workers, children)
}

/// The op names one kind of agent's parent half is reached through.
struct ChannelOps {
    post: &'static str,
    queued: &'static str,
    recv: &'static str,
    terminate: &'static str,
}

const WORKER_OPS: ChannelOps = ChannelOps {
    post: "worker_post",
    queued: "worker_queued",
    recv: "worker_recv",
    terminate: "worker_terminate",
};

const ISOLATE_OPS: ChannelOps = ChannelOps {
    post: "isolate_post",
    queued: "isolate_queued",
    recv: "isolate_recv",
    terminate: "isolate_terminate",
};

/// Post, queue depth, receive and terminate for the agents `owned` tracks,
/// through `host`: the same four for a `Worker` and an `Isolate` (D227), under
/// each one's own names and with each one's own handle table, so neither can
/// reach the other's agents by id.
fn install_channel(
    engine: &mut dyn Engine,
    names: &ChannelOps,
    workers: Option<Arc<dyn WorkerHost>>,
    children: crate::handles::Handles,
) -> Result<()> {
    // Sync, like `port_post` and unlike what this used to be. A queue push has
    // nothing to await, and making it a future was not merely redundant: every
    // send held an async-op slot, so a burst of about 1150 `postMessage` calls
    // in one turn exhausted `max_pending_ops` and made *every* async op in the
    // agent throw — `terminate()` included. Posting 2000 jobs in a loop is the
    // ordinary way to use a job queue, and HTML does not permit `postMessage`
    // to fail for queue depth at all.
    let host = workers.clone();
    let owned = children.clone();
    engine.register_op(OpDecl::sync(names.post, move |args| {
        let id = owned.check(arg_u64(&args, 0))?;
        let message = arg_message(&args, 1);
        require(&host)?.post(id, message).map_err(map_err)?;
        Ok(Value::Undefined)
    }))?;

    // `worker_queued(id)`: how deep this worker's inbox is. The only
    // backpressure signal there is — nothing refuses a message, so a producer
    // that outruns its worker has to choose to pace itself, and this is what it
    // paces against.
    let host = workers.clone();
    let owned = children.clone();
    engine.register_op(OpDecl::sync(names.queued, move |args| {
        let id = owned.check(arg_u64(&args, 0))?;
        Ok(Value::Number(require(&host)?.queued(id) as f64))
    }))?;

    let host = workers.clone();
    let owned = children.clone();
    engine.register_op(
        OpDecl::r#async(names.recv, move |args| {
            let host = host.clone();
            let owned = owned.clone();
            let id = arg_u64(&args, 0);
            Box::pin(async move {
                let id = owned.check(id)?;
                let event = require(&host)?.recv(id).await.map_err(map_err)?;
                // The end of the stream is the end of the id (D183): nothing
                // more can arrive for it, and the prelude stops reading here,
                // so the id leaves this agent's table rather than staying in
                // it for the life of the process.
                if matches!(event, None | Some(WorkerIncoming::Closed)) {
                    owned.release(id);
                }
                Ok(match event {
                    // `null` ends the prelude's pump: the worker is gone and its
                    // queue is drained.
                    None => Value::Null,
                    Some(WorkerIncoming::Message(bytes)) => envelope("message", deliver(bytes)),
                    Some(WorkerIncoming::Error { error }) => envelope("error", failure(error)),
                    Some(WorkerIncoming::Closed) => envelope("close", Value::Undefined),
                })
            })
        })
        // The receive is not what keeps the loop alive — `worker_ref` is. See
        // there for why the two had to be separated.
        .unref(),
    )?;

    let host = workers;
    let owned = children;
    engine.register_op(OpDecl::r#async(names.terminate, move |args| {
        let host = host.clone();
        let owned = owned.clone();
        let id = arg_u64(&args, 0);
        Box::pin(async move {
            // Checked but not released: the prelude's pump may still be
            // draining what the worker already sent, which it addresses by the
            // same id. The receive that reports the end releases it (D183).
            let id = owned.check(id)?;
            // Terminating a worker that is already gone is a no-op, not an
            // error — `terminate()` is idempotent by specification.
            if let Some(host) = host.as_ref() {
                host.terminate(id).await.map_err(map_err)?;
            }
            Ok(Value::Undefined)
        })
    }))?;
    Ok(())
}

// ---- isolates (D227) ---------------------------------------------------------

/// The parent half of `Isolate`, from `runtime:workers`: two ways to start
/// one, and the same four channel ops a `Worker` has under names of their own.
///
/// An isolate holds no capability and none can be granted — computation only
/// — so a spawn takes no permissions. Starting one is the `workers` grant;
/// starting one from a file also reads that file, on this agent's authority,
/// as `Worker` does, so that form needs `imports` too. A source string is
/// already in this agent's hands.
pub(crate) fn install_isolates(
    engine: &mut dyn Engine,
    isolates: Option<Arc<dyn WorkerHost>>,
    capabilities: std::rc::Rc<std::cell::Cell<CapabilitySet>>,
    loader: crate::module_ops::LoaderSlot,
    inventory: &crate::handles::Inventory,
) -> Result<()> {
    let parent_limits = engine.limits();
    let children = inventory.track(crate::handles::Handles::new("isolate"));

    let host = isolates.clone();
    let owned = children.clone();
    let caps = capabilities.clone();
    engine.register_op(
        OpDecl::r#async("isolate_spawn_file", move |args| {
            let host = host.clone();
            let owned = owned.clone();
            let loader = loader.borrow().clone();
            let url = arg_str(&args, 0);
            let name = arg_str(&args, 1);
            let memory_mb = arg_u64(&args, 2);
            let cpu_time_ms = arg_u64(&args, 3);
            let parent = caps.get();
            Box::pin(async move {
                let (specifier, source) = read_entry(loader, &url).await?;
                let spec = isolate_spec(
                    specifier,
                    source,
                    name,
                    parent_limits,
                    memory_mb,
                    cpu_time_ms,
                )?;
                // Its static graph reads files as this agent could; nothing
                // the isolate's code runs holds any of it.
                let spec = WorkerSpec {
                    load_capabilities: load_capabilities(parent),
                    ..spec
                };
                let id = require_isolates(&host)?
                    .spawn(spec)
                    .await
                    .map_err(map_err)?;
                Ok(Value::Number(owned.own(id) as f64))
            })
        })
        .requires(Capability::FileSystem)
        .requires(Capability::Worker),
    )?;

    let host = isolates.clone();
    let owned = children.clone();
    engine.register_op(
        OpDecl::r#async("isolate_spawn_source", move |args| {
            let host = host.clone();
            let owned = owned.clone();
            let source = arg_str(&args, 0);
            let name = arg_str(&args, 1);
            let memory_mb = arg_u64(&args, 2);
            let cpu_time_ms = arg_u64(&args, 3);
            Box::pin(async move {
                let specifier = source_specifier(&name);
                let spec = isolate_spec(
                    specifier,
                    source,
                    name,
                    parent_limits,
                    memory_mb,
                    cpu_time_ms,
                )?;
                let id = require_isolates(&host)?
                    .spawn(spec)
                    .await
                    .map_err(map_err)?;
                Ok(Value::Number(owned.own(id) as f64))
            })
        })
        .requires(Capability::Worker),
    )?;

    // `isolate_prepare(count)`: isolates built ahead of time, with the limits
    // a `new Isolate()` that names no `memory` gets — so that one starts
    // without building one (D227). Resolves with how many are now waiting.
    let host = isolates.clone();
    engine.register_op(
        OpDecl::r#async("isolate_prepare", move |args| {
            let host = host.clone();
            let count = usize::try_from(arg_u64(&args, 0)).unwrap_or(usize::MAX);
            Box::pin(async move {
                let template = isolate_spec(
                    "isolate:prepared".to_string(),
                    String::new(),
                    String::new(),
                    parent_limits,
                    0,
                    0,
                )?;
                let host = require_isolates(&host)?;
                check_prepare_fits(
                    host.prepared(),
                    count,
                    es_runtime_engine::sysinfo::memory_limit_bytes(),
                )?;
                let waiting = host.prepare(template, count).await.map_err(map_err)?;
                Ok(Value::Number(waiting as f64))
            })
        })
        .requires(Capability::Worker),
    )?;

    install_channel(engine, &ISOLATE_OPS, isolates, children)
}

/// What one prepared isolate is taken to cost in resident memory, for the
/// bound on `Isolate.prepare` (D250): an upper estimate of the ~3.1 MiB
/// `bench/isolate-prepare-memory.js` measures, which that probe keeps honest.
const PREPARED_ISOLATE_BYTES: u64 = 4 * 1024 * 1024;

/// The share of the process's memory limit prepared isolates may take
/// together, in percent. Not all of it: the process itself — V8, the prelude,
/// the program's own heap, the pool's threads — needs the rest.
const PREPARED_SHARE_PERCENT: u64 = 90;

/// Refuses an `Isolate.prepare(count)` that cannot fit, whatever else the
/// process is doing: `waiting + count` isolates would take more than 90% of the
/// memory limit on their own (D250). How many fit alongside the program's own
/// load is the caller's decision, as `--max-heap` is; only the impossible is
/// refused. With no limit readable (`0`) nothing is refused.
fn check_prepare_fits(
    waiting: usize,
    count: usize,
    limit_bytes: u64,
) -> std::result::Result<(), OpError> {
    if limit_bytes == 0 {
        return Ok(());
    }
    let budget = limit_bytes / 100 * PREPARED_SHARE_PERCENT;
    let most = budget / PREPARED_ISOLATE_BYTES;
    let total = (waiting as u64).saturating_add(count as u64);
    if total <= most {
        return Ok(());
    }
    Err(OpError::range_error(format!(
        "Isolate.prepare({count}) would leave {total} isolates waiting, about {} MiB, and at \
         most {most} fit in {PREPARED_SHARE_PERCENT}% of this process's {} MiB memory limit \
         ({waiting} are waiting already)",
        total * PREPARED_ISOLATE_BYTES / (1024 * 1024),
        limit_bytes / (1024 * 1024),
    )))
}

/// The CPU budget a turn of an isolate gets when it asks for none (D237).
///
/// An isolate shares its pool thread, so a turn that never ends stalls every
/// isolate pinned beside it and, once each thread holds one, every isolate
/// started after. There is therefore no unbounded turn: a program may raise
/// this, and code that needs unbounded CPU belongs on a `Worker`.
const DEFAULT_ISOLATE_CPU_TIME_MS: u64 = 1000;

/// What every isolate is started with: no capability, no environment, a
/// thread it must not block, the parent's memory ceiling or a lower one, and a
/// CPU budget a turn — the one asked for, else [`DEFAULT_ISOLATE_CPU_TIME_MS`]
/// (`0` is "not asked", never "unbounded").
fn isolate_spec(
    specifier: String,
    source: String,
    name: String,
    parent_limits: es_runtime_common::Limits,
    memory_mb: u64,
    cpu_time_ms: u64,
) -> std::result::Result<WorkerSpec, OpError> {
    Ok(WorkerSpec {
        specifier,
        source,
        name,
        env: Some(Vec::new()),
        capabilities: CapabilitySet::none(),
        load_capabilities: CapabilitySet::none(),
        // A pool thread is shared, so an isolate is not allowed to park it:
        // `Atomics.wait` throws there, as on the agent driving the loop.
        limits: isolate_limits(parent_limits, memory_mb)?,
        isolate: true,
        cpu_time_ms: Some(if cpu_time_ms > 0 {
            cpu_time_ms
        } else {
            DEFAULT_ISOLATE_CPU_TIME_MS
        }),
    })
}

/// An isolate's ceilings: a worker's — `ArrayBuffer`s included — on a thread
/// it must not block, so `Atomics.wait` throws there, as on the agent driving
/// the loop.
fn isolate_limits(
    parent: es_runtime_common::Limits,
    memory_mb: u64,
) -> std::result::Result<es_runtime_common::Limits, OpError> {
    Ok(worker_limits(parent, memory_mb, "an isolate")?.with_can_block(false))
}

/// The URL an isolate made from a string reports as `import.meta.url` and
/// `location`: `isolate:` and its name. Opaque on purpose — a relative import
/// from it resolves nowhere, because such code has no directory, and the
/// `runtime:` modules need none.
fn source_specifier(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-._~".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("isolate:{}", if name.is_empty() { "source" } else { &name })
}

fn require_isolates(
    host: &Option<Arc<dyn WorkerHost>>,
) -> std::result::Result<&Arc<dyn WorkerHost>, OpError> {
    host.as_ref().ok_or_else(|| {
        OpError::new(
            ExceptionClass::TypeError,
            "isolates are not available in this runtime",
        )
    })
}

/// What a worker is granted: the names it asked for, intersected with what the
/// spawning agent itself holds.
///
/// Deny-by-default, and narrowing only. A worker starts from nothing, is given
/// exactly what `new Worker(url, { permissions: [...] })` names, and can never
/// be handed something its parent does not hold — so no chain of spawns widens
/// what the original grant allowed. (Deno differs here: it clones the parent's
/// permissions unmodified.)
fn child_capabilities(requested: &[String], parent: CapabilitySet) -> CapabilitySet {
    let mut child = CapabilitySet::none();
    for name in requested {
        if let Some(capability) = Capability::from_flag_name(name)
            && parent.contains(capability)
        {
            child.grant(capability);
        }
    }
    // The ungated capabilities — clock, entropy, timers, task spawn — back
    // `Date.now()`, `crypto` and `setTimeout`. No op gates them, so withholding
    // them would deny nothing while making a worker look more confined than it
    // is; a worker without `setTimeout` would also be a strange thing to hand
    // someone. They ride along, still bounded by the parent's set.
    for capability in [
        Capability::Clock,
        Capability::Entropy,
        Capability::Timers,
        Capability::TaskSpawn,
    ] {
        if parent.contains(capability) {
            child.grant(capability);
        }
    }
    child
}

/// The set the worker's static import graph is loaded under: the parent's
/// module-loading authority and nothing else.
fn load_capabilities(parent: CapabilitySet) -> CapabilitySet {
    let mut set = CapabilitySet::none();
    for capability in [Capability::FileSystem, Capability::FileRead] {
        if parent.contains(capability) {
            set.grant(capability);
        }
    }
    set
}

/// A worker agent's isolate limits: its parent's, narrowed by what the spawn
/// asked for.
///
/// **Derived, never fresh.** Everything else a worker receives narrows from its
/// parent — capabilities, the environment — and a ceiling that did not would be
/// escaped by spawning: an embedder that built its runtime with a 32 MiB heap
/// would be handing out 256 MiB agents to anything holding `workers`.
///
/// `memory_mb` is the `{ memory }` spawn option in megabytes, or 0 for "as much
/// as the parent". It may only *lower* the ceiling, for the same reason:
/// `permissions` cannot widen either, and a limit a child could raise is not a
/// limit. A parent sized from the host has no fixed number to compare against,
/// so any request there is honoured — it is a narrowing by construction.
/// `agent` names what is being started — "a worker" or "an isolate" — for the
/// one message a caller can get from here.
fn worker_limits(
    parent: es_runtime_common::Limits,
    memory_mb: u64,
    agent: &str,
) -> std::result::Result<es_runtime_common::Limits, OpError> {
    // A worker owns its thread, so parking it in `Atomics.wait` is what the call
    // is for — unlike on the agent driving the loop, where it is a hang. This is
    // the ECMAScript agent record's [[CanBlock]], and the same split HTML makes
    // between window and worker agents.
    let limits = parent.with_can_block(true);
    if memory_mb == 0 {
        return Ok(limits);
    }
    let requested = (memory_mb as usize).saturating_mul(1024 * 1024);
    if let Some(ceiling) = parent.heap_limit_bytes
        && requested > ceiling
    {
        return Err(OpError::new(
            ExceptionClass::TypeError,
            format!(
                "{agent} cannot be given more memory than the agent starting it: \
                 asked for {memory_mb}MB, this agent's own limit is {}MB",
                ceiling / (1024 * 1024)
            ),
        ));
    }
    // `memory` holds the agent's `ArrayBuffer`s to the same number of
    // megabytes as its heap: V8's heap ceiling never sees their bytes, so a
    // worker given 64 MB could otherwise hold gigabytes in typed arrays —
    // the runaway job `memory` exists to contain (D227, D261).
    Ok(limits
        .with_heap_limit_bytes(requested)
        .with_buffer_limit_bytes(requested))
}

// ---- the worker's half ------------------------------------------------------

fn install_scope(engine: &mut dyn Engine, scope: Option<Arc<dyn WorkerScope>>) -> Result<()> {
    // Sync, and the prelude's test for "am I a worker": `null` on the agent
    // driving the process, an object inside a worker. There is deliberately no
    // `isMainThread` — HTML distinguishes the two by the shape of the global
    // scope, and so do Deno and Bun.
    let s = scope.clone();
    engine.register_op(OpDecl::sync("worker_scope_info", move |_args| {
        Ok(match s.as_ref() {
            None => Value::Null,
            Some(scope) => Value::Object(vec![
                ("name".to_string(), Value::String(scope.name())),
                ("url".to_string(), Value::String(scope.url())),
                ("isolate".to_string(), Value::Bool(scope.is_isolate())),
            ]),
        })
    }))?;

    // Sync, for the reason `worker_post` gives.
    let s = scope.clone();
    engine.register_op(OpDecl::sync("worker_self_post", move |args| {
        let message = arg_message(&args, 0);
        require_scope(&s)?.post(message).map_err(map_err)?;
        Ok(Value::Undefined)
    }))?;

    let s = scope.clone();
    engine.register_op(OpDecl::sync("worker_self_queued", move |_args| {
        Ok(Value::Number(require_scope(&s)?.queued() as f64))
    }))?;

    let s = scope.clone();
    engine.register_op(OpDecl::r#async("worker_self_recv", move |args| {
        let s = s.clone();
        let _ = args;
        Box::pin(async move {
            let message = require_scope(&s)?.recv().await.map_err(map_err)?;
            Ok(match message {
                Some(bytes) => deliver(bytes),
                None => Value::Null,
            })
        })
    }))?;

    let s = scope.clone();
    engine.register_op(OpDecl::sync("worker_self_close", move |_args| {
        if let Some(scope) = s.as_ref() {
            scope.close();
        }
        Ok(Value::Undefined)
    }))?;

    // `worker_self_fail(name, message, stack)`: a failure this worker's own
    // listeners did not claim. Reported to the parent and fatal to this agent — see
    // `WorkerScope::report_error`.
    //
    // The prelude calls it for the one route the host cannot see: an exception
    // thrown by an event listener, which `dispatchEvent` catches and hands to
    // `reportError` rather than letting escape. A throw inside `onmessage` is
    // exactly that, and it is the failure a worker is most likely to have.
    //
    // Sync, because it must take effect within the tick that produced it: the
    // drive loop reads the flag it sets as soon as this tick ends.
    let s = scope;
    engine.register_op(OpDecl::sync("worker_self_fail", move |args| {
        // Taken apart on the JS side, where the failing value still is one: an
        // `Error` crossing an op boundary would arrive as a plain object with
        // no `stack`, so the pieces travel instead of the object.
        let error = UncaughtError::new(arg_str(&args, 0), arg_str(&args, 1), arg_str(&args, 2));
        // Not an error when there is no scope: on the agent driving the process
        // the prelude never installs the hook that calls this, and an embedder
        // without workers has no parent for a report to reach.
        if let Some(scope) = s.as_ref() {
            scope.report_error(error);
        }
        Ok(Value::Undefined)
    }))?;
    Ok(())
}

// ---- MessagePort ------------------------------------------------------------

/// Ops behind `MessagePort`, routed through the [`PortHub`].
///
/// Ungated, like `BroadcastChannel`: a port carries no authority, and an agent
/// only ever receives one from something that already held it. With no hub the
/// prelude keeps its agent-local ports, which is all an embedder without
/// workers could use anyway.
pub(crate) fn install_ports(
    engine: &mut dyn Engine,
    hub: Option<Arc<dyn es_runtime_providers::PortHub>>,
) -> Result<()> {
    let present = hub.is_some();
    engine.register_op(OpDecl::sync("port_available", move |_args| {
        Ok(Value::Bool(present))
    }))?;

    // Sync: `new MessageChannel()` is synchronous in the specification, and
    // allocating two queues has nothing to await.
    let h = hub.clone();
    engine.register_op(OpDecl::sync("port_create", move |_args| {
        let (a, b) = require_ports(&h)?.create().map_err(map_err)?;
        Ok(Value::Array(vec![
            Value::Number(a as f64),
            Value::Number(b as f64),
        ]))
    }))?;

    // Sync too, and for a stronger reason: `postMessage` must be ordered with
    // respect to later ones, which an async op's scheduling would not
    // guarantee.
    let h = hub.clone();
    engine.register_op(OpDecl::sync("port_post", move |args| {
        let id = arg_u64(&args, 0);
        let message = arg_message(&args, 1);
        require_ports(&h)?.post(id, message).map_err(map_err)?;
        Ok(Value::Undefined)
    }))?;

    let h = hub.clone();
    engine.register_op(
        OpDecl::r#async("port_recv", move |args| {
            let h = h.clone();
            let id = arg_u64(&args, 0);
            Box::pin(async move {
                Ok(match require_ports(&h)?.recv(id).await.map_err(map_err)? {
                    Some(bytes) => deliver(bytes),
                    None => Value::Null,
                })
            })
        })
        // Unref'd: an open port must not, by itself, keep the process running.
        // `new MessageChannel()` with an `onmessage` is ordinary code, and
        // before ports were host-backed it exited cleanly; a pump that counted
        // as work would turn every such program into one that hangs.
        //
        // Nothing is lost by it. A port whose peer is in this agent can only
        // receive if this agent runs code, so waiting on it with the loop
        // otherwise idle is provably futile. A port whose peer is in *another*
        // agent is held open by that agent instead — the worker keeps the
        // process alive, and this pump resolves whenever it posts.
        .unref(),
    )?;

    let h = hub.clone();
    engine.register_op(OpDecl::sync("port_detach", move |args| {
        let id = arg_u64(&args, 0);
        if let Some(hub) = h.as_ref() {
            hub.detach_reader(id);
        }
        Ok(Value::Undefined)
    }))?;

    let h = hub;
    engine.register_op(OpDecl::sync("port_close", move |args| {
        let id = arg_u64(&args, 0);
        if let Some(hub) = h.as_ref() {
            hub.close(id);
        }
        Ok(Value::Undefined)
    }))?;
    Ok(())
}

fn require_ports(
    hub: &Option<Arc<dyn es_runtime_providers::PortHub>>,
) -> std::result::Result<Arc<dyn es_runtime_providers::PortHub>, OpError> {
    hub.clone().ok_or_else(|| {
        OpError::new(
            ExceptionClass::Error,
            "MessagePort cannot be transferred (no PortHub configured)",
        )
        .with_code(ErrorCode::ProviderUnavailable)
    })
}

// ---- BroadcastChannel -------------------------------------------------------

/// Ops behind `BroadcastChannel`, routed through the [`BroadcastHub`].
///
/// Ungated, as the interface always has been: a channel reaches only agents
/// this runtime started, and carries a payload the sender could already build.
/// With no hub installed the prelude keeps its agent-local delivery, which is
/// what an embedder gets when it has no workers either.
pub(crate) fn install_broadcast(
    engine: &mut dyn Engine,
    hub: Option<Arc<dyn es_runtime_providers::BroadcastHub>>,
    inventory: &crate::handles::Inventory,
) -> Result<()> {
    // Sync, and the prelude's test for whether cross-agent delivery exists.
    let present = hub.is_some();
    engine.register_op(OpDecl::sync("broadcast_available", move |_args| {
        Ok(Value::Bool(present))
    }))?;

    // Sync, like `port_create` and for the same reason: `new BroadcastChannel()`
    // joins the channel as it is constructed, so there must be no window in
    // which a channel misses what the next line posts.
    // The subscriptions this agent holds. The hub is process-wide — that is what
    // makes a BroadcastChannel reach other agents — so the subscription id is
    // the only thing distinguishing "my channel" from "yours" (D50).
    let subscriptions = inventory.track(crate::handles::Handles::new("BroadcastChannel"));

    let h = hub.clone();
    let owned = subscriptions.clone();
    engine.register_op(OpDecl::sync("broadcast_subscribe", move |args| {
        let name = arg_str(&args, 0);
        let id = require_hub(&h)?.subscribe(name).map_err(map_err)?;
        Ok(Value::Number(owned.own(id) as f64))
    }))?;

    let h = hub.clone();
    let owned = subscriptions.clone();
    engine.register_op(OpDecl::r#async("broadcast_publish", move |args| {
        let h = h.clone();
        let owned = owned.clone();
        let id = arg_u64(&args, 0);
        let message = arg_message(&args, 1);
        Box::pin(async move {
            let id = owned.check(id)?;
            require_hub(&h)?
                .publish(id, message)
                .await
                .map_err(map_err)?;
            Ok(Value::Undefined)
        })
    }))?;

    let h = hub.clone();
    engine.register_op(
        OpDecl::r#async("broadcast_recv_next", move |args| {
            let h = h.clone();
            let _ = args;
            Box::pin(async move {
                // One receive for the agent, not one per channel: the order
                // messages come back in *is* the delivery order, and the id
                // says which channel each is for.
                Ok(match require_hub(&h)?.recv_next().await.map_err(map_err)? {
                    Some((id, bytes)) => envelope_id(id, deliver(bytes)),
                    None => Value::Null,
                })
            })
        })
        // Unref'd, for the same reason as `port_recv`: an open BroadcastChannel
        // is not a reason for the process to keep running. A live worker that
        // might still post to it is.
        .unref(),
    )?;

    // `broadcast_recv_next` needs no check: it takes no id, and the hub answers
    // it from the calling thread's own subscriptions.
    let h = hub;
    let owned = subscriptions;
    engine.register_op(OpDecl::r#async("broadcast_close", move |args| {
        let h = h.clone();
        let owned = owned.clone();
        let id = arg_u64(&args, 0);
        Box::pin(async move {
            let id = owned.check_and_release(id)?;
            if let Some(hub) = h.as_ref() {
                hub.close(id).await.map_err(map_err)?;
            }
            Ok(Value::Undefined)
        })
    }))?;
    Ok(())
}

fn require_hub(
    hub: &Option<Arc<dyn es_runtime_providers::BroadcastHub>>,
) -> std::result::Result<Arc<dyn es_runtime_providers::BroadcastHub>, OpError> {
    hub.clone().ok_or_else(|| {
        OpError::new(
            ExceptionClass::Error,
            "BroadcastChannel cannot reach other agents (no BroadcastHub configured)",
        )
        .with_code(ErrorCode::ProviderUnavailable)
    })
}

// ---- shared -----------------------------------------------------------------

/// A `{ id, data }` envelope: which subscription a broadcast is for.
fn envelope_id(id: u64, data: Value) -> Value {
    Value::Object(vec![
        ("id".to_string(), Value::Number(id as f64)),
        ("data".to_string(), data),
    ])
}

/// The `data` half of an `error` envelope: a failure in the pieces the
/// prelude rebuilds an `ErrorEvent` — and a real `Error` — out of.
fn failure(error: UncaughtError) -> Value {
    Value::Object(vec![
        ("name".to_string(), Value::String(error.name)),
        ("message".to_string(), Value::String(error.message)),
        ("stack".to_string(), Value::String(error.stack)),
        ("filename".to_string(), Value::String(error.filename)),
        ("lineno".to_string(), Value::Number(f64::from(error.lineno))),
        ("colno".to_string(), Value::Number(f64::from(error.colno))),
    ])
}

/// A `{ type, data }` envelope the prelude's pump dispatches on.
fn envelope(kind: &str, data: Value) -> Value {
    Value::Object(vec![
        ("type".to_string(), Value::String(kind.to_string())),
        ("data".to_string(), data),
    ])
}

fn arg_str(args: &[Value], i: usize) -> String {
    args.get(i)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn arg_u64(args: &[Value], i: usize) -> u64 {
    args.get(i).and_then(Value::as_number).unwrap_or(0.0) as u64
}

/// A structured-clone message from JS, with a hold on any shared memory it
/// carries (D269) for as long as it is in transit.
fn arg_message(args: &[Value], i: usize) -> Message {
    let bytes = arg_bytes(args, i);
    let keep = es_runtime_engine::shared::keep(&bytes);
    Message { bytes, keep }
}

/// A received message as an op result. Its hold is pinned until the bytes
/// become a JS `Uint8Array`, which takes a hold of its own.
fn deliver(message: Message) -> Value {
    es_runtime_engine::shared::pin(&message.bytes, message.keep);
    Value::Bytes(message.bytes)
}

fn arg_bytes(args: &[Value], i: usize) -> Vec<u8> {
    args.get(i)
        .and_then(Value::as_bytes)
        .map(<[u8]>::to_vec)
        .unwrap_or_default()
}

/// Reads `[[name, value], …]` — the shape `new Worker(url, { env })` sends.
/// Absent or null is `None`; an empty list is a worker handed no environment.
fn arg_pairs(args: &[Value], i: usize) -> Option<Vec<(String, String)>> {
    let Some(Value::Array(items)) = args.get(i) else {
        return None;
    };
    Some(
        items
            .iter()
            .filter_map(|item| match item {
                Value::Array(pair) if pair.len() == 2 => {
                    Some((pair[0].as_str()?.to_string(), pair[1].as_str()?.to_string()))
                }
                _ => None,
            })
            .collect(),
    )
}

fn arg_str_vec(args: &[Value], i: usize) -> Vec<String> {
    match args.get(i) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

fn require(
    host: &Option<Arc<dyn WorkerHost>>,
) -> std::result::Result<Arc<dyn WorkerHost>, OpError> {
    host.clone().ok_or_else(|| {
        OpError::new(
            ExceptionClass::Error,
            "Worker is unavailable (no WorkerHost configured)",
        )
        .with_code(ErrorCode::ProviderUnavailable)
    })
}

fn require_scope(
    scope: &Option<Arc<dyn WorkerScope>>,
) -> std::result::Result<Arc<dyn WorkerScope>, OpError> {
    scope.clone().ok_or_else(|| {
        OpError::new(ExceptionClass::Error, "not running inside a worker")
            .with_code(ErrorCode::ProviderUnavailable)
    })
}

fn map_err(e: ProviderError) -> OpError {
    OpError::new(e.exception_class(), e.exception_message()).with_code_opt(e.code())
}

#[cfg(test)]
mod tests {
    use super::*;
    use es_runtime_common::Limits;

    const MB: usize = 1024 * 1024;

    const MIB: u64 = 1024 * 1024;

    /// D250: 90% of a 1 GiB limit is ~921 MiB, so 230 isolates at 4 MiB fit
    /// and 231 do not; those already waiting count towards it.
    #[test]
    fn prepare_is_refused_only_past_its_share_of_the_limit() {
        let limit = 1024 * MIB;
        assert!(check_prepare_fits(0, 230, limit).is_ok());
        let err = check_prepare_fits(0, 231, limit).unwrap_err();
        assert!(err.to_string().contains("at most 230 fit"), "{err}");
        assert!(check_prepare_fits(200, 30, limit).is_ok());
        assert!(check_prepare_fits(200, 31, limit).is_err());
    }

    #[test]
    fn with_no_readable_limit_nothing_is_refused() {
        assert!(check_prepare_fits(0, 1_000_000, 0).is_ok());
    }

    fn spec_with_cpu(cpu_time_ms: u64) -> WorkerSpec {
        isolate_spec(
            "isolate:test".into(),
            String::new(),
            String::new(),
            Limits::default(),
            0,
            cpu_time_ms,
        )
        .expect("a spec with no memory request")
    }

    /// An isolate asked for more than its parent's ceiling is told it is an
    /// isolate: the check is shared with `Worker`, and named it "a worker".
    #[test]
    fn an_isolate_over_its_parents_ceiling_is_named_an_isolate() {
        let parent = Limits::default().with_heap_limit_bytes(32 * MB);
        let err = isolate_limits(parent, 64).expect_err("64MB is over 32MB");
        assert!(err.to_string().starts_with("an isolate cannot"), "{err}");
        let err = worker_limits(parent, 64, "a worker").expect_err("64MB is over 32MB");
        assert!(err.to_string().starts_with("a worker cannot"), "{err}");
    }

    /// D237: an isolate that asks for no budget still gets one, because its
    /// pool thread is shared and an unbounded turn would starve the others.
    #[test]
    fn an_isolate_with_no_cpu_time_gets_the_default_budget() {
        assert_eq!(
            spec_with_cpu(0).cpu_time_ms,
            Some(DEFAULT_ISOLATE_CPU_TIME_MS)
        );
    }

    /// A budget asked for is kept as asked — above the default too, since a
    /// program may raise the bound, only never remove it.
    #[test]
    fn an_isolate_keeps_the_cpu_time_it_asks_for() {
        assert_eq!(spec_with_cpu(50).cpu_time_ms, Some(50));
        assert_eq!(spec_with_cpu(60_000).cpu_time_ms, Some(60_000));
    }

    /// The bug this replaced: a worker took a fresh `Limits::default()`, so an
    /// embedder that had tightened its own runtime handed out 256 MiB agents to
    /// anything holding `workers`.
    #[test]
    fn a_worker_inherits_its_parents_ceiling() {
        let parent = Limits::default().with_heap_limit_bytes(32 * MB);
        let child = worker_limits(parent, 0, "a worker").expect("no request to refuse");
        assert_eq!(child.heap_limit_bytes, Some(32 * MB));
    }

    /// A worker owns its thread, so `Atomics.wait` parks only itself. That is
    /// the one field a worker does *not* inherit.
    #[test]
    fn a_worker_may_block_even_though_its_parent_may_not() {
        let parent = Limits::default();
        assert!(!parent.can_block);
        assert!(
            worker_limits(parent, 0, "a worker")
                .expect("no request")
                .can_block
        );
    }

    #[test]
    fn a_smaller_request_is_honoured() {
        let parent = Limits::default().with_heap_limit_bytes(256 * MB);
        let child = worker_limits(parent, 64, "a worker").expect("64MB is under 256MB");
        assert_eq!(child.heap_limit_bytes, Some(64 * MB));
        // Its `ArrayBuffer`s are held to the same ceiling (D261).
        assert_eq!(child.buffer_limit_bytes, Some(64 * MB));
        // Asking for nothing leaves the parent's limits as they were.
        let inherited = worker_limits(parent, 0, "a worker").expect("no request");
        assert_eq!(inherited.buffer_limit_bytes, parent.buffer_limit_bytes);
    }

    /// Narrowing only — the rule `permissions` already follows.
    #[test]
    fn a_larger_request_is_refused() {
        let parent = Limits::default().with_heap_limit_bytes(64 * MB);
        let err = worker_limits(parent, 256, "a worker").expect_err("256MB is over 64MB");
        assert!(err.to_string().contains("asked for 256MB"), "{err}");
        assert!(err.to_string().contains("is 64MB"), "{err}");
    }

    /// A parent sized from the host has no fixed number to compare against, so
    /// naming one is a narrowing by construction rather than a widening.
    #[test]
    fn any_request_narrows_a_host_sized_parent() {
        let parent = Limits::default().with_system_heap_limit();
        let child = worker_limits(parent, 512, "a worker").expect("nothing to exceed");
        assert_eq!(child.heap_limit_bytes, Some(512 * MB));
    }
}
