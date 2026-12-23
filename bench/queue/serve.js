// The queue's process, for `run.sh`. Prints how much of the time its own thread
// was busy: the JavaScript half of the loop, which D305 watches.
import { args, cpuTime } from "runtime:process";
import { sqlite, TaskQueue } from "runtime:queue";

const queue = await TaskQueue.serve({
  store: sqlite("./queue.db"),
  module: new URL("./tasks.js", import.meta.url),
  path: args[0],
  workers: 4,
  concurrency: 1000,
});
console.log("ready");

let cpu = cpuTime();
let at = performance.now();
let busy = false;
setInterval(async () => {
  const { waiting, running } = await queue.stats();
  const now = performance.now();
  const used = cpuTime();
  if (busy) console.log(`  queue thread busy ${(((used - cpu) / (now - at)) * 100).toFixed(0)}%, ${waiting} waiting`);
  busy = waiting + running > 0;
  cpu = used;
  at = now;
}, 1000);
