//! Host ops backing the pure-JS prelude — the "world-touching" parts that the
//! prelude calls through `globalThis.__ops` (ARCHITECTURE.md §4).
//!
//! Each op captures the provider it needs, so the prelude itself stays free of
//! host concerns. Pure-computation ops (encoding, URL — later increments) need
//! no provider; the ops here are the provider-backed ones for Phase 4.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use es_runtime_common::CapabilitySet;
use es_runtime_engine::{Engine, OpDecl, Value};
use es_runtime_providers::{Clock, Console, ConsoleLevel};

use crate::{HostProviders, Result};

/// Registers every built-in host op on `engine`.
///
/// `capabilities` is the runtime's live view of its own grants, shared with the
/// ops that report on it (`runtime:process` `permissions`, D38) so that a later
/// [`Runtime::set_capabilities`](crate::Runtime::set_capabilities) is reflected
/// without re-registering anything.
pub(crate) fn install(
    engine: &mut dyn Engine,
    providers: &HostProviders,
    capabilities: Rc<Cell<CapabilitySet>>,
    module_loader: crate::module_ops::LoaderSlot,
    entry_specifier: crate::EntrySlot,
    handle_refs: Rc<Cell<u32>>,
) -> Result<()> {
    // Every handle registry this agent builds, collected as they are built, so
    // `runtime:diagnostics`'s `inventory()` reads the same set D50's ownership
    // check does rather than a second list beside it.
    let inventory = crate::handles::Inventory::new();
    install_console(engine, providers.console())?;
    install_performance(engine, providers.clock())?;
    // Pure-computation ops (no provider): URL parsing, UTF-8 transcoding,
    // base64.
    crate::url_ops::install(engine)?;
    // import.meta.resolve for specifiers that need the loader (D41).
    crate::module_ops::install(engine, module_loader.clone())?;
    crate::urlpattern_ops::install(engine)?;
    crate::encoding_ops::install(engine)?;
    crate::base64_ops::install(engine)?;
    // Compression Streams ops (flate2), pure computation but stateful.
    crate::compression_ops::install(engine)?;
    // Networking ops, capability-gated on Net.
    crate::fetch_ops::install(engine, providers.net())?;
    // WebCrypto ops, backed by the Entropy provider + RustCrypto.
    crate::crypto_ops::install(engine, providers.entropy(), providers.task_spawner())?;
    // Elliptic-curve WebCrypto (ECDSA/ECDH), also Entropy-backed for key gen.
    crate::ec_ops::install(engine, providers.entropy(), providers.task_spawner())?;
    // Curve25519 WebCrypto (Ed25519 signatures, X25519 agreement). Needs no
    // entropy of its own: keys are built from Entropy bytes the prelude draws,
    // and Ed25519 signing is deterministic.
    crate::curve25519_ops::install(engine, providers.task_spawner())?;
    crate::pq_ops::install(engine, providers.task_spawner())?;
    // RSA WebCrypto (PKCS1-v1_5 / PSS / OAEP), Entropy-backed for key gen/salt.
    crate::rsa_ops::install(engine, providers.entropy(), providers.task_spawner())?;
    // runtime:process ops: state reads gated on Env, signals on Signals, and
    // `permissions` ungated (D38). `exit` halts via the interrupt handle.
    let interrupt = engine.interrupt_handle();
    crate::process_ops::install(
        engine,
        providers.process(),
        providers.signals(),
        interrupt,
        capabilities.clone(),
        match providers.worker_scope() {
            None => crate::process_ops::Agent::Main,
            Some(scope) if scope.is_isolate() => crate::process_ops::Agent::Isolate,
            Some(_) => crate::process_ops::Agent::Worker,
        },
        providers.clock(),
    )?;
    // runtime:fs ops, gated on FileRead / FileWrite, jailed by the provider.
    crate::db_ops::install(engine, providers.embedded_db(), &inventory)?;
    crate::fs_ops::install(engine, providers.file_system())?;
    crate::fs_ops::install_sync_checks(engine, providers.sync_file_system())?;
    // Synchronous filesystem ops for `runtime:wasi` (WASI's syscalls cannot
    // await); same FileRead / FileWrite gates as the async ops above.
    crate::wasi::install(engine, providers.sync_file_system(), &inventory)?;
    // runtime:net ops: connect (Net), listen (NetListen); read/write/accept by id.
    crate::net_ops::install(
        engine,
        providers.net_provider(),
        handle_refs.clone(),
        &inventory,
    )?;
    // The built-in PostgreSQL driver (D147): its protocol in Rust, reaching the
    // server through the same NetProvider `runtime:net` uses, gated on Net.
    crate::pg_ops::install(
        engine,
        providers.net_provider(),
        providers.entropy(),
        &inventory,
    )?;
    // The built-in MySQL driver (D147), the same way.
    crate::my_ops::install(
        engine,
        providers.net_provider(),
        providers.entropy(),
        &inventory,
    )?;
    // The built-in MongoDB driver (D186): its protocol and its pool in Rust.
    crate::mongo_ops::install(
        engine,
        providers.net_provider(),
        providers.entropy(),
        &inventory,
    )?;
    // The in-flight requests this agent has been handed (D50). Built here
    // rather than inside `http_ops` because `ws_ops` needs the same registry:
    // upgrading a request to a WebSocket is a use of that request, so it is
    // checked against the agent that was given it (D55).
    let requests = inventory.track(crate::handles::Handles::new("HTTP request"));
    // runtime:http ops: serve (NetListen); next_request/body_read/respond by id.
    crate::http_ops::install(
        engine,
        providers.http_server(),
        providers.file_system(),
        requests.clone(),
        &inventory,
    )?;
    // WebSocket global ops: connect (Net); send/recv/close by id (DECISIONS D29).
    // Also `ws_upgrade`, which joins the two server providers (D55).
    crate::ws_ops::install(
        engine,
        providers.web_socket(),
        providers.http_server(),
        requests,
        &inventory,
    )?;
    // runtime:system ops: spawn (Run); read/write/wait/kill by child id.
    crate::system_ops::install(engine, providers.commands(), &inventory)?;
    crate::serialization_ops::install(engine)?;
    // runtime:hashing ops: digests, incremental hashers, HMAC, password
    // hashing. Pure computation, so no capability and no provider (D57).
    crate::hashing_ops::install(engine, providers.task_spawner())?;
    // Signed and sealed cookies for runtime:http (D161). Pure computation; a
    // seal's nonce is drawn in JS, through the Entropy gate.
    crate::cookie_ops::install(engine)?;
    // CSRF tokens for runtime:http (D162). Pure; the nonce and the clock
    // reading come from JS.
    crate::csrf_ops::install(engine)?;
    // runtime:archive ops (D174): bytes in and out need nothing; extraction
    // writes under FileWrite, through the provider. A file source is read
    // through the synchronous filesystem so it can be streamed in bounded
    // chunks; the TaskSpawner only carries the metadata scans.
    crate::archive_ops::install(
        engine,
        providers.file_system(),
        providers.sync_file_system(),
        providers.task_spawner(),
    )?;
    // runtime:images ops (D159): bytes in and out need nothing; a file() source
    // is FileRead and a file() destination FileWrite, through the provider. The
    // work runs on the TaskSpawner, inline without one.
    crate::image_ops::install(engine, providers.file_system(), providers.task_spawner())?;
    // runtime:pdf ops (D190): bytes in and out need nothing; a file() source is
    // FileRead and a file() destination FileWrite. Encryption draws from the
    // Entropy provider; the work runs on the TaskSpawner, inline without one.
    crate::pdf_ops::install(
        engine,
        providers.file_system(),
        providers.entropy(),
        providers.task_spawner(),
    )?;
    // Isolates (D227) take the same grant and loader as workers, read after
    // the workers' install has taken its own.
    let capabilities_for_isolates = capabilities.clone();
    let module_loader_for_isolates = module_loader.clone();
    // Worker ops: spawn (Worker capability); post/recv/terminate by worker id.
    // The scope half is installed unconditionally but only *works* on a runtime
    // a WorkerHost built — that asymmetry is what tells the prelude which agent
    // it is running on.
    crate::worker_ops::install(
        engine,
        providers.workers(),
        providers.worker_scope(),
        capabilities,
        module_loader,
        entry_specifier,
        handle_refs,
        &inventory,
    )?;
    crate::worker_ops::install_isolates(
        engine,
        providers.isolates(),
        capabilities_for_isolates,
        module_loader_for_isolates,
        &inventory,
    )?;
    // BroadcastChannel's cross-agent delivery. Ungated; absent hub means the
    // prelude keeps agent-local delivery.
    crate::worker_ops::install_broadcast(engine, providers.broadcast(), &inventory)?;
    // MessagePort queues, so a port can be transferred between agents.
    crate::worker_ops::install_ports(engine, providers.ports())?;
    // runtime:diagnostics, last: it is handed the inventory every registry above
    // has now registered itself in, so what `inventory()` reports is the same
    // set D50's ownership check consults rather than a second list that could
    // drift from it (D89).
    crate::diagnostics_ops::install(engine, providers.clock(), inventory)?;
    Ok(())
}

/// `__ops.console(level, message)` → the [`Console`] sink. The prelude formats
/// arguments into `message`; the level is one of debug/info/log/warn/error.
fn install_console(engine: &mut dyn Engine, console: Arc<dyn Console>) -> Result<()> {
    let console_for_report = console.clone();
    engine.register_op(OpDecl::sync("console", move |args| {
        let level = match args.first().and_then(Value::as_str) {
            Some("debug") => ConsoleLevel::Debug,
            Some("info") => ConsoleLevel::Info,
            Some("warn") => ConsoleLevel::Warn,
            Some("error") => ConsoleLevel::Error,
            _ => ConsoleLevel::Log,
        };
        let message = args.get(1).and_then(Value::as_str).unwrap_or("");
        console.write(level, message);
        Ok(Value::Undefined)
    }))?;
    // `__ops.console_report(context, name, message, stack)`: an unhandled
    // error, as data, after the prelude has written it (D207).
    let reporter = console_for_report;
    engine.register_op(OpDecl::sync("console_report", move |args| {
        let text = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or("");
        reporter.report(&es_runtime_providers::ErrorReport {
            context: args.first().and_then(Value::as_str),
            name: text(1),
            message: text(2),
            stack: text(3),
        });
        Ok(Value::Undefined)
    }))?;
    Ok(())
}

/// `__ops.now()` → monotonic ms with sub-ms (µs) precision (`performance.now`);
/// `__ops.time_origin()` → the wall-clock ms captured at construction
/// (`performance.timeOrigin`).
fn install_performance(engine: &mut dyn Engine, clock: Arc<dyn Clock>) -> Result<()> {
    let now_clock = clock.clone();
    engine.register_op(OpDecl::typed("now", move || {
        Ok(now_clock.monotonic_micros() as f64 / 1_000.0)
    }))?;

    // timeOrigin is fixed at construction.
    let origin = clock.wall_ms() as f64;
    engine.register_op(OpDecl::typed("time_origin", move || Ok(origin)))?;
    Ok(())
}
