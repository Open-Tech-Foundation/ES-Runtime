//! Assembly of the JS prelude (DECISIONS.md D8).
//!
//! Pure-JS web APIs ship as a prelude. D8 bakes it into a V8 startup snapshot;
//! for Phase 4 it is evaluated at runtime construction instead — identical
//! behavior, just slower context creation — with snapshot-baking landing in
//! Phase 8 (SPEC.md §6.8). Each fragment is a self-contained IIFE that installs
//! its globals on `globalThis`, using the host ops under `globalThis.__ops`.

/// The token `navigator.js` carries in place of the runtime's version, filled
/// in below so `navigator.userAgent` cannot drift from the binary reporting it.
const VERSION_TOKEN: &str = "__ES_RUNTIME_VERSION__";

/// A prelude fragment as its own script, named for stack traces: a frame in it
/// reads `runtime:prelude/worker.js:12:5`, not a line of `<anonymous>` — the
/// whole prelude concatenated, where the number pointed at nothing a reader
/// could find.
///
/// What is embedded is the file without its comments, as the build script wrote
/// it (DECISIONS.md D306); lines and columns are the file's own.
macro_rules! fragment {
    ($file:literal) => {
        concat!(
            include_str!(concat!(env!("OUT_DIR"), "/js/prelude/", $file)),
            "\n//# sourceURL=runtime:prelude/",
            $file,
            "\n"
        )
    };
}

/// The prelude, one script per fragment, in load order. `console` first so
/// later fragments (e.g. `globals`' `reportError`) can route through it.
pub(crate) fn source() -> Vec<String> {
    [
        // Internal slot keys first: later fragments capture them at load time.
        fragment!("internals.js"),
        // DOMException next: later fragments throw it.
        fragment!("dom-exception.js"),
        // console before globals: reportError routes through it.
        fragment!("console.js"),
        fragment!("performance.js"),
        fragment!("navigator.js"),
        // prompt/confirm/alert (D143): host ops only, nothing from later fragments.
        fragment!("prompt.js"),
        fragment!("globals.js"),
        fragment!("encoding.js"),
        fragment!("base64.js"),
        fragment!("structured-clone.js"),
        fragment!("url.js"),
        fragment!("urlpattern.js"),
        // events before abort: AbortSignal extends EventTarget.
        fragment!("events.js"),
        fragment!("abort.js"),
        // messaging needs EventTarget + MessageEvent (events) and structuredClone.
        fragment!("channel.js"),
        fragment!("streams.js"),
        // Transferable streams: needs the stream classes above, and the port
        // operations channel.js published.
        fragment!("transferable-streams.js"),
        // encoding streams need TransformStream + TextEncoder/TextDecoder.
        fragment!("encoding-streams.js"),
        // compression streams need TransformStream.
        fragment!("compression-streams.js"),
        // fetch family: blob before fetch (fetch bodies may be Blob/FormData).
        fragment!("blob.js"),
        fragment!("fetch.js"),
        // WebSocket (DECISIONS D29): needs events (MessageEvent/CloseEvent),
        // Blob, URL, DOMException — all installed above.
        fragment!("websocket.js"),
        fragment!("crypto.js"),
        // These two define what `launch.js` finishes: half of each depends on
        // the isolate it runs in.
        fragment!("wasm.js"),
        fragment!("worker.js"),
        // Hardening last: every global + host op must already be in place.
        fragment!("harden.js"),
    ]
    .iter()
    .map(|fragment| fragment.replace(VERSION_TOKEN, env!("CARGO_PKG_VERSION")))
    .collect()
}

/// The prelude's last step, run in every isolate and never baked: what depends
/// on which isolate this is.
///
/// `wasm.js` wraps the `WebAssembly` namespace, which an isolate that is building
/// a snapshot does not have. `worker.js` installs a worker's global scope, and
/// one snapshot is restored into the agent driving the process and into every
/// worker. Both are defined in the snapshot, as functions on `__internal.launch`;
/// this calls them and takes them away before any other code runs.
pub(crate) fn launch_source() -> &'static str {
    fragment!("launch.js")
}

/// Ordinary use of the most common web APIs, run while the snapshot is built.
///
/// V8 compiles a function when it is first called, and a snapshot keeps what was
/// compiled. Without this every process compiled `Response`, `Headers` and `URL`
/// from source on first use. Only for a snapshot: elsewhere it would be the cost
/// it is there to save.
pub(crate) fn warm_up_source() -> &'static str {
    fragment!("warm-up.js")
}
