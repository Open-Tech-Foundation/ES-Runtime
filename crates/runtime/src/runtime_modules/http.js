// runtime:http — an HTTP/1.1 + HTTP/2 server: `serve((request, info) => response)`.
// The version is the client's to choose and the handler never sees it: over TLS
// it is ALPN (`h2` and `http/1.1` are both offered unless `alpn` narrows it),
// and on a cleartext port an HTTP/2 client is served h2c by prior knowledge. The handler
// is called with a web `Request` and returns (or resolves to) a web `Response`
// — the same Fetch API objects `fetch` uses. Backed by async ops over a vetted
// HTTP backend, gated on NetListen (binding the listening socket). Bodies
// stream in both directions: the request body is a `ReadableStream` pulling
// chunks from the host as they arrive, and a `ReadableStream` response body is
// pumped out chunk-by-chunk with backpressure (chunked transfer-encoding) —
// neither is materialized unless the handler asks (e.g. `request.text()`).

const ops = __ops;
// Builds a Request from the host-validated absolute URL without re-parsing it.
const makeServerRequest = globalThis.__serverRequest;

function parseAddress(options) {
  const o = options ?? {};
  return {
    hostname: o.hostname ?? o.host ?? "0.0.0.0",
    port: Number(o.port) || 0,
  };
}

// TLS options, in the same shape runtime:net `listen` takes them (D28): the
// cert and key travel inline rather than as paths, because reading a file is
// the filesystem's privilege — a guest serving HTTPS from a cert on disk reads
// it with runtime:fs under its own gate, and serving needs nothing beyond
// NetListen.
function parseTls(options) {
  const o = options ?? {};
  if (o.secureTransport === undefined || o.secureTransport === "off") return null;
  if (o.secureTransport !== "on") {
    throw new TypeError(
      `serve: secureTransport must be "on" or "off", got ${JSON.stringify(o.secureTransport)}`,
    );
  }
  // Failing here beats binding a port and then rejecting every handshake.
  if (!o.cert || !o.key) {
    throw new TypeError('serve: secureTransport "on" requires both cert and key (PEM)');
  }
  // Left empty, the host advertises ["h2", "http/1.1"] — the server speaks both.
  // Naming `alpn` narrows that, e.g. ["http/1.1"] for a client that mishandles h2.
  const alpn = o.alpn ?? [];
  if (!Array.isArray(alpn)) throw new TypeError("serve: alpn must be an array of strings");
  // Client certificates (D201): required with `requestCert: true`, verified
  // against `ca` and, when given, checked against `crl`. There is no way to
  // accept a client whose certificate did not verify.
  if (o.requestCert !== undefined && typeof o.requestCert !== "boolean") {
    throw new TypeError("serve: requestCert must be a boolean");
  }
  if (o.rejectUnauthorized !== undefined) {
    throw new TypeError(
      "serve: rejectUnauthorized is not supported — a client certificate that did not verify identifies nobody",
    );
  }
  const requestCert = o.requestCert === true;
  if (requestCert && !o.ca) {
    throw new TypeError("serve: requestCert: true needs ca, the CA client certificates must chain to");
  }
  if (!requestCert && (o.ca || o.crl)) {
    throw new TypeError("serve: ca and crl verify client certificates; add requestCert: true");
  }
  return {
    cert: tlsMaterial("serve", "cert", o.cert),
    key: tlsMaterial("serve", "key", o.key),
    alpn: alpn.map(String),
    requestCert,
    ca: o.ca == null ? null : tlsMaterial("serve", "ca", o.ca),
    crl: o.crl == null ? null : tlsMaterial("serve", "crl", o.crl),
  };
}

// A `setSecureContext` update (D200) as the host takes it: cert, key, ca and
// crl, each `null` to keep the current one.
function secureContextArgs(what, context) {
  if (context === null || typeof context !== "object") {
    throw new TypeError(`${what}: setSecureContext takes an object of cert, key, ca and crl`);
  }
  for (const name of Object.keys(context)) {
    if (!["cert", "key", "ca", "crl"].includes(name)) {
      throw new TypeError(`${what}: setSecureContext does not take ${name}`);
    }
  }
  return ["cert", "key", "ca", "crl"].map((name) =>
    context[name] == null ? null : tlsMaterial(what, name, context[name]),
  );
}

// TLS material as the host takes it: a PEM string or bytes. A `Secret` from
// runtime:process `env` is named rather than sent as an empty value.
const SECRET = Symbol.for("runtime.secret.redacted");
function tlsMaterial(what, name, value) {
  if (value !== null && typeof value === "object" && value[SECRET] === true) {
    throw new TypeError(`${what}: ${name} is a masked Secret from env; pass unmask(env.…) from runtime:process`);
  }
  if (typeof value === "string" || value instanceof Uint8Array) return value;
  if (ArrayBuffer.isView(value)) return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
  if (value instanceof ArrayBuffer) return new Uint8Array(value);
  throw new TypeError(`${what}: ${name} must be a PEM string or bytes`);
}


// When to give up on a connection that is not making progress. Each one is
// left `null` unless the guest names it, and `null` means "the host's default"
// — the numbers live in one place, on the Rust side, so the two cannot drift.
// A guest that names `null` explicitly means "off", which crosses as 0.
//
// These bound only connections that are *idle or stalled*: a request in flight
// and a response still streaming are never interrupted, however long they take.
//
// A request *body* is the one that cannot be judged on elapsed time alone — a
// large upload over a slow link takes as long as an attacker dribbling a byte a
// minute, and what separates them is how much they send while taking it. So
// `bodyRead` is the allowance a body starts with and `bodyMinRate` (bytes per
// second) is what arriving adds to it: an upload extends its own deadline,
// a dribbler cannot. `bodyMinRate: 0` earns nothing, making `bodyRead` flat.
function parseTimeouts(options) {
  const t = (options ?? {}).timeouts;
  if (t === undefined || t === null) return [null, null, null, null, null];
  if (typeof t !== "object") {
    throw new TypeError(`serve: timeouts must be an object, got ${typeof t}`);
  }
  return [
    one(t, "handshake"),
    one(t, "headerRead"),
    one(t, "h2KeepAlive"),
    one(t, "bodyRead"),
    rate(t, "bodyMinRate"),
  ];

  // A rate rather than a duration: `null` is not "off" here — a body that earns
  // nothing is what `0` says, and `bodyRead: null` is how the bound is removed.
  function rate(o, name) {
    const v = o[name];
    if (v === undefined || v === null) return null; // host default
    if (typeof v !== "number") {
      throw new TypeError(`serve: timeouts.${name} must be a number of bytes per second`);
    }
    if (!Number.isFinite(v) || v < 0) {
      throw new RangeError(
        `serve: timeouts.${name} must be a finite, non-negative number of bytes per second`,
      );
    }
    return v;
  }

  function one(o, name) {
    const v = o[name];
    if (v === undefined) return null; // host default
    if (v === null) return 0; // explicitly disabled
    if (typeof v !== "number") {
      throw new TypeError(`serve: timeouts.${name} must be a number of ms or null`);
    }
    if (!Number.isFinite(v) || v < 0) {
      throw new RangeError(`serve: timeouts.${name} must be a finite, non-negative number of ms`);
    }
    // 0 already means disabled on the wire, and a 0ms timeout would fire before
    // any peer could answer — so the two agree.
    return v;
  }
}

// The most connections to serve at once. Absent (`null` on the wire) means no
// limit, which is the default: the right number follows from the deployment's
// file-descriptor budget and the memory a connection costs, neither of which
// the runtime can read, and a cap guessed for you would throttle real traffic
// with no error anywhere to explain it.
function parseMaxConnections(options) {
  return count(options, "maxConnections");
}

// The most connections one *peer address* may hold at once. Absent means no
// limit, and for a sharper reason than the whole-server cap: the count is per
// address, so everything behind one NAT or one load balancer shares a budget —
// with a proxy in front, every connection has the same source and any cap here
// is a cap on the whole service. Only the deployment knows what sits in front
// of it.
//
// A connection over this is *refused*, where one over `maxConnections` waits: an
// excess there is legitimate traffic queueing for a slot, and an excess here is
// one client past its share, which is the hold the cap exists to prevent.
function parseMaxConnectionsPerIp(options) {
  return count(options, "maxConnectionsPerIp");
}

// The most bytes one request body may carry (D262). Absent is the host's
// default (Bun's: 128 MiB) — `null` on the wire; `null` here removes the limit
// — `0` on the wire, as a timeout's does.
function parseMaxRequestBodySize(options) {
  const value = (options ?? {}).maxRequestBodySize;
  if (value === undefined) return null;
  if (value === null) return 0;
  if (typeof value !== "number") {
    throw new TypeError(
      `serve: maxRequestBodySize must be a number of bytes or null, got ${typeof value}`,
    );
  }
  if (!Number.isSafeInteger(value) || value < 1) {
    throw new RangeError("serve: maxRequestBodySize must be a whole number of bytes, at least 1");
  }
  return value;
}

function count(options, name) {
  const value = (options ?? {})[name];
  if (value === undefined || value === null) return null;
  if (typeof value !== "number") {
    throw new TypeError(`serve: ${name} must be a number or null, got ${typeof value}`);
  }
  if (!Number.isInteger(value) || value < 1) {
    throw new RangeError(`serve: ${name} must be an integer of at least 1`);
  }
  return value;
}

// Trailers a handler attached with withTrailers(), keyed by the Response they
// belong to. A WeakMap rather than a property on the Response: trailers are not
// part of the Fetch API — no runtime implements them there — so a non-standard
// key on a standard object would mean code written here silently does nothing
// elsewhere, and code from elsewhere silently loses trailers here. The import
// is the honest place for the dependency to show.
const attachedTrailers = new WeakMap();

// Normalizes HeadersInit-ish input to flat [name, value, ...] pairs.
function trailerPairs(init) {
  const flat = [];
  if (init instanceof Headers || (init && typeof init.forEach === "function" && !Array.isArray(init))) {
    init.forEach((value, name) => flat.push(String(name), String(value)));
  } else if (Array.isArray(init)) {
    for (const pair of init) flat.push(String(pair[0]), String(pair[1]));
  } else if (init && typeof init === "object") {
    for (const name of Object.keys(init)) flat.push(name, String(init[name]));
  } else {
    throw new TypeError("withTrailers: trailers must be a Headers, an object, or an array of pairs");
  }
  return flat;
}

// Sends `trailers` after the response body — the header fields that cannot be
// known until the body has been produced, which is what a gRPC status is.
//
// `trailers` is a Headers, a plain object, an array of pairs, or a promise of
// one of those. Returns the same Response, so it reads as a wrapper at the
// point of return.
//
// On HTTP/2 these become a trailing HEADERS frame. On HTTP/1.1 the wire format
// only carries trailer fields that the response's `Trailer` header names, so one
// is added automatically when the names are known in time — which they are for
// everything except a promise attached to a streaming body, where the head has
// already gone out by the time the names exist.
function withTrailers(response, trailers) {
  if (!(response instanceof Response)) {
    throw new TypeError("withTrailers(response, trailers): response must be a Response");
  }
  if (trailers == null) {
    throw new TypeError("withTrailers(response, trailers): trailers must not be null");
  }
  attachedTrailers.set(response, trailers);
  return response;
}

// The header fields that arrived after a response's body — the other half of
// withTrailers(), for a client reading what a server sent.
//
// Resolves once the body has been read to its end, because that is when
// trailers are on the wire; a response whose body is never read settles this
// when the body is dropped rather than waiting forever. Anything that is not a
// fetch response, or that carried no trailers, gives an empty Headers.
//
// Not a property on Response for the same reason withTrailers is not an option
// on it: no runtime exposes trailers on the Fetch API, so a standard-looking
// accessor would be a portability trap.
async function trailersOf(response) {
  if (!(response instanceof Response)) {
    throw new TypeError("trailersOf(response): response must be a Response");
  }
  const read = globalThis.__responseTrailers;
  return typeof read === "function" ? read(response) : new Headers();
}

// Streams a Response's ReadableStream body to the host one chunk at a time.
// Each push awaits the bounded host channel (download backpressure); a guest
// stream error is forwarded so the in-flight response aborts the connection —
// the only honest signal once the status line is on the wire.
async function pumpResponseBody(stream, id, trailers, context) {
  let reader;
  try {
    reader = stream.getReader(); // throws on a locked/consumed stream
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      const chunk = __internal.toBodyChunk(value);
      const accepted = await ops.http_response_body_push(id, chunk);
      if (!accepted) break; // host receiver gone (client disconnected)
    }
    // The body is complete, so anything the trailers were waiting on has
    // happened: resolve them now and send them with the close.
    let pairs = null;
    if (trailers !== null && trailers !== undefined) {
      try {
        pairs = trailerPairs(await trailers);
      } catch {
        pairs = null; // a rejected or malformed trailer set is not worth failing the body over
      }
    }
    await ops.http_response_body_close(id, null, pairs);
  } catch (e) {
    // Aborting the connection is the honest signal — the status line is already
    // on the wire, so there is no status left to change and a clean close would
    // claim a truncated body was complete. But the abort reaches the *client*,
    // and left the server's own author nothing to go on: `serve` has no error
    // hook, so a handler whose stream yields a bad chunk saw a connection reset
    // and no reason for it. Reported so it surfaces where uncaught errors do.
    __internal.failure.report(e, context());
    await ops.http_response_body_close(id, String((e && e.message) || e));
    return e;
  } finally {
    if (reader) reader.releaseLock();
  }
}

// Backs `request.signal`: an AbortSignal that aborts when the client goes away
// before the response was handed over, so a handler doing expensive work can
// stop rather than finish something nobody will read. Called on the handler's
// first read of `.signal` (see __serverRequest), because the watch it starts
// holds a pending op for the life of the request and most handlers never ask.
//
// The op always settles — `false` once the response is delivered — so this
// cannot hold the driven loop open past the request it belongs to. The `catch`
// is for a server torn down mid-request: that is not a failure of the request,
// and must not surface as an unhandled rejection.
function watchDisconnect(requestId) {
  const controller = new AbortController();
  ops
    .http_request_disconnected(requestId)
    .then((gone) => {
      if (gone) {
        controller.abort(new DOMException("The client disconnected.", "AbortError"));
      }
    })
    .catch(() => {});
  return controller.signal;
}

// What the handler is told about the connection a request arrived on, as its
// second argument — the shape Deno.serve passes, so a handler ports either way.
//
// `remoteAddr` is the *socket* peer and only ever that: behind a reverse proxy
// it is the proxy. Resolving `X-Forwarded-For` to the original client is the
// deployment's call, because it takes knowing which hop to trust — a header
// anyone can send is not an identity until something says whose to believe.
// Null when the host has no peer to report, which is honest about not knowing
// rather than handing back an address-shaped object full of blanks.
//
// `peerCertificate` is the client certificate the server verified (D201), or
// null when it does not require one.
//
// Both are read from the host on first access and kept (D216): most handlers
// never look, and the host releases them once the response is sent. A class
// with prototype getters rather than an object literal with getters: V8 builds
// the literal on a slow path, ~400 ns against ~10 for an instance, once per
// request.
class ConnectionInfo {
  #requestId;
  #head;
  #peer = null;
  #remoteAddr;
  constructor(requestId, head) {
    this.#requestId = requestId;
    this.#head = head;
  }
  #read() {
    if (this.#peer === null) {
      checkHead(this.#head);
      this.#peer = ops.http_request_peer(this.#requestId);
    }
    return this.#peer;
  }
  get remoteAddr() {
    if (this.#remoteAddr === undefined) {
      const [host, port] = this.#read();
      this.#remoteAddr = host ? { transport: "tcp", hostname: host, port } : null;
    }
    return this.#remoteAddr;
  }
  get peerCertificate() {
    return this.#read()[2] ?? null;
  }
  toJSON() {
    return { remoteAddr: this.remoteAddr, peerCertificate: this.peerCertificate };
  }
}

const HEAD_RELEASED =
  "request headers and peer are released once the response is sent; read them before the handler returns";

// Throws when the response was handed over, so nothing is left to read. Said
// here rather than by the host: by then a buffered request's id is released,
// and the host can only call it foreign — which it is not.
function checkHead(head) {
  if (head.released) throw new TypeError(HEAD_RELEASED);
}

// A served request's Headers, from the flat list the host validated (D216).
function hostHeaders(flat) {
  return Headers[__internal.hostHeaders](flat);
}

// Runs one request through the handler and writes the response back. Never
// throws: a handler error or a non-Response return becomes a 500. `entry` is the
// structured tuple from http_next_request: [requestId, method, url, hasBody,
// headers] — `headers` is the host's flat [name, value, …] list when
// something already read it (a trusted `traceparent`), otherwise null and
// fetched on first use.
// Names what a handler returned, for the 500's report. Deliberately a shape,
// not the value: a handler's return can hold anything, including secrets.
function describeReturn(v) {
  if (v === null) return "null";
  if (v === undefined) return "undefined";
  const t = typeof v;
  if (t === "object") {
    const name = v.constructor?.name;
    return !name || name === "Object" ? "a plain object" : `a ${name}`;
  }
  return `a ${t}`;
}

// Runs one request under a fresh root mapping carrying its own trace id.
//
// A no-op unless the program loaded `runtime:context`: until then nothing can
// observe a trace, the engine's promise hook is not installed so a mapping would
// not survive the first `await` anyway, and minting an id per request would be
// entropy drawn for nobody. `runtime:http` deliberately does not *import*
// `runtime:context` — that would switch the hook on for every server in the
// runtime (DECISIONS.md D88).
function inRequestScope(entry, trustTraceHeaders, method, url, run) {
  if (!globalThis.__ctx_enabled()) return run();
  const inner = () => inRequestSpan(entry[0], method, url, run);
  // Only a trusted `traceparent` needs the headers now; they are kept in the
  // entry so the handler's request does not fetch them a second time.
  // A header the host refuses is not this loop's to report: left unread, the
  // handler meets the same refusal when it reads `request.headers`.
  if (trustTraceHeaders) {
    try {
      entry[4] = ops.http_request_headers(entry[0]);
    } catch {
      entry[4] = null;
    }
  }
  const trace = inboundTrace(entry[4], trustTraceHeaders);
  const scope = __internal.context.scope;
  // The program imported `runtime:context`, so it owns the mapping's shape —
  // `currentTask().kind` and the per-context values both come from there.
  if (scope !== undefined) return scope(trace, "http-request", inner);
  // It did not, which is the shape a deployment gets when it turned telemetry on
  // without changing any code. There is then nothing that can *read* a mapping,
  // so a fresh trace and a cleared frame is the whole of what a request scope
  // has to be, and the engine's own accessors are enough to install it.
  return rootScope(trace ?? mintTrace(), inner);
}

// A request root built from the engine's accessors alone, for when
// `runtime:context` was never loaded.
function rootScope(traceId, run) {
  const savedTrace = globalThis.__ctx_swap_trace(traceId);
  const savedFrame = globalThis.__ctx_swap(undefined);
  try {
    return run();
  } finally {
    globalThis.__ctx_swap(savedFrame);
    globalThis.__ctx_swap_trace(savedTrace);
  }
}

// A W3C trace id. The same 16 random bytes `runtime:context` mints, drawn the
// same ungated way, because a trace id is a correlation key and not a secret.
function mintTrace() {
  const bytes = ops.random_bytes(16);
  let hex = "";
  for (let i = 0; i < bytes.length; i++) hex += bytes[i].toString(16).padStart(2, "0");
  return hex;
}

// The path of an absolute URL, by slicing rather than by `new URL()`.
//
// Parsing is an **op**, so it would be recorded — and recorded *before* the
// request span exists, landing in the request's trace as a sibling of the
// request rather than a child of it. A span's first act should not be to make a
// record it cannot contain. The host only ever hands this an absolute URL, which
// is why slicing is safe here and would not be in general.
function pathOf(url) {
  const scheme = url.indexOf("://");
  if (scheme === -1) return url;
  const slash = url.indexOf("/", scheme + 3);
  if (slash === -1) return "/";
  const query = url.indexOf("?", slash);
  return query === -1 ? url.slice(slash) : url.slice(slash, query);
}

// The root span of an inbound request's trace, covering the whole handler
// including a streamed response — so every op the handler issues nests under it
// rather than arriving as a flat list an exporter cannot shape.
//
// The name is the method alone. OpenTelemetry's convention is `{method} {route}`
// and falls back to `{method}` when no route is known, which is always here:
// this runtime has no router, and putting the raw path in the name would make
// every distinct URL its own span name — the high-cardinality mistake that makes
// a trace backend unusable. The path travels as an attribute instead.
function inRequestSpan(requestId, method, url, run) {
  const [id, startedAt] = globalThis.__span_open();
  // Nothing is recording — no subscriber, no exporter.
  if (id === 0) return run();

  const parent = globalThis.__ctx_span();
  const traceId = globalThis.__ctx_trace() ?? null;
  // The connection's TLS, read now while the request's head is held (D281):
  // `tls.protocol.*`, `tls.cipher`, `tls.curve`, `tls.next_protocol`.
  const attributes = [
    "http.request.method",
    method,
    "url.path",
    pathOf(url),
    ...ops.diagnostics_http_request_tls(requestId),
  ];
  let ended = false;
  const finish = (status) => {
    if (ended) return;
    ended = true;
    globalThis.__span_close(id, parent, method, startedAt, status, traceId, attributes);
  };

  // Active for the *synchronous* call only. What carries it into the handler's
  // continuations is the capture each promise takes, so restoring here — before
  // the response is finished — is what keeps this request's span out of the
  // accept loop and out of the next request.
  const previous = globalThis.__ctx_swap_span(id);
  let result;
  try {
    result = run();
  } catch (e) {
    finish("error");
    throw e;
  } finally {
    globalThis.__ctx_swap_span(previous);
  }
  // `run()` hands back the handler's promise, so the span ends when the response
  // is complete rather than when the handler first yields.
  // The handler's outcome (D206): the status sent, and what failed. A 5xx
  // or a throw is a server error; a 4xx is the client's, and the span is OK.
  return Promise.resolve(result).then(
    (value) => {
      if (value && typeof value === "object" && "status" in value) {
        attributes.push("http.response.status_code", String(value.status));
        if (value.errorType !== null) attributes.push("error.type", value.errorType);
        finish(value.errorType !== null ? "error" : "ok");
      } else {
        finish("ok");
      }
      return value;
    },
    (error) => {
      finish("error");
      throw error;
    },
  );
}

// The line an unhandled request error is reported with (D206): method, path
// without its query (D141 — a query is where tokens travel), and the trace id
// when there is one.
function requestContext(method, url) {
  const trace = globalThis.__ctx_trace?.() ?? null;
  return `runtime:http: ${method} ${pathOf(url)} failed${trace ? ` (trace ${trace})` : ""}`;
}

// What a thrown value is, in the one word `error.type` wants.
function errorTypeOf(e) {
  return (e && typeof e === "object" && e.constructor?.name) || "Error";
}

// The response for a handler that failed: `onError`'s when it gives one,
// otherwise the plain 500 after the error is reported. An error `onError`
// receives is handled; one it throws, or a non-Response it returns, is not.
async function failedResponse(error, request, onError, context) {
  if (onError !== null) {
    try {
      const response = await onError(error, request ?? null);
      if (response instanceof Response) return response;
      __internal.failure.report(
        new TypeError(`serve() onError returned ${describeReturn(response)} instead of a Response`),
        context(),
      );
    } catch (e) {
      __internal.failure.report(e, context());
    }
    return new Response("Internal Server Error", { status: 500 });
  }
  __internal.failure.report(error, context());
  return new Response("Internal Server Error", { status: 500 });
}

async function handleRequest(entry, handler, onError) {
  const requestId = entry[0];
  // Flipped once the response has been handed over, which is also when the
  // host stops holding anything for this request. Shared with the body stream
  // above, which outlives the handler whenever a handler keeps a reference.
  const answered = { done: false };
  const method = entry[1];
  const url = entry[2];
  const hasBody = entry[3];
  // Set the moment the response goes to the host, which drops the head then.
  const head = { released: false };
  const headers = () =>
    hostHeaders(entry[4] ?? (checkHead(head), ops.http_request_headers(requestId)));
  let response;
  let request;
  let cookies = null;
  // What failed, for the span: the error's class for a throw, the status for a
  // 5xx a handler chose to return.
  let errorType = null;
  const context = () => requestContext(method, url);
  try {
    const init = { method, headers };
    // The body streams from the host chunk-by-chunk; nothing is buffered until
    // the handler consumes it. GET/HEAD must not carry a body in the Request
    // constructor (an unread host stream is dropped when the response ends).
    if (hasBody && method !== "GET" && method !== "HEAD") {
      init.body = new ReadableStream({
        async pull(controller) {
          // The host drops an undrained request body once the response is on
          // its way, so from here the body is over — reading it is not an
          // error, there is simply nothing more. Asking the host again would
          // name a request this agent has already given up (D50).
          if (answered.done) return controller.close();
          const chunk = await ops.http_body_read(requestId);
          if (chunk === null) controller.close();
          else controller.enqueue(chunk);
        },
      });
    }
    request = makeServerRequest(
      url,
      init,
      () => watchDisconnect(requestId),
      requestId,
      ServerRequest,
    );
    response = await handler(request, new ConnectionInfo(requestId, head));
    cookies = requestCookieMaps.get(request) ?? null;
    if (!(response instanceof Response)) {
      // A handler that returns something else has a bug, and coercing it with
      // `String(value)` shipped that bug as a 200: `return { ok: true }` went
      // out as the body "[object Object]", successfully. It is a 500, and the
      // reason is reported so it is not invisible — the response itself says
      // nothing, since a handler's mistake is not the client's business.
      const error = new TypeError(
        `runtime:http handler returned ${describeReturn(response)} instead of a Response`,
      );
      errorType = "TypeError";
      response = await failedResponse(error, request, onError, context);
    }
  } catch (e) {
    cookies = request ? (requestCookieMaps.get(request) ?? null) : null;
    // Same reasoning: a thrown handler is a 500 to the client and a reported
    // error to the developer, rather than a silent one — unless `onError`
    // answers for it.
    errorType = errorTypeOf(e);
    response = await failedResponse(e, request, onError, context);
  }

  // Fast path: hand a buffered body to http_respond without an async round-trip.
  // A deferred string body crosses as-is (encoded Rust-side — no utf8_encode op
  // and no intermediate JS byte buffer); already-materialized bytes pass
  // through. Only a streaming body goes through the chunk pump.
  const parts = response[__internal.parts]();
  let out = null;
  let stream = null;
  if (parts.str !== null && parts.str !== undefined) {
    out = parts.str;
  } else if (parts.file !== null) {
    out = parts.file;
  } else if (parts.bytes !== null) {
    out = parts.bytes;
  } else if (parts.stream) {
    stream = parts.stream;
  }
  const streamId = stream ? ops.http_response_body_new() : null;

  // Trailers attached with withTrailers(). A buffered body is already complete,
  // so they can be awaited here and cross with the response; a streamed body's
  // cannot, so `true` tells the host to expect them at close time.
  let trailers = attachedTrailers.get(response);
  let trailerArg = null;
  if (trailers !== undefined) {
    if (stream) {
      trailerArg = true;
    } else {
      try {
        trailerArg = trailerPairs(await trailers);
      } catch {
        trailerArg = null;
      }
    }
  }

  // A **buffered** response is complete, so the host gives the request up as it
  // sends it — nothing can still read the body. A **streamed** one is different
  // precisely because it may be echoing that body (`new Response(request.body)`),
  // so the request lives until the pump ends. This mirrors where the host
  // releases the id, and the two must agree or one of them is wrong.
  if (stream === null) answered.done = true;
  head.released = true;
  const args = [requestId, parts.status, out, streamId, trailerArg];
  // HTTP/1.1 sends only the trailer fields named in a `Trailer` header, so add
  // one when the names are known and the handler did not declare them itself.
  // HTTP/2 needs nothing here — this is the one place the two versions differ.
  const declared = Array.isArray(trailerArg) && trailerArg.length > 0;
  // `parts.headers` is flat, with names already lowercase.
  const flatHeaders = parts.headers;
  let hasTrailerHeader = false;
  for (let i = 0; i < flatHeaders.length; i += 2) {
    if (flatHeaders[i] === "trailer") hasTrailerHeader = true;
    args.push(flatHeaders[i], flatHeaders[i + 1]);
  }
  // What the handler changed on `request.cookies`, beside whatever
  // `Set-Cookie` headers the response carries itself.
  if (cookies) {
    for (const header of cookies.toSetCookieHeaders()) args.push("set-cookie", header);
  }
  if (declared && !hasTrailerHeader) {
    const names = [];
    for (let i = 0; i < trailerArg.length; i += 2) names.push(trailerArg[i]);
    args.push("trailer", names.join(", "));
  }
  // Fire-and-forget: the response is dispatched on this op; not awaiting saves a
  // microtask/tick per request. http_respond only sends on a oneshot (never
  // rejects), so there is no rejection to surface. For a streaming body the
  // status/headers go out now and the chunks flow behind them via the pump.
  if (parts.file !== null) {
    // `new Response(file(path))`: the host reads the file and answers, so its
    // bytes never become a JS buffer (D145). A read that fails there has
    // already answered with a 500; one refused FileRead is thrown here, before
    // the request was given up, so it is answered here.
    try {
      ops.http_respond_file(...args).catch((e) => __internal.failure.report(e, context()));
    } catch (e) {
      __internal.failure.report(e, context());
      ops.http_respond(requestId, 500, null, null, null);
    }
  } else {
    ops.http_respond(...args);
  }
  if (stream) {
    const failed = await pumpResponseBody(stream, streamId, trailers, context);
    answered.done = true;
    if (failed !== undefined && errorType === null) errorType = errorTypeOf(failed);
  }
  if (errorType === null && parts.status >= 500) errorType = String(parts.status);
  return { status: parts.status, errorType };
}

// The handle returned by serve(): `addr` resolves to the bound address,
// `finished` resolves when the accept loop ends, `stop()` shuts it down.
class Server {
  constructor(
    hostname,
    port,
    tls,
    timeouts,
    maxConnections,
    maxConnectionsPerIp,
    maxRequestBodySize,
    reusePort,
    trustTraceHeaders,
    handler,
    onError,
  ) {
    let resolveAddr, rejectAddr, resolveFinished, rejectFinished;
    this.addr = new Promise((res, rej) => {
      resolveAddr = res;
      rejectAddr = rej;
    });
    this.finished = new Promise((res, rej) => {
      resolveFinished = res;
      rejectFinished = rej;
    });
    this._id = null;
    this._stopped = false;
    this._tls = tls !== null;

    (async () => {
      let info;
      try {
        // The ALPN list takes the whole argument tail, so everything else —
        // including the timeouts — is passed positionally before it.
        info = tls
          ? await ops.http_serve(
              hostname,
              port,
              tls.cert,
              tls.key,
              ...timeouts,
              maxConnections,
              maxConnectionsPerIp,
              maxRequestBodySize,
              reusePort,
              tls.requestCert,
              tls.ca,
              tls.crl,
              ...tls.alpn,
            )
          : await ops.http_serve(
              hostname,
              port,
              null,
              null,
              ...timeouts,
              maxConnections,
              maxConnectionsPerIp,
              maxRequestBodySize,
              reusePort,
            );
      } catch (e) {
        // A server that never bound has not "finished" — resolving `finished`
        // here made a failed bind indistinguishable from a clean shutdown, so
        // `await server.finished` returned normally and the program carried on
        // as though it had served. Both promises reject with the same error.
        rejectAddr(e);
        rejectFinished(e);
        // `finished` is marked handled so one failure is reported once: `addr`
        // is the promise that answers "did it bind", so that is the one left
        // for the unhandled-rejection path when nobody is watching. A program
        // that *does* await `finished` still sees the rejection — this only
        // suppresses the duplicate report, not the error.
        this.finished.catch(() => {});
        return;
      }
      this._id = info.id;
      resolveAddr({ hostname: info.localAddress, port: info.localPort });

      while (!this._stopped) {
        const flat = await ops.http_next_request(this._id);
        if (flat === null) break; // server closed
        
        let i = 0;
        while (i < flat.length) {
          const requestId = flat[i++];
          const method = flat[i++];
          const url = flat[i++];
          const hasBody = flat[i++];

          // Handle each concurrently, each in its own async-context scope so
          // that `currentTask().traceId` — and anything the program's own
          // contexts put there — belongs to this request and not to the accept
          // loop that dispatched it.
          const entry = [requestId, method, url, hasBody, null];
          inRequestScope(entry, trustTraceHeaders, method, url, () =>
            handleRequest(entry, handler, onError),
          );
        }
      }
      resolveFinished();
    })();
  }

  // Replaces the TLS credentials for connections accepted from now on (D200):
  // `{ cert, key }`, and `ca`/`crl` on a server with requestCert. What is left
  // out keeps its current value; open connections keep theirs. Throws, and
  // keeps serving the current certificate, when the new one does not load or
  // its key does not match.
  async setSecureContext(context) {
    if (!this._tls) throw new TypeError("setSecureContext: this server does not use TLS");
    const args = secureContextArgs("serve", context);
    await this.addr;
    try {
      ops.http_set_secure_context(this._id, ...args);
    } catch (e) {
      // The current certificate is still being served; say why the new one
      // was not taken, with the host's code (ERR_TLS).
      const error = new TypeError(`setSecureContext: ${e.message}`);
      if (e.code !== undefined) error.code = e.code;
      throw error;
    }
  }

  async stop() {
    this._stopped = true;
    if (this._id !== null) await ops.http_close(this._id);
    await this.finished;
  }
}

// serve(handler) | serve(options, handler). Returns a Server immediately; the
// accept loop starts in the background.
// `SO_REUSEPORT`: let several processes bind this same port and have the kernel
// balance connections across them — how a server is run across cores without a
// front proxy, and how one is replaced without dropping connections. Unix-only;
// the host refuses it elsewhere rather than binding exclusively and leaving the
// caller to find out when a second process cannot start.
function parseReusePort(options) {
  const value = options.reusePort;
  if (value === undefined) return false;
  if (typeof value !== "boolean") {
    throw new TypeError(`serve: reusePort must be a boolean, got ${typeof value}`);
  }
  return value;
}

// W3C trace-context: `traceparent: 00-<32 hex trace-id>-<16 hex span-id>-<flags>`.
// Only the trace id is read; this runtime does not join a remote span.
const TRACEPARENT = /^[0-9a-f]{2}-([0-9a-f]{32})-[0-9a-f]{16}-[0-9a-f]{2}$/;

// Whether to believe an inbound `traceparent`. **Off by default**: the header
// arrives from whoever opened the connection, and a trace id is a correlation
// key that lands in logs and in every downstream request this one makes. Trusted
// by default, any client could stitch its requests into another tenant's trace,
// or replay one id across millions of requests and make a whole trace tree
// useless. Deny-by-default on untrusted input is the rule the rest of this
// runtime is built on, and an inbound header is untrusted input.
//
// Turn it on only behind a proxy that overwrites the header — which is what a
// mesh sidecar or an ingress controller does — and where the port is not
// reachable from outside it.
function parseTrustTraceHeaders(options) {
  const value = options.trustTraceHeaders;
  if (value === undefined) return false;
  if (typeof value !== "boolean") {
    throw new TypeError(
      `serve: trustTraceHeaders must be a boolean, got ${typeof value}`,
    );
  }
  return value;
}

// The trace id to run a request under, or null to mint a fresh one.
// `flat` is the host's [name, value, …] list: names lowercase, values trimmed.
function inboundTrace(flat, trust) {
  if (!trust || flat === null) return null;
  for (let i = 0; i + 1 < flat.length; i += 2) {
    if (flat[i] !== "traceparent") continue;
    const match = TRACEPARENT.exec(flat[i + 1].toLowerCase());
    // A malformed or all-zero id is refused rather than propagated: it is the
    // usual shape of a field that was never filled in.
    if (match === null || /^0+$/.test(match[1])) return null;
    return match[1];
  }
  return null;
}

// ---- cookies (D144) --------------------------------------------------------
//
// Bun's `Cookie` and `CookieMap`, lenient in and strict out. Parsing a `Cookie`
// header skips what is malformed, because browsers send junk. Serializing
// refuses every cookie a browser would silently discard (a `__Host-` cookie
// with a `Domain`, `SameSite=None` without `Secure`, …), because a cookie that
// looks set while the browser has thrown it away is a login that fails with
// nothing in any log.

// An RFC 6265 cookie-name: an RFC 7230 token.
const COOKIE_NAME = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
// What may not appear in a Domain or Path attribute: it would end the attribute
// or corrupt the header.
const ATTRIBUTE_BREAK = /[;\x00-\x1f\x7f]/;
const SAME_SITE = new Set(["strict", "lax", "none"]);
// RFC 6265bis §5.6, in octets.
const MAX_COOKIE_OCTETS = 4096;
const MAX_ATTRIBUTE_OCTETS = 1024;
const utf8 = new TextEncoder();
const EPOCH = new Date(0);

// A cookie value as a program wrote it, decoded: `%XX` sequences become the
// text they encode. A malformed sequence keeps its raw text rather than being
// replaced — a value is data, and a substitution character loses it.
function decodeCookieValue(value) {
  if (!value.includes("%")) return value;
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

function checkCookieName(name) {
  if (typeof name !== "string" || name === "") throw new TypeError("name is required");
  if (!COOKIE_NAME.test(name)) {
    throw new TypeError("Invalid cookie name: contains invalid characters");
  }
}

function checkAttribute(kind, value) {
  if (value != null && ATTRIBUTE_BREAK.test(value)) {
    throw new TypeError(`Invalid cookie ${kind}: contains invalid characters`);
  }
}

function toExpires(expires) {
  if (expires == null) return null;
  const date = expires instanceof Date ? new Date(expires.getTime()) : new Date(expires);
  if (Number.isNaN(date.getTime())) {
    throw new RangeError("expires must be a valid Date (or Number)");
  }
  return date;
}

function toSameSite(sameSite) {
  if (sameSite == null) return "lax";
  // Any letter case: Bun spells these in lower case, Deno capitalised.
  const lower = String(sameSite).toLowerCase();
  if (!SAME_SITE.has(lower)) {
    throw new TypeError("Invalid sameSite value. Must be 'strict', 'lax', or 'none'");
  }
  return lower;
}

// The attributes of a `Set-Cookie` header, as a Cookie's options.
function parseSetCookie(text) {
  const parts = String(text).split(";");
  const pair = parts.shift();
  const equals = pair.indexOf("=");
  if (equals === -1) throw new TypeError("Invalid cookie string: empty");
  const init = {
    name: pair.slice(0, equals).trim(),
    value: decodeCookieValue(pair.slice(equals + 1).trim()),
  };
  for (const part of parts) {
    const at = part.indexOf("=");
    const key = (at === -1 ? part : part.slice(0, at)).trim().toLowerCase();
    const value = at === -1 ? "" : part.slice(at + 1).trim();
    switch (key) {
      case "domain":
        if (value !== "") init.domain = value.toLowerCase();
        break;
      case "path":
        if (value.startsWith("/")) init.path = value;
        break;
      case "expires": {
        const time = Date.parse(value);
        if (!Number.isNaN(time)) init.expires = new Date(time);
        break;
      }
      case "max-age":
        if (/^-?\d+$/.test(value)) init.maxAge = Number(value);
        break;
      case "secure":
        init.secure = true;
        break;
      case "httponly":
        init.httpOnly = true;
        break;
      case "partitioned":
        init.partitioned = true;
        break;
      case "samesite":
        if (SAME_SITE.has(value.toLowerCase())) init.sameSite = value.toLowerCase();
        break;
      // Anything else is an attribute this cookie does not use.
    }
  }
  return init;
}

class Cookie {
  constructor(nameOrInit, value, options) {
    let init;
    if (typeof nameOrInit === "string" && value === undefined && options === undefined) {
      init = parseSetCookie(nameOrInit);
    } else if (nameOrInit !== null && typeof nameOrInit === "object") {
      init = nameOrInit;
    } else {
      init = { ...options, name: nameOrInit, value };
    }
    checkCookieName(init.name);
    checkAttribute("domain", init.domain);
    checkAttribute("path", init.path);
    this.name = init.name;
    this.value = init.value == null ? "" : String(init.value);
    this.domain = init.domain ?? null;
    this.path = init.path ?? "/";
    this.expires = toExpires(init.expires);
    this.maxAge = init.maxAge ?? null;
    this.secure = Boolean(init.secure);
    this.httpOnly = Boolean(init.httpOnly);
    this.sameSite = toSameSite(init.sameSite);
    this.partitioned = Boolean(init.partitioned);
  }

  // Parses one `Set-Cookie` header value.
  static parse(text) {
    return new Cookie(parseSetCookie(text));
  }

  static from(name, value, options) {
    return new Cookie(name, value, options);
  }

  // `maxAge` decides when there is one, as RFC 6265 requires; a cookie with
  // neither lasts the session, which has not ended.
  isExpired() {
    if (this.maxAge != null) return this.maxAge <= 0;
    if (this.expires !== null) return this.expires.getTime() <= Date.now();
    return false;
  }

  // The `Set-Cookie` header value — or a TypeError naming the rule, for a
  // cookie a browser would discard.
  serialize() {
    checkCookieName(this.name);
    checkAttribute("domain", this.domain);
    checkAttribute("path", this.path);
    const sameSite = toSameSite(this.sameSite);
    const expires = toExpires(this.expires);
    if (this.maxAge != null && !Number.isInteger(this.maxAge)) {
      throw new TypeError(`Invalid cookie maxAge: ${this.maxAge} is not an integer`);
    }
    const refuse = (why) => {
      throw new TypeError(`Cookie "${this.name}" would be rejected by browsers: ${why}`);
    };
    if (sameSite === "none" && !this.secure) refuse("SameSite=None requires Secure");
    if (this.partitioned && !this.secure) refuse("Partitioned requires Secure");
    if (this.name.startsWith("__Secure-") && !this.secure) {
      refuse("a __Secure- cookie requires Secure");
    }
    if (this.name.startsWith("__Host-")) {
      if (!this.secure) refuse("a __Host- cookie requires Secure");
      if (this.domain !== null) refuse("a __Host- cookie must not have a Domain");
      if (this.path !== "/") refuse('a __Host- cookie must have Path=/');
    }
    // RFC 6265bis §5.6: a browser drops a cookie whose name and value exceed
    // 4096 octets together, and ignores a Domain or Path over 1024 — which
    // sets the cookie somewhere else, so a later delete misses it. The value
    // is measured as sent, after percent-encoding (which leaves it ASCII).
    const value = encodeURIComponent(this.value);
    const size = this.name.length + value.length;
    if (size > MAX_COOKIE_OCTETS) {
      refuse(`name and value are ${size} bytes once encoded; the limit is ${MAX_COOKIE_OCTETS}`);
    }
    for (const [kind, text] of [["Domain", this.domain], ["Path", this.path]]) {
      const octets = text === null ? 0 : utf8.encode(text).length;
      if (octets > MAX_ATTRIBUTE_OCTETS) {
        refuse(`its ${kind} is ${octets} bytes; the limit is ${MAX_ATTRIBUTE_OCTETS}`);
      }
    }
    let out = `${this.name}=${value}`;
    if (this.domain !== null) out += `; Domain=${this.domain}`;
    out += `; Path=${this.path}`;
    if (expires !== null) out += `; Expires=${expires.toUTCString()}`;
    if (this.maxAge != null) out += `; Max-Age=${this.maxAge}`;
    if (this.secure) out += "; Secure";
    if (this.httpOnly) out += "; HttpOnly";
    if (this.partitioned) out += "; Partitioned";
    out += `; SameSite=${sameSite[0].toUpperCase()}${sameSite.slice(1)}`;
    return out;
  }

  toString() {
    return this.serialize();
  }

  toJSON() {
    const json = { name: this.name, value: this.value };
    if (this.domain !== null) json.domain = this.domain;
    json.path = this.path;
    if (this.expires !== null) json.expires = this.expires.toISOString();
    if (this.maxAge != null) json.maxAge = this.maxAge;
    json.secure = this.secure;
    json.sameSite = this.sameSite;
    json.httpOnly = this.httpOnly;
    json.partitioned = this.partitioned;
    return json;
  }
}

// The name → value pairs of a `Cookie` request header. What is malformed is
// skipped, and the first of a duplicated name wins: browsers send the most
// specific cookie first (RFC 6265 §5.4).
function parseCookieHeader(header, into) {
  for (const part of String(header).split(";")) {
    const equals = part.indexOf("=");
    if (equals === -1) continue;
    const name = part.slice(0, equals).trim();
    if (name === "" || into.has(name)) continue;
    into.set(name, decodeCookieValue(part.slice(equals + 1).trim()));
  }
}

// The `secrets` of a signed or sealed cookie (D161): a non-empty array of
// strings, bytes or `Secret`s, each at least 32 bytes. The first signs or
// seals; all are tried when reading, which is how a key is rotated.
const SECRET_VALUE = Symbol.for("runtime.secret.value");
const MIN_COOKIE_SECRET = 32;

function cookieSecrets(secrets) {
  if (!Array.isArray(secrets) || secrets.length === 0) {
    throw new TypeError("secrets must be a non-empty array, newest first");
  }
  return secrets.map((secret, i) => {
    let value = secret;
    if (value !== null && typeof value === "object" && SECRET_VALUE in value) {
      value = value[SECRET_VALUE];
    }
    let bytes;
    if (typeof value === "string") bytes = utf8.encode(value);
    else if (value instanceof ArrayBuffer) bytes = new Uint8Array(value);
    else if (ArrayBuffer.isView(value)) {
      bytes = new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
    } else {
      throw new TypeError(`secrets[${i}] must be a string, bytes, or a Secret`);
    }
    if (bytes.byteLength < MIN_COOKIE_SECRET) {
      throw new TypeError(
        `secrets[${i}] is ${bytes.byteLength} bytes; a cookie secret needs at least ${MIN_COOKIE_SECRET}`,
      );
    }
    return bytes;
  });
}

function checkCookieText(value) {
  if (typeof value !== "string") throw new TypeError("a signed or sealed cookie value must be a string");
  return value;
}

// The server-side expiry, in Unix seconds, from the cookie's own `maxAge` or
// `expires`; 0 when it has neither. Never 0 when it has one, even if already
// past, so "expired" cannot read as "no expiry".
function cookieExpiry(options) {
  let at = null;
  if (options.maxAge != null) at = Date.now() + options.maxAge * 1000;
  else if (options.expires != null) at = toExpires(options.expires).getTime();
  if (at === null) return 0;
  return Math.max(1, Math.floor(at / 1000));
}

function expired(expiry) {
  return expiry !== 0 && expiry * 1000 <= Date.now();
}

class CookieMap {
  #values = new Map();
  // One `Set-Cookie` per name, the last change made to it.
  #changes = new Map();

  constructor(init) {
    if (init == null) return;
    if (typeof init === "string") {
      parseCookieHeader(init, this.#values);
    } else if (Array.isArray(init)) {
      for (const [name, value] of init) this.#values.set(String(name), String(value));
    } else if (typeof init === "object") {
      for (const [name, value] of Object.entries(init)) this.#values.set(name, String(value));
    } else {
      throw new TypeError("CookieMap expects a cookie header string, an object, or pairs");
    }
  }

  get size() {
    return this.#values.size;
  }

  get(name) {
    return this.#values.get(name) ?? null;
  }

  has(name) {
    return this.#values.has(name);
  }

  // `set(name, value, options?)`, `set(init)` or `set(cookie)`. Serialized
  // here, so a cookie a browser would reject throws at the line that made it.
  set(nameOrCookie, value, options) {
    const cookie =
      nameOrCookie instanceof Cookie
        ? nameOrCookie
        : typeof nameOrCookie === "object" && nameOrCookie !== null
          ? new Cookie(nameOrCookie)
          : new Cookie(nameOrCookie, value, options);
    const header = cookie.serialize();
    this.#values.set(cookie.name, cookie.value);
    this.#changes.delete(cookie.name);
    this.#changes.set(cookie.name, header);
  }

  // `delete(name, options?)` or `delete({ name, … })`. The cookie is expired
  // with the `path` and `domain` it was set with, which is what makes a
  // browser drop it. A `__Host-`/`__Secure-` cookie is deleted with
  // `secure: true`, since the browser ignores anything else for it.
  delete(nameOrOptions, options) {
    const init =
      typeof nameOrOptions === "object" && nameOrOptions !== null
        ? { ...nameOrOptions }
        : { ...options, name: nameOrOptions };
    const cookie = new Cookie({
      name: init.name,
      value: "",
      domain: init.domain,
      path: init.path,
      secure: init.secure,
      partitioned: init.partitioned,
      sameSite: init.sameSite,
      expires: EPOCH,
    });
    const header = cookie.serialize();
    this.#values.delete(cookie.name);
    this.#changes.delete(cookie.name);
    this.#changes.set(cookie.name, header);
  }

  // Signed and sealed cookies (D161). The `set*` forms take the cookie options
  // plus `secrets`; the `get*` forms take `{ secrets }` and answer null for a
  // cookie that is missing, malformed, tampered, under another key, or past
  // the expiry it was written with — one branch for every bad case.
  setSigned(name, value, options = {}) {
    checkCookieName(name);
    const { secrets, ...cookieOptions } = options;
    const keys = cookieSecrets(secrets);
    const text = checkCookieText(value);
    const expiry = cookieExpiry(cookieOptions);
    const tag = ops.cookie_sign(keys, name, expiry, text);
    this.set(name, `${text}.${expiry}.${tag}`, cookieOptions);
  }

  getSigned(name, options = {}) {
    const keys = cookieSecrets(options.secrets);
    const raw = this.#values.get(name);
    if (raw === undefined) return null;
    const tagAt = raw.lastIndexOf(".");
    const expiryAt = raw.lastIndexOf(".", tagAt - 1);
    if (tagAt === -1 || expiryAt === -1) return null;
    const expiryText = raw.slice(expiryAt + 1, tagAt);
    if (!/^\d{1,15}$/.test(expiryText)) return null;
    const expiry = Number(expiryText);
    const value = raw.slice(0, expiryAt);
    if (!ops.cookie_verify(keys, name, expiry, value, raw.slice(tagAt + 1))) return null;
    return expired(expiry) ? null : value;
  }

  setSealed(name, value, options = {}) {
    checkCookieName(name);
    const { secrets, ...cookieOptions } = options;
    const keys = cookieSecrets(secrets);
    const text = checkCookieText(value);
    const expiry = cookieExpiry(cookieOptions);
    // The nonce comes through the Entropy gate, as a password salt does.
    const nonce = crypto.getRandomValues(new Uint8Array(12));
    this.set(name, ops.cookie_seal(keys, name, expiry, text, nonce), cookieOptions);
  }

  getSealed(name, options = {}) {
    const keys = cookieSecrets(options.secrets);
    const raw = this.#values.get(name);
    if (raw === undefined) return null;
    const opened = ops.cookie_open(keys, name, raw);
    if (opened === null) return null;
    const [expiry, value] = opened;
    return expired(expiry) ? null : value;
  }

  // What changed, as `Set-Cookie` header values. `serve()` sends these itself
  // for `request.cookies`; this is for building a response any other way.
  toSetCookieHeaders() {
    return [...this.#changes.values()];
  }

  toJSON() {
    return Object.fromEntries(this.#values);
  }

  entries() {
    return this.#values.entries();
  }

  keys() {
    return this.#values.keys();
  }

  values() {
    return this.#values.values();
  }

  forEach(callback, thisArg) {
    for (const [name, value] of this.#values) callback.call(thisArg, value, name, this);
  }

  [Symbol.iterator]() {
    return this.#values.entries();
  }
}

// Most handlers never read cookies. Keep the accessor on one shared prototype,
// and allocate the map only on first access (D144). In particular, don't add a
// closure and own-property descriptor to every incoming request.
const requestCookieMaps = new WeakMap();
class ServerRequest extends Request {
  get cookies() {
    let cookies = requestCookieMaps.get(this);
    if (cookies === undefined) {
      cookies = new CookieMap(this.headers.get("cookie") ?? "");
      requestCookieMaps.set(this, cookies);
    }
    return cookies;
  }
}
// The subclass is how the accessor is shared, not a type a handler should see:
// `req.constructor === Request` and `console.log(req)` stay what they were.
Object.defineProperty(ServerRequest.prototype, "constructor", {
  value: Request,
  writable: true,
  enumerable: false,
  configurable: true,
});

function serve(options, handler) {
  if (typeof options === "function") {
    handler = options;
    options = {};
  }
  if (typeof handler !== "function") {
    throw new TypeError("serve(options, handler): handler must be a function");
  }
  const { hostname, port } = parseAddress(options);
  // Parsed before the bind, so a bad option is a TypeError rather than a port
  // that is claimed and then abandoned.
  return new Server(
    hostname,
    port,
    parseTls(options),
    parseTimeouts(options),
    parseMaxConnections(options),
    parseMaxConnectionsPerIp(options),
    parseMaxRequestBodySize(options),
    parseReusePort(options),
    parseTrustTraceHeaders(options),
    handler,
    parseOnError(options),
  );
}

// `onError(error, request)` (D206): optional, a function.
function parseOnError(options) {
  const onError = options.onError;
  if (onError === undefined || onError === null) return null;
  if (typeof onError !== "function") {
    throw new TypeError("serve(): onError must be a function");
  }
  return onError;
}

// ---- CSRF tokens (D162) ----------------------------------------------------
//
// Bun's `CSRF.generate`/`CSRF.verify`, with the differences D162 records: the
// secret and the session ID are required, `verify` answers `false` rather than
// throwing for any bad token (it is request input), and `verify` given the
// request also checks what the browser says about where it came from.

const CSRF_LIFETIME_MS = 86_400_000;
const GENERATE_OPTIONS = new Set(["sessionId", "expiresIn", "encoding", "algorithm"]);
const VERIFY_OPTIONS = new Set([
  "secret",
  "sessionId",
  "maxAge",
  "encoding",
  "algorithm",
  "request",
  "trustedOrigins",
]);

function csrfOptions(options, allowed, fn) {
  if (options === null || typeof options !== "object" || Array.isArray(options)) {
    throw new TypeError(`CSRF.${fn} options must be an object`);
  }
  for (const key of Object.keys(options)) {
    if (!allowed.has(key)) throw new TypeError(`unknown CSRF.${fn} option "${key}"`);
  }
  // One format. Bun's other choices would be read wrongly, so they throw.
  if (options.encoding !== undefined && options.encoding !== "base64url") {
    throw new TypeError('CSRF tokens are base64url; encoding must be "base64url"');
  }
  if (options.algorithm !== undefined && options.algorithm !== "sha256") {
    throw new TypeError('CSRF tokens are HMAC-SHA256; algorithm must be "sha256"');
  }
  const { sessionId } = options;
  if (typeof sessionId !== "string" || sessionId === "") {
    throw new TypeError(
      "sessionId is required: a token not bound to a session would work for every user",
    );
  }
  return options;
}

function csrfSecrets(secret, fn) {
  if (secret == null) throw new TypeError(`CSRF.${fn} needs a secret`);
  return cookieSecrets(Array.isArray(secret) ? secret : [secret]);
}

function positiveMs(value, name) {
  if (value === undefined) return CSRF_LIFETIME_MS;
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    throw new TypeError(`${name} must be a positive number of milliseconds`);
  }
  return value;
}

// What the browser reports about where the request came from. Go 1.25's
// `CrossOriginProtection` rule: `Sec-Fetch-Site` first, then `Origin` against
// the request's own origin; with neither, there is nothing to judge by.
function fromThisSite(request, trustedOrigins) {
  if (!(request instanceof Request)) throw new TypeError("request must be a Request");
  const trusted = (trustedOrigins ?? []).map((o) => new URL(o).origin);
  const origin = request.headers.get("origin");
  if (origin !== null && trusted.includes(origin)) return true;
  const site = request.headers.get("sec-fetch-site");
  if (site !== null) return site === "same-origin" || site === "none";
  if (origin !== null) return origin === new URL(request.url).origin;
  return true;
}

const CSRF = {
  generate(secret, options = {}) {
    const keys = csrfSecrets(secret, "generate");
    const { sessionId, expiresIn } = csrfOptions(options, GENERATE_OPTIONS, "generate");
    const lifetime = positiveMs(expiresIn, "expiresIn");
    // The nonce comes through the Entropy gate.
    const nonce = crypto.getRandomValues(new Uint8Array(16));
    return ops.csrf_generate(keys, sessionId, Date.now(), lifetime, nonce);
  },

  verify(token, options = {}) {
    const { sessionId, maxAge, request, trustedOrigins, secret } = csrfOptions(
      options,
      VERIFY_OPTIONS,
      "verify",
    );
    const keys = csrfSecrets(secret, "verify");
    const limit = positiveMs(maxAge, "maxAge");
    if (request !== undefined && !fromThisSite(request, trustedOrigins)) return false;
    if (typeof token !== "string" || token === "") return false;
    return ops.csrf_verify(keys, sessionId, token, Date.now(), limit);
  },
};

// ---- Webhooks (D163) -------------------------------------------------------
//
// The Standard Webhooks reference library's API and messages: `new Webhook`,
// `sign`, `verify`, `WebhookVerificationError`. Beyond it: Ed25519 (`v1a`),
// several secrets for rotation, a `Headers` for `verify`, a `tolerance`, the
// spec's 24-byte minimum, and secret generation.

const WEBHOOK_TOLERANCE_SECONDS = 5 * 60;
const MIN_WEBHOOK_SECRET = 24;
const utf8Decoder = new TextDecoder();

class WebhookVerificationError extends Error {
  constructor(message) {
    super(message);
    this.name = "WebhookVerificationError";
  }
}

function fromBase64(text, what) {
  try {
    return Uint8Array.from(atob(text), (c) => c.charCodeAt(0));
  } catch {
    throw new TypeError(`${what} is not valid base64`);
  }
}

function toBase64(bytes) {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

function asBytes(value, what) {
  if (typeof value === "string") return utf8.encode(value);
  if (value instanceof ArrayBuffer) return new Uint8Array(value);
  if (ArrayBuffer.isView(value)) return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
  throw new TypeError(`${what} must be a string or bytes`);
}

function sameBytes(a, b) {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

// One key: an HMAC secret (`v1`), an Ed25519 secret key that signs and
// verifies, or an Ed25519 public key that only verifies (`v1a`).
function webhookKey(secret, raw) {
  let value = secret;
  if (value !== null && typeof value === "object" && SECRET_VALUE in value) {
    value = value[SECRET_VALUE];
  }
  let hmac;
  if (raw) {
    hmac = asBytes(value, "a raw webhook secret");
  } else if (typeof value !== "string") {
    throw new TypeError(
      'a webhook secret is a whsec_, whsk_ or whpk_ string, or bytes with { format: "raw" }',
    );
  } else if (value.startsWith("whsk_")) {
    const bytes = fromBase64(value.slice(5), "the whsk_ key");
    if (bytes.length !== 32 && bytes.length !== 64) {
      throw new TypeError(`a whsk_ key is 32 or 64 bytes, not ${bytes.length}`);
    }
    const seed = bytes.slice(0, 32);
    const publicKey = ops.okp_public("Ed25519", seed);
    if (bytes.length === 64 && !sameBytes(bytes.slice(32), publicKey)) {
      throw new TypeError("the whsk_ key's public half does not match its seed");
    }
    return { seed, publicKey };
  } else if (value.startsWith("whpk_")) {
    const publicKey = fromBase64(value.slice(5), "the whpk_ key");
    if (publicKey.length !== 32) {
      throw new TypeError(`a whpk_ key is 32 bytes, not ${publicKey.length}`);
    }
    return { publicKey };
  } else {
    hmac = fromBase64(value.startsWith("whsec_") ? value.slice(6) : value, "the webhook secret");
  }
  if (hmac.length < MIN_WEBHOOK_SECRET) {
    throw new TypeError(
      `a webhook secret must be at least ${MIN_WEBHOOK_SECRET} bytes; this one is ${hmac.length}`,
    );
  }
  return { hmac };
}

// What is signed: `id.timestamp.payload`, with the payload's own bytes.
function signedContent(msgId, seconds, payload) {
  const head = utf8.encode(`${msgId}.${seconds}.`);
  const body = asBytes(payload, "payload");
  const out = new Uint8Array(head.length + body.length);
  out.set(head);
  out.set(body, head.length);
  return out;
}

function headerOf(headers, name) {
  if (headers instanceof Headers) return headers.get(name);
  if (headers === null || typeof headers !== "object") {
    throw new TypeError("headers must be a Headers or an object");
  }
  for (const key of Object.keys(headers)) {
    if (key.toLowerCase() === name) return headers[key];
  }
  return null;
}

class Webhook {
  #keys;

  constructor(secret, options = {}) {
    if (options === null || typeof options !== "object") {
      throw new TypeError("Webhook options must be an object");
    }
    for (const key of Object.keys(options)) {
      if (key !== "format") throw new TypeError(`unknown Webhook option "${key}"`);
    }
    if (options.format !== undefined && options.format !== "raw") {
      throw new TypeError('format must be "raw" when given');
    }
    const secrets = Array.isArray(secret) ? secret : [secret];
    if (secrets.length === 0) throw new TypeError("Webhook needs at least one secret");
    this.#keys = secrets.map((s) => webhookKey(s, options.format === "raw"));
  }

  // A `whsec_` secret of 32 random bytes.
  static generateSecret() {
    return `whsec_${toBase64(crypto.getRandomValues(new Uint8Array(32)))}`;
  }

  // An Ed25519 pair: `whsk_` (seed then public key, 64 bytes) and `whpk_`.
  static generateKeyPair() {
    const seed = crypto.getRandomValues(new Uint8Array(32));
    const publicKey = ops.okp_public("Ed25519", seed);
    const both = new Uint8Array(64);
    both.set(seed);
    both.set(publicKey, 32);
    return { secretKey: `whsk_${toBase64(both)}`, publicKey: `whpk_${toBase64(publicKey)}` };
  }

  // The `webhook-signature` value: one signature per key that can sign.
  sign(msgId, timestamp, payload) {
    if (typeof msgId !== "string" || msgId === "") throw new TypeError("msgId must be a non-empty string");
    if (!(timestamp instanceof Date) || Number.isNaN(timestamp.getTime())) {
      throw new TypeError("timestamp must be a valid Date");
    }
    const content = signedContent(msgId, Math.floor(timestamp.getTime() / 1000), payload);
    const signatures = [];
    for (const key of this.#keys) {
      if (key.hmac) signatures.push(`v1,${ops.hash_hmac("sha256", key.hmac, content, "base64")}`);
      else if (key.seed) signatures.push(`v1a,${toBase64(ops.ed25519_sign(key.seed, content))}`);
    }
    if (signatures.length === 0) throw new TypeError("a whpk_ public key can only verify");
    return signatures.join(" ");
  }

  // The parsed JSON body (or undefined), or a WebhookVerificationError.
  verify(payload, headers, options = {}) {
    const { jsonParse = true, tolerance = WEBHOOK_TOLERANCE_SECONDS } = options;
    if (typeof tolerance !== "number" || !(tolerance >= 0)) {
      throw new TypeError("tolerance must be a non-negative number of seconds");
    }
    const msgId = headerOf(headers, "webhook-id");
    const msgTimestamp = headerOf(headers, "webhook-timestamp");
    const msgSignature = headerOf(headers, "webhook-signature");
    if (!msgId || !msgTimestamp || !msgSignature) {
      throw new WebhookVerificationError("Missing required headers");
    }
    if (!/^\d{1,15}$/.test(msgTimestamp)) {
      throw new WebhookVerificationError("Invalid Signature Headers");
    }
    const seconds = Number(msgTimestamp);
    const now = Math.floor(Date.now() / 1000);
    if (now - seconds > tolerance) throw new WebhookVerificationError("Message timestamp too old");
    if (seconds > now + tolerance) throw new WebhookVerificationError("Message timestamp too new");

    const content = signedContent(msgId, seconds, payload);
    let matched = false;
    for (const entry of String(msgSignature).split(" ")) {
      const comma = entry.indexOf(",");
      if (comma === -1) continue;
      const version = entry.slice(0, comma);
      let given;
      try {
        given = Uint8Array.from(atob(entry.slice(comma + 1)), (c) => c.charCodeAt(0));
      } catch {
        continue;
      }
      for (const key of this.#keys) {
        if (version === "v1" && key.hmac) {
          matched ||= ops.hash_equal(ops.hash_hmac("sha256", key.hmac, content), given);
        } else if (version === "v1a" && key.publicKey) {
          matched ||= ops.ed25519_verify(key.publicKey, given, content);
        }
      }
    }
    if (!matched) throw new WebhookVerificationError("No matching signature found");

    const text = typeof payload === "string" ? payload : utf8Decoder.decode(asBytes(payload, "payload"));
    if (text === "" || !jsonParse) return undefined;
    return JSON.parse(text);
  }
}

export { serve, withTrailers, trailersOf, Cookie, CookieMap, CSRF, Webhook, WebhookVerificationError };
export default {
  serve,
  withTrailers,
  trailersOf,
  Cookie,
  CookieMap,
  CSRF,
  Webhook,
  WebhookVerificationError,
};
