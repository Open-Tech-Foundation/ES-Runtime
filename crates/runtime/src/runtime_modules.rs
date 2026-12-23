//! The `runtime:` built-in module namespace (DECISIONS D24).
//!
//! `runtime:<name>` specifiers are served by the runtime itself — not the
//! injected [`ModuleLoader`](es_runtime_providers::ModuleLoader) — so the
//! standard library exists regardless of which loader (or none) an embedder
//! installs, and never touches the filesystem. Each entry is a baked ES module
//! source (like the prelude, but imported as a module) that calls
//! capability-gated ops. Loading and dedup go through the normal module
//! pipeline; the capability check lives in the ops, not here.

/// Every `runtime:` built-in specifier. Kept beside [`source`] so a new module
/// added to one and forgotten in the other is a test failure, not a gap in the
/// "imports never need a capability" guarantee (D26/D38).
#[cfg(test)]
pub(crate) const NAMES: [&str; 18] = [
    "runtime:context",
    "runtime:diagnostics",
    "runtime:process",
    "runtime:path",
    "runtime:fs",
    "runtime:db",
    "runtime:net",
    "runtime:http",
    "runtime:websocket",
    "runtime:serialization",
    "runtime:hashing",
    "runtime:images",
    "runtime:pdf",
    "runtime:archive",
    "runtime:system",
    "runtime:wasi",
    "runtime:workers",
    "runtime:queue",
];

/// The baked source for a `runtime:` built-in module, or `None` if the
/// specifier is not a known built-in.
pub(crate) fn source(specifier: &str) -> Option<&'static str> {
    match specifier {
        "runtime:context" => Some(include_str!("runtime_modules/context.js")),
        "runtime:diagnostics" => Some(include_str!("runtime_modules/diagnostics.js")),
        "runtime:process" => Some(include_str!("runtime_modules/process.js")),
        "runtime:path" => Some(include_str!("runtime_modules/path.js")),
        "runtime:fs" => Some(include_str!("runtime_modules/fs.js")),
        // The built-in PostgreSQL, MySQL (D147) and MongoDB (D186) drivers
        // live in files of their own and share the module's scope, appended in
        // that order.
        "runtime:db" => Some(concat!(
            include_str!("runtime_modules/db.js"),
            include_str!("runtime_modules/db_postgres.js"),
            include_str!("runtime_modules/db_mysql.js"),
            include_str!("runtime_modules/db_mongodb.js")
        )),
        "runtime:net" => Some(include_str!("runtime_modules/net.js")),
        "runtime:http" => Some(include_str!("runtime_modules/http.js")),
        "runtime:websocket" => Some(include_str!("runtime_modules/websocket.js")),
        "runtime:serialization" => Some(include_str!("runtime_modules/serialization.js")),
        "runtime:hashing" => Some(include_str!("runtime_modules/hashing.js")),
        "runtime:images" => Some(include_str!("runtime_modules/images.js")),
        "runtime:pdf" => Some(include_str!("runtime_modules/pdf.js")),
        "runtime:archive" => Some(include_str!("runtime_modules/archive.js")),
        "runtime:system" => Some(include_str!("runtime_modules/system.js")),
        "runtime:wasi" => Some(include_str!("runtime_modules/wasi.js")),
        // `Isolate` (D227) shares the module's scope, appended after the
        // durable workers.
        "runtime:workers" => Some(concat!(
            include_str!("runtime_modules/workers.js"),
            include_str!("runtime_modules/isolate.js")
        )),
        // The schedules (D305) share the module's scope.
        "runtime:queue" => Some(concat!(
            include_str!("runtime_modules/queue.js"),
            include_str!("runtime_modules/queue_schedule.js")
        )),
        _ => None,
    }
}

/// [`source`] as an `Isolate` sees it (D227): the same modules, except that
/// `runtime:workers` is the light one — `host`, and nothing that reaches out.
/// The full module would import `runtime:db`, `runtime:fs` and the durable
/// workers into every isolate that only wanted `host`, and none of it could
/// run there.
pub(crate) fn isolate_source(specifier: &str) -> Option<&'static str> {
    match specifier {
        "runtime:workers" => Some(include_str!("runtime_modules/workers_in_isolate.js")),
        _ => source(specifier),
    }
}

/// Whether `specifier` names the `runtime:` built-in scheme.
pub(crate) fn is_builtin_scheme(specifier: &str) -> bool {
    specifier.starts_with("runtime:")
}
