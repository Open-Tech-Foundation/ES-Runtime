/**
 * A message on its way out: text already encoded to octets, and files still as
 * the caller gave them.
 *
 * A file is a third larger as base64, and a message holding one passes through
 * signing, framing and the socket. Encoding it a block at a time, as each of
 * those reads it, means the message is never in memory whole: what is held is
 * the file itself.
 */

/** Octets sent as they are, or a file to send as base64. */
export type Piece = Uint8Array | Base64File;

/** Octets of a file on each base64 line, which makes 76 characters (RFC 2045 §6.8). */
const LINE_OCTETS = 57;
const LINE_LENGTH = 76;

const ALPHABET = new TextEncoder().encode(
  "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/",
);
const EQUALS = 0x3d;

/** A file as base64 in lines of 76 characters, the last without a line break. */
export class Base64File {
  readonly #bytes: Uint8Array;
  readonly lines: number;
  /** Encoded, line breaks included. */
  readonly size: number;
  /** The length of the last line; 0 for an empty file. */
  readonly lastLine: number;

  constructor(bytes: Uint8Array) {
    this.#bytes = bytes;
    this.lines = Math.ceil(bytes.length / LINE_OCTETS);
    const characters = Math.ceil(bytes.length / 3) * 4;
    this.size = characters + Math.max(0, this.lines - 1) * 2;
    this.lastLine = this.lines === 0 ? 0 : characters - (this.lines - 1) * LINE_LENGTH;
  }

  /**
   * Writes lines from line `from` on into `out` at `at`, as many as fit whole,
   * and says which line is next and where the writing stopped.
   */
  encodeInto(out: Uint8Array, at: number, from: number): { line: number; end: number } {
    const bytes = this.#bytes;
    let line = from;
    let o = at;
    for (; line < this.lines && o + LINE_LENGTH + 2 <= out.length; line++) {
      const start = line * LINE_OCTETS;
      const end = Math.min(start + LINE_OCTETS, bytes.length);
      let i = start;
      for (; i + 2 < end; i += 3) {
        const n =
          ((bytes[i] as number) << 16) | ((bytes[i + 1] as number) << 8) | (bytes[i + 2] as number);
        out[o++] = ALPHABET[n >> 18] as number;
        out[o++] = ALPHABET[(n >> 12) & 63] as number;
        out[o++] = ALPHABET[(n >> 6) & 63] as number;
        out[o++] = ALPHABET[n & 63] as number;
      }
      if (i < end) {
        const two = i + 1 < end;
        const n = ((bytes[i] as number) << 16) | (two ? (bytes[i + 1] as number) << 8 : 0);
        out[o++] = ALPHABET[n >> 18] as number;
        out[o++] = ALPHABET[(n >> 12) & 63] as number;
        out[o++] = two ? (ALPHABET[(n >> 6) & 63] as number) : EQUALS;
        out[o++] = EQUALS;
      }
      if (line < this.lines - 1) {
        out[o++] = 0x0d;
        out[o++] = 0x0a;
      }
    }
    return { line, end: o };
  }

  /** The whole of it, as text. */
  toString(): string {
    // Room for one more line break than there is, which encodeInto asks for.
    const out = new Uint8Array(this.lines * (LINE_LENGTH + 2));
    return new TextDecoder().decode(out.subarray(0, this.encodeInto(out, 0, 0).end));
  }
}

/** A message given whole, as pieces. */
export function toPieces(message: string | Uint8Array | Array<string | Piece>): Piece[] {
  const encoder = new TextEncoder();
  return (Array.isArray(message) ? message : [message]).map((piece) =>
    typeof piece === "string" ? encoder.encode(piece) : piece,
  );
}
