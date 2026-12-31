/**
 * The message body as it crosses the wire after `DATA` (RFC 5321 §4.5.2).
 *
 * Three rules, all the transport's to enforce so that no message — built here
 * or handed over raw — can be framed wrongly:
 *
 * * **Lines end in CRLF.** A bare LF or CR is normalised to CRLF; a message is
 *   text, and a lone line break in it is not one the protocol has.
 * * **A line starting with `.` gets another** (dot-stuffing), because
 *   `<CRLF>.<CRLF>` ends the data and a message containing that line would
 *   otherwise end early — and whatever followed would be read as commands.
 * * **No line exceeds 998 octets.** A server may truncate or refuse longer ones;
 *   refusing here says which message was at fault.
 */

import { SmtpError, SmtpErrorCode } from "../errors.js";
import { Base64File, type Piece, toPieces } from "./pieces.js";

/** RFC 5321 §4.5.3.1.6: 1000 octets including the CRLF. */
export const MAX_LINE_OCTETS = 998;

const CR = 0x0d;
const LF = 0x0a;
const DOT = 0x2e;

/** Octets sent at a time. */
export const BLOCK: number = 64 * 1024;

export interface Framed {
  /**
   * What to send after the `354`, terminator included, in blocks of at most
   * {@link BLOCK} octets. The last one ends with the terminator.
   */
  blocks(): Iterable<Uint8Array>;
  /** The message's own size in octets (CRLF-normalised, before stuffing), for `SIZE`. */
  size: number;
  /** Whether any octet is above 127, which needs `8BITMIME` or `SMTPUTF8`. */
  eightBit: boolean;
}

/**
 * Checks a message and measures it, both of which come before the first octet
 * is sent. A small one is framed in the same pass; a larger one is framed again
 * as it is sent, rather than kept.
 */
export function frame(message: string | Uint8Array | Array<string | Piece>): Framed {
  const pieces = toPieces(message);
  let length = 0;
  for (const piece of pieces) length += piece instanceof Base64File ? piece.size : piece.length;
  // Worst case every line gains a dot and every break a CR, plus the
  // terminator, and room for one line of base64.
  const most = length * 2 + 100;
  const measured = { size: 0, eightBit: false };
  if (most <= BLOCK) {
    const blocks = [...framed(pieces, most, measured)];
    return { ...measured, blocks: () => blocks };
  }
  for (const _ of framed(pieces, BLOCK, measured, true));
  return { ...measured, blocks: () => framed(pieces, BLOCK) };
}

/**
 * The framed octets, in blocks of `capacity`. Measuring only, the blocks are
 * one buffer used again, and files are counted rather than encoded.
 */
function* framed(
  pieces: Piece[],
  capacity: number,
  measured: { size: number; eightBit: boolean } = { size: 0, eightBit: false },
  measuring = false,
): Generator<Uint8Array, void, undefined> {
  let out = new Uint8Array(capacity);
  let o = 0;
  let size = 0;
  let lineLength = 0;
  let lineStart = true;
  let afterCr = false;
  let lineNumber = 1;

  for (const piece of pieces) {
    if (piece instanceof Base64File) {
      // Nothing in base64 needs stuffing, normalising or measuring by octet.
      if (piece.lines === 0) continue;
      let line = measuring ? piece.lines : 0;
      while (line < piece.lines) {
        const wrote = piece.encodeInto(out, o, line);
        line = wrote.line;
        o = wrote.end;
        if (line < piece.lines) {
          yield out.subarray(0, o);
          out = new Uint8Array(capacity);
          o = 0;
        }
      }
      size += piece.size;
      lineNumber += piece.lines - 1;
      lineLength = piece.lastLine;
      lineStart = false;
      afterCr = false;
      continue;
    }
    for (let i = 0; i < piece.length; i++) {
      // Room for this octet's two at most, and for the end: a line break and
      // the terminator, which go in the last block with what they end.
      if (o + 7 > capacity) {
        yield out.subarray(0, o);
        if (!measuring) out = new Uint8Array(capacity);
        o = 0;
      }
      const byte = piece[i] as number;
      if (byte === CR || byte === LF) {
        // CRLF, a bare CR or a bare LF: each is one line break.
        const second = byte === LF && afterCr;
        afterCr = byte === CR;
        if (second) continue;
        out[o++] = CR;
        out[o++] = LF;
        size += 2;
        lineStart = true;
        lineLength = 0;
        lineNumber++;
        continue;
      }
      afterCr = false;
      if (lineStart && byte === DOT) out[o++] = DOT;
      lineStart = false;
      if (byte > 127) measured.eightBit = true;
      out[o++] = byte;
      size++;
      if (++lineLength > MAX_LINE_OCTETS) {
        throw new SmtpError(
          `line ${lineNumber} of the message is longer than ${MAX_LINE_OCTETS} octets, which SMTP does not allow — encode the body (quoted-printable or base64) rather than sending it raw`,
          { code: SmtpErrorCode.InvalidMessage },
        );
      }
    }
  }
  if (o + 5 > capacity) {
    yield out.subarray(0, o);
    out = new Uint8Array(capacity);
    o = 0;
  }
  // The terminator is `CRLF . CRLF`; a message that did not end its last line
  // gets the line ending first, so the dot starts a line of its own.
  if (!lineStart) {
    out[o++] = CR;
    out[o++] = LF;
    size += 2;
  }
  out[o++] = DOT;
  out[o++] = CR;
  out[o++] = LF;
  measured.size = size;
  yield out.subarray(0, o);
}
