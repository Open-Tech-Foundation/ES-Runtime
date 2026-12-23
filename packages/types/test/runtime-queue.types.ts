// A type test for `runtime:queue`. Compiled by `tsc -p .`, never run.

import { defineTask, PermanentError, QueueErrorCode, sqlite, TaskQueue } from "runtime:queue";

const receipt = defineTask<{ orderId: string }>(
  "receipt",
  { retries: 5, backoff: { delay: "2s" }, timeout: 30_000, rate: { max: 10, per: "1s" } },
  async ({ orderId }, { id, attempt, signal, progress }) => {
    const id_: string = id;
    const n: number = attempt;
    signal.throwIfAborted();
    progress({ orderId, id_, n });
    throw new PermanentError("no such order");
  },
);
defineTask("plain", (payload) => void payload);
// @ts-expect-error — not a duration.
defineTask("bad", { timeout: "soon" }, () => {});

const server = await TaskQueue.serve({
  store: sqlite("./queue.db"),
  module: new URL("./tasks.js", import.meta.url),
  path: "/run/app/queue.sock",
  schedules: [{ task: "plain", cron: "0 6 * * *", timeZone: "Asia/Kolkata" }],
  onError: (error, task) => console.error(task?.name, error.message),
});
await server.stop({ grace: "30s" });

await using queue = await TaskQueue.connect({ path: "/run/app/queue.sock" });
const { id, added } = await queue.add(
  receipt,
  { orderId: "1" },
  { key: "receipt:1", keepKey: "30d" },
);
// @ts-expect-error — the payload the task was defined with.
await queue.add(receipt, { order: 1 });
await queue.add("plain", [1, "two", null], { runAt: new Date() });
// @ts-expect-error — JSON would turn it into a string.
await queue.add("plain", new Date());
await queue.addMany([{ task: receipt, payload: { orderId: "2" }, delay: "1m" }]);
// @ts-expect-error — only the process that serves a queue stops it.
queue.stop();

for await (const event of queue.events()) {
  if (event.type === "failed") console.log(event.error.code === QueueErrorCode.Timeout);
}
const waiting: number = (await queue.stats()).waiting;
void [id satisfies string, added satisfies boolean, waiting];
