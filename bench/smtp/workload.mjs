// What both clients are put through. `client` is an adapter (esrun.mjs,
// node.mjs): `open(port, options)` gives something with `send(message)`.
// Prints one JSON object, which run.mjs reads.

const message = { from: "app@example.com", to: "ada@example.com", subject: "Hi", text: "Hello." };
const LIMIT = 6000;

/** How a send ended: `{ sent }`, or the error's code, or `hung` past the limit. */
async function outcome(sending) {
  let timer;
  const limit = new Promise((resolve) => {
    timer = setTimeout(() => resolve({ hung: true }), LIMIT);
  });
  const ended = sending.then(
    () => ({ sent: true }),
    (e) => ({ error: e.code ?? e.name, message: String(e.message).slice(0, 200) }),
  );
  const result = await Promise.race([ended, limit]);
  clearTimeout(timer);
  return result;
}

export async function failures(client, ports) {
  const ask = async (path) => (await fetch(`http://127.0.0.1:${ports.http}/${path}`)).json();
  const results = {};

  const unconfirmed = client.open(ports.unconfirmed);
  await unconfirmed.send(message);
  results.unconfirmed = await outcome(unconfirmed.send(message));
  results.unconfirmed.received = (await ask("unconfirmed")).messages - 1;

  results.plaintext = await outcome(client.open(ports.plaintext, { login: true }).send(message));
  results.plaintext.passwordSent = (await ask("plaintext")).logins > 0;

  const restarts = client.open(ports.restarts);
  await Promise.all([restarts.send(message), restarts.send(message)]);
  await ask("restarts/drop");
  results.restarts = await outcome(restarts.send(message));

  results.silent = await outcome(client.open(ports.silent, { tls: true }).send(message));
  results.endless = await outcome(client.open(ports.endless).send(message));
  const large = [{ filename: "large.bin", content: client.bytes(30_000_000) }];
  results.stalls = await outcome(
    client.open(ports.stalls).send({ ...message, attachments: large }),
  );

  const works = client.open(ports.works);
  results.several = await outcome(works.send({ ...message, to: "a@x.com, B <b@y.com>" }));
  results.several.recipients = results.several.sent ? (await ask("works")).recipients : [];
  results.lineBreak = await outcome(works.send({ ...message, subject: "x\r\nBcc: evil@x.com" }));
  results.lineBreak.recipients = results.lineBreak.sent ? (await ask("works")).recipients : [];
  return results;
}

/** Messages a second, 50 at once over two sessions, after a warm-up. */
export async function throughput(client, ports, { warmup = 4000, messages = 8000 } = {}) {
  const transport = client.open(ports.works);
  const run = async (total) => {
    let started = 0;
    const worker = async () => {
      while (started++ < total) await transport.send(message);
    };
    await Promise.all(Array.from({ length: 50 }, worker));
  };
  await run(warmup);
  const start = performance.now();
  await run(messages);
  const seconds = (performance.now() - start) / 1000;
  const { messages: received } = await (
    await fetch(`http://127.0.0.1:${ports.http}/works`)
  ).json();
  if (received !== warmup + messages) {
    throw new Error(`the server has ${received} of ${warmup + messages} messages`);
  }
  return Math.round(messages / seconds);
}

/** One message, for measuring the process it is sent from. */
export async function single(client, ports, attachment) {
  const attachments = attachment
    ? [{ filename: "large.bin", ...client.attachment(attachment) }]
    : [];
  await client.open(ports.works).send({ ...message, attachments });
}

export async function main(client, [mode, ports, attachment]) {
  const servers = JSON.parse(ports);
  if (mode === "failures") return failures(client, servers);
  if (mode === "throughput") return throughput(client, servers);
  await single(client, servers, attachment);
  return "sent";
}
