//! The `runtime:` built-in module namespace (DECISIONS D24).
//!
//! `runtime:<name>` specifiers are served by the runtime itself — not the
//! injected [`ModuleLoader`](es_runtime_providers::ModuleLoader) — so the
//! standard library exists regardless of which loader (or none) an embedder
//! installs, and never touches the filesystem. Each entry is a baked ES module
//! source (like the prelude, but imported as a module) that calls
//! capability-gated ops. Loading and dedup go through the normal module
//! pipeline; the capability check lives in the ops, not here.

/// A module's source as the build script wrote it: `runtime_modules/$file`
/// without its comments (DECISIONS.md D306).
macro_rules! module {
    ($file:literal) => {
        include_str!(concat!(env!("OUT_DIR"), "/js/runtime_modules/", $file))
    };
}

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
        "runtime:context" => Some(module!("context.js")),
        "runtime:diagnostics" => Some(module!("diagnostics.js")),
        "runtime:process" => Some(module!("process.js")),
        "runtime:path" => Some(module!("path.js")),
        "runtime:fs" => Some(module!("fs.js")),
        // The built-in PostgreSQL, MySQL (D147) and MongoDB (D186) drivers
        // live in files of their own and share the module's scope, appended in
        // that order.
        "runtime:db" => Some(concat!(
            module!("db.js"),
            module!("db_postgres.js"),
            module!("db_mysql.js"),
            module!("db_mongodb.js")
        )),
        "runtime:net" => Some(module!("net.js")),
        "runtime:http" => Some(module!("http.js")),
        "runtime:websocket" => Some(module!("websocket.js")),
        "runtime:serialization" => Some(module!("serialization.js")),
        "runtime:hashing" => Some(module!("hashing.js")),
        "runtime:images" => Some(module!("images.js")),
        "runtime:pdf" => Some(module!("pdf.js")),
        "runtime:archive" => Some(module!("archive.js")),
        "runtime:system" => Some(module!("system.js")),
        "runtime:wasi" => Some(module!("wasi.js")),
        // `Isolate` (D227) shares the module's scope, appended after the
        // durable workers.
        "runtime:workers" => Some(concat!(module!("workers.js"), module!("isolate.js"))),
        // The schedules (D305) share the module's scope.
        "runtime:queue" => Some(concat!(module!("queue.js"), module!("queue_schedule.js"))),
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
        "runtime:workers" => Some(module!("workers_in_isolate.js")),
        _ => source(specifier),
    }
}

/// Whether `specifier` names the `runtime:` built-in scheme.
pub(crate) fn is_builtin_scheme(specifier: &str) -> bool {
    specifier.starts_with("runtime:")
}
