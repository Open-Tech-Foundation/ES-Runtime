// The SMTP servers the comparison runs against: one that works, and one for
// each way a server fails a client. Run by run.mjs, under Node, for both
// clients. Prints its ports as JSON; `GET /<name>` on the `http` port says what
// that server saw, and `/<name>/drop` hangs up on everyone connected to it.
import http from "node:http";
import net from "node:net";

const EXTENSIONS = ["PIPELINING", "8BITMIME", "SMTPUTF8", "SIZE 99999999"];
const servers = {
  works: {},
  restarts: {},
  // Takes the second message, then hangs up instead of confirming it.
  unconfirmed: {
    received: (seen, socket) => seen.messages === 2 && socket.destroy(),
  },
  // Offers a login and no TLS.
  plaintext: { extensions: ["AUTH PLAIN LOGIN"] },
  // Accepts the connection and never says anything.
  silent: { silent: true },
  // Answers DATA, then stops reading.
  stalls: { stalls: true },
  // A greeting that never ends.
  endless: { endless: true },
};

const seen = {};
const sockets = {};
const ports = {};

function session(name, socket) {
  const { extensions = EXTENSIONS, received, silent, stalls, endless } = servers[name];
  // Without this the server's own replies wait on the client's
  // acknowledgements, which times the server rather than the client.
  socket.setNoDelay(true);
  socket.setEncoding("latin1");
  socket.on("error", () => {});
  sockets[name].add(socket);
  socket.on("close", () => sockets[name].delete(socket));
  seen[name].connections++;
  if (silent) return;
  if (endless) {
    const lines = `220-${"x".repeat(1000)}\r\n`.repeat(100);
    const push = () => {
      while (!socket.destroyed && socket.write(lines));
    };
    socket.on("drain", push);
    push();
    return;
  }

  const say = (line) => socket.write(`${line}\r\n`);
  let buffer = "\r\n";
  let inMessage = false;
  say("220 bench.local ESMTP");
  socket.on("data", (chunk) => {
    buffer += chunk;
    for (;;) {
      if (inMessage) {
        const end = buffer.indexOf("\r\n.\r\n");
        if (end === -1) {
          buffer = buffer.slice(-4);
          return;
        }
        buffer = buffer.slice(end + 3);
        inMessage = false;
        seen[name].messages++;
        if (received?.(seen[name], socket)) return;
        say("250 2.0.0 queued");
      }
      // `buffer` always starts with the line break before the next command.
      const end = buffer.indexOf("\r\n", 2);
      if (end === -1) return;
      const line = buffer.slice(2, end);
      buffer = buffer.slice(end);
      const verb = line.split(/[ :]/)[0].toUpperCase();
      if (verb === "EHLO") {
        say(["bench.local", ...extensions].map((e) => `250-${e}`).join("\r\n"));
        say("250 HELP");
      } else if (verb === "AUTH") {
        seen[name].logins++;
        say("235 2.7.0 ok");
      } else if (verb === "RCPT") {
        seen[name].recipients.push(line.slice("RCPT TO:".length));
        say("250 2.1.5 ok");
      } else if (verb === "DATA") {
        say("354 go");
        if (stalls) {
          socket.pause();
          return;
        }
        inMessage = true;
      } else if (verb === "QUIT") {
        say("221 2.0.0 bye");
        socket.end();
        return;
      } else say("250 2.0.0 ok");
    }
  });
}

const listening = (server) =>
  new Promise((resolve) => server.listen(0, "127.0.0.1", () => resolve(server.address().port)));

for (const name of Object.keys(servers)) {
  seen[name] = { connections: 0, messages: 0, logins: 0, recipients: [] };
  sockets[name] = new Set();
  ports[name] = await listening(net.createServer((socket) => session(name, socket)));
}
ports.http = await listening(
  http.createServer((request, response) => {
    const [, name, action] = request.url.split("/");
    if (action === "drop") for (const socket of sockets[name]) socket.destroy();
    response.end(JSON.stringify({ ...seen[name], recipients: seen[name].recipients.slice(-10) }));
  }),
);
console.log(JSON.stringify(ports));
