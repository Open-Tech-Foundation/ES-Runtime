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
macro_rules! fragment {
    ($file:literal) => {
        concat!(
            include_str!(concat!("prelude/", $file)),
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
        include_str!("prelude/base64.js"),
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
        // Hardening last: every global + host op must already be in place.
        fragment!("harden.js"),
    ]
    .iter()
    .map(|fragment| fragment.replace(VERSION_TOKEN, env!("CARGO_PKG_VERSION")))
    .collect()
}

/// Prelude fragments that must run per-launch rather than being snapshot-baked.
///
/// A V8 snapshot-creator isolate does not expose `WebAssembly` on its global, so
/// `wasm.js` would find nothing to wrap at build time and its work would be
/// missing from every restored context. It runs after [`source`] — on the fresh
/// path directly, on the restored path against the deserialized context — where
/// the namespace and the engine's `__wasm_pending` builtin are both present.
/// `worker.js` is here for a different reason: which half of it installs
/// depends on whether *this* isolate is a worker, which the snapshot cannot
/// know — one blob is restored into both the agent driving the process and
/// every worker agent. It asks `__ops.worker_scope_info()` at launch instead.
pub(crate) fn post_snapshot_source() -> [&'static str; 2] {
    [fragment!("wasm.js"), fragment!("worker.js")]
}
