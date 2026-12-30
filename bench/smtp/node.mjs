// nodemailer, under Node. Pooled, as our client always is, with the same number
// of sessions and the same time limits.
import nodemailer from "nodemailer";
import { main } from "./workload.mjs";

const client = {
  bytes: (size) => Buffer.alloc(size),
  attachment: (path) => ({ path }),
  open(port, { tls = false, login = false } = {}) {
    const transport = nodemailer.createTransport({
      host: "127.0.0.1",
      port,
      secure: tls,
      pool: true,
      maxConnections: 2,
      maxMessages: 1e9,
      connectionTimeout: 1000,
      greetingTimeout: 1000,
      socketTimeout: 1000,
      ...(login ? { auth: { user: "app", pass: "secret" } } : {}),
    });
    return { send: (message) => transport.sendMail(message) };
  },
};

console.log(JSON.stringify(await main(client, process.argv.slice(2))));
// Left for run.mjs to read the process's peak memory, and to end it.
setTimeout(() => {}, 60_000);
