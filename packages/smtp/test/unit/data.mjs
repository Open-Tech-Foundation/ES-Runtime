// DATA framing: line endings, dot-stuffing, the terminator, the line limit.

import { BLOCK, frame, MAX_LINE_OCTETS } from "../../dist/protocol/data.js";
import { Base64File } from "../../dist/protocol/pieces.js";
import { is, ok, report, throws } from "./assert.mjs";
import { joined } from "./dkim-verify.mjs";

const text = (framed) => new TextDecoder().decode(joined(framed.blocks()));

is(
  text(frame("Hello\r\nWorld\r\n")),
  "Hello\r\nWorld\r\n.\r\n",
  "a CRLF message gets the terminator",
);
is(
  text(frame("Hello\nWorld")),
  "Hello\r\nWorld\r\n.\r\n",
  "bare LF becomes CRLF, and the last line is ended",
);
is(text(frame("a\rb")), "a\r\nb\r\n.\r\n", "a bare CR is a line break too");
is(text(frame("")), ".\r\n", "an empty message is just the terminator");

// The line that would end the data early, and its lookalikes.
is(text(frame(".\r\n")), "..\r\n.\r\n", "a lone dot is stuffed");
is(
  text(frame("a\r\n.hidden\r\n..two\r\n")),
  "a\r\n..hidden\r\n...two\r\n.\r\n",
  "every leading dot gains one",
);
is(text(frame("a.b\r\n")), "a.b\r\n.\r\n", "a dot mid-line is left alone");

// Size is the message's, not the stuffed bytes'.
is(frame(".\r\n").size, 3, "size counts the message, not the stuffing");
is(frame("ab\n").size, 4, "size counts CRLF after normalising");

ok(!frame("plain ascii").eightBit, "ASCII is 7-bit");
ok(frame("naïve").eightBit, "UTF-8 text is 8-bit");
ok(frame(new Uint8Array([0x41, 0xff])).eightBit, "bytes above 127 are 8-bit");

is(
  frame("x".repeat(MAX_LINE_OCTETS)).size,
  MAX_LINE_OCTETS + 2,
  "a line of exactly 998 octets is allowed",
);
await throws(() => frame("x".repeat(MAX_LINE_OCTETS + 1)), "a longer line is refused");
try {
  frame(`ok\r\n${"y".repeat(1000)}`);
} catch (e) {
  ok(e.message.includes("line 2"), "the error names the line");
  is(e.code, "ERR_SMTP_INVALID_MESSAGE", "and has its code");
}

// --- in blocks, against the plain way of doing it ---------------------------------
//
// Small messages take one pass and large ones two, with files encoded on the
// way. Whatever the path and wherever a block ends, the octets are the same.

const base64 = (bytes) => {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary).replace(/.{76}(?!$)/g, "$&\r\n");
};
const plainly = (message) => {
  const lines = message.replace(/\r\n|\r|\n/g, "\r\n").replace(/([^\n])$/, "$1\r\n");
  return { size: lines.length, text: `${lines.replace(/^\./gm, "..")}.\r\n` };
};
const pattern = (n) => Uint8Array.from({ length: n }, (_, i) => (i * 31 + (i >> 8)) & 255);

for (const n of [0, 1, 2, 3, 56, 57, 58, 113, 114, 115, 5000]) {
  const file = new Base64File(pattern(n));
  is(file.toString(), base64(pattern(n)), `a file of ${n} octets as base64`);
  is(file.size, base64(pattern(n)).length, `and its size, known before`);
}

{
  const wrong = [];
  const check = (pieces, what) => {
    const whole = pieces.map(String).join("");
    const framed = frame(pieces);
    const blocks = [...framed.blocks()];
    const expected = plainly(whole);
    const same =
      text(framed) === expected.text &&
      framed.size === expected.size &&
      blocks.every((block) => block.length <= BLOCK) &&
      // Whoever sends it knows the whole message went only once this block has.
      new TextDecoder().decode(blocks.at(-1)).endsWith("\r\n.\r\n");
    if (!same) wrong.push(what);
  };
  // Text ending at every place around a block's end, and a line break, a pair
  // and a dot straddling it.
  for (let n = BLOCK - 12; n <= BLOCK + 4; n++) {
    const long = `${"x".repeat(97)}\n`.repeat(700).slice(0, n);
    for (const tail of ["", "\r\n", "\r\n.\r\n", "\n..", "\r", "\r\r\n\n."]) {
      check([long + tail], `text ${n} ${JSON.stringify(tail)}`);
    }
  }
  // Files around the same place, between text and at the end.
  for (const n of [0, 1, 57, 47_000, 47_800, 47_900, 48_000, 100_000, 200_001]) {
    check(["A: b\r\n\r\n", new Base64File(pattern(n)), "\r\n--end--"], `file ${n}`);
    check([".\n", new Base64File(pattern(n))], `file ${n}, last`);
    check([new Base64File(pattern(n)), "\r\n.\r\n", new Base64File(pattern(3))], `files ${n}`);
  }
  is(wrong, [], "blocks hold what the message framed whole does");
}
try {
  frame(["a\r\n", new Base64File(pattern(200)), `\r\n${"y".repeat(1000)}`]);
  ok(false, "a long line after a file — nothing was thrown");
} catch (e) {
  ok(e.message.includes("line 6"), "a file's lines count in the error");
}

if (report("data") > 0) (await import("runtime:process")).exit(1);
