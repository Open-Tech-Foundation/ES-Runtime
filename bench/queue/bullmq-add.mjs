import { Queue } from "bullmq";
import { LOADS, measure } from "./measure.js";

const queue = new Queue("bench", { connection: { port: Number(process.env.PORT) } });
await queue.waitUntilReady();
const unfinished = async () => {
  const { waiting, active } = await queue.getJobCounts("waiting", "active");
  return waiting + active;
};
const add = (payload) => queue.add("empty", payload, { removeOnComplete: true });
for (const [callers, total] of LOADS) await measure(process.env.LABEL, add, unfinished, callers, total);
await queue.close();
