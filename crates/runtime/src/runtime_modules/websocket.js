// runtime:websocket — the WebSocket *server* side (DECISIONS D29). The client
// is the `WebSocket` global; serving is capability-gated host I/O, so it lives
// in a runtime: module like `runtime:net` `listen()` / `runtime:http` `serve()`.
//
// `serve()` returns a WebSocketServer: an async-iterable of accepted, already-open
// server-side sockets. Each connection runs the same push→pull receive-pump as
// the client global (one ws_recv outstanding, re-armed per frame; D4), so it
// rides the embedder's tick with no owned loop. Binding requires NetListen; the
// per-connection send/recv/close need no capability (the accept authorized them).
// ws: only. A wss: endpoint is runtime:http's `serve` with TLS and
// `upgradeWebSocket`, which serves https: and wss: on one port.

const ops = __ops;
// Which host request a server-side Request came from — set by the prelude when
// runtime:http builds one, and `undefined` for every other Request (D55).
const requestIdOf = globalThis.__serverRequestId;
// A 101 the guest cannot construct itself: Fetch bounds `new Response` to
// 200-599, and an informational status is something a server emits.
const upgradeResponse = globalThis.__upgradeResponse;
const encoder = new TextEncoder();

// Connection → host socket id, so broadcast() can batch without exposing the id.
const CONN_ID = new WeakMap();

// The close codes an endpoint may send (RFC 6455 §7.4.1, and the registry's
// 1012–1014): never 1004–1006 or 1015, which only describe a connection.
function isSendableCloseCode(code) {
  return (
    Number.isInteger(code) &&
    ((code >= 1000 && code <= 1003) || (code >= 1007 && code <= 1014) || (code >= 3000 && code <= 4999))
  );
}

function toBytes(chunk) {
  if (chunk instanceof Uint8Array) return chunk;
  if (typeof chunk === "string") return encoder.encode(chunk);
  if (ArrayBuffer.isView(chunk)) return new Uint8Array(chunk.buffer, chunk.byteOffset, chunk.byteLength);
  if (chunk instanceof ArrayBuffer) return new Uint8Array(chunk);
  throw new TypeError("a WebSocket send expects a string, Blob, ArrayBuffer, or ArrayBufferView");
}

// An accepted server-side connection. Open from the start (the handshake is done
// before accept resolves), so it has no CONNECTING state — just message/close
// events, send, close, and binaryType, over the shared ws_send/ws_recv/ws_close.
class WebSocketConnection extends EventTarget {
  #id;
  #closed = false;
  #binaryType = "blob";
  #protocol = "";
  #bufferedAmount = 0;
  #handlers = { message: null, close: null, error: null };

  // `id` is a number for a connection the host already has, or a promise for
  // one still being handed over — an HTTP upgrade has no connection until its
  // `101` is on the wire (D55). Held as a promise either way so there is one
  // path, the same shape `runtime:net`'s Socket uses for a dialled connection.
  constructor(id, protocol = "") {
    super();
    this.#id = Promise.resolve(id);
    this.#protocol = protocol;
    CONN_ID.set(this, this.#id);
    this.#pump();
  }

  // The subprotocol this connection settled on, or "" if none was negotiated —
  // the same property the client `WebSocket` carries, and the answer to "which
  // dialect is this peer speaking" that a server needs before its first frame.
  get protocol() {
    return this.#protocol;
  }

  // Bytes handed to send() that the host has not taken yet — the same meaning
  // the WebSocket global's `bufferedAmount` carries, and the only way a sender
  // can feel a peer that has stopped reading: send() is fire-and-forget, so
  // writing faster than the peer reads never stalls this code, it queues.
  //
  // A queue that keeps growing is a peer to stop sending to. Past the server's
  // `maxBufferedAmount` the host closes the connection with 1013 rather than
  // hold more, so ignoring this costs the connection, not the process.
  get bufferedAmount() {
    return this.#bufferedAmount;
  }

  get binaryType() {
    return this.#binaryType;
  }
  set binaryType(value) {
    if (value === "blob" || value === "arraybuffer") this.#binaryType = value;
  }

  get onmessage() {
    return this.#handlers.message;
  }
  set onmessage(fn) {
    this.#setHandler("message", fn);
  }
  get onclose() {
    return this.#handlers.close;
  }
  set onclose(fn) {
    this.#setHandler("close", fn);
  }
  get onerror() {
    return this.#handlers.error;
  }
  set onerror(fn) {
    this.#setHandler("error", fn);
  }

  send(data) {
    if (this.#closed) return;
    // A Blob is read asynchronously, and its bytes count from the moment they
    // are promised: the queue they will join is the thing being measured.
    if (data instanceof Blob) {
      const size = data.size;
      this.#bufferedAmount += size;
      data
        .arrayBuffer()
        .then((buf) => ops.ws_send(this.#id, new Uint8Array(buf)))
        .catch(() => {})
        .finally(() => {
          this.#bufferedAmount -= size;
        });
      return;
    }
    const payload = toBytesOrString(data);
    const size = typeof payload === "string" ? encoder.encode(payload).length : payload.byteLength;
    this.#bufferedAmount += size;
    this.#id
      .then((id) => ops.ws_send(id, payload))
      .catch(() => {})
      .finally(() => {
        this.#bufferedAmount -= size;
      });
  }

  close(code, reason) {
    const text = reason === undefined ? "" : String(reason);
    // Checked before anything changes, so a refused close leaves the
    // connection open and usable. A server may send the codes RFC 6455 §7.4
    // lets an endpoint send (1001 going away, 1011 server error, …), not only
    // the browser's 1000 and 3000–4999.
    if (code !== undefined && !isSendableCloseCode(code)) {
      throw new DOMException(
        `close: ${code} is not a close code a server may send: use 1000–1003, 1007–1014 or 3000–4999.`,
        "InvalidAccessError",
      );
    }
    if (encoder.encode(text).length > 123) {
      throw new DOMException("close: the reason must not be greater than 123 UTF-8 bytes.", "SyntaxError");
    }
    if (this.#closed) return;
    this.#closed = true;
    const c = code === undefined ? null : code;
    this.#id.then((id) => ops.ws_close(id, c, text)).catch(() => {});
  }

  #setHandler(name, value) {
    const current = this.#handlers[name];
    if (current) this.removeEventListener(name, current);
    const fn = typeof value === "function" ? value : null;
    this.#handlers[name] = fn;
    if (fn) this.addEventListener(name, fn);
  }

  async #pump() {
    try {
      // A handover that never completed — the client vanished before the `101`
      // reached it — throws here, and is the same abnormal close as a
      // connection that dropped a moment later.
      const id = await this.#id;
      for (;;) {
        const frame = await ops.ws_recv(id);
        if (frame === null) {
          this.#finish(1006, "", false);
          return;
        }
        if (frame.type === "close") {
          this.#finish(frame.code, frame.reason, true);
          return;
        }
        const data =
          frame.type === "text"
            ? frame.data
            : this.#binaryType === "arraybuffer"
              ? frame.data.slice().buffer
              : new Blob([frame.data]);
        this.dispatchEvent(new MessageEvent("message", { data }));
      }
    } catch {
      this.#finish(1006, "", false);
    }
  }

  #finish(code, reason, wasClean) {
    this.#closed = true;
    this.dispatchEvent(new CloseEvent("close", { code, reason, wasClean }));
  }
}

// Keep a text frame as a string (so it arrives as text); everything else → bytes.
function toBytesOrString(data) {
  return typeof data === "string" ? data : toBytes(data);
}

// A listening WebSocket server: an async iterator of incoming connections.
class WebSocketServer {
  constructor(ready) {
    this._ready = ready; // Promise<{ id, hostname, port }>
    this.addr = ready.then((s) => ({ hostname: s.hostname, port: s.port }));
  }

  async accept() {
    const { id } = await this._ready;
    const conn = await ops.ws_accept(id);
    // The negotiated subprotocol comes back with the connection and used to be
    // dropped here, so a server could never tell which dialect it had agreed to.
    return conn === null ? null : new WebSocketConnection(conn.id, conn.protocol);
  }

  async close() {
    const { id } = await this._ready;
    await ops.ws_close_server(id);
  }

  async *[Symbol.asyncIterator]() {
    for (;;) {
      const conn = await this.accept();
      if (conn === null) return;
      yield conn;
    }
  }
}

// When to give up on a connection that has not finished its opening handshake.
// Deliberately the same shape, spelling, and crossing convention as
// `runtime:http`'s `serve({ timeouts })`: `null` on the wire means "the guest
// said nothing" so the host default applies, and an explicit `null` from the
// guest means "off" and crosses as 0. The number itself lives only on the Rust
// side, so the two copies cannot drift.
function parseHandshakeTimeout(options) {
  const t = (options ?? {}).timeouts;
  if (t === undefined || t === null) return null; // host default
  if (typeof t !== "object") {
    throw new TypeError(`serve: timeouts must be an object, got ${typeof t}`);
  }
  const v = t.handshake;
  if (v === undefined) return null; // host default
  if (v === null) return 0; // explicitly disabled
  if (typeof v !== "number") {
    throw new TypeError(`serve: timeouts.handshake must be a number of ms or null`);
  }
  if (!Number.isFinite(v) || v < 0) {
    throw new RangeError("serve: timeouts.handshake must be a finite, non-negative number of ms");
  }
  return v;
}

// The most connections to hold at once. Absent (`null` on the wire) means no
// limit — the deployment's descriptor budget is not something the runtime can
// read, and a cap guessed for you would throttle real traffic with no error
// anywhere to explain it. This matters more here than on an HTTP server: HTTP
// connections churn, while WebSocket connections are long-lived by design, so
// this is what decides whether the count has an upper bound at all.
function parseMaxConnections(options) {
  return count(options, "maxConnections");
}

// The most connections one *peer address* may hold at once. Absent means no
// limit, and for a sharper reason: the count is per address, so everything
// behind one NAT or one load balancer shares a budget — with a proxy in front,
// every connection has the same source and any cap here caps the whole service.
//
// Without it, `maxConnections` bounds what the deployment spends and nothing
// else: one peer opening every slot fills the server exactly as a thousand
// peers opening one each do. A connection over this is *refused*, where one
// over `maxConnections` waits — an excess there is legitimate traffic queueing
// for a slot, and an excess here is one client past its share.
function parseMaxConnectionsPerIp(options) {
  return count(options, "maxConnectionsPerIp");
}

// A connection's two bounds, each a non-negative integer of bytes; absent or
// null takes the host's default, and 0 turns the bound off.
//
// `maxBufferedAmount` caps what the socket reports as `bufferedAmount`: a send
// that finds that much already queued makes the host close the connection with
// 1013 ("try again later"). On by default (8 MiB) because `send()` is
// fire-and-forget, so a peer that stops reading accumulates messages on the
// host side with nothing else bounding them.
//
// `maxMessageSize` caps one message the peer sends, its fragments together;
// past it the host closes with 1009 ("message too big"). On by default
// (64 MiB): a message is held whole before it is delivered.
function parseBytes(options, name, caller) {
  const value = (options ?? {})[name];
  if (value === undefined || value === null) return null; // host default
  if (typeof value !== "number") {
    throw new TypeError(`${caller}: ${name} must be a number of bytes or null, got ${typeof value}`);
  }
  if (!Number.isInteger(value) || value < 0) {
    throw new RangeError(`${caller}: ${name} must be a non-negative integer of bytes`);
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

// Takes over the connection a server request arrived on, turning it into a
// WebSocket (D55) — the shape Deno, Bun and Node all settle on, where a TLS
// endpoint serves `https:` and `wss:` on one port with one certificate.
//
// Returns the 101 the handler must return and the socket it becomes. The order
// is the protocol's: the response goes out first, and only then is there a
// connection to drive — so the socket's id is a promise, exactly as a dialled
// `Socket`'s is in runtime:net, and messages posted before it resolves queue.
//
// The handshake headers are the host's to add: `Sec-WebSocket-Accept` is a
// SHA-1 of a key the guest never sees, and one nobody can get wrong beats one
// everybody has to.
function upgradeWebSocket(request, options = {}) {
  if (!(request instanceof Request)) {
    throw new TypeError(
      `upgradeWebSocket: expected a Request, got ${request === null ? "null" : typeof request}`,
    );
  }
  const requestId = requestIdOf(request);
  if (requestId === undefined) {
    throw new TypeError(
      "upgradeWebSocket: this Request did not come from a runtime:http handler, so there is " +
        "no connection to take over",
    );
  }
  // The options first: a bad one is the caller's mistake whatever request it
  // meets, so it is reported as that, not as a refusal of this request.
  const maxBufferedAmount = parseBytes(options, "maxBufferedAmount", "upgradeWebSocket");
  const maxMessageSize = parseBytes(options, "maxMessageSize", "upgradeWebSocket");
  // The host's verdict, by RFC 6455 §4.2.1's rule — one rule, kept there —
  // before anything is built: a 101 answering a request that did not ask for
  // one switches the client to a protocol it is not speaking.
  if (!ops.ws_can_upgrade(requestId)) {
    throw new TypeError(
      "upgradeWebSocket: this request did not ask to become a WebSocket (it needs GET, " +
        "Upgrade: websocket, Connection: upgrade, Sec-WebSocket-Version: 13 and a " +
        "Sec-WebSocket-Key)",
    );
  }
  const protocol = selectProtocol(request, options);
  // Started before the 101 is returned and settles after it: the host resolves
  // this once the response is on the wire. Awaiting it here would deadlock on a
  // response this function has not returned yet.
  const connection = ops.ws_upgrade(requestId, maxBufferedAmount, maxMessageSize);
  // The accept header is the host's (it is a digest of a key the guest never
  // sees); the subprotocol is the guest's, because only the application knows
  // which of the offered dialects it speaks.
  const headers = protocol ? { "sec-websocket-protocol": protocol } : undefined;
  return {
    response: upgradeResponse(headers),
    socket: new WebSocketConnection(connection, protocol),
  };
}

// The subprotocol to answer with, checked against what the client offered.
//
// Naming one the client did not offer is refused here rather than sent: the
// client would fail the handshake and drop the connection, which surfaces as a
// socket that opened and immediately died — a long way from the line that chose
// the wrong string.
function selectProtocol(request, options) {
  const wanted = (options ?? {}).protocol;
  if (wanted === undefined || wanted === null) return "";
  if (typeof wanted !== "string" || wanted === "") {
    throw new TypeError("upgradeWebSocket: protocol must be a non-empty string");
  }
  const offered = (request.headers.get("sec-websocket-protocol") ?? "")
    .split(",")
    .map((token) => token.trim())
    .filter(Boolean);
  if (!offered.includes(wanted)) {
    throw new TypeError(
      offered.length === 0
        ? `upgradeWebSocket: the client offered no subprotocol, so ${JSON.stringify(wanted)} cannot be selected`
        : `upgradeWebSocket: the client offered ${offered.map((p) => JSON.stringify(p)).join(", ")}, not ${JSON.stringify(wanted)}`,
    );
  }
  return wanted;
}

function serve(options = {}) {
  const hostname = options.hostname ?? options.host ?? "0.0.0.0";
  const port = Number(options.port) || 0;
  // Validated before the bind, so a bad option is a TypeError at the call
  // rather than a server that is listening with the wrong policy.
  const handshake = parseHandshakeTimeout(options);
  const maxConnections = parseMaxConnections(options);
  const maxConnectionsPerIp = parseMaxConnectionsPerIp(options);
  const maxBufferedAmount = parseBytes(options, "maxBufferedAmount", "serve");
  const maxMessageSize = parseBytes(options, "maxMessageSize", "serve");
  const tls = parseWssTls(options);
  const ready = ops.ws_serve(
    hostname,
    port,
    handshake,
    maxConnections,
    maxConnectionsPerIp,
    maxBufferedAmount,
    tls?.cert ?? null,
    tls?.key ?? null,
    maxMessageSize,
  );
  return new WebSocketServer(ready);
}

// `secureTransport: "on"` serves `wss:` with an inline PEM `cert` and `key`, as
// runtime:http's `serve` takes them. Client certificates are runtime:http's:
// there the handler sees who connected, and `upgradeWebSocket` makes the
// connection a WebSocket.
const SECRET = Symbol.for("runtime.secret.redacted");
function parseWssTls(options) {
  const mode = options.secureTransport ?? "off";
  if (mode === "off") {
    if (options.cert !== undefined || options.key !== undefined) {
      throw new TypeError('serve: cert and key need secureTransport: "on"');
    }
    return null;
  }
  if (mode !== "on") {
    throw new TypeError(`serve: secureTransport must be "on" or "off", got ${JSON.stringify(mode)}`);
  }
  for (const name of ["requestCert", "ca", "crl"]) {
    if (options[name] !== undefined) {
      throw new TypeError(
        `serve: ${name} is not supported here; client certificates are runtime:http's serve with upgradeWebSocket`,
      );
    }
  }
  if (!options.cert || !options.key) {
    throw new TypeError('serve: secureTransport "on" requires both cert and key (PEM)');
  }
  for (const name of ["cert", "key"]) {
    const value = options[name];
    if (typeof value === "object" && value !== null && value[SECRET] === true) {
      throw new TypeError(`serve: ${name} is a masked Secret from env; pass unmask(env.…) from runtime:process`);
    }
    if (typeof value !== "string" && !(value instanceof Uint8Array)) {
      throw new TypeError(`serve: ${name} must be a PEM string or Uint8Array`);
    }
  }
  return { cert: options.cert, key: options.key };
}

// Send one message to many connections in a single host crossing — the batched
// form of calling `.send()` in a loop (one payload marshal, concurrent enqueue,
// no head-of-line blocking on a slow peer). `connections` is any iterable of
// accepted server connections.
//
// A **closed** connection is still passed through: the host holds the live
// socket table and drops ids that are no longer in it, which is the only place
// the question can be answered without a race. Keeping a closed connection in
// the room's set until its close handler removes it is ordinary, so that must
// not be an error.
//
// Anything that is not a connection at all is a different matter, and used to
// be skipped just as quietly: `broadcast([...room, undefined], msg)` sent to the
// rest and said nothing, and a room that had somehow filled with the wrong type
// broadcast to nobody and still returned normally. `CONN_ID` is set in the
// constructor and never removed, so its absence means precisely "this was never
// a connection" — a brand check, not a liveness one — and that is a caller bug
// worth a TypeError. Every element is checked before anything is sent, so a bad
// one fails the whole call rather than half-delivering it.
function broadcast(connections, data) {
  const ids = [];
  let index = 0;
  for (const conn of connections) {
    const id = CONN_ID.get(conn);
    if (id === undefined) {
      throw new TypeError(
        `broadcast(): connections[${index}] is not a WebSocket connection`,
      );
    }
    ids.push(id);
    index += 1;
  }
  if (ids.length === 0) return;
  // The brand check above is synchronous, so a bad element is still a TypeError
  // at the call. The ids are not: one of these connections may still be
  // completing an HTTP upgrade, and a room is not a reason to leave it out.
  const payload = toBytesOrString(data);
  Promise.all(ids)
    .then((resolved) => ops.ws_broadcast(resolved, payload))
    .catch(() => {});
}

export { serve, broadcast, upgradeWebSocket };
export default { serve, broadcast, upgradeWebSocket };
