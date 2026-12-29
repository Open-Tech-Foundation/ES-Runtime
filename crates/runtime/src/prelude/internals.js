// Internal slot keys and shared state used *between* prelude fragments (SPEC §4).
//
// Each fragment is a separate IIFE, so a fragment-local `Symbol()` is genuinely
// unreachable from guest code and is the right choice for anything one fragment
// uses on its own. The three keys here are the exceptions — slots one fragment
// defines and another has to read:
//
//   bytes   Blob's backing Uint8Array   — blob.js  → fetch.js, structured-clone.js
//   encode  FormData multipart encoder  — blob.js  → fetch.js
//   parts   Response's synchronous parts — fetch.js → runtime_modules/http.js
//   fileBody a runtime:fs file as a body — runtime_modules/fs.js → fetch.js
//   hostHeaders  build Headers from host-validated pairs — fetch.js → runtime_modules/http.js
//
// Plus shared state:
//
//   blobURLs   the object-URL store — blob.js registers, fetch.js resolves
//   hostCodecs the structured-clone codec table — see `hostClone` below
//
// `parts` is why this object survives rather than being deleted once the
// prelude has run: `runtime:http` is imported lazily, long after, and must be
// able to read the slot then.
//
// This binding is locked in harden.js the same way `__ops` is, and carries the
// same caveat: it is defense-in-depth for the JS surface, not the security
// boundary. Nothing here grants a capability — the op table and capability set
// live in the engine's Rust `OpState`, where guest code cannot reach them. What
// it buys is a clean WebIDL surface: these slots no longer appear as named
// members of a public prototype, where `Object.getOwnPropertyNames` and any
// enumeration of the interface would report them.
(() => {
  "use strict";
  Object.defineProperty(globalThis, "__internal", {
    value: Object.freeze({
      bytes: Symbol("Blob bytes"),
      encode: Symbol("FormData encode"),
      parts: Symbol("Response parts"),
      // Tags a `runtime:fs` file handle as a body: the method returns its path.
      // A response built from one keeps the path rather than the bytes, so
      // `serve` can send the file without the bytes ever entering JS (D145).
      fileBody: Symbol("file body"),
      hostHeaders: Symbol("headers from the host"),
      // href -> Blob, for URL.createObjectURL. Entries live until revoked;
      // there is no document unload to clear them.
      blobURLs: new Map(),

      // What `launch.js` runs in each isolate before any other code, set by
      // wasm.js and worker.js and emptied by the call.
      launch: { wasm: null, worker: null },

      // Structured clone's host-object seam. V8's serializer knows JS types,
      // not ours — Blob, File, DOMException, MessagePort — so those declare a
      // codec here and tag their prototype with `hostClone`.
      //
      // A *registered* symbol, because the engine names the same one from Rust
      // (`Symbol.for`, not a fresh `Symbol()`): the serializer's per-object test
      // is then a single property lookup in Rust rather than a call back into
      // JS for every object in the graph. The value is the codec's tag.
      //
      // Forging the tag on an arbitrary object gains nothing: the worst it can
      // do is miss the codec table and raise DataCloneError.
      hostClone: Symbol.for("es-runtime.hostClone"),
      // tag -> { write(object) -> Uint8Array, read(bytes) -> object }
      hostCodecs: new Map(),

      // The ports named in the transfer list of the serialization currently
      // running. The MessagePort codec consults it to tell a *transferred* port
      // from a *cloned* one: the spec allows the first and refuses the second,
      // and by the time the codec sees the object that is the only difference
      // between them.
      transferringPorts: new Set(),
      // The same, for streams: a ReadableStream/WritableStream/TransformStream
      // may be transferred and may not be cloned, and by the time the codec
      // runs the transfer list is the only thing that distinguishes them.
      transferringStreams: new Set(),
      // The one normalization of a body-stream chunk to bytes, shared by every
      // place that drains one: `Response`/`Request` body consumption and the
      // `fetch` upload pump (fetch.js), and the `serve` download pump
      // (runtime_modules/http.js).
      //
      // It lives here because it used to be written out at each of those sites
      // and one copy was wrong: body consumption sized chunks by `.length`,
      // which is an element count rather than a byte count, and never checked
      // the type at all. A string chunk was accepted and `Uint8Array.set`
      // coerced each character to `NaN`, so `new Response(stream).text()`
      // returned that many NUL bytes; a `Uint32Array` reported a quarter of its
      // bytes; a bare `ArrayBuffer` has no `.length` at all and silently became
      // empty. Three copies is how they drifted, so now there is one.
      //
      // A view or an `ArrayBuffer` is accepted and converted rather than
      // refused. Fetch says a body stream yields `Uint8Array` and Node and Deno
      // hold to that, but the upload pump here has always taken any
      // `BufferSource`, and a chunk that works going out and throws coming back
      // would be the more surprising rule. Anything that is not bytes at all
      // throws, as it does in all three.
      toBodyChunk(value) {
        if (value instanceof Uint8Array) return value;
        if (ArrayBuffer.isView(value)) {
          return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
        }
        if (value instanceof ArrayBuffer) return new Uint8Array(value);
        throw new TypeError("ReadableStream body must yield Uint8Array chunks");
      },

      // channel.js's "you have been transferred away" hook, called by
      // structured-clone.js once serialization has succeeded.
      portDetach: Symbol("MessagePort detach"),
      // Marks an event as fired by the platform rather than by script, which is
      // what `Event.isTrusted` reports. Guest code cannot reach the symbol, so
      // it cannot forge the flag — the point of the attribute.
      trustEvent: Symbol("Event isTrusted"),
      // Shared framing helper, filled in by structured-clone.js. Declared here
      // because the freeze below is shallow: a slot present at freeze time can
      // still be populated, where a new property on `__internal` could not.
      hostCodec: {},
      // structured-clone.js fills in `transfer.serialize`, the shared
      // transfer-list reading used by structuredClone, Worker.postMessage and
      // MessagePort.postMessage. An object for the same reason as `hostCodec`:
      // the freeze below is shallow, so a slot present now can be populated,
      // where a new property on `__internal` could not.
      transfer: {},
      // worker.js fills in `unclaimed(error)`: what to do with a failure no
      // listener took responsibility for. Only a worker installs one — it
      // reports the failure to its parent and ends the agent — and returning
      // true is how it says the failure has been dealt with, which is what
      // keeps `reportError` from also writing it to this agent's console.
      // An object for the same reason as `hostCodec`: the freeze below is
      // shallow, so a slot present now can still be populated.
      failure: {},
      // channel.js fills these in: `adopt(id)` wraps a transferred port id in a
      // MessagePort, `idOf(port)` reads one back. Transferable streams need
      // both — a stream is transferred *as* a port pair — and they cannot reach
      // channel.js's own constructor symbol.
      ports: {},
      // runtime:context fills in `scope(traceId, kind, fn)` and `checkTraceId`,
      // and only once that module has been loaded. runtime:http reads them to
      // give each inbound request its own trace, rather than importing
      // runtime:context — an import would switch on the engine's promise hook
      // for every server in the runtime, including the many whose programs
      // never read a context. An object for the same reason as `hostCodec`: the
      // freeze below is shallow, so a slot present now can still be populated.
      context: {},
      // runtime:diagnostics fills in `openSpan(name, attributes)`, and only once
      // that module has been loaded. runtime:http uses it to open one span per
      // request — the root of that request's trace — without importing the
      // module, for the same reason it does not import runtime:context.
      diagnostics: {},
    }),
    writable: false,
    enumerable: false,
    configurable: false,
  });
})();
