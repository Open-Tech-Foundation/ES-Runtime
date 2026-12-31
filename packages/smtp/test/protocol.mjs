// The client against a scriptable server (server.mjs): every path through a
// session, including each way a server can refuse.
import { listen } from "runtime:net";
import { createTransport, SmtpErrorCode } from "../dist/index.js";
import { xoauth2 } from "../dist/protocol/auth.js";
import { startServer } from "./server.mjs";
import { is, ok, report } from "./unit/assert.mjs";
import { verify } from "./unit/dkim-verify.mjs";

const plain = (port, extra = {}) =>
  createTransport({ host: "127.0.0.1", port, security: "none", timeout: 2000, ...extra });
const message = { from: "app@example.com", to: "ada@example.com", subject: "Hi", text: "Hello." };

async function rejects(fn, code, what) {
  try {
    await fn();
    ok(false, `${what} — nothing was thrown`);
    return null;
  } catch (e) {
    is(e.code, code, what);
    return e;
  }
}

// --- a send, pipelined and not -------------------------------------------------

for (const pipelining of [true, false]) {
  const server = await startServer(pipelining ? {} : { extensions: ["SIZE 1048576", "8BITMIME"] });
  const mail = plain(server.port);
  const sent = await mail.send({
    ...message,
    to: ["ada@example.com", "grace@example.com"],
    bcc: "audit@example.com",
  });
  const label = pipelining ? "pipelined" : "one command at a time";
  is(
    sent.accepted,
    ["ada@example.com", "grace@example.com", "audit@example.com"],
    `${label}: every recipient accepted`,
  );
  is(sent.rejected, [], `${label}: none rejected`);
  ok(sent.response.startsWith("queued as"), `${label}: the server's queue reply`);
  ok(/^<.+@example\.com>$/.test(sent.messageId), `${label}: a Message-ID`);
  const [got] = server.state.messages;
  ok(
    got.data.includes("Subject: Hi") && got.data.endsWith("Hello."),
    `${label}: the message arrived whole`,
  );
  ok(/SIZE=\d+/.test(got.params), `${label}: SIZE is declared on MAIL FROM`);
  await mail.close();
  server.close();
}

// --- a server too old for EHLO ---------------------------------------------------

{
  const server = await startServer({ ehlo: 502 });
  const mail = plain(server.port);
  await mail.send(message);
  ok(
    server.state.commands.some((c) => c.startsWith("HELO ")),
    "EHLO refused: HELO instead",
  );
  is(server.state.messages.length, 1, "and the message still goes");
  await mail.close();
  server.close();
}

// --- refusals --------------------------------------------------------------------

{
  const server = await startServer({ rcpt: (a) => (a.startsWith("bad") ? 550 : 250) });
  const mail = plain(server.port);
  const sent = await mail.send({ ...message, to: ["bad@example.com", "ada@example.com"] });
  is(sent.accepted, ["ada@example.com"], "a refused recipient: the rest still get it");
  is(
    sent.rejected.map((r) => [r.address, r.reply.code, r.reply.enhanced]),
    [["bad@example.com", 550, "5.1.1"]],
    "and the refusal is reported",
  );

  const e = await rejects(
    () => mail.send({ ...message, to: "bad@example.com" }),
    SmtpErrorCode.Recipients,
    "every recipient refused",
  );
  ok(e?.permanent === true, "is permanent");
  is(e?.rejected?.length, 1, "and lists who");
  // The session was reset, not abandoned: the next message goes on it.
  await mail.send(message);
  is(server.state.connections, 1, "the session survives a refused transaction");
  await mail.close();
  server.close();
}

{
  const server = await startServer({ mail: 550 });
  const e = await rejects(
    () => plain(server.port).send(message),
    SmtpErrorCode.Sender,
    "a refused sender",
  );
  ok(e?.permanent === true && e?.command === "MAIL FROM", "names the command and is permanent");
  server.close();
}

{
  const server = await startServer({ final: 554 });
  const e = await rejects(
    () => plain(server.port).send(message),
    SmtpErrorCode.Message,
    "refused content",
  );
  is(e?.reply?.code, 554, "carries the reply");
  server.close();
}

{
  const server = await startServer({ mail: 451 });
  const e = await rejects(() => plain(server.port).send(message), SmtpErrorCode.Sender, "a 4xx");
  ok(e?.permanent === false, "is transient");
  server.close();
}

{
  const server = await startServer({ extensions: ["PIPELINING", "SIZE 200"] });
  await rejects(
    () => plain(server.port).send({ ...message, text: "x".repeat(500) }),
    SmtpErrorCode.TooLarge,
    "over SIZE",
  );
  ok(
    !server.state.commands.some((c) => c.startsWith("MAIL")),
    "is refused before anything is sent",
  );
  server.close();
}

// --- security ------------------------------------------------------------------

{
  const server = await startServer();
  const mail = createTransport({ host: "127.0.0.1", port: server.port, timeout: 2000 });
  const e = await rejects(
    () => mail.send(message),
    SmtpErrorCode.Unsupported,
    "no STARTTLS on a starttls transport",
  );
  ok(e?.message.includes('security: "none"'), "says how to opt out");
  is(server.state.messages.length, 0, "and nothing was sent in plaintext");
  server.close();
}

{
  const server = await startServer();
  await rejects(
    () => plain(server.port, { user: "user", password: "secret" }).send(message),
    SmtpErrorCode.PlaintextAuth,
    "a login over plaintext is refused",
  );
  ok(!server.state.commands.some((c) => c.startsWith("AUTH")), "and never sent");
  server.close();
}

for (const [extensions, credentials, mechanism] of [
  [["AUTH PLAIN LOGIN"], { user: "user", password: "secret" }, "PLAIN"],
  [["AUTH LOGIN"], { user: "user", password: "secret" }, "LOGIN"],
  [["AUTH PLAIN XOAUTH2"], { user: "user", accessToken: "token" }, "XOAUTH2"],
]) {
  const server = await startServer({ extensions });
  const mail = plain(server.port, { ...credentials, allowPlaintextAuth: true });
  await mail.send(message);
  is(server.state.auth, mechanism, `${mechanism} login`);
  ok(server.state.messages[0]?.authed, `${mechanism}: authenticated before sending`);
  await mail.close();
  server.close();
}

{
  const server = await startServer();
  const e = await rejects(
    () =>
      plain(server.port, {
        user: "user",
        password: "wrong-password",
        allowPlaintextAuth: true,
      }).send(message),
    SmtpErrorCode.Auth,
    "a wrong password",
  );
  ok(
    !e?.message.includes("wrong-password") && !e?.message.includes(btoa("\0user\0wrong-password")),
    "the error does not carry the secret",
  );
  await rejects(
    () =>
      plain(server.port, { user: "user", accessToken: "expired", allowPlaintextAuth: true }).send(
        message,
      ),
    SmtpErrorCode.Auth,
    "a refused XOAUTH2 token",
  );
  server.close();
}

// --- 8-bit content and the wire format -------------------------------------------

{
  const server = await startServer({ extensions: ["PIPELINING"] });
  const mail = plain(server.port);
  await rejects(
    () =>
      mail.sendRaw({ from: "a@example.com", to: ["b@example.com"] }, "Subject: café\r\n\r\nbody"),
    SmtpErrorCode.Unsupported,
    "8-bit raw content without 8BITMIME",
  );
  // A built message is 7-bit however much non-ASCII it holds, so it goes.
  await mail.send({ ...message, subject: "Café ☕", text: "Grüße" });
  is(server.state.messages.length, 1, "a built message needs no 8BITMIME");
  await mail.close();
  server.close();
}

{
  const server = await startServer();
  const mail = plain(server.port);
  await mail.sendRaw(
    { from: "a@example.com", to: ["b@example.com"] },
    "Subject: x\r\n\r\ncafé\r\n.hidden\r\n.",
  );
  const [got] = server.state.messages;
  ok(/BODY=8BITMIME/.test(got.params), "8-bit raw content declares BODY=8BITMIME");
  ok(
    got.data.endsWith("café\r\n.hidden\r\n."),
    "lines starting with a dot arrive intact (stuffed on the wire)",
  );
  await mail.close();
  server.close();
}

// --- DKIM ----------------------------------------------------------------------------

{
  const ed = await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"]);
  const pkcs8 = new Uint8Array(await crypto.subtle.exportKey("pkcs8", ed.privateKey));
  const pem = `-----BEGIN PRIVATE KEY-----\n${btoa(String.fromCharCode(...pkcs8))}\n-----END PRIVATE KEY-----\n`;
  const rsa = await crypto.subtle.generateKey(
    {
      name: "RSASSA-PKCS1-v1_5",
      modulusLength: 2048,
      publicExponent: new Uint8Array([1, 0, 1]),
      hash: "SHA-256",
    },
    false,
    ["sign", "verify"],
  );
  const keys = { ed: ed.publicKey, rsa: rsa.publicKey };
  const server = await startServer();
  const mail = plain(server.port, {
    dkim: [
      { domain: "example.com", selector: "ed", privateKey: pem },
      { domain: "example.com", selector: "rsa", privateKey: rsa.privateKey },
    ],
  });
  await mail.verify();
  await mail.send({ ...message, text: "Hello.\n.\nA lone dot, stuffed on the wire." });
  await mail.sendRaw(
    { from: "app@example.com", to: ["ada@example.com"] },
    "From: app@example.com\nSubject: raw\n\n.leading dot\n",
  );
  const [built, raw] = server.state.messages;
  is(
    (await verify(built.data, keys)).map((r) => r.pass),
    [true, true],
    "dkim: a sent message arrives with both signatures valid",
  );
  is(
    (await verify(raw.data, keys)).map((r) => r.pass),
    [true, true],
    "dkim: so does a raw one",
  );
  await mail.close();

  const broken = plain(server.port, {
    dkim: { domain: "example.com", selector: "s", privateKey: "-----BEGIN PRIVATE KEY-----" },
  });
  await rejects(() => broken.verify(), SmtpErrorCode.Dkim, "dkim: verify() imports the key");
  const before = server.state.messages.length;
  const e = await rejects(() => broken.send(message), SmtpErrorCode.Dkim, "dkim: a bad key");
  ok(e?.permanent === true, "dkim: is permanent");
  is(server.state.messages.length, before, "dkim: and nothing was sent");
  await broken.close();
  server.close();
}

// --- the pool ----------------------------------------------------------------------

{
  const server = await startServer();
  const mail = plain(server.port);
  await mail.send(message);
  await mail.send(message);
  await Promise.all([mail.send(message), mail.send(message), mail.send(message)]);
  is(server.state.messages.length, 5, "five messages sent");
  ok(
    server.state.connections <= 2,
    `over at most maxConnections sessions (${server.state.connections})`,
  );
  await mail.close();
  server.close();
}

{
  // A server that hangs up after each message: the pooled session is dead by
  // the second send, which is retried on a fresh one rather than failed.
  const server = await startServer({ dropAfter: 1 });
  const mail = plain(server.port, { maxConnections: 1 });
  await mail.send(message);
  await mail.send(message);
  is(server.state.messages.length, 2, "a dropped pooled session is replaced");
  await mail.close();
  server.close();
}

{
  const server = await startServer();
  const mail = plain(server.port, { maxMessages: 2, maxConnections: 1 });
  for (let i = 0; i < 4; i++) await mail.send(message);
  is(server.state.connections, 2, "maxMessages replaces the session");
  await mail.verify();
  await mail.close();
  await rejects(
    () => mail.send(message),
    SmtpErrorCode.Closed,
    "a closed transport refuses to send",
  );
  server.close();
}

// --- a message is never sent twice, nor lost with a stale session ----------------------

for (const reused of [false, true]) {
  const label = reused ? "on a reused session" : "on a new session";
  const server = await startServer({ unconfirmed: reused ? 2 : 1 });
  const mail = plain(server.port);
  if (reused) await mail.send(message);
  const before = server.state.messages.length;
  const e = await rejects(
    () => mail.send(message),
    SmtpErrorCode.Unconfirmed,
    `a connection lost before the confirmation, ${label}`,
  );
  ok(e?.permanent === false, `${label}: is worth deciding about, not permanent`);
  is(server.state.messages.length - before, 1, `${label}: the message was not sent again`);
  await mail.send(message);
  is(server.state.messages.length - before, 2, `${label}: the next one goes on a fresh session`);
  await mail.close();
  server.close();
}

for (const how of ["dropOnMail", "goodbyeOnMail"]) {
  for (const extensions of [["PIPELINING"], []]) {
    const label = `${how}, ${extensions[0] ?? "no pipelining"}`;
    const server = await startServer({ [how]: [1], extensions });
    const mail = plain(server.port);
    await mail.verify();
    await mail.send(message);
    is(server.state.messages.length, 1, `${label}: a verified session dropped since is replaced`);
    await mail.close();
    server.close();
  }
}

{
  // A restarted server: every pooled session is dead, not only the first tried.
  const server = await startServer({ dropOnMail: [1, 2, 3] });
  const mail = plain(server.port, { maxConnections: 3 });
  await Promise.all([mail.verify(), mail.verify(), mail.verify()]);
  is(server.state.connections, 3, "three sessions pooled");
  await mail.send(message);
  is(server.state.messages.length, 1, "all of them dropped: the message still goes, once");
  is(server.state.connections, 4, "on one new session");
  await mail.close();
  server.close();
}
{
  // A session opened for the message is not retried: this server never works.
  const server = await startServer({ dropOnMail: [1, 2, 3, 4, 5] });
  const mail = plain(server.port);
  await rejects(() => mail.send(message), SmtpErrorCode.Connection, "a server that always drops");
  is(server.state.connections, 1, "is tried once");
  await mail.close();
  server.close();
}

// --- the envelope and the login --------------------------------------------------------

{
  const server = await startServer();
  const mail = plain(server.port);
  const to = ["Grace <grace@bücher.example>"];
  await mail.sendRaw({ from: "Ada <ada@example.com>", to }, "Subject: x\r\n\r\nbody");
  await mail.send({ ...message, envelope: { from: "", to } });
  is(
    server.state.commands.filter((c) => /^(MAIL|RCPT)/.test(c)).map((c) => c.split(" SIZE")[0]),
    [
      "MAIL FROM:<ada@example.com>",
      "RCPT TO:<grace@xn--bcher-kva.example>",
      "MAIL FROM:<>",
      "RCPT TO:<grace@xn--bcher-kva.example>",
    ],
    "the envelope goes as bare addresses, and an empty sender as <>",
  );
  await mail.close();
  server.close();
}
{
  const server = await startServer();
  let calls = 0;
  const mail = plain(server.port, {
    user: "user",
    accessToken: async () => {
      calls++;
      return "token";
    },
    allowPlaintextAuth: true,
    maxMessages: 1,
  });
  await mail.send(message);
  await mail.send(message);
  is(calls, 2, "an accessToken function is called for each login");
  await mail.close();

  // A token the server refuses: the function is asked for another, once.
  const login = async (tokens) => {
    const asked = [];
    const before = server.state.connections;
    const transport = plain(server.port, {
      user: "user",
      accessToken: ({ refused }) => {
        asked.push(refused);
        return tokens[Math.min(asked.length, tokens.length) - 1];
      },
      allowPlaintextAuth: true,
    });
    const code = await transport.send(message).then(
      () => "sent",
      (e) => e.code,
    );
    await transport.close();
    return { code, asked, connections: server.state.connections - before };
  };
  is(
    await login(["old", "token"]),
    { code: "sent", asked: [undefined, "old"], connections: 2 },
    "a refused token is replaced and the message sent",
  );
  is(
    await login(["old"]),
    { code: SmtpErrorCode.Auth, asked: [undefined, "old"], connections: 2 },
    "the same token again is not tried",
  );
  is(
    await login(["old", "older", "token"]),
    { code: SmtpErrorCode.Auth, asked: [undefined, "old"], connections: 2 },
    "nor is a third",
  );
  is(
    server.state.commands.filter((c) => c === `AUTH XOAUTH2 ${xoauth2("user", "old")}`).length,
    3,
    "each refused token was sent once",
  );

  const failing = (accessToken) =>
    plain(server.port, { user: "user", accessToken, allowPlaintextAuth: true });
  await rejects(() => failing(() => "").send(message), SmtpErrorCode.Auth, "an empty token");
  const refused = new Error("the provider is down");
  let thrown;
  await failing(() => Promise.reject(refused))
    .send(message)
    .catch((e) => {
      thrown = e;
    });
  ok(thrown === refused, "what the function throws, the send throws");
  server.close();
}
await rejects(
  async () => plain(1, { name: "x\r\nMAIL FROM:<a@b.io>" }),
  SmtpErrorCode.Connection,
  "a line break in the EHLO name",
);

// --- cancelling a send --------------------------------------------------------------------

const reasonOf = (sending) =>
  sending.then(
    () => "sent",
    (e) => e,
  );
{
  const server = await startServer();
  const mail = plain(server.port, { maxConnections: 1 });
  const early = AbortSignal.abort("early");
  is(await reasonOf(mail.send(message, { signal: early })), "early", "aborted before it starts");
  is(server.state.connections, 0, "no connection is made");

  // One session, taken: the second send waits for it and is cancelled there.
  const waiting = new AbortController();
  const first = mail.send(message);
  const second = reasonOf(mail.send(message, { signal: waiting.signal }));
  waiting.abort("changed my mind");
  is(await second, "changed my mind", "aborted while waiting for a session");
  await first;
  await mail.send(message, { signal: new AbortController().signal });
  is(server.state.messages.length, 2, "the others are sent");
  is(server.state.connections, 1, "and the session is not lost to the cancelled one");
  await mail.close();
  server.close();
}
{
  // Aborted by the server's side of the conversation, so there is no guessing
  // when: `rcpt` runs as RCPT TO arrives.
  const controller = new AbortController();
  let abort = true;
  const server = await startServer({
    extensions: [],
    rcpt: () => {
      if (abort) controller.abort(new Error("stop"));
      return 250;
    },
  });
  const mail = plain(server.port);
  const e = await reasonOf(mail.send(message, { signal: controller.signal }));
  is(e.message, "stop", "aborted during the transaction");
  is(server.state.messages.length, 0, "nothing was delivered");
  abort = false;
  await mail.send(message);
  is(server.state.messages.length, 1, "the next message goes on a fresh session");
  is(server.state.connections, 2, "since the aborted one was closed");
  await mail.close();
  server.close();
}
{
  const controller = new AbortController();
  const server = await startServer({
    arrived: () => {
      controller.abort("too late");
      return new Promise(() => {}); // and the reply never comes
    },
  });
  const mail = plain(server.port);
  const e = await reasonOf(mail.send(message, { signal: controller.signal }));
  is(e.code, SmtpErrorCode.Unconfirmed, "aborted after the message was sent: delivery is unknown");
  is(e.cause, "too late", "with the reason as its cause");
  await mail.close();
  server.close();
}

// --- a large message ------------------------------------------------------------------------

{
  // Sent in blocks, and read again for each: if the caller changes it in
  // between into something that cannot be sent, the half-sent message must not
  // be finished, nor the session used again.
  const raw = new TextEncoder().encode(`Subject: x\r\n\r\n${`${"y".repeat(70)}\r\n`.repeat(4000)}`);
  let change = true;
  const server = await startServer({
    rcpt: () => {
      if (change) raw.fill(0x7a, 200_000);
      return 250;
    },
  });
  const mail = plain(server.port);
  const to = { from: "a@x.io", to: ["b@x.io"] };
  await rejects(() => mail.sendRaw(to, raw), SmtpErrorCode.InvalidMessage, "changed while sending");
  is(server.state.messages.length, 0, "the part sent is not taken for a message");
  change = false;
  await mail.send({
    ...message,
    attachments: [{ filename: "a.bin", content: new Uint8Array(300_000).fill(1) }],
  });
  is(server.state.connections, 2, "the next message goes on another session");
  const [, , , encoded] = server.state.messages[0].data.split("\r\n\r\n");
  is(
    atob(encoded.split("\r\n--")[0].replace(/\r\n/g, "")) === "\x01".repeat(300_000),
    true,
    "and its attachment arrives whole",
  );
  await mail.close();
  server.close();
}

// --- a sending rate ------------------------------------------------------------------------

{
  const server = await startServer();
  const mail = plain(server.port, { maxRecipientsPerSecond: 20, maxConnections: 3 });
  await mail.verify();
  const started = performance.now();
  await mail.send({ ...message, to: ["a@x.io", "b@x.io", "c@x.io"] }); // takes 150 ms
  await Promise.all([mail.send(message), mail.send(message)]); // at 150 and 200 ms
  const took = performance.now() - started;
  ok(took >= 195, `recipients are paced over every session (${took.toFixed(0)} ms)`);
  const controller = new AbortController();
  const slow = plain(server.port, { maxRecipientsPerSecond: 0.001 });
  await slow.send(message); // the first does not wait, or this would not end
  const paced = reasonOf(slow.send(message, { signal: controller.signal }));
  setTimeout(() => controller.abort("no longer"), 20);
  is(await paced, "no longer", "a send waiting for its turn can be cancelled");
  await slow.close();
  await mail.close();
  server.close();
}
for (const maxRecipientsPerSecond of [0, -1, Number.NaN]) {
  let error;
  try {
    plain(1, { maxRecipientsPerSecond });
  } catch (e) {
    error = e;
  }
  ok(error instanceof RangeError, `maxRecipientsPerSecond: ${maxRecipientsPerSecond} is refused`);
}

// --- a server that never answers -----------------------------------------------------

{
  const silent = listen({ hostname: "127.0.0.1", port: 0 });
  const { port } = await silent.addr;
  const held = [];
  (async () => {
    for await (const socket of silent) held.push(socket);
  })().catch(() => {});
  const started = Date.now();
  await rejects(
    () => plain(port, { timeout: 200 }).send(message),
    SmtpErrorCode.Timeout,
    "no greeting times out",
  );
  ok(Date.now() - started < 2000, "on time");
  const handshake = Date.now();
  await rejects(
    () => plain(port, { timeout: 200, security: "tls" }).send(message),
    SmtpErrorCode.Timeout,
    "a TLS handshake never answered times out",
  );
  ok(Date.now() - handshake < 2000, "on time too");
  for (const socket of held) await socket.close();
  silent.close();
}

{
  // Reads commands until DATA, then nothing: a large message fills the buffers.
  const stuck = listen({ hostname: "127.0.0.1", port: 0 });
  const { port } = await stuck.addr;
  const held = [];
  (async () => {
    for await (const socket of stuck) {
      held.push(socket);
      const writer = socket.writable.getWriter();
      const reader = socket.readable.getReader();
      const say = (line) => writer.write(new TextEncoder().encode(`${line}\r\n`));
      await say("220 ready");
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        const data = new TextDecoder().decode(value).startsWith("DATA");
        await say(data ? "354 go" : "250 ok");
        if (data) break;
      }
    }
  })().catch(() => {});
  const started = Date.now();
  await rejects(
    () =>
      plain(port, { timeout: 500, dataTimeout: 60_000 }).send({
        ...message,
        attachments: [{ filename: "large.bin", content: new Uint8Array(30_000_000) }],
      }),
    SmtpErrorCode.Timeout,
    "a server that stops reading times out",
  );
  ok(Date.now() - started < 10_000, "before the reply to the message would have");
  for (const socket of held) await socket.close().catch(() => {});
  stuck.close();
}
{
  // Continuation lines without end, which would otherwise be kept in memory
  // until the timeout.
  const endless = listen({ hostname: "127.0.0.1", port: 0 });
  const { port } = await endless.addr;
  (async () => {
    for await (const socket of endless) {
      const writer = socket.writable.getWriter();
      const lines = new TextEncoder().encode(`220-${"x".repeat(1000)}\r\n`.repeat(100));
      (async () => {
        for (;;) await writer.write(lines);
      })().catch(() => {});
    }
  })().catch(() => {});
  await rejects(() => plain(port).send(message), SmtpErrorCode.Protocol, "an endless reply");
  endless.close();
}
{
  await rejects(() => plain(1).send(message), SmtpErrorCode.Connection, "nothing listening");
}

const failures = report("protocol");
(await import("runtime:process")).exit(failures > 0 ? 1 : 0);
