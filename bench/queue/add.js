import { args } from "runtime:process";
import { TaskQueue } from "runtime:queue";
import { LOADS, measure } from "./measure.js";

const queue = await TaskQueue.connect({ path: args[0] });
const unfinished = async () => {
  const { waiting, running } = await queue.stats();
  return waiting + running;
};
for (const [callers, total] of LOADS) {
  await measure("runtime:queue", (payload) => queue.add("empty", payload), unfinished, callers, total);
}
await queue.close();
