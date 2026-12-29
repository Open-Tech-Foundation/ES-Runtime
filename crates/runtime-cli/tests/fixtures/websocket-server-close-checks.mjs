// A server's close(code, reason) is checked before anything changes: a code
// no endpoint may send, or a reason over 123 bytes, throws and leaves the
// connection open; a server-only code such as 1001 goes through.
import { serve } from "runtime:websocket";

const server = serve({ port: 0, hostname: "127.0.0.1" });
const { port } = await server.addr;

(async () => {
  for await (const ws of server) {
    for (const [label, code, reason] of [
      ["reserved", 1005, ""],
      ["abnormal", 1006, ""],
      ["fraction", 1000.5, ""],
      ["long", 1000, "x".repeat(124)],
    ]) {
      try {
        ws.close(code, reason);
        console.log(`${label} accepted`);
      } catch (e) {
        console.log(`${label} ${e.name}`);
      }
    }
    ws.send("still-open");
    ws.close(1001, "going away");
  }
})().catch(() => {});

const w = new WebSocket(`ws://127.0.0.1:${port}`);
const got = [];
w.onmessage = (e) => got.push(e.data);
const ev = await new Promise((resolve) => (w.onclose = resolve));
console.log(`client got:${got.join(",")} close:${ev.code}/${ev.reason}/${ev.wasClean}`);
await server.close();
