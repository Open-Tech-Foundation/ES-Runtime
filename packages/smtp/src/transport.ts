/**
 * What an application holds: a transport to one server, with a pool of
 * sessions behind it.
 *
 * A TLS handshake and a login are most of what sending one message costs, so
 * sessions are reused — up to `maxMessages` each, since servers cap how much
 * one session may carry — and closed after `idleTimeout` unused. The idle timer
 * does not hold the process open: a program that has sent its mail and has
 * nothing else to do exits.
 */

import { unrefTimer } from "runtime:process";
import {
  type ConnectionOptions,
  type Security,
  type SendResult,
  SmtpConnection,
} from "./connection.js";
import { type DkimOptions, prepareSigner, type Signer, sign } from "./dkim.js";
import { SmtpError, SmtpErrorCode } from "./errors.js";
import { needsSmtpUtf8, parseEnvelope } from "./mime/address.js";
import { type Composed, composeMessage, type Message } from "./mime/message.js";
import type { AccessToken } from "./protocol/auth.js";
import { frame } from "./protocol/data.js";

export interface TransportOptions {
  host: string;
  /** Defaults by `security`: 465 for `"tls"`, 587 for `"starttls"`, 25 for `"none"`. */
  port?: number;
  /**
   * `"tls"` encrypts from the first byte (port 465, which RFC 8314 recommends);
   * `"starttls"` upgrades a plaintext connection and **requires** the server to
   * offer it; `"none"` sends in plaintext. Defaults to `"tls"` on port 465 and
   * `"starttls"` otherwise.
   */
  security?: Security;
  user?: string;
  password?: string;
  /**
   * An OAuth 2.0 access token, for XOAUTH2 (Gmail, Microsoft 365), or a
   * function that returns a current one. The function is called at each login,
   * so a transport outlives its tokens; what it throws, the send throws. When
   * the server refuses a token, the function is called once more, with that
   * token as `refused`, and a different one is tried on a new connection.
   */
  accessToken?: AccessToken;
  /** Permits a login over a connection that is not encrypted: a local relay, a test server. */
  allowPlaintextAuth?: boolean;
  /** Extra trust anchors (PEM), for a private certificate authority. */
  ca?: string | Uint8Array;
  /** The name the server's certificate must carry, when it is not `host`. */
  servername?: string;
  /** What this client announces itself as in `EHLO`. Defaults to `localhost`. */
  name?: string;
  /**
   * Milliseconds to wait for the connection, for each reply, and for the
   * server to take each 64 KiB of a message. Defaults to 60 000.
   */
  timeout?: number;
  /** Milliseconds to wait for the reply to the end of a message. Defaults to 600 000 (RFC 5321 §4.5.3.2.6). */
  dataTimeout?: number;
  /** Sessions open at once. Defaults to 2. */
  maxConnections?: number;
  /** Messages per session before it is closed and replaced. Defaults to 100. */
  maxMessages?: number;
  /**
   * Recipients sent to per second, over every session, evenly spaced: for a
   * provider that refuses mail above a rate. Unlimited by default.
   */
  maxRecipientsPerSecond?: number;
  /** Milliseconds an unused session is kept. Defaults to 30 000. */
  idleTimeout?: number;
  /**
   * Signs every message, raw ones included, with DKIM. Several signers add a
   * signature each — an RSA key and an Ed25519 key, as RFC 8463 suggests.
   */
  dkim?: DkimOptions | DkimOptions[];
}

export interface SendOptions {
  /**
   * Cancels the send, which then throws the signal's reason — or
   * `ERR_SMTP_UNCONFIRMED` if the whole message had been sent.
   */
  signal?: AbortSignal;
}

export interface Sent extends SendResult {
  messageId: string;
}

interface Idle {
  connection: SmtpConnection;
  timer: ReturnType<typeof setTimeout>;
}

export class Transport {
  readonly #options: ConnectionOptions;
  readonly #maxConnections: number;
  readonly #maxMessages: number;
  readonly #idleTimeout: number;
  readonly #dkim: DkimOptions[];
  /** Milliseconds each recipient takes up at `maxRecipientsPerSecond`; 0 for no limit. */
  readonly #interval: number;
  /** When the next message may go, on `performance.now()`'s clock. */
  #nextSend = 0;
  /** The keys, imported on first use and kept. */
  #signers: Promise<Signer[]> | undefined;
  #idle: Idle[] = [];
  #open = 0;
  #waiting: Array<(connection: SmtpConnection | Error) => void> = [];
  #closed = false;

  constructor(options: TransportOptions | string) {
    const o = typeof options === "string" ? fromUrl(options) : options;
    const security = o.security ?? (o.port === 465 ? "tls" : "starttls");
    const port = o.port ?? (security === "tls" ? 465 : security === "starttls" ? 587 : 25);
    if (o.user === undefined && (o.password !== undefined || o.accessToken !== undefined)) {
      throw new SmtpError("a password or accessToken needs a user", { code: SmtpErrorCode.Auth });
    }
    const name = o.name ?? "localhost";
    if (!/^[!-~]+$/.test(name)) {
      throw new SmtpError(`${JSON.stringify(name)} is not a name EHLO can announce`, {
        code: SmtpErrorCode.Connection,
      });
    }
    this.#options = {
      host: o.host,
      port,
      security,
      name,
      allowPlaintextAuth: o.allowPlaintextAuth ?? false,
      timeout: o.timeout ?? 60_000,
      dataTimeout: o.dataTimeout ?? 600_000,
      ...(o.ca === undefined ? {} : { ca: o.ca }),
      ...(o.servername === undefined ? {} : { servername: o.servername }),
      ...(o.user === undefined
        ? {}
        : {
            auth: {
              user: o.user,
              ...(o.password === undefined ? {} : { password: o.password }),
              ...(o.accessToken === undefined ? {} : { accessToken: o.accessToken }),
            },
          }),
    };
    this.#maxConnections = Math.max(1, o.maxConnections ?? 2);
    this.#maxMessages = Math.max(1, o.maxMessages ?? 100);
    this.#idleTimeout = o.idleTimeout ?? 30_000;
    const rate = o.maxRecipientsPerSecond ?? Number.POSITIVE_INFINITY;
    if (!(rate > 0)) {
      throw new RangeError(`maxRecipientsPerSecond must be more than 0, not ${rate}`);
    }
    this.#interval = 1000 / rate;
    this.#dkim = o.dkim === undefined ? [] : Array.isArray(o.dkim) ? o.dkim : [o.dkim];
  }

  /** Builds `message` and sends it. */
  async send(message: Message, options: SendOptions = {}): Promise<Sent> {
    options.signal?.throwIfAborted();
    const composed = await composeMessage(message);
    return { ...(await this.#deliver(composed, options.signal)), messageId: composed.messageId };
  }

  /**
   * Sends a message built elsewhere, as it is: `envelope` says who it is from
   * and to, since a raw message's headers are not read, and an empty `from` is
   * the null sender, `<>`. Lines are still
   * normalised to CRLF, dot-stuffed and checked for length.
   */
  async sendRaw(
    envelope: { from: string; to: string[] },
    message: string | Uint8Array,
    options: SendOptions = {},
  ): Promise<SendResult> {
    options.signal?.throwIfAborted();
    const parsed = parseEnvelope(envelope);
    if (parsed.to.length === 0) {
      throw new SmtpError("the envelope has no recipients", { code: SmtpErrorCode.InvalidMessage });
    }
    const smtpUtf8 = [parsed.from, ...parsed.to].some(needsSmtpUtf8);
    return this.#deliver({ content: message, envelope: parsed, smtpUtf8 }, options.signal);
  }

  /**
   * Imports the DKIM keys and opens a session — connect, TLS, login — then
   * returns it to the pool: proof the settings work.
   */
  async verify(): Promise<void> {
    await this.#prepareSigners();
    const connection = await this.#acquire();
    this.#release(connection);
  }

  /** Closes every session. Sends waiting for one fail with `ERR_SMTP_CLOSED`. */
  async close(): Promise<void> {
    this.#closed = true;
    for (const waiter of this.#waiting.splice(0)) {
      waiter(new SmtpError("the transport was closed", { code: SmtpErrorCode.Closed }));
    }
    const idle = this.#idle.splice(0);
    for (const { timer } of idle) clearTimeout(timer);
    await Promise.all(idle.map(({ connection }) => connection.close()));
  }

  async #deliver(
    {
      content,
      envelope,
      smtpUtf8,
    }: Omit<Composed, "messageId" | "content"> & {
      content: string | Uint8Array | Composed["content"];
    },
    signal: AbortSignal | undefined,
  ): Promise<SendResult> {
    const signers = await this.#prepareSigners();
    const framed = frame(signers.length === 0 ? content : await sign(content, signers));
    // The server may have dropped a pooled session since it was last used.
    // That is not the message's fault, so it goes on another — and since what
    // ended one has usually ended the rest, the idle ones are let go first. A
    // session opened for this message is not retried, which is what ends this;
    // nor is a message the server may already have, whose error is
    // `ERR_SMTP_UNCONFIRMED`.
    for (;;) {
      const connection = await this.#acquireUnless(signal);
      const { pooled } = connection;
      try {
        await this.#pace(envelope.to.length, signal);
        const result = await connection.sendMail(envelope, framed, smtpUtf8, signal);
        this.#release(connection);
        return result;
      } catch (e) {
        this.#release(connection);
        const lost = e instanceof SmtpError && e.code === SmtpErrorCode.Connection;
        if (!lost || !pooled) throw e;
        this.#dropIdle();
      }
    }
  }

  /**
   * A session, or the signal's reason if it aborts first. A session that comes
   * too late goes to the pool, for whoever is next.
   */
  async #acquireUnless(signal: AbortSignal | undefined): Promise<SmtpConnection> {
    signal?.throwIfAborted();
    const session = this.#acquire();
    if (signal === undefined) return session;
    try {
      return await unlessAborted(session, signal);
    } catch (e) {
      session.then(
        (connection) => this.#release(connection),
        () => {},
      );
      throw e;
    }
  }

  /** Waits for a turn under `maxRecipientsPerSecond`. */
  async #pace(recipients: number, signal: AbortSignal | undefined): Promise<void> {
    if (this.#interval === 0) return;
    const now = performance.now();
    const turn = Math.max(now, this.#nextSend);
    this.#nextSend = turn + recipients * this.#interval;
    if (turn === now) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const wait = new Promise<void>((resolve) => {
      timer = setTimeout(resolve, turn - now);
    });
    try {
      await (signal === undefined ? wait : unlessAborted(wait, signal));
    } finally {
      clearTimeout(timer);
    }
  }

  /** Closes the sessions nothing is using. */
  #dropIdle(): void {
    for (const { connection, timer } of this.#idle.splice(0)) {
      clearTimeout(timer);
      this.#open--;
      void connection.close();
    }
  }

  #prepareSigners(): Promise<Signer[]> {
    if (this.#signers === undefined) {
      this.#signers = Promise.all(this.#dkim.map(prepareSigner));
      // A key that fails to import fails every send the same way; it is not
      // retried, but it is not left as an unhandled rejection either.
      this.#signers.catch(() => {});
    }
    return this.#signers;
  }

  async #acquire(): Promise<SmtpConnection> {
    if (this.#closed)
      throw new SmtpError("the transport was closed", { code: SmtpErrorCode.Closed });
    const idle = this.#idle.pop();
    if (idle !== undefined) {
      clearTimeout(idle.timer);
      return idle.connection;
    }
    if (this.#open < this.#maxConnections) {
      this.#open++;
      try {
        return await SmtpConnection.open(this.#options);
      } catch (e) {
        this.#open--;
        this.#wake();
        throw e;
      }
    }
    const next = await new Promise<SmtpConnection | Error>((resolve) =>
      this.#waiting.push(resolve),
    );
    if (next instanceof Error) throw next;
    return next;
  }

  #release(connection: SmtpConnection): void {
    if (connection.broken || connection.sent >= this.#maxMessages || this.#closed) {
      this.#open--;
      void connection.close();
      this.#wake();
      return;
    }
    connection.pooled = true;
    const waiter = this.#waiting.shift();
    if (waiter !== undefined) {
      waiter(connection);
      return;
    }
    const timer = setTimeout(() => {
      this.#idle = this.#idle.filter((entry) => entry.connection !== connection);
      this.#open--;
      void connection.close();
    }, this.#idleTimeout);
    unrefTimer(timer as unknown as number);
    this.#idle.push({ connection, timer });
  }

  /** A session slot freed up: the next waiter opens one of its own. */
  #wake(): void {
    const waiter = this.#waiting.shift();
    if (waiter === undefined) return;
    this.#acquire().then(waiter, waiter);
  }
}

/** `work`, or the signal's reason if it aborts first. */
async function unlessAborted<T>(work: Promise<T>, signal: AbortSignal): Promise<T> {
  const { promise, reject } = Promise.withResolvers<never>();
  const onAbort = () => reject(signal.reason);
  signal.addEventListener("abort", onAbort, { once: true });
  try {
    signal.throwIfAborted();
    return await Promise.race([work, promise]);
  } finally {
    signal.removeEventListener("abort", onAbort);
  }
}

/**
 * `smtp://user:pass@host:587`, `smtps://user:pass@host` (implicit TLS, port
 * 465). Query parameters: `security` (`tls`, `starttls`, `none`), `name`,
 * `allowPlaintextAuth`. Credentials are percent-decoded.
 */
export function fromUrl(url: string): TransportOptions {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    throw new SmtpError(`${JSON.stringify(url)} is not an smtp: or smtps: URL`, {
      code: SmtpErrorCode.Connection,
    });
  }
  if (parsed.protocol !== "smtp:" && parsed.protocol !== "smtps:") {
    throw new SmtpError(`${parsed.protocol} is not smtp: or smtps:`, {
      code: SmtpErrorCode.Connection,
    });
  }
  const query = parsed.searchParams;
  const security = (query.get("security") ?? (parsed.protocol === "smtps:" ? "tls" : undefined)) as
    | Security
    | undefined;
  if (security !== undefined && !["tls", "starttls", "none"].includes(security)) {
    throw new SmtpError(`security=${security} is not tls, starttls or none`, {
      code: SmtpErrorCode.Connection,
    });
  }
  return {
    host: parsed.hostname.replace(/^\[|\]$/g, ""),
    ...(parsed.port === "" ? {} : { port: Number(parsed.port) }),
    ...(security === undefined ? {} : { security }),
    ...(parsed.username === "" ? {} : { user: decodeURIComponent(parsed.username) }),
    ...(parsed.password === "" ? {} : { password: decodeURIComponent(parsed.password) }),
    ...(query.has("name") ? { name: query.get("name") as string } : {}),
    ...(query.get("allowPlaintextAuth") === "true" ? { allowPlaintextAuth: true } : {}),
  };
}

export function createTransport(options: TransportOptions | string): Transport {
  return new Transport(options);
}
