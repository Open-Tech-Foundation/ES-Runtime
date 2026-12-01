declare module "runtime:http" {
  /**
   * An HTTP request handler: called with a web `Request`, returns (or resolves
   * to) a web `Response`. A thrown error or a non-`Response` return becomes a
   * `500`. Bodies stream: the request body is a `ReadableStream` pulling chunks
   * as they arrive, and a `ReadableStream` response body is sent with chunked
   * transfer-encoding as it is produced (`new Response(request.body)` proxies
   * without buffering).
   *
   * `request.signal` aborts if the client disconnects before the handler has
   * produced a response, so work nobody will read can be abandoned — pass it
   * straight to `fetch` or anything else taking a signal. Reading it is what
   * starts the watch, so a handler that never asks pays nothing.
   *
   * The HTTP version is negotiated per connection (HTTP/1.1 or HTTP/2) and is
   * not visible here: the same `Request` arrives either way.
   *
   * The second argument describes the connection the request arrived on. It is
   * optional to take — a one-parameter handler is unaffected.
   */
  export type Handler = (
    request: ServerRequest,
    info: ConnectionInfo,
  ) => Response | Promise<Response>;

  /** The `Request` a handler is given, with its cookies (D144). */
  export interface ServerRequest extends Request {
    /**
     * The request's `Cookie` header as a {@link CookieMap}, parsed on first
     * read. Every `set` and `delete` on it is sent with the response as a
     * `Set-Cookie` header, beside the response's own.
     */
    readonly cookies: CookieMap;
  }

  /** A cookie's attributes, as `Cookie` and `CookieMap.set` take them. */
  export interface CookieInit {
    name?: string;
    value?: string;
    /** Hosts the cookie is sent to. Default: the host that set it. */
    domain?: string | null;
    /** Default: `"/"`. */
    path?: string;
    /** A `Date`, or milliseconds since the epoch. */
    expires?: Date | number | string | null;
    /** Seconds until it expires; `0` or less expires it now. An integer. */
    maxAge?: number | null;
    secure?: boolean;
    httpOnly?: boolean;
    /** Default: `"lax"`. Any letter case. `"none"` requires `secure`. */
    sameSite?: "strict" | "lax" | "none" | "Strict" | "Lax" | "None";
    /** CHIPS partitioning. Requires `secure`. */
    partitioned?: boolean;
  }

  /** What `CookieMap.delete` needs to match the cookie being deleted. */
  export interface CookieStoreDeleteOptions {
    name: string;
    domain?: string | null;
    path?: string;
    /** Required to delete a `__Host-` or `__Secure-` cookie. */
    secure?: boolean;
    partitioned?: boolean;
  }

  /**
   * One cookie — Bun's `Bun.Cookie` (D144). `serialize()` throws a `TypeError`
   * for a cookie a browser would discard: a `__Host-`/`__Secure-` cookie
   * breaking its prefix rules, `SameSite=None` or `Partitioned` without
   * `Secure`, a non-integer `maxAge`, an invalid name, domain or path.
   */
  export class Cookie {
    /** A `Set-Cookie` header value. */
    constructor(cookieString: string);
    constructor(init: CookieInit & { name: string });
    constructor(name: string, value: string, options?: CookieInit);
    /** Parses a `Set-Cookie` header value. The value is percent-decoded. */
    static parse(cookieString: string): Cookie;
    static from(name: string, value: string, options?: CookieInit): Cookie;
    name: string;
    value: string;
    domain: string | null;
    path: string;
    expires: Date | null;
    maxAge: number | null;
    secure: boolean;
    httpOnly: boolean;
    sameSite: "strict" | "lax" | "none";
    partitioned: boolean;
    /** Whether it has expired; `maxAge` decides when there is one. */
    isExpired(): boolean;
    /** The `Set-Cookie` header value, with the value percent-encoded. */
    serialize(): string;
    toString(): string;
    toJSON(): CookieInit & { name: string; value: string; path: string };
  }

  /**
   * Keys for signed and sealed cookies, newest first: the first signs or seals,
   * every one is tried when reading. Each must be at least 32 bytes; a
   * `Secret` from `runtime:process` env is accepted as is.
   */
  type CookieSecrets = ReadonlyArray<string | BufferSource | import("runtime:process").Secret>;

  /**
   * The cookies of a request, by name — Bun's `Bun.CookieMap` (D144). Parsing
   * is lenient: malformed pairs are skipped, the first of a duplicated name
   * wins, and values are percent-decoded. Every `set` and `delete` is recorded
   * as a `Set-Cookie` header.
   */
  export class CookieMap implements Iterable<[string, string]> {
    /** A `Cookie` header value, an object of name → value, or pairs. */
    constructor(init?: string | Record<string, string> | ReadonlyArray<readonly [string, string]>);
    readonly size: number;
    get(name: string): string | null;
    has(name: string): boolean;
    set(name: string, value: string, options?: CookieInit): void;
    set(init: CookieInit & { name: string; value: string }): void;
    set(cookie: Cookie): void;
    delete(name: string, options?: Omit<CookieStoreDeleteOptions, "name">): void;
    delete(options: CookieStoreDeleteOptions): void;
    /**
     * Sets a cookie whose value stays readable but cannot be changed: an
     * HMAC-SHA256 tag over the name, value and expiry (D161). `secrets[0]`
     * signs. The expiry comes from `maxAge` or `expires`.
     */
    setSigned(name: string, value: string, options: CookieInit & { secrets: CookieSecrets }): void;
    /**
     * The value of a signed cookie, or `null` if it is missing, changed, signed
     * by none of `secrets`, or past its expiry.
     */
    getSigned(name: string, options: { secrets: CookieSecrets }): string | null;
    /**
     * Sets a cookie whose value is encrypted and authenticated with AES-256-GCM
     * (D161). `secrets[0]` seals. Draws a random nonce, as `crypto.getRandomValues` does.
     */
    setSealed(name: string, value: string, options: CookieInit & { secrets: CookieSecrets }): void;
    /**
     * The value of a sealed cookie, or `null` if it is missing, changed, sealed
     * by none of `secrets`, or past its expiry.
     */
    getSealed(name: string, options: { secrets: CookieSecrets }): string | null;
    /** What changed, as `Set-Cookie` header values. */
    toSetCookieHeaders(): string[];
    toJSON(): Record<string, string>;
    entries(): MapIterator<[string, string]>;
    keys(): MapIterator<string>;
    values(): MapIterator<string>;
    forEach(callback: (value: string, name: string, map: CookieMap) => void, thisArg?: unknown): void;
    [Symbol.iterator](): MapIterator<[string, string]>;
  }

  /** Options for `CSRF.generate` (D162). */
  interface CSRFGenerateOptions {
    /** The session the token is for. Required: an unbound token works for every user. */
    sessionId: string;
    /** Milliseconds until the token expires. Default 24 hours. */
    expiresIn?: number;
    /** Accepted for Bun compatibility; only `"base64url"`. */
    encoding?: "base64url";
    /** Accepted for Bun compatibility; only `"sha256"`. */
    algorithm?: "sha256";
  }

  /** Options for `CSRF.verify` (D162). */
  interface CSRFVerifyOptions {
    /** The secret, or secrets newest first; each at least 32 bytes. */
    secret: CookieSecrets[number] | CookieSecrets;
    /** The session the token must have been issued for. */
    sessionId: string;
    /** The oldest token accepted, in milliseconds. Default 24 hours. */
    maxAge?: number;
    /**
     * The request, to also check `Sec-Fetch-Site` and `Origin`: a cross-site
     * or same-site request, or a foreign `Origin`, fails.
     */
    request?: Request;
    /** Origins allowed to post here from another site. */
    trustedOrigins?: string[];
    encoding?: "base64url";
    algorithm?: "sha256";
  }

  /**
   * CSRF tokens — Bun's `Bun.CSRF` (D162). A token is an HMAC-SHA256 over the
   * session ID, a nonce and its issue time; nothing is stored.
   */
  export const CSRF: {
    /** A token for `options.sessionId`. Needs Entropy for its nonce. */
    generate(secret: CookieSecrets[number] | CookieSecrets, options: CSRFGenerateOptions): string;
    /**
     * Whether `token` was issued for this session under one of the secrets and
     * has not expired. `false` for a missing or malformed token; never throws
     * for one.
     */
    verify(token: unknown, options: CSRFVerifyOptions): boolean;
  };

  /**
   * A Standard Webhooks key: a `whsec_` HMAC secret (at least 24 bytes), a
   * `whsk_` Ed25519 secret key, a `whpk_` Ed25519 public key (verifies only),
   * or a `Secret` from `runtime:process` env holding one of those.
   */
  type WebhookSecret = string | import("runtime:process").Secret;

  /** Thrown by `Webhook.verify` with the reference library's messages (D163). */
  export class WebhookVerificationError extends Error {
    readonly name: "WebhookVerificationError";
  }

  /**
   * Signs and verifies webhooks by the Standard Webhooks spec, with the API of
   * its reference library `standardwebhooks` (D163). `v1` is HMAC-SHA256, `v1a`
   * Ed25519. Several keys, newest first, rotate: `sign` writes one signature
   * per key, `verify` accepts any.
   */
  export class Webhook {
    constructor(secret: WebhookSecret | readonly WebhookSecret[]);
    /** `format: "raw"`: the secret is the key bytes themselves, not base64. */
    constructor(
      secret: string | BufferSource | ReadonlyArray<string | BufferSource>,
      options: { format: "raw" },
    );
    /** A new `whsec_` secret of 32 random bytes. Needs Entropy. */
    static generateSecret(): string;
    /** A new Ed25519 pair, `whsk_…` and `whpk_…`. Needs Entropy. */
    static generateKeyPair(): { secretKey: string; publicKey: string };
    /** The `webhook-signature` header value for this delivery. */
    sign(msgId: string, timestamp: Date, payload: string | BufferSource): string;
    /**
     * Checks a delivery against the raw body and its `webhook-*` headers, and
     * the timestamp against `tolerance` seconds (default 300). Returns the
     * parsed JSON body (unless `jsonParse: false`), or `undefined` for an
     * empty one; throws `WebhookVerificationError` otherwise.
     */
    verify(
      payload: string | BufferSource,
      headers: Headers | Record<string, string>,
      options?: { jsonParse?: boolean; tolerance?: number },
    ): unknown;
  }

  /** What the handler is told about the connection a request arrived on. */
  export interface ConnectionInfo {
    /**
     * The other end of the socket, or `null` when the host has no peer to
     * report (a mock provider, a transport with no address).
     *
     * This is the **socket** peer and only ever that: behind a reverse proxy it
     * is the proxy. `X-Forwarded-For` is never consulted — resolving it takes
     * knowing which hop to trust, and a header anyone can send is not an
     * identity. The header is delivered untouched in `request.headers`, so a
     * deployment that does know can resolve it itself.
     *
     * On HTTP/2 every request multiplexed onto one connection reports the same
     * peer, because they are one connection.
     */
    remoteAddr: NetAddr | null;
    /**
     * The client certificate the server verified, when it was started with
     * `requestCert`; `null` otherwise (DECISIONS D201).
     */
    peerCertificate: import("runtime:net").PeerCertificate | null;
  }

  /** A transport address, in the shape `Deno.NetAddr` uses. */
  export interface NetAddr {
    transport: "tcp";
    /** The peer's IP address, e.g. `"203.0.113.7"`. */
    hostname: string;
    /** The peer's port — ephemeral for a client, so rarely meaningful alone. */
    port: number;
  }

  /** Options for {@link serve}. */
  export interface ServeOptions {
    /** Address to bind. Defaults to `"0.0.0.0"`. */
    hostname?: string;
    host?: string;
    /** `0` (the default) binds an ephemeral port (read it back from `addr`). */
    port?: number;
    /**
     * `"on"` terminates TLS on accept — requires {@link cert} and {@link key}.
     * Defaults to `"off"` (plain HTTP).
     */
    secureTransport?: "on" | "off";
    /** PEM certificate chain, leaf first. Required when `secureTransport` is `"on"`. */
    cert?: string | Uint8Array;
    /** PEM private key. Required when `secureTransport` is `"on"`. */
    key?: string | Uint8Array;
    /**
     * ALPN protocols to advertise. Defaults to `["h2", "http/1.1"]` — the
     * server speaks both, and the client picks. Narrow it to pin a version,
     * e.g. `["http/1.1"]`.
     */
    alpn?: string[];
    /**
     * Require a client certificate that chains to `ca` on every connection
     * (DECISIONS D201). A client without one fails the handshake; there is no
     * way to accept one that did not verify.
     */
    requestCert?: boolean;
    /** The CA client certificates must chain to. Required with `requestCert`. */
    ca?: import("runtime:net").Pem;
    /** CRLs client certificates are checked against (DECISIONS D202). */
    crl?: import("runtime:net").Pem;
    /**
     * When to give up on a connection that is not making progress.
     *
     * These bound only connections that are **idle or stalled**: a request in
     * flight, a body still arriving, and a response still streaming are never
     * interrupted, however long they take.
     */
    timeouts?: ServeTimeouts;
    /**
     * The most connections to serve at once. Unlimited by default.
     *
     * A connection over the cap is **held, not refused**: the server stops
     * accepting, so it waits in the kernel's backlog and is served as soon as a
     * slot frees. Nothing is spent on it in the meantime — no descriptor, no
     * task, no read buffer.
     *
     * There is no default because the right number follows from the
     * deployment's file-descriptor budget and the memory a connection costs.
     * Worth setting on a public port: an HTTP/1.1 connection's read buffer can
     * reach ~408KB, so the connection count is a memory multiplier.
     */
    maxConnections?: number | null;

    /**
     * The most connections **one peer address** may hold at once. No limit by
     * default.
     *
     * {@link maxConnections} bounds what the deployment spends and nothing
     * else: one peer opening every slot fills the server exactly as a thousand
     * peers opening one each do, and it is then full for everybody. This is the
     * half that says *whose* connections they are.
     *
     * A connection over this is **refused**, where one over
     * {@link maxConnections} waits — an excess there is legitimate traffic
     * queueing for a slot, and an excess here is one client past its share.
     *
     * Off by default for a sharper reason than {@link maxConnections}: the
     * count is per address, so everything behind one NAT or one load balancer
     * shares a budget. **With a proxy in front, every connection has the same
     * source address and any cap here caps the whole service** — leave it off
     * and use the proxy's own limits.
     */
    maxConnectionsPerIp?: number | null;

    /**
     * The most bytes one request body may carry. Default `134217728` (128 MiB,
     * Bun's default); `null` removes the limit. A body that declares more in
     * `Content-Length` is answered `413` before the handler runs. One that
     * streams past it (chunked, or HTTP/2 with no `content-length`) fails the
     * handler's read with `code: "ERR_BODY_TOO_LARGE"`, and its connection is
     * closed after the response.
     */
    maxRequestBodySize?: number | null;

    /**
     * Bind with `SO_REUSEPORT`, so several **processes** can listen on this
     * same address and the kernel balances new connections across them.
     *
     * How a server is run across cores without a front proxy, and how one is
     * replaced without dropping connections: the replacement binds alongside
     * the outgoing process before it exits. Every sharer must set it — a plain
     * bind on a port already held is still `ERR_ADDRESS_IN_USE`.
     *
     * **Unix only.** Windows has no equivalent, so asking for it there is an
     * error rather than a silent exclusive bind.
     *
     * @defaultValue `false`
     */
    reusePort?: boolean;

    /**
     * Whether to adopt the trace id from an inbound `traceparent` header
     * instead of minting a fresh one for the request.
     *
     * **Off by default.** The header arrives from whoever opened the
     * connection, and a trace id is a correlation key that lands in logs and in
     * every downstream request this one makes: trusted by default, any client
     * could stitch its requests into another tenant's trace, or replay one id
     * across millions of requests and make a whole trace tree useless.
     *
     * Turn it on only behind a proxy that overwrites the header — a mesh
     * sidecar or an ingress controller — on a port that is not reachable around
     * it. A malformed or all-zero id is never adopted, trusted or not.
     *
     * Read back through `currentTask().traceId` from `runtime:context`, which
     * is also what this does nothing without: a program that never imports that
     * module has no way to observe a trace, and none is minted.
     *
     * @defaultValue `false`
     */
    trustTraceHeaders?: boolean;
    /**
     * Answers for a handler that threw or returned something other than a
     * `Response` — Deno's `onError`, with the request. Its `Response` is sent,
     * and the error it was given is not reported. If it throws or returns no
     * `Response`, that is reported and a plain `500` is sent.
     *
     * Without it a failure is a plain `500`, reported with the request's
     * method, path and trace id.
     */
    onError?: (error: unknown, request: Request) => Response | Promise<Response>;
  }

  /**
   * Per-connection deadlines for {@link ServeOptions.timeouts}. Each is a
   * number of milliseconds; `null` disables that one; omitting it keeps the
   * default.
   */
  export interface ServeTimeouts {
    /**
     * From accept until the connection can carry requests: the TLS handshake,
     * and the wait for the first byte the HTTP version is read from. A TLS
     * connection passes both stages, so it may take up to twice this before it
     * counts as established. Defaults to `10_000`.
     */
    handshake?: number | null;
    /**
     * How long a request head may take to arrive in full.
     *
     * On HTTP/1.1 this is **also the idle keep-alive limit**, because waiting
     * for the next request on a kept-alive connection is waiting for a request
     * head: an idle connection is closed after this long and a client that
     * wants another request opens a new one. HTTP/2 keeps its connections open
     * and uses {@link h2KeepAlive} instead. Defaults to `30_000`.
     */
    headerRead?: number | null;
    /**
     * How often an idle HTTP/2 connection is probed with a PING, and how long
     * the ACK may take before it is dropped — so a dead peer is reclaimed
     * within twice this. HTTP/2 connections are long-lived by design and have
     * no idle limit, so without probing a peer that vanishes without a FIN
     * keeps its connection until the OS TCP keepalive notices. Defaults to
     * `20_000`.
     */
    h2KeepAlive?: number | null;
    /**
     * How long a request **body** may take, before the allowance
     * {@link bodyMinRate} earns it. Defaults to `30_000`; `null` removes the
     * bound.
     *
     * {@link headerRead} stops when the head is complete, so a peer that sends
     * a well-formed head and then dribbles its body a byte at a time is past
     * every other timer here. A flat cap cannot answer that — over elapsed time
     * a large upload on a slow link looks the same — so the deadline is
     * **earned**: a body starts with this and gains more by arriving.
     */
    bodyRead?: number | null;
    /**
     * Bytes per second that extend {@link bodyRead} — a floor to beat, not a
     * rate to sustain. Defaults to `1024`.
     *
     * The deadline is `bodyRead + received / bodyMinRate`, so at the defaults a
     * 100 MiB upload has over a day to arrive and a peer sending one byte a
     * minute is closed at ~30s. `0` earns nothing, making {@link bodyRead} a
     * flat cap on the whole body.
     */
    bodyMinRate?: number | null;
  }

  /** A running HTTP server. */
  export interface Server {
    /** The bound address (resolves once the server is listening). */
    readonly addr: Promise<{ hostname: string; port: number }>;
    /** Resolves when the accept loop has ended (after {@link stop}). */
    readonly finished: Promise<void>;
    /** Stop accepting and shut the server down; resolves once stopped. */
    stop(): Promise<void>;
    /**
     * Replace the TLS credentials for connections accepted from now on
     * (DECISIONS D200). Rejects with a `TypeError`, keeping the current ones,
     * when the new certificate does not load or its key does not match.
     */
    setSecureContext(context: import("runtime:net").SecureContext): Promise<void>;
  }

  /**
   * Start an HTTP/1.1 + HTTP/2 server (capability: `NetListen`). Returns
   * immediately. The version is negotiated per connection — ALPN over TLS, the
   * HTTP/2 preface (h2c) on a cleartext port — and never reaches the handler.
   *
   * With `secureTransport: "on"` it serves HTTPS, and `request.url` reports the
   * `https:` scheme. The cert and key are passed inline rather than as paths —
   * reading a file is the filesystem's privilege — so serving HTTPS needs no
   * grant beyond `NetListen`.
   */
  /**
   * Sends `trailers` after the response body — the header fields that cannot be
   * known until the body has been produced, which is where gRPC carries the
   * status of a call. Returns the same `Response`.
   *
   * Trailers are **not part of the Fetch API** and no runtime exposes them
   * there, which is why this is an import rather than an option on `Response`:
   * the dependency is visible instead of silently doing nothing elsewhere.
   *
   * On HTTP/2 they become a trailing `HEADERS` frame. On HTTP/1.1 the wire
   * format carries only the fields named in the response's `Trailer` header —
   * that header is added for you whenever the names are known before the head
   * goes out, which is everything except a promise attached to a *streaming*
   * body. Declare `Trailer` yourself in that case.
   */
  export function withTrailers(
    response: Response,
    trailers: HeadersInit | Promise<HeadersInit>,
  ): Response;

  /**
   * The header fields that arrived after a response's body.
   *
   * Resolves once the body has been read to its end, because that is when
   * trailers are on the wire — and to an empty `Headers` for a response with
   * none, one built locally, or a body that was cancelled rather than read. It
   * never waits forever on a body nobody is reading.
   */
  export function trailersOf(response: Response): Promise<Headers>;

  export function serve(handler: Handler): Server;
  export function serve(options: ServeOptions, handler: Handler): Server;

  const http: {
    serve: typeof serve;
    withTrailers: typeof withTrailers;
    trailersOf: typeof trailersOf;
    Cookie: typeof Cookie;
    CookieMap: typeof CookieMap;
  };
  export default http;
}
