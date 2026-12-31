/**
 * Building an RFC 5322 message from the fields a caller writes.
 *
 * The MIME tree is the smallest one the content needs — a text-only message is
 * a single part — and nests in the one order mail clients agree on:
 *
 * ```text
 * multipart/mixed            when there are attachments
 * └ multipart/related        when the HTML shows inline images (cid:)
 *   └ multipart/alternative  when there is both text and HTML
 *     ├ text/plain
 *     └ text/html
 * ```
 */

import { SmtpError, SmtpErrorCode } from "../errors.js";
import { Base64File } from "../protocol/pieces.js";
import {
  type Address,
  type AddressInput,
  formatAddress,
  needsSmtpUtf8,
  parseAddress,
  parseAddresses,
  parseEnvelope,
} from "./address.js";
import { encodeWord, foldHeader, isSevenBit, needsEncoding, quotedPrintable } from "./encode.js";

/** A `Blob`, or anything read the same way. */
export interface BlobLike {
  arrayBuffer(): Promise<ArrayBuffer>;
  readonly type?: string;
}

export interface Attachment {
  /** The name the recipient sees. */
  filename?: string;
  /**
   * The bytes: a string (sent as UTF-8), a `Uint8Array`, an `ArrayBuffer`, or
   * anything with `arrayBuffer()` — a `Blob`, or `runtime:fs`'s `file()`.
   */
  content: string | Uint8Array | ArrayBuffer | BlobLike;
  /** Defaults to the content's own `type` when it has one, else `application/octet-stream`. */
  contentType?: string;
  /**
   * Shows the attachment inline, for HTML that refers to it as `cid:<this>`.
   * An inline attachment is part of the message body rather than a download.
   */
  cid?: string;
}

export interface Unsubscribe {
  /**
   * An `https:` URL that unsubscribes the recipient on a `POST`, with no login
   * or confirmation: the one-click unsubscribe of RFC 8058.
   */
  url?: string | URL;
  /** An address that unsubscribes whoever writes to it. */
  email?: string;
}

export interface Message {
  from: AddressInput;
  to?: AddressInput | AddressInput[];
  cc?: AddressInput | AddressInput[];
  /** On the envelope only; never in a header. */
  bcc?: AddressInput | AddressInput[];
  replyTo?: AddressInput | AddressInput[];
  subject?: string;
  text?: string;
  html?: string;
  attachments?: Attachment[];
  /**
   * An iCalendar invitation, update or cancellation, which mail clients show
   * with buttons to answer it (RFC 6047). Its `METHOD` line says which it is
   * and is required; an event to download is an attachment instead.
   */
  calendar?: string;
  /** The Message-ID this answers, which files the message in the same conversation. */
  inReplyTo?: string;
  /**
   * The conversation's earlier Message-IDs, oldest first: a list, or the
   * `References` header of the message being answered. `inReplyTo` is added.
   */
  references?: string | string[];
  /**
   * How to leave a mailing list: mail clients show it as a button. Each
   * recipient needs their own, so send one message per recipient.
   */
  unsubscribe?: Unsubscribe;
  /** Further headers, by name. The ones built from the fields above are refused here. */
  headers?: Record<string, string>;
  /** Defaults to `<uuid@sender's domain>`. */
  messageId?: string;
  /** Defaults to now. */
  date?: Date;
  /**
   * Overrides the addresses the server is told, which otherwise come from the
   * fields. An empty `from` is the null sender, `<>`.
   */
  envelope?: { from: string; to: string[] };
}

export interface Built {
  /** The message, CRLF line endings, not yet dot-stuffed. */
  text: string;
  messageId: string;
  envelope: { from: string; to: string[] };
  /** A mailbox with a non-ASCII local part, which needs the server's `SMTPUTF8`. */
  smtpUtf8: boolean;
}

/** Headers built from the fields. Setting one through `headers` is refused. */
const RESERVED = new Set([
  "date",
  "from",
  "to",
  "cc",
  "bcc",
  "reply-to",
  "subject",
  "message-id",
  "mime-version",
  "content-type",
  "content-transfer-encoding",
  "content-disposition",
]);

/** A built message as it is sent: its files not yet encoded. */
export interface Composed extends Omit<Built, "text"> {
  /** The headers are in the first, whole. */
  content: Array<string | Base64File>;
}

export async function buildMessage(message: Message): Promise<Built> {
  const { content, ...built } = await composeMessage(message);
  return { text: content.join(""), ...built };
}

export async function composeMessage(message: Message): Promise<Composed> {
  const from = parseAddress(message.from);
  const to = parseAddresses(message.to);
  const cc = parseAddresses(message.cc);
  const bcc = parseAddresses(message.bcc);
  const replyTo = parseAddresses(message.replyTo);

  const envelope = parseEnvelope(
    message.envelope ?? {
      from: from.address,
      to: [...to, ...cc, ...bcc].map((a) => a.address),
    },
  );
  if (envelope.to.length === 0) invalid("the message has no recipients — set to, cc or bcc");

  const messageId = normalizeMessageId(
    message.messageId ??
      `${crypto.randomUUID()}@${from.address.slice(from.address.lastIndexOf("@") + 1)}`,
  );

  const headers: string[] = [
    `Date: ${formatDate(message.date ?? new Date())}`,
    foldHeader("From", formatAddress(from)),
  ];
  if (replyTo.length > 0) headers.push(addressHeader("Reply-To", replyTo));
  if (to.length > 0) headers.push(addressHeader("To", to));
  if (cc.length > 0) headers.push(addressHeader("Cc", cc));
  if (message.subject !== undefined) {
    checkValue("Subject", message.subject);
    headers.push(
      foldHeader(
        "Subject",
        needsEncoding(message.subject) ? encodeWord(message.subject) : message.subject,
      ),
    );
  }
  headers.push(`Message-ID: ${messageId}`);
  headers.push(...threadHeaders(message), ...unsubscribeHeaders(message.unsubscribe));
  headers.push("MIME-Version: 1.0");
  const built = new Set(
    headers.map((header) => header.slice(0, header.indexOf(":")).toLowerCase()),
  );
  for (const [name, value] of Object.entries(message.headers ?? {})) {
    if (!/^[!-9;-~]+$/.test(name)) invalid(`${JSON.stringify(name)} is not a header name`);
    if (RESERVED.has(name.toLowerCase()) || built.has(name.toLowerCase())) {
      invalid(
        `the ${name} header is built from the message's fields — set those instead of headers["${name}"]`,
      );
    }
    checkValue(name, value);
    headers.push(foldHeader(name, needsEncoding(value) ? encodeWord(value) : value));
  }

  const body = await bodyPart(message);
  const content: Array<string | Base64File> = [`${headers.join("\r\n")}\r\n`];
  serialize(body, content);
  return {
    content,
    messageId,
    envelope,
    smtpUtf8: [envelope.from, ...envelope.to].some(needsSmtpUtf8),
  };
}

// --- the MIME tree -------------------------------------------------------------

interface Part {
  headers: string[];
  /** A leaf's encoded body, a file, or a multipart's children. */
  body: string | Base64File | Part[];
}

async function bodyPart(message: Message): Promise<Part> {
  const attachments = message.attachments ?? [];
  const inline = attachments.filter((a) => a.cid !== undefined);
  const files = attachments.filter((a) => a.cid === undefined);

  const texts: Part[] = [];
  if (message.text !== undefined) texts.push(textPart("text/plain", message.text));
  if (message.html !== undefined) texts.push(textPart("text/html", message.html));
  // Last, as the richest: a client shows the last alternative it understands.
  if (message.calendar !== undefined) texts.push(calendarPart(message.calendar));
  if (texts.length === 0) texts.push(textPart("text/plain", ""));

  let part: Part = texts.length === 1 ? (texts[0] as Part) : multipart("alternative", texts);
  if (inline.length > 0) {
    part = multipart("related", [part, ...(await Promise.all(inline.map(attachmentPart)))]);
  }
  if (files.length > 0) {
    part = multipart("mixed", [part, ...(await Promise.all(files.map(attachmentPart)))]);
  }
  return part;
}

function textPart(type: string, text: string): Part {
  const sevenBit = isSevenBit(text);
  return {
    headers: [
      `Content-Type: ${type}; charset=utf-8`,
      `Content-Transfer-Encoding: ${sevenBit ? "7bit" : "quoted-printable"}`,
    ],
    body: sevenBit ? text.replace(/\r\n|\r|\n/g, "\r\n") : quotedPrintable(text),
  };
}

/** The method is on the part as well as in it, and the two must agree (RFC 6047 §2.4). */
function calendarPart(calendar: string): Part {
  const method = /^METHOD:([A-Za-z-]+)[ \t]*$/im.exec(calendar)?.[1];
  if (!/^BEGIN:VCALENDAR[ \t]*$/im.test(calendar) || method === undefined) {
    invalid(
      "calendar is not an iCalendar object with a METHOD, such as METHOD:REQUEST — to send an event as a file, attach it",
    );
  }
  return textPart(`text/calendar; method=${method.toUpperCase()}`, calendar);
}

async function attachmentPart(attachment: Attachment): Promise<Part> {
  const bytes = await toBytes(attachment.content);
  const type =
    attachment.contentType ??
    (typeof attachment.content === "object" &&
    "arrayBuffer" in attachment.content &&
    typeof attachment.content.type === "string" &&
    attachment.content.type !== ""
      ? attachment.content.type
      : "application/octet-stream");
  checkValue("Content-Type", type);
  const disposition = attachment.cid === undefined ? "attachment" : "inline";
  const headers = [
    `Content-Type: ${type}${attachment.filename === undefined ? "" : `; name=${quotedParam(attachment.filename)}`}`,
    "Content-Transfer-Encoding: base64",
    `Content-Disposition: ${disposition}${attachment.filename === undefined ? "" : `; ${filenameParam(attachment.filename)}`}`,
  ];
  if (attachment.cid !== undefined) {
    checkValue("Content-ID", attachment.cid);
    headers.push(`Content-ID: <${attachment.cid.replace(/^<|>$/g, "")}>`);
  }
  return { headers, body: new Base64File(bytes) };
}

function multipart(subtype: string, children: Part[]): Part {
  return {
    headers: [`Content-Type: multipart/${subtype}; boundary="${boundary()}"`],
    body: children,
  };
}

/** Appends a part to `content`, text onto text, so that only files are apart. */
function serialize(part: Part, content: Array<string | Base64File>): void {
  const add = (text: string) => {
    const last = content.at(-1);
    if (typeof last === "string") content[content.length - 1] = last + text;
    else content.push(text);
  };
  add(`${part.headers.join("\r\n")}\r\n\r\n`);
  if (typeof part.body === "string") add(part.body);
  else if (part.body instanceof Base64File) content.push(part.body);
  else {
    const marker = /boundary="([^"]+)"/.exec(part.headers[0] ?? "")?.[1] ?? "";
    for (const child of part.body) {
      add(`--${marker}\r\n`);
      serialize(child, content);
      add("\r\n");
    }
    add(`--${marker}--`);
  }
}

/**
 * A boundary no body can contain: base64 and quoted-printable never produce
 * `_` runs, and the UUID makes a collision with 7bit text a matter of chance
 * that is not worth a scan.
 */
function boundary(): string {
  return `----=_esrun_${crypto.randomUUID()}`;
}

// --- helpers -------------------------------------------------------------------

function addressHeader(name: string, addresses: Address[]): string {
  return foldHeader(name, addresses.map(formatAddress).join(", "));
}

/** A parameter value, quoted (RFC 2045 §5.1), or encoded-word if not ASCII. */
function quotedParam(value: string): string {
  checkValue("parameter", value);
  if (needsEncoding(value)) return `"${encodeWord(value)}"`;
  return `"${value.replace(/(["\\])/g, "\\$1")}"`;
}

/**
 * `filename=` for ASCII, and RFC 2231's `filename*=UTF-8''…` otherwise — the
 * form a non-ASCII parameter is actually specified to take.
 */
function filenameParam(filename: string): string {
  checkValue("filename", filename);
  if (!needsEncoding(filename)) return `filename=${quotedParam(filename)}`;
  const encoded = [...new TextEncoder().encode(filename)]
    .map((byte) =>
      /[A-Za-z0-9!#$&+.^_`|~-]/.test(String.fromCharCode(byte))
        ? String.fromCharCode(byte)
        : `%${byte.toString(16).toUpperCase().padStart(2, "0")}`,
    )
    .join("");
  return `filename*=UTF-8''${encoded}`;
}

async function toBytes(content: Attachment["content"]): Promise<Uint8Array> {
  if (typeof content === "string") return new TextEncoder().encode(content);
  if (content instanceof Uint8Array) return content;
  if (content instanceof ArrayBuffer) return new Uint8Array(content);
  return new Uint8Array(await content.arrayBuffer());
}

/** `In-Reply-To` and `References` (RFC 5322 §3.6.4). */
function threadHeaders({ inReplyTo, references = [] }: Message): string[] {
  const parent = inReplyTo === undefined ? undefined : foreignId(inReplyTo);
  const list = typeof references === "string" ? references.trim().split(/\s+/) : references;
  const ids = list.filter((id) => id !== "").map(foreignId);
  if (parent !== undefined && !ids.includes(parent)) ids.push(parent);
  return [
    ...(parent === undefined ? [] : [foldHeader("In-Reply-To", parent)]),
    ...(ids.length === 0 ? [] : [foldHeader("References", ids.join(" "))]),
  ];
}

/** Another program's Message-ID. Only its shape is checked, since not all of them have an `@`. */
function foreignId(id: string): string {
  const bare = id.trim().replace(/^<|>$/g, "");
  if (!/^[!-;=?-~]+$/.test(bare)) invalid(`${JSON.stringify(id)} is not a Message-ID`);
  return `<${bare}>`;
}

/** `List-Unsubscribe` (RFC 2369), and the header that makes its URL one-click (RFC 8058). */
function unsubscribeHeaders(unsubscribe: Unsubscribe | undefined): string[] {
  if (unsubscribe === undefined) return [];
  const { url, email } = unsubscribe;
  const targets: string[] = [];
  if (url !== undefined) {
    const parsed = URL.canParse(url) ? new URL(url) : undefined;
    if (parsed?.protocol !== "https:") {
      invalid(`unsubscribe.url must be an https: URL, not ${JSON.stringify(String(url))}`);
    }
    targets.push(`<${parsed.href}>`);
  }
  if (email !== undefined) {
    const { address } = parseAddress(email);
    const at = address.lastIndexOf("@");
    targets.push(
      `<mailto:${encodeURIComponent(address.slice(0, at)).replace(/%2B/g, "+")}${address.slice(at)}>`,
    );
  }
  if (targets.length === 0) invalid("unsubscribe needs a url or an email");
  return [
    foldHeader("List-Unsubscribe", targets.join(", ")),
    ...(url === undefined ? [] : ["List-Unsubscribe-Post: List-Unsubscribe=One-Click"]),
  ];
}

function normalizeMessageId(id: string): string {
  checkValue("Message-ID", id);
  const bare = id.replace(/^<|>$/g, "");
  if (!/^[^\s<>@]+@[^\s<>@]+$/.test(bare)) invalid(`${JSON.stringify(id)} is not a Message-ID`);
  return `<${bare}>`;
}

const DAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** RFC 5322 §3.3, in UTC: `Sat, 26 Sep 2026 09:05:07 +0000`. */
export function formatDate(date: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${DAYS[date.getUTCDay()]}, ${date.getUTCDate()} ${MONTHS[date.getUTCMonth()]} ${date.getUTCFullYear()} ${pad(date.getUTCHours())}:${pad(date.getUTCMinutes())}:${pad(date.getUTCSeconds())} +0000`;
}

/**
 * A header value with a line break in it would end the header and start
 * another — the classic injection. It is refused, not stripped: silently
 * repairing an injection attempt would hide it from whoever should know.
 */
function checkValue(what: string, value: string): void {
  if (/[\r\n]/.test(value))
    invalid(`${what} contains a line break, which would start another header`);
}

function invalid(message: string): never {
  throw new SmtpError(message, { code: SmtpErrorCode.InvalidMessage });
}
