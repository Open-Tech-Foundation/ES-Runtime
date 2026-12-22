// Headers / Request / Response / Body / fetch (SPEC §2.9). Networking goes
// through the host `fetch` op (the NetTransport provider, capability-gated);
// response bodies stream via `fetch_body_read`. CORS/cache/redirect modes that
// only apply in browsers are out of scope for a server-side runtime.
(() => {
  "use strict";
  const ops = __ops;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  const BODY = Symbol("bodyState");
  // Fragment-local, so unreachable from guest code; the shared slots come from
  // __internal (see prelude/internals.js).
  const HEADER_LIST = Symbol("headerList");
  // The same list flattened — [name, value, …] — for `runtime:http`'s answer.
  const HEADER_FLAT = Symbol("headerFlat");
  const REQUEST_HEADERS = Symbol("requestHeaders");
  const BYTES = __internal.bytes;
  const ENCODE = __internal.encode;
  const PARTS = __internal.parts;
  const FILE_BODY = __internal.fileBody;
  // Closure-private marker: a Request built from an already-validated absolute
  // URL (the runtime:http server path) may skip re-parsing it. Not reachable
  // from guest code, so the public constructor's eager validation is unaffected.
  const TRUSTED_URL = Symbol("trustedUrl");
  // Closure-private marker for responses the runtime builds itself (a network
  // response, `Response.error()`): these are *internal* responses in Fetch
  // terms and are not subject to the constructor's status/body checks, which
  // only constrain what a script may construct.
  const INTERNAL_RESPONSE = Symbol("internalResponse");
  // fetch response → a promise of its trailers, for `trailersOf` (see
  // __responseTrailers). Held here, beside the Response, so they go when it
  // does: the host hands them over with the end of the body and keeps nothing.
  const responseTrailers = new WeakMap();
  // A response with no trailers, as the flat `[name, value, …]` list the host uses.
  const EMPTY_TRAILERS = Object.freeze([]);
  // Closure-private marker carrying a function that produces the request's
  // AbortSignal on first read (see Request#signalThunk). Only `__serverRequest`
  // can pass it, so guest code cannot install a thunk of its own.
  const LAZY_SIGNAL = Symbol("lazySignal");

  // Statuses that must not carry a body (Fetch: "null body status").
  const NULL_BODY_STATUS = new Set([101, 103, 204, 205, 304]);
  // Statuses `Response.redirect` accepts (Fetch: "redirect status").
  const REDIRECT_STATUS = new Set([301, 302, 303, 307, 308]);
  // The `RequestRedirect` WebIDL enumeration.
  const REDIRECT_MODES = new Set(["follow", "error", "manual"]);

  // ---- Headers ------------------------------------------------------------

  // A WebIDL iterable's iterator is its own interface: it must report
  // "[object Headers Iterator]" and inherit from %IteratorPrototype%, which a
  // bare generator object does not do.
  const ITER_GEN = Symbol("iterator generator");
  const ITERATOR_PROTOTYPE = Object.getPrototypeOf(
    Object.getPrototypeOf([][Symbol.iterator]()),
  );
  const HEADERS_ITERATOR_PROTOTYPE = Object.create(ITERATOR_PROTOTYPE, {
    [Symbol.toStringTag]: {
      value: "Headers Iterator",
      configurable: true,
    },
    next: {
      value() {
        return this[ITER_GEN].next();
      },
      writable: true,
      configurable: true,
    },
  });
  function headersIterator(generator) {
    const it = Object.create(HEADERS_ITERATOR_PROTOTYPE);
    Object.defineProperty(it, ITER_GEN, { value: generator });
    return it;
  }


  function normalizeName(name) {
    const n = String(name);
    if (!/^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/.test(n)) {
      throw new TypeError(`Invalid header name: "${n}"`);
    }
    return n.toLowerCase();
  }
  // HTTP whitespace (Fetch): tab, LF, CR, space.
  function isHttpSpace(c) {
    return c === 0x20 || c === 0x09 || c === 0x0a || c === 0x0d;
  }
  function normalizeValue(value) {
    // Strip leading/trailing HTTP whitespace first, then reject anything that
    // is not a header value byte. NUL/CR/LF *inside* the value would otherwise
    // let a caller splice extra header lines (or a body) into the wire format
    // via any header built from untrusted input — request/response splitting.
    let v = String(value);
    // Trimmed only when there is something to trim: most values have nothing
    // at either end, and the replace runs a regex and builds a string to say so.
    if (v.length > 0 && (isHttpSpace(v.charCodeAt(0)) || isHttpSpace(v.charCodeAt(v.length - 1)))) {
      v = v.replace(/^[\t\n\r ]+|[\t\n\r ]+$/g, "");
    }
    if (/[\0\n\r]/.test(v)) {
      throw new TypeError("Invalid header value: contains NUL, CR or LF");
    }
    return v;
  }

  // Marks a `Headers` read-only: Fetch's "immutable" guard. Assigned by the
  // class below, which is the only code that can reach the field.
  let makeImmutable;

  class Headers {
    #map = new Map(); // lowercased name -> [value, ...]
    #immutable = false;
    static {
      makeImmutable = (headers) => {
        headers.#immutable = true;
      };
    }
    constructor(init = undefined) {
      if (init === undefined || init === null) return;
      if (init instanceof Headers) {
        for (const [k, v] of init) this.append(k, v);
      } else if (Array.isArray(init)) {
        for (const pair of init) {
          if (pair.length !== 2) throw new TypeError("header pair must have 2 elements");
          this.append(pair[0], pair[1]);
        }
      } else if (typeof init === "object") {
        for (const k of Object.keys(init)) this.append(k, init[k]);
      }
    }
    // After the name and value are validated, as Fetch orders it.
    #assertMutable() {
      if (this.#immutable) throw new TypeError("Headers are immutable");
    }
    append(name, value) {
      const n = normalizeName(name);
      const v = normalizeValue(value);
      this.#assertMutable();
      const list = this.#map.get(n);
      if (list) list.push(v);
      else this.#map.set(n, [v]);
    }
    set(name, value) {
      const n = normalizeName(name);
      const v = normalizeValue(value);
      this.#assertMutable();
      this.#map.set(n, [v]);
    }
    get(name) {
      const list = this.#map.get(normalizeName(name));
      return list ? list.join(", ") : null;
    }
    getSetCookie() {
      return (this.#map.get("set-cookie") ?? []).slice();
    }
    has(name) {
      return this.#map.has(normalizeName(name));
    }
    delete(name) {
      const n = normalizeName(name);
      this.#assertMutable();
      this.#map.delete(n);
    }
    #sortedEntries() {
      const out = [];
      for (const [name, list] of this.#map) {
        out.push([name, name === "set-cookie" ? list : [list.join(", ")]]);
      }
      out.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
      const flat = [];
      for (const [name, values] of out) {
        for (const v of values) flat.push([name, v]);
      }
      return flat;
    }
    *#entriesGen() {
      for (const e of this.#sortedEntries()) yield e;
    }
    *#keysGen() {
      for (const [k] of this.#sortedEntries()) yield k;
    }
    *#valuesGen() {
      for (const [, v] of this.#sortedEntries()) yield v;
    }
    entries() {
      return headersIterator(this.#entriesGen());
    }
    keys() {
      return headersIterator(this.#keysGen());
    }
    values() {
      return headersIterator(this.#valuesGen());
    }
    forEach(cb, thisArg) {
      for (const [k, v] of this.#sortedEntries()) cb.call(thisArg, v, k, this);
    }
    [Symbol.iterator]() {
      return this.entries();
    }
    // Internal slot: flat list for the fetch op.
    [HEADER_LIST]() {
      return this.#sortedEntries();
    }
    // The combined list as one flat array, for a response going on the wire.
    // In the order the names were first set: Fetch sorts only what a script
    // iterates, and sorting every response's names costs an array and a sort
    // the client never sees.
    [HEADER_FLAT]() {
      const flat = [];
      for (const [name, list] of this.#map) {
        if (name === "set-cookie") for (const v of list) flat.push(name, v);
        else flat.push(name, list.length === 1 ? list[0] : list.join(", "));
      }
      return flat;
    }
    // A served request's headers, as a flat [name, value, …] list the host
    // already validated and normalized (`http_request_headers`, D216). Stored
    // as they are: running `append` would redo, per header, two regexes the
    // host has already applied.
    static [__internal.hostHeaders](flat) {
      const headers = new Headers();
      const map = headers.#map;
      for (let i = 0; i + 1 < flat.length; i += 2) {
        const list = map.get(flat[i]);
        if (list) list.push(flat[i + 1]);
        else map.set(flat[i], [flat[i + 1]]);
      }
      return headers;
    }
  }

  // ---- Body ---------------------------------------------------------------

  function makeBodyState(source) {
    // source: { bytes, str, stream, file, type } — at most one of
    // bytes/str/stream/file. `str` defers UTF-8 encoding (the utf8_encode op)
    // until the body is read, so a string body that is never consumed as bytes
    // — or that crosses straight to a host op that encodes Rust-side — pays
    // nothing here. `file` defers the read the same way: `serve` sends it
    // host-side (D145), and anything else that reads the body opens a stream.
    return {
      bytes: source.bytes ?? null,
      str: source.str ?? null,
      stream: source.stream ?? null,
      file: source.file ?? null,
      used: false,
    };
  }
  // A file body, the first time anything but `serve` reads it, becomes the
  // file's stream; from then on it is an ordinary stream body.
  function fileToStream(state) {
    if (state.file !== null) {
      state.stream = state.file.stream();
      state.file = null;
    }
  }
  // Materializes a body state's bytes, encoding a deferred string on first read.
  function bodyBytes(state) {
    if (state.bytes === null && state.str !== null) {
      state.bytes = encoder.encode(state.str);
      state.str = null;
    }
    return state.bytes;
  }
  function extractBody(input) {
    if (input === null || input === undefined) return { bytes: null, stream: null, type: null };
    if (typeof input === "string") {
      // Deferred: keep the string; encode lazily (see bodyBytes).
      return { str: input, type: "text/plain;charset=UTF-8" };
    }
    if (input instanceof Uint8Array) return { bytes: input };
    if (input instanceof ArrayBuffer) return { bytes: new Uint8Array(input) };
    if (ArrayBuffer.isView(input)) {
      return { bytes: new Uint8Array(input.buffer, input.byteOffset, input.byteLength) };
    }
    if (globalThis.Blob && input instanceof Blob) {
      return { bytes: input[BYTES](), type: input.type || null };
    }
    if (globalThis.FormData && input instanceof FormData) {
      const enc = input[ENCODE]();
      return { bytes: enc.bytes, type: enc.type };
    }
    if (globalThis.URLSearchParams && input instanceof URLSearchParams) {
      return {
        bytes: encoder.encode(input.toString()),
        type: "application/x-www-form-urlencoded;charset=UTF-8",
      };
    }
    if (input instanceof ReadableStream) return { stream: input };
    // As a Blob body does: its `type`, when it has one, is the Content-Type.
    if (typeof input[FILE_BODY] === "function") return { file: input, type: input.type || null };
    return { bytes: encoder.encode(String(input)), type: "text/plain;charset=UTF-8" };
  }

  // Fetch has one failure mode for "the request did not complete" — a *network
  // error* — and the standard requires it to reject with a `TypeError`. That is
  // the whole basis of the documented way to tell a transport failure from a
  // programming mistake: `catch (e) { if (e instanceof TypeError) … }`. The
  // host ops raise a plain `Error`, so connection-refused, an unsupported
  // scheme and a redirect loop all failed that test while `redirect: "error"`
  // passed it — the same operation reporting two different ways.
  //
  // Two kinds of failure are deliberately *not* network errors and pass through
  // as themselves: an abort (`AbortError`/`TimeoutError`) and a capability
  // denial (`NotAllowedError`). Neither says anything about the network, and
  // flattening them into `TypeError` would lose the distinction callers act on.
  function asNetworkError(e, url) {
    if (e instanceof DOMException || e instanceof TypeError) return e;
    const wrapped = new TypeError(`Failed to fetch ${shownUrl(url)}: ${(e && e.message) || e}`, {
      cause: e,
    });
    // Host failures carry a stable `code` (ERR_TOO_MANY_REDIRECTS &c.); it is
    // the contract guests branch on, so it survives the rewrap.
    if (e && e.code !== undefined) wrapped.code = e.code;
    return wrapped;
  }

  // A URL as an error message names it: its origin and path. Credentials, the
  // query and the fragment are left out — they are where a program's secrets
  // travel, the program already has the URL, and a message is text that ends
  // up in logs (D141). A `data:` URL is its own content, so only its scheme.
  function shownUrl(url) {
    try {
      const parsed = new URL(String(url));
      if (parsed.origin === "null") return `a ${parsed.protocol} URL`;
      return `${parsed.origin}${parsed.pathname}`;
    } catch {
      return "the request URL";
    }
  }

  // The body half of `clone()` — and of `new Request(otherRequest)`, which the
  // Fetch standard defines in the same terms ("create a proxy for inputBody").
  // Returns a fresh state for the copy, mutating `state` where the two must
  // share a source.
  //
  // A byte-backed body needs no tee: the bytes are immutable and each side
  // reads them independently, so the copy takes the same reference (a deferred
  // string likewise). Only a stream-backed body — every `fetch` response, and
  // any `new Response(stream)` — has a single consumable source, and there both
  // sides get a tee branch. Sharing one stream is what made `r.clone()` on a
  // fetch response fail with "stream is already locked" the moment either half
  // was read.
  function cloneBodyState(state, what) {
    if (state.used) {
      throw new TypeError(`Cannot clone ${what}: its body has already been consumed`);
    }
    if (state.stream !== null && state.stream.locked) {
      throw new TypeError(`Cannot clone ${what}: its body stream is locked`);
    }
    if (state.bytes !== null || state.str !== null) {
      return { bytes: state.bytes, str: state.str, stream: null, file: null, used: false };
    }
    // A file is re-read by each side, like bytes are shared: no tee.
    if (state.file !== null) {
      return { bytes: null, str: null, stream: null, file: state.file, used: false };
    }
    if (state.stream !== null) {
      const [mine, theirs] = state.stream.tee();
      state.stream = mine;
      return { bytes: null, str: null, stream: theirs, file: null, used: false };
    }
    return { bytes: null, str: null, stream: null, file: null, used: false };
  }

  async function consumeBody(state) {
    if (state.used) throw new TypeError("Body has already been consumed");
    state.used = true;
    fileToStream(state);
    const bytes = bodyBytes(state);
    if (bytes !== null) return bytes;
    if (state.stream) {
      const reader = state.stream.getReader();
      const chunks = [];
      let total = 0;
      try {
        for (;;) {
          const { value, done } = await reader.read();
          if (done) break;
          // Sized by `byteLength`, never `.length`: on any view but a
          // Uint8Array those differ, and on an ArrayBuffer `.length` does not
          // exist at all.
          const chunk = __internal.toBodyChunk(value);
          chunks.push(chunk);
          total += chunk.byteLength;
        }
      } finally {
        reader.releaseLock();
      }
      const out = new Uint8Array(total);
      let off = 0;
      for (const c of chunks) {
        out.set(c, off);
        off += c.byteLength;
      }
      return out;
    }
    return new Uint8Array(0);
  }

  // ---- multipart/form-data parsing ----------------------------------------

  function concatBytes(parts) {
    let total = 0;
    for (const p of parts) total += p.length;
    const out = new Uint8Array(total);
    let off = 0;
    for (const p of parts) {
      out.set(p, off);
      off += p.length;
    }
    return out;
  }
  function indexOfBytes(haystack, needle, from) {
    outer: for (let i = from; i <= haystack.length - needle.length; i++) {
      for (let j = 0; j < needle.length; j++) {
        if (haystack[i + j] !== needle[j]) continue outer;
      }
      return i;
    }
    return -1;
  }
  // Pulls a (possibly quoted) parameter value out of a header parameter list.
  function headerParam(text, name) {
    const re = new RegExp(`;\\s*${name}\\s*=\\s*(?:"([^"]*)"|([^;\\r\\n]*))`, "i");
    const m = re.exec(text);
    if (!m) return null;
    return (m[1] !== undefined ? m[1] : m[2]).trim();
  }

  // Splits a multipart/form-data body into FormData entries. Parts are located
  // by the CRLF-prefixed delimiter, so a boundary sequence occurring inside a
  // part's payload without that prefix is not mistaken for a delimiter.
  function parseMultipart(bytes, boundary) {
    const fd = new FormData();
    const delim = encoder.encode(`\r\n--${boundary}`);
    // The opening delimiter has no leading CRLF; prepending one lets a single
    // pattern find every boundary including the first.
    const buf = concatBytes([encoder.encode("\r\n"), bytes]);
    const CRLF2 = encoder.encode("\r\n\r\n");

    let pos = indexOfBytes(buf, delim, 0);
    if (pos === -1) throw new TypeError("Malformed multipart body: no boundary found");
    pos += delim.length;

    for (;;) {
      // "--" right after the boundary marks the closing delimiter.
      if (buf[pos] === 0x2d && buf[pos + 1] === 0x2d) break;
      // Skip any transport padding up to the CRLF that ends the boundary line.
      while (pos < buf.length && buf[pos] !== 0x0d) pos++;
      pos += 2;
      const headerEnd = indexOfBytes(buf, CRLF2, pos);
      if (headerEnd === -1) throw new TypeError("Malformed multipart part: unterminated headers");
      const headerText = decoder.decode(buf.subarray(pos, headerEnd));
      const bodyStart = headerEnd + CRLF2.length;
      const next = indexOfBytes(buf, delim, bodyStart);
      if (next === -1) throw new TypeError("Malformed multipart part: unterminated body");
      const body = buf.subarray(bodyStart, next);

      const disposition = /content-disposition:([^\r\n]*)/i.exec(headerText);
      if (!disposition) throw new TypeError("Malformed multipart part: no Content-Disposition");
      const name = headerParam(disposition[1], "name");
      if (name === null) throw new TypeError("Malformed multipart part: no name");
      const filename = headerParam(disposition[1], "filename");
      if (filename !== null) {
        const ct = /content-type:\s*([^\r\n]*)/i.exec(headerText);
        fd.append(name, new File([body.slice()], filename, { type: ct ? ct[1].trim() : "" }));
      } else {
        fd.append(name, decoder.decode(body));
      }
      pos = next + delim.length;
    }
    return fd;
  }

  function defineBodyMixin(proto) {
    Object.defineProperties(proto, {
      bodyUsed: {
        configurable: true,
        get() {
          return this[BODY].used;
        },
      },
      body: {
        configurable: true,
        get() {
          const state = this[BODY];
          fileToStream(state);
          if (state.stream) return state.stream;
          const bytes = bodyBytes(state);
          if (bytes === null) return null;
          let done = false;
          state.stream = new ReadableStream({
            pull(c) {
              if (!done) {
                done = true;
                c.enqueue(bytes.slice());
              } else c.close();
            },
          });
          return state.stream;
        },
      },
      arrayBuffer: {
        configurable: true,
        writable: true,
        value: async function () {
          const b = await consumeBody(this[BODY]);
          return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength);
        },
      },
      bytes: {
        configurable: true,
        writable: true,
        value: async function () {
          return (await consumeBody(this[BODY])).slice();
        },
      },
      text: {
        configurable: true,
        writable: true,
        value: async function () {
          return decoder.decode(await consumeBody(this[BODY]));
        },
      },
      json: {
        configurable: true,
        writable: true,
        value: async function () {
          return JSON.parse(decoder.decode(await consumeBody(this[BODY])));
        },
      },
      blob: {
        configurable: true,
        writable: true,
        value: async function () {
          const b = await consumeBody(this[BODY]);
          return new Blob([b], { type: this.headers.get("content-type") || "" });
        },
      },
      formData: {
        configurable: true,
        writable: true,
        value: async function () {
          const type = this.headers.get("content-type") || "";
          if (/^\s*multipart\/form-data\s*;/i.test(type)) {
            const boundary = headerParam(type, "boundary");
            if (boundary === null) {
              throw new TypeError("multipart/form-data body has no boundary parameter");
            }
            return parseMultipart(await consumeBody(this[BODY]), boundary);
          }
          if (/^\s*application\/x-www-form-urlencoded\s*(?:;|$)/i.test(type)) {
            const fd = new FormData();
            const text = decoder.decode(await consumeBody(this[BODY]));
            for (const [k, v] of new URLSearchParams(text)) fd.append(k, v);
            return fd;
          }
          throw new TypeError(`Body with Content-Type "${type}" cannot be parsed as FormData`);
        },
      },
    });
  }

  // ---- Request ------------------------------------------------------------

  class Request {
    #method;
    #url;
    #headers;
    // Deferred header init: in the trusted server path the headers are kept as a
    // raw [name, value] list and the Headers object is built only on first
    // access (#ensureHeaders) — a handler that never reads req.headers (e.g. a
    // plain hello-world) pays nothing for header normalization.
    #rawHeaders = null;
    #signal;
    // Deferred signal init, on the same reasoning as #rawHeaders: in the trusted
    // server path the signal is backed by a host watch on the client connection,
    // which costs a pending op for the life of the request. A handler that never
    // reads req.signal — most of them — should not pay for one, so the thunk is
    // called on first access and the watch starts then (#ensureSignal).
    #signalThunk = null;
    #redirect;
    #cache;
    #credentials;
    #mode;
    #referrer;
    #referrerPolicy;
    #integrity;
    #keepalive;
    constructor(input, init = {}) {
      const options = init ?? {};
      if (options.signal !== undefined && options.signal !== null) {
        if (!(options.signal instanceof AbortSignal)) {
          throw new TypeError("Request signal must be an AbortSignal");
        }
        this.#signal = options.signal;
      } else if (typeof options[LAZY_SIGNAL] === "function") {
        this.#signalThunk = options[LAZY_SIGNAL];
      } else if (input instanceof Request) {
        // Through the getter, so wrapping a server request in `new Request(req)`
        // carries its live disconnect signal rather than a dead placeholder.
        this.#signal = input.signal;
      } else {
        // Every request has a signal, even when the caller passed none.
        this.#signal = new AbortController().signal;
      }
      if (input instanceof Request) {
        this.#method = options.method ? String(options.method).toUpperCase() : input.#method;
        this.#url = input.#url;
        this.#headers = new Headers(options.headers ?? input.headers);
      } else if (options[TRUSTED_URL]) {
        // Internal server path (runtime:http): `input` is an absolute URL the
        // host already parsed and validated, so skip re-parsing it (the URL op);
        // defer building the Headers object until something reads it.
        this.#url = input;
        this.#method = options.method ? String(options.method).toUpperCase() : "GET";
        this.#headers = null;
        this.#rawHeaders = options.headers ?? null;
      } else {
        this.#url = new URL(String(input)).href;
        this.#method = options.method ? String(options.method).toUpperCase() : "GET";
        this.#headers = new Headers(options.headers);
      }
      if (
        options.body !== undefined &&
        options.body !== null &&
        (this.#method === "GET" || this.#method === "HEAD")
      ) {
        throw new TypeError(`Request with method ${this.#method} cannot have a body`);
      }
      // `redirect` is acted on (see `fetch`), so an unrecognized value is a
      // WebIDL enumeration error rather than something to quietly reinterpret —
      // a typo'd "manaul" must not silently become a followed redirect.
      const redirect = options.redirect ?? (input instanceof Request ? input.#redirect : "follow");
      if (!REDIRECT_MODES.has(redirect)) {
        throw new TypeError(
          `Request: '${redirect}' is not a valid redirect mode ("follow", "error" or "manual")`,
        );
      }
      this.#redirect = redirect;
      // Browser-only request policy knobs. A server-side runtime has no origin,
      // cache or referrer to apply them to, so they are recorded and reported
      // faithfully rather than acted on — reading them must not be undefined,
      // since code branches on these values.
      this.#cache = options.cache ?? (input instanceof Request ? input.#cache : "default");
      this.#credentials =
        options.credentials ?? (input instanceof Request ? input.#credentials : "same-origin");
      this.#mode = options.mode ?? (input instanceof Request ? input.#mode : "cors");
      this.#referrer =
        options.referrer ?? (input instanceof Request ? input.#referrer : "about:client");
      this.#referrerPolicy =
        options.referrerPolicy ?? (input instanceof Request ? input.#referrerPolicy : "");
      this.#integrity = options.integrity ?? (input instanceof Request ? input.#integrity : "");
      this.#keepalive = Boolean(
        options.keepalive ?? (input instanceof Request ? input.#keepalive : false),
      );
      if (options.body !== undefined && options.body !== null) {
        const extracted = extractBody(options.body);
        if (extracted.type) {
          this.#ensureHeaders();
          if (!this.#headers.has("content-type")) {
            this.#headers.set("content-type", extracted.type);
          }
        }
        this[BODY] = makeBodyState(extracted);
      } else if (input instanceof Request) {
        // No `init.body`, so the body is the *input request's* — which is what
        // makes `clone()` (below) and `fetch(new Request(req))` carry a payload
        // at all. Dropping it here is how a POST built from another Request
        // came to go out empty. The content-type rode in with the headers,
        // which were copied from `input` above.
        this[BODY] = cloneBodyState(input[BODY], "a Request");
      } else {
        this[BODY] = makeBodyState({ bytes: null, stream: null, type: null });
      }
    }
    #ensureHeaders() {
      if (this.#headers === null) {
        const raw = this.#rawHeaders;
        // A thunk (a served request, D216) returns the finished Headers. One
        // that throws — the headers were already released — leaves both fields
        // as they were, so every later read throws the same way.
        this.#headers = typeof raw === "function" ? raw() : new Headers(raw ?? undefined);
        this.#rawHeaders = null;
      }
    }
    get method() {
      return this.#method;
    }
    get url() {
      return this.#url;
    }
    get headers() {
      this.#ensureHeaders();
      return this.#headers;
    }
    get signal() {
      if (this.#signalThunk !== null) {
        const thunk = this.#signalThunk;
        // Cleared first: the thunk starts a host watch, and a re-entrant read
        // must not start a second one.
        this.#signalThunk = null;
        this.#signal = thunk();
      }
      return this.#signal;
    }
    get redirect() {
      return this.#redirect;
    }
    get cache() {
      return this.#cache;
    }
    get credentials() {
      return this.#credentials;
    }
    get mode() {
      return this.#mode;
    }
    get referrer() {
      return this.#referrer;
    }
    get referrerPolicy() {
      return this.#referrerPolicy;
    }
    get integrity() {
      return this.#integrity;
    }
    get keepalive() {
      return this.#keepalive;
    }
    get destination() {
      return "";
    }
    get isReloadNavigation() {
      return false;
    }
    get isHistoryNavigation() {
      return false;
    }
    clone() {
      return new Request(this);
    }
    // Internal slot: header list for the fetch op.
    [REQUEST_HEADERS]() {
      this.#ensureHeaders();
      return this.#headers[HEADER_LIST]();
    }
  }
  defineBodyMixin(Request.prototype);

  // ---- Response -----------------------------------------------------------

  class Response {
    #status;
    #statusText;
    #headers;
    #url;
    #type = "default";
    #redirected = false;
    #immutableHeaders = false;
    constructor(body = null, init = {}) {
      const options = init ?? {};
      const internal = options[INTERNAL_RESPONSE] === true;
      const status = options.status ?? 200;
      if (!internal) {
        if (!Number.isInteger(status) || status < 200 || status > 599) {
          throw new RangeError(`Response status ${status} is outside 200-599`);
        }
        if (NULL_BODY_STATUS.has(status) && body !== null && body !== undefined) {
          throw new TypeError(`Response with a null body status (${status}) cannot have a body`);
        }
        // Fetch: `statusText` must match HTTP's reason-phrase — tab, space,
        // visible ASCII and obs-text. No CR or LF, which is what makes it a
        // value that could ever be spliced into a status line.
        if (
          options.statusText !== undefined &&
          !/^[\t\x20-\x7e\x80-\xff]*$/.test(String(options.statusText))
        ) {
          throw new TypeError(
            `Response statusText ${JSON.stringify(String(options.statusText))} is not a valid reason phrase`,
          );
        }
      }
      this.#status = status;
      this.#statusText = options.statusText === undefined ? "" : String(options.statusText);
      this.#headers = new Headers(options.headers);
      this.#url = options.url ?? "";
      // Only the runtime sets this: a script cannot construct a response that
      // claims to have come through a redirect.
      if (internal) this.#redirected = options.redirected === true;
      if (options.type) this.#type = String(options.type);
      const extracted =
        body !== null && body !== undefined
          ? extractBody(body)
          : { bytes: null, stream: null, type: null };
      if (extracted.type && !this.#headers.has("content-type")) {
        this.#headers.set("content-type", extracted.type);
      }
      if (internal && options.immutableHeaders === true) {
        this.#immutableHeaders = true;
        makeImmutable(this.#headers);
      }
      this[BODY] = makeBodyState(extracted);
    }
    get status() {
      return this.#status;
    }
    get statusText() {
      return this.#statusText;
    }
    get ok() {
      return this.#status >= 200 && this.#status < 300;
    }
    get headers() {
      return this.#headers;
    }
    get url() {
      return this.#url;
    }
    get redirected() {
      return this.#redirected;
    }
    get type() {
      return this.#type;
    }
    clone() {
      const r = new Response(null, {
        status: this.#status,
        statusText: this.#statusText,
        headers: this.#headers,
        url: this.#url,
        type: this.#type,
        redirected: this.#redirected,
        immutableHeaders: this.#immutableHeaders,
        [INTERNAL_RESPONSE]: true,
      });
      r[BODY] = cloneBodyState(this[BODY], "a Response");
      return r;
    }
    static json(data, init = {}) {
      const options = init ?? {};
      const serialized = JSON.stringify(data);
      if (serialized === undefined) {
        throw new TypeError("Response.json: the value is not JSON-serializable");
      }
      const r = new Response(serialized, options);
      // The string body already inferred "text/plain", so the JSON type has to
      // be set unless the *caller's* init supplied one of its own.
      if (!new Headers(options.headers).has("content-type")) {
        r.headers.set("content-type", "application/json");
      }
      return r;
    }
    static error() {
      return new Response(null, {
        status: 0,
        type: "error",
        immutableHeaders: true,
        [INTERNAL_RESPONSE]: true,
      });
    }
    static redirect(url, status = 302) {
      const location = new URL(String(url)).href;
      if (!REDIRECT_STATUS.has(status)) {
        throw new RangeError(`Response.redirect: ${status} is not a redirect status`);
      }
      return new Response(null, {
        status,
        headers: { location },
        immutableHeaders: true,
        [INTERNAL_RESPONSE]: true,
      });
    }
    // Internal (runtime:http): synchronous response parts, so the server can
    // skip the async arrayBuffer() round-trip for the common buffered body.
    // `bytes` is the body Uint8Array, or null for an absent body or a streaming
    // body (in which case `stream` is set and the caller drains it async).
    [PARTS]() {
      const s = this[BODY];
      return {
        status: this.#status,
        // Flat [name, value, …]: names lowercase, values validated.
        headers: this.#headers[HEADER_FLAT](),
        // A deferred string body crosses to http_respond as-is (encoded
        // Rust-side); otherwise hand over already-materialized bytes or a stream.
        str: s.str,
        bytes: s.bytes,
        stream: s.stream,
        // A file body nothing has read yet: its path, sent host-side.
        file: s.file === null ? null : s.file[FILE_BODY](),
      };
    }
  }
  defineBodyMixin(Response.prototype);

  // ---- fetch --------------------------------------------------------------

  // Streams a request body's ReadableStream to the host one chunk at a time.
  // Each push awaits the bounded host channel (upload backpressure); a guest
  // stream error is forwarded so the in-flight request aborts cleanly.
  async function pumpRequestBody(stream, id) {
    const reader = stream.getReader();
    try {
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        const chunk = __internal.toBodyChunk(value);
        const accepted = await ops.fetch_request_body_push(id, chunk);
        if (!accepted) break; // host receiver gone (request finished/failed)
      }
      await ops.fetch_request_body_close(id);
    } catch (e) {
      await ops.fetch_request_body_close(id, String((e && e.message) || e));
      throw e;
    } finally {
      reader.releaseLock();
    }
  }

  // Bun's `tls: { ca, cert, key }` member of a fetch init (D201): a private CA
  // trusted in addition to the process store, and a client certificate to
  // present. PEM strings or bytes. Validated before anything is sent; there is
  // no member that turns verification off.
  function fetchTls(init) {
    const tls = init?.tls;
    if (tls === undefined || tls === null) return [null, null, null];
    if (typeof tls !== "object") throw new TypeError("fetch: tls must be an object of ca, cert and key");
    for (const name of Object.keys(tls)) {
      if (name === "rejectUnauthorized" || name === "checkServerIdentity") {
        throw new TypeError(
          `fetch: tls.${name} is not supported — a server is always verified; name its CA with tls.ca`,
        );
      }
      if (name !== "ca" && name !== "cert" && name !== "key") {
        throw new TypeError(`fetch: tls does not take ${name}`);
      }
    }
    if ((tls.cert == null) !== (tls.key == null)) {
      throw new TypeError("fetch: a client certificate needs both tls.cert and tls.key");
    }
    const pem = (v) => {
      if (v == null) return null;
      if (typeof v === "object" && v[Symbol.for("runtime.secret.redacted")] === true) {
        throw new TypeError(
          "fetch: tls material is a masked Secret from env; pass unmask(env.…) from runtime:process",
        );
      }
      if (typeof v === "string") return encoder.encode(v);
      if (v instanceof Uint8Array) return v;
      if (ArrayBuffer.isView(v)) return new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
      if (v instanceof ArrayBuffer) return new Uint8Array(v);
      throw new TypeError("fetch: tls.ca, tls.cert and tls.key are PEM strings or bytes");
    };
    return [pem(tls.ca), pem(tls.cert), pem(tls.key)];
  }

  async function fetch(input, init) {
    const request = new Request(input, init);
    const tls = fetchTls(init);
    // Bun's `decompress` member (D210): `false` returns a content-coded body as
    // the server sent it. A boolean, as WebIDL converts one; absent decodes.
    const decompress = init?.decompress === undefined ? true : Boolean(init.decompress);
    const state = request[BODY];
    const signal = request.signal;

    // An already-aborted signal fails before anything touches the network.
    if (signal.aborted) throw signal.reason;

    // A blob: URL is served from the in-process object-URL store — no transport
    // and no Net capability, since nothing leaves the isolate.
    if (request.url.startsWith("blob:")) {
      const blob = __internal.blobURLs.get(request.url);
      if (blob === undefined) {
        throw new TypeError(`Failed to fetch: no object URL "${request.url}"`);
      }
      if (request.method !== "GET") {
        throw new TypeError("Only GET is supported for blob: URLs");
      }
      return new Response(blob, {
        status: 200,
        statusText: "OK",
        url: request.url,
        [INTERNAL_RESPONSE]: true,
      });
    }

    // Wire the abort BEFORE any await. Body materialization below suspends, and
    // an abort landing in that window must not be missed — so the handle and the
    // listener are in place before the first suspension point. Firing the handle
    // drops the transport future host-side (the actual connection teardown);
    // the JS side owns the rejection *value*, since the spec rejects with the
    // signal's reason, which may be any value.
    const abortId = ops.fetch_abort_new();
    let onAbort = null;
    // `Promise.race` below attaches a handler to this, so an abort arriving
    // after the response is still handled and never becomes an unhandled
    // rejection. `catch` here keeps that true for the pre-race window too.
    const abortPromise = new Promise((_resolve, reject) => {
      onAbort = () => {
        ops.fetch_abort(abortId);
        reject(signal.reason);
      };
      signal.addEventListener("abort", onAbort, { once: true });
    });
    abortPromise.catch(() => {});

    // A ReadableStream body streams to the host without buffering; anything else
    // (bytes or a deferred string) is materialized and sent as one buffered body.
    let bodyStreamId = null;
    let bodyBytes = null;
    if (!state.used) {
      fileToStream(state);
      if (state.stream && state.bytes === null && state.str === null) {
        bodyStreamId = ops.fetch_request_body_new();
        state.used = true;
      } else {
        bodyBytes = await consumeBody(state);
      }
    }
    const hasBody = bodyBytes && bodyBytes.length > 0;

    // Materializing the body suspended; the signal may have fired meanwhile.
    if (signal.aborted) {
      signal.removeEventListener("abort", onAbort);
      throw signal.reason;
    }

    // Only "follow" travels to the transport as "follow": "error" is a rule
    // about the response, not about the wire, so it asks for the unfollowed
    // response and rejects below on a redirect status.
    const args = [
      request.method,
      request.url,
      hasBody ? bodyBytes : null,
      bodyStreamId,
      abortId,
      request.redirect === "follow",
      ...tls,
      decompress,
    ];
    for (const [name, value] of request[REQUEST_HEADERS]()) args.push(name, value);

    // Start the request and (for a streaming body) the pump concurrently — the
    // driven loop polls both, so chunks flow while `fetch` awaits the response.
    // The pump's rejection is captured rather than left floating: if the request
    // itself fails first, that error wins and the pump error must not surface as
    // an unhandled rejection.
    let pumpError = null;
    const fetchPromise = ops.fetch(...args);
    const pumpPromise =
      bodyStreamId !== null
        ? pumpRequestBody(state.stream, bodyStreamId).catch((e) => {
            pumpError = e;
          })
        : null;

    let meta;
    try {
      meta = await Promise.race([fetchPromise, abortPromise]);
    } catch (e) {
      throw asNetworkError(e, request.url);
    } finally {
      signal.removeEventListener("abort", onAbort);
    }
    if (pumpPromise) await pumpPromise;
    if (pumpError) throw pumpError;

    const bodyId = meta.bodyId;
    // Settled with the end of the body: the trailers the host returned, or none
    // when the body is cancelled, aborted or fails before it ends.
    let settleTrailers;
    const trailers = new Promise((resolve) => {
      settleTrailers = resolve;
    });
    const cancelBody = () => {
      ops.fetch_body_cancel(bodyId);
      settleTrailers(EMPTY_TRAILERS);
    };

    // redirect: "error" — the server answered with a redirect the guest asked
    // never to see. Drop the body host-side (closing the connection instead of
    // leaving it to drain) and reject, as Fetch's "network error" requires.
    if (request.redirect === "error" && REDIRECT_STATUS.has(meta.status)) {
      cancelBody();
      throw new TypeError(
        `Failed to fetch: ${shownUrl(request.url)} answered ${meta.status} and redirect mode is "error"`,
      );
    }

    // An abort after the headers arrived errors the body stream and drops the
    // host-side stream, closing the connection rather than leaving it to drain.
    const stream = new ReadableStream({
      start(controller) {
        if (signal.aborted) {
          cancelBody();
          controller.error(signal.reason);
          return;
        }
        signal.addEventListener(
          "abort",
          () => {
            cancelBody();
            try {
              controller.error(signal.reason);
            } catch {
              // Already closed or errored — nothing to signal.
            }
          },
          { once: true },
        );
      },
      async pull(controller) {
        let chunk;
        try {
          chunk = await ops.fetch_body_read(bodyId);
        } catch (e) {
          settleTrailers(EMPTY_TRAILERS);
          throw e;
        }
        // An array is the end of the body, carrying its trailers; null is an
        // id the host no longer has. Anything else is the next chunk.
        if (chunk !== null && !Array.isArray(chunk)) {
          controller.enqueue(chunk);
          return;
        }
        settleTrailers(chunk ?? EMPTY_TRAILERS);
        controller.close();
      },
      cancel() {
        cancelBody();
      },
    });

    const response = new Response(stream, {
      status: meta.status,
      statusText: meta.statusText,
      headers: meta.headers,
      url: meta.url,
      redirected: meta.redirected === true,
      [INTERNAL_RESPONSE]: true,
    });
    // Remember this response's trailers, so they can be asked for later. A
    // WeakMap rather than a property: trailers are not part of the
    // Fetch API in any runtime, and a non-standard property on a standard
    // object is how code stops being portable without anyone noticing.
    responseTrailers.set(response, trailers);
    return response;
  }

  // Internal bridge for runtime:http's `trailersOf`: the header fields that
  // arrived after a fetch response's body. Resolves once the body has been read
  // to its end — trailers are not on the wire before that — and to an empty
  // Headers for a response that has none or was not produced by fetch.
  globalThis.__responseTrailers = async (response) => {
    const flat = (await responseTrailers.get(response)) ?? EMPTY_TRAILERS;
    const headers = new Headers();
    for (let i = 0; i + 1 < flat.length; i += 2) headers.append(flat[i], flat[i + 1]);
    return headers;
  };

  for (const Interface of [Headers, Request, Response]) {
    Object.defineProperty(Interface.prototype, Symbol.toStringTag, {
      value: Interface.name,
      configurable: true,
    });
    // Not serializable. Tagged with no codec registered, so structuredClone and
    // postMessage raise DataCloneError naming the interface, instead of walking
    // it as an ordinary object and producing `{}` — a clone that silently threw
    // the value away. A platform object either has a serialization or refuses;
    // an interface that gains one registers a codec under the same tag.
    Object.defineProperty(Interface.prototype, __internal.hostClone, {
      value: Interface.name,
    });
    globalThis[Interface.name] = Interface;
  }
  globalThis.fetch = fetch;
  // Internal bridge for runtime:http: build a server-side Request from a
  // host-validated absolute URL without the URL re-parse. Keyed by a private
  // symbol so only the prelude can grant the trust. `signalThunk`, if given,
  // produces the request's AbortSignal on first read of `.signal` — the
  // disconnect watch it starts costs a pending op, so a handler that never asks
  // never pays.
  // Which host request a server-side Request came from. A WeakMap rather than a
  // property on the Request: `runtime:websocket`'s upgradeWebSocket() needs the
  // id to hand the connection over (D55), and nothing else should be able to
  // read it off an object a handler was given.
  const serverRequestIds = new WeakMap();
  Object.defineProperty(globalThis, "__serverRequest", {
    // `init.headers` may be a function here, and only here: the host keeps a
    // served request's headers until they are read (D216), so the function
    // fetches them on the first read of `request.headers`.
    value: (url, init, signalThunk, requestId, RequestClass = Request) => {
      const request = new RequestClass(url, {
        ...init,
        [TRUSTED_URL]: true,
        [LAZY_SIGNAL]: signalThunk,
      });
      if (requestId !== undefined) serverRequestIds.set(request, requestId);
      return request;
    },
  });
  // `undefined` for anything that did not come from a server handler — a
  // `fetch` Request, or one the guest built. The caller reads that as "there is
  // no connection here to take over".
  Object.defineProperty(globalThis, "__serverRequestId", {
    value: (request) => serverRequestIds.get(request),
  });
  // The `101` a WebSocket upgrade answers with (D55). Fetch bounds a
  // constructed Response to 200–599 — a informational status is something a
  // server *emits*, not something a script builds — so this goes through the
  // same internal door the runtime already uses for its own responses. The
  // handshake headers are added by the host, which is where the key is.
  Object.defineProperty(globalThis, "__upgradeResponse", {
    value: (headers) =>
      new Response(null, { status: 101, headers, [INTERNAL_RESPONSE]: true }),
  });
})();
