/**
 * One SMTP session over `runtime:net` (RFC 5321).
 *
 * Opening one is the whole handshake — greeting, `EHLO`, `STARTTLS` and `EHLO`
 * again, login — so a connection that exists is one that can send. Sending is
 * one mail transaction: `MAIL FROM`, a `RCPT TO` per recipient, `DATA`, the
 * message. With `PIPELINING` (RFC 2920) those commands go out in one write and
 * their replies are read in order, which turns a round trip per recipient into
 * one for the lot.
 */

import { connect as netConnect } from "runtime:net";
import { type Reply, replyError, SmtpError, SmtpErrorCode } from "./errors.js";
import { base64, type Credentials, choose, plain, xoauth2 } from "./protocol/auth.js";
import { BLOCK, type Framed } from "./protocol/data.js";
import { ReplyReader } from "./protocol/reply.js";

type Socket = ReturnType<typeof netConnect>;

/** How long closing waits for the server to go along with it, in milliseconds. */
const CLOSE_TIMEOUT = 2000;

export type Security = "tls" | "starttls" | "none";

export interface ConnectionOptions {
  host: string;
  port: number;
  security: Security;
  /** Extra trust anchors (PEM), for a server whose certificate a private CA signed. */
  ca?: string | Uint8Array;
  /** The name the certificate is checked against, when it is not `host`. */
  servername?: string;
  /** What `EHLO` announces this client as. */
  name: string;
  auth?: Credentials;
  allowPlaintextAuth: boolean;
  /** For connecting, for each reply, and for each piece of a message to be taken, in milliseconds. */
  timeout: number;
  /** For the reply to the end of the message, which a server may spend a while scanning. */
  dataTimeout: number;
}

/** What one attempt to log in leaves for the next: the token refused, and how. */
interface Login {
  refused: string | undefined;
  error: SmtpError | undefined;
}

export interface Rejected {
  address: string;
  reply: Reply;
}

export interface SendResult {
  accepted: string[];
  rejected: Rejected[];
  /** The server's reply to the message: usually its queue id. */
  response: string;
}

export class SmtpConnection {
  #socket: Socket;
  #reader: ReplyReader;
  #writer: WritableStreamDefaultWriter<Uint8Array>;
  #options: ConnectionOptions;
  #encoder = new TextEncoder();
  /** Rejects when the send in progress is aborted. */
  #aborted: Promise<never> | undefined;
  #signal: AbortSignal | undefined;

  /** `EHLO` extensions by name, each with its parameters: `SIZE` → `["35882577"]`. */
  extensions: Map<string, string[]> = new Map();
  /** Whether the session is encrypted. */
  encrypted = false;
  /** Set when the session can no longer be trusted to be in step: a timeout, a lost socket. */
  broken = false;
  /** Messages sent over this session. */
  sent = 0;
  /** Set once the session has been back to the pool, after which the server may have dropped it unseen. */
  pooled = false;

  private constructor(socket: Socket, options: ConnectionOptions) {
    this.#socket = socket;
    this.#options = options;
    this.#reader = new ReplyReader(socket.readable);
    this.#writer = socket.writable.getWriter();
  }

  static async open(options: ConnectionOptions): Promise<SmtpConnection> {
    const login: Login = { refused: undefined, error: undefined };
    try {
      return await SmtpConnection.#start(options, login);
    } catch (e) {
      // A refused token may only be old, and a function can give another. A
      // new connection, because a server may end one whose login failed.
      if (login.refused === undefined || e !== login.error) throw e;
      return SmtpConnection.#start(options, login);
    }
  }

  static async #start(options: ConnectionOptions, login: Login): Promise<SmtpConnection> {
    const tlsOptions = {
      ...(options.ca === undefined ? {} : { ca: options.ca }),
      ...(options.servername === undefined ? {} : { sni: options.servername }),
    };
    const secureTransport =
      options.security === "tls" ? "on" : options.security === "starttls" ? "starttls" : "off";
    const socket = netConnect(
      { hostname: options.host, port: options.port },
      { secureTransport, ...tlsOptions },
    );
    await opened(socket, options, options.security === "tls");
    const connection = new SmtpConnection(socket, options);
    connection.encrypted = options.security === "tls";
    try {
      await connection.#handshake(login);
    } catch (e) {
      await connection.close();
      throw e;
    }
    return connection;
  }

  async #handshake(login: Login): Promise<void> {
    const greeting = await this.#read(this.#options.timeout);
    if (greeting.code !== 220) throw replyError(SmtpErrorCode.Connection, "greeting", greeting);
    await this.#ehlo();

    if (this.#options.security === "starttls") {
      if (!this.extensions.has("STARTTLS")) {
        throw new SmtpError(
          `${this.#options.host} does not offer STARTTLS, so the session would be sent in plaintext — connect on its TLS port (security: "tls"), or set security: "none" if that is intended`,
          { code: SmtpErrorCode.Unsupported },
        );
      }
      await this.#command("STARTTLS", [220], SmtpErrorCode.Tls);
      this.#reader.release();
      this.#writer.releaseLock();
      this.#socket = this.#socket.startTls();
      await opened(this.#socket, this.#options, true);
      this.#reader = new ReplyReader(this.#socket.readable);
      this.#writer = this.#socket.writable.getWriter();
      this.encrypted = true;
      // RFC 3207 §4.2: everything learned before the upgrade is discarded,
      // including the extension list, which an attacker could have edited.
      await this.#ehlo();
    }

    if (this.#options.auth !== undefined) await this.#login(this.#options.auth, login);
  }

  async #ehlo(): Promise<void> {
    const reply = await this.#send(`EHLO ${this.#options.name}`, this.#options.timeout);
    this.extensions.clear();
    if (reply.code === 250) {
      // The first line is the server's greeting; each further line one extension.
      for (const line of reply.lines.slice(1)) {
        const [name, ...params] = line.trim().split(/\s+/);
        if (name) this.extensions.set(name.toUpperCase(), params);
      }
      return;
    }
    // A server too old for ESMTP answers EHLO with 500/502; HELO it is, with
    // no extensions.
    if (reply.code >= 500) {
      await this.#command(`HELO ${this.#options.name}`, [250], SmtpErrorCode.Connection);
      return;
    }
    throw replyError(SmtpErrorCode.Connection, "EHLO", reply);
  }

  async #login(credentials: Credentials, login: Login): Promise<void> {
    if (!this.encrypted && !this.#options.allowPlaintextAuth) {
      throw new SmtpError(
        "refusing to send a login over a connection that is not encrypted — use TLS, or set allowPlaintextAuth for a trusted local relay",
        { code: SmtpErrorCode.PlaintextAuth },
      );
    }
    const offered = (this.extensions.get("AUTH") ?? []).map((m) => m.toUpperCase());
    const mechanism = choose(offered, credentials);
    if (mechanism === null) {
      throw new SmtpError(
        offered.length === 0
          ? `${this.#options.host} offers no login`
          : `${this.#options.host} offers ${offered.join(", ")}, and none of them can use the credentials given (PLAIN or LOGIN need a password, XOAUTH2 an accessToken)`,
        { code: SmtpErrorCode.Auth },
      );
    }
    const password = credentials.password ?? "";
    switch (mechanism) {
      case "PLAIN":
        await this.#command(
          `AUTH PLAIN ${plain(credentials.user, password)}`,
          [235],
          SmtpErrorCode.Auth,
          "AUTH PLAIN",
        );
        return;
      case "LOGIN":
        await this.#command("AUTH LOGIN", [334], SmtpErrorCode.Auth);
        await this.#command(base64(credentials.user), [334], SmtpErrorCode.Auth, "AUTH LOGIN");
        await this.#command(base64(password), [235], SmtpErrorCode.Auth, "AUTH LOGIN");
        return;
      case "XOAUTH2": {
        const { accessToken } = credentials;
        const token =
          typeof accessToken === "function"
            ? await accessToken({ refused: login.refused })
            : accessToken;
        if (typeof token !== "string" || token === "") {
          throw new SmtpError("accessToken gave no token", { code: SmtpErrorCode.Auth });
        }
        // The same one again: the refusal stands.
        if (token === login.refused) throw login.error;
        const reply = await this.#send(
          `AUTH XOAUTH2 ${xoauth2(credentials.user, token)}`,
          this.#options.timeout,
        );
        if (reply.code === 235) return;
        // A refused token is a 334 carrying the reason as base64 JSON; the
        // exchange ends with an empty line, answered by the final failure.
        const final = reply.code === 334 ? await this.#send("", this.#options.timeout) : reply;
        const error = replyError(SmtpErrorCode.Auth, "AUTH XOAUTH2", final);
        if (typeof accessToken === "function" && error.permanent && login.refused === undefined) {
          login.refused = token;
          login.error = error;
        }
        throw error;
      }
    }
  }

  /**
   * One mail transaction. The connection is ready for the next when it returns
   * or throws, unless {@link broken}. Aborting `signal` ends the transaction by
   * ending the session, since SMTP has no other way to stop one, and throws
   * the signal's reason — or `ERR_SMTP_UNCONFIRMED` once the message was sent.
   */
  async sendMail(
    envelope: { from: string; to: string[] },
    framed: Framed,
    smtpUtf8: boolean,
    signal?: AbortSignal,
  ): Promise<SendResult> {
    if (signal === undefined) return this.#transaction(envelope, framed, smtpUtf8);
    signal.throwIfAborted();
    const { promise, reject } = Promise.withResolvers<never>();
    // Nothing may be waiting when it fires.
    promise.catch(() => {});
    const onAbort = () => {
      this.broken = true;
      reject(signal.reason);
    };
    signal.addEventListener("abort", onAbort, { once: true });
    this.#aborted = promise;
    this.#signal = signal;
    try {
      return await this.#transaction(envelope, framed, smtpUtf8);
    } catch (e) {
      const sent = e instanceof SmtpError && e.code === SmtpErrorCode.Unconfirmed;
      if (signal.aborted && !sent) throw signal.reason;
      throw e;
    } finally {
      signal.removeEventListener("abort", onAbort);
      this.#aborted = undefined;
      this.#signal = undefined;
    }
  }

  async #transaction(
    envelope: { from: string; to: string[] },
    framed: Framed,
    smtpUtf8: boolean,
  ): Promise<SendResult> {
    const limit = Number(this.extensions.get("SIZE")?.[0] ?? 0);
    if (limit > 0 && framed.size > limit) {
      throw new SmtpError(
        `the message is ${framed.size} octets and the server accepts at most ${limit}`,
        {
          code: SmtpErrorCode.TooLarge,
        },
      );
    }
    if (smtpUtf8 && !this.extensions.has("SMTPUTF8")) {
      throw new SmtpError(
        "an address has a non-ASCII local part, which needs the server's SMTPUTF8, and it does not offer it",
        {
          code: SmtpErrorCode.Unsupported,
        },
      );
    }
    const eightBitOk = this.extensions.has("8BITMIME") || this.extensions.has("SMTPUTF8");
    if (framed.eightBit && !eightBitOk) {
      throw new SmtpError(
        "the message has 8-bit content and the server offers neither 8BITMIME nor SMTPUTF8 — encode it as 7-bit",
        {
          code: SmtpErrorCode.Unsupported,
        },
      );
    }

    let params = "";
    if (limit > 0 || this.extensions.has("SIZE")) params += ` SIZE=${framed.size}`;
    if (framed.eightBit && this.extensions.has("8BITMIME")) params += " BODY=8BITMIME";
    if (smtpUtf8) params += " SMTPUTF8";
    const commands = [
      `MAIL FROM:<${envelope.from}>${params}`,
      ...envelope.to.map((address) => `RCPT TO:<${address}>`),
      "DATA",
    ];

    const replies: Reply[] = [];
    if (this.extensions.has("PIPELINING")) {
      await this.#write(`${commands.join("\r\n")}\r\n`);
      for (const command of commands)
        replies.push(this.#stillOpen(command, await this.#read(this.#options.timeout)));
    } else {
      // One at a time, and stop at a refused sender: the server would refuse
      // every RCPT after it, and DATA too.
      for (const [i, command] of commands.entries()) {
        const reply = this.#stillOpen(command, await this.#send(command, this.#options.timeout));
        replies.push(reply);
        if (i === 0 && reply.code !== 250) break;
        if (command === "DATA") break;
        if (
          i === commands.length - 2 &&
          !replies.slice(1).some((r) => r.code === 250 || r.code === 251)
        ) {
          break; // every recipient refused: no DATA
        }
      }
    }

    const mail = replies[0] as Reply;
    if (mail.code !== 250) {
      await this.#abort(replies);
      throw replyError(SmtpErrorCode.Sender, "MAIL FROM", mail);
    }
    const accepted: string[] = [];
    const rejected: Rejected[] = [];
    for (const [i, address] of envelope.to.entries()) {
      const reply = replies[i + 1];
      if (reply === undefined) break;
      if (reply.code === 250 || reply.code === 251) accepted.push(address);
      else rejected.push({ address, reply });
    }
    if (accepted.length === 0) {
      await this.#abort(replies);
      const first = rejected[0];
      throw first === undefined
        ? new SmtpError("the server accepted no recipient", { code: SmtpErrorCode.Recipients })
        : Object.assign(replyError(SmtpErrorCode.Recipients, "RCPT TO", first.reply), { rejected });
    }
    const data = replies[commands.length - 1];
    if (data === undefined || data.code !== 354) {
      await this.#abort(replies);
      throw data === undefined
        ? new SmtpError("the server did not answer DATA", { code: SmtpErrorCode.Protocol })
        : replyError(SmtpErrorCode.Message, "DATA", data);
    }

    // The terminator is in the last block, so a write that fails has not sent
    // the whole message. A last one given up on may still go out, though, and
    // after it the message has been sent: a session lost before the reply
    // leaves the outcome unknown (RFC 5321 §6.1).
    let last: Uint8Array | undefined;
    try {
      for (const block of framed.blocks()) {
        if (last !== undefined) await this.#writeBytes(last);
        last = block;
      }
    } catch (e) {
      // Part of a message has gone: nothing else can follow it.
      this.broken = true;
      throw e;
    }
    let final: Reply;
    try {
      await this.#writeBytes(last ?? new Uint8Array());
      final = await this.#read(this.#options.dataTimeout);
    } catch (cause) {
      if (cause instanceof WriteFailed) throw cause;
      throw new SmtpError(
        `the message was sent, and the server did not confirm it: ${cause instanceof Error ? cause.message : String(cause)}. It may have been delivered`,
        { code: SmtpErrorCode.Unconfirmed, cause },
      );
    }
    if (final.code !== 250) throw replyError(SmtpErrorCode.Message, "end of data", final);
    this.sent++;
    return { accepted, rejected, response: final.lines.join(" ") };
  }

  /**
   * `reply`, unless it is `421`: the server is closing the session, which many
   * say to one that sat idle, and which answers no command in particular
   * (RFC 5321 §3.8). That is a lost connection, not a refused sender.
   */
  #stillOpen(command: string, reply: Reply): Reply {
    if (reply.code !== 421) return reply;
    this.broken = true;
    throw replyError(SmtpErrorCode.Connection, command.split(":")[0] ?? command, reply);
  }

  /**
   * Ends a transaction that failed part-way, so the session can take the next.
   *
   * A pipelined `DATA` may have been answered `354` even though the
   * transaction is failing — the server is then reading message text, and an
   * `RSET` would become part of it. An empty message ends that first.
   */
  async #abort(replies: Reply[]): Promise<void> {
    try {
      if (replies.at(-1)?.code === 354) await this.#send(".", this.#options.timeout);
      await this.#command("RSET", [250], SmtpErrorCode.Protocol);
    } catch {
      this.broken = true;
    }
  }

  /** Checks the session is still alive, as a pool does before reusing it. */
  async noop(): Promise<void> {
    await this.#command("NOOP", [250], SmtpErrorCode.Connection);
  }

  /** `QUIT`, politely and briefly, then the socket. Never throws. */
  async close(): Promise<void> {
    if (!this.broken) {
      try {
        await this.#send("QUIT", Math.min(this.#options.timeout, CLOSE_TIMEOUT));
      } catch {
        /* the socket is going either way */
      }
    }
    this.broken = true;
    try {
      this.#writer.releaseLock();
    } catch {
      /* already released */
    }
    await closeSocket(this.#socket);
  }

  async #command(
    line: string,
    expect: number[],
    code: SmtpErrorCode,
    name?: string,
  ): Promise<Reply> {
    const reply = await this.#send(line, this.#options.timeout);
    // The command's own name, not the line: a login line carries a secret.
    if (!expect.includes(reply.code))
      throw replyError(code, name ?? line.split(" ")[0] ?? line, reply);
    return reply;
  }

  async #send(line: string, timeout: number): Promise<Reply> {
    await this.#write(`${line}\r\n`);
    return this.#read(timeout);
  }

  async #read(timeout: number): Promise<Reply> {
    try {
      return await this.#unlessAborted(this.#reader.read(timeout));
    } catch (e) {
      this.broken = true;
      throw e;
    }
  }

  async #write(text: string): Promise<void> {
    await this.#writeBytes(this.#encoder.encode(text));
  }

  async #writeBytes(bytes: Uint8Array): Promise<void> {
    try {
      for (let at = 0; at < bytes.length; at += BLOCK) {
        await within(
          this.#unlessAborted(this.#writer.write(bytes.subarray(at, at + BLOCK))),
          this.#options.timeout,
          "the server stopped reading",
        );
      }
    } catch (cause) {
      this.broken = true;
      if (cause instanceof SmtpError || this.#signal?.aborted) throw cause;
      throw new WriteFailed("the connection to the server was lost", {
        code: SmtpErrorCode.Connection,
        cause,
      });
    }
  }

  #unlessAborted<T>(work: Promise<T>): Promise<T> {
    return this.#aborted === undefined ? work : Promise.race([work, this.#aborted]);
  }
}

/** The socket refused bytes, so what was being written did not all go out. */
class WriteFailed extends SmtpError {}

/** `work`, or `ERR_SMTP_TIMEOUT` once `timeout` milliseconds have passed. */
async function within<T>(work: Promise<T>, timeout: number, what: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const expired = new Promise<never>((_, reject) => {
    timer = setTimeout(
      () => reject(new SmtpError(`${what} for ${timeout} ms`, { code: SmtpErrorCode.Timeout })),
      timeout,
    );
  });
  try {
    return await Promise.race([work, expired]);
  } finally {
    clearTimeout(timer);
  }
}

/** Waits for a socket to connect, its TLS handshake included, and closes one that does not. */
async function opened(socket: Socket, options: ConnectionOptions, tls: boolean): Promise<void> {
  try {
    await within(
      socket.opened,
      options.timeout,
      `no ${tls ? "TLS " : ""}connection to ${options.host}:${options.port}`,
    );
  } catch (cause) {
    void closeSocket(socket);
    throw cause instanceof SmtpError ? cause : socketError(options, cause, tls);
  }
}

/** Closes a socket without waiting on a peer that has stopped answering. Never throws. */
async function closeSocket(socket: Socket): Promise<void> {
  await within(socket.close(), CLOSE_TIMEOUT, "the socket did not close").catch(() => {});
}

function socketError(options: ConnectionOptions, cause: unknown, tls: boolean): SmtpError {
  const reason = cause instanceof Error ? cause.message : String(cause);
  const isTls = tls && /tls|certificate|handshake/i.test(reason);
  return new SmtpError(
    isTls
      ? `TLS with ${options.host}:${options.port} failed: ${reason}. A server whose certificate a private authority signed needs that authority as ca`
      : `cannot connect to ${options.host}:${options.port}: ${reason}`,
    { code: isTls ? SmtpErrorCode.Tls : SmtpErrorCode.Connection, cause },
  );
}
