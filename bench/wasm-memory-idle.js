// What the wasm-memory watchdog (D273) costs a process that is doing nothing:
// <workers> idle workers, each with a `memory` ceiling or without one, held
// for <seconds>. bench/probe-wasm-memory.sh reads the process's CPU time
// (every thread, the watchdog's included) from /proc while it waits.
//
//   esrun --allow-workers --allow-imports bench/wasm-memory-idle.js <workers> <seconds> <memoryMB|none>
import { args } from "runtime:process";

const [count, seconds] = args.slice(0, 2).map(Number);
const memory = args[2] === "none" ? undefined : Number(args[2]);
const workers = Array.from(
  { length: count },
  () => new Worker(new URL("./wasm-memory-worker.js", import.meta.url), memory ? { memory } : {}),
);
await new Promise((r) => setTimeout(r, seconds * 1000));
for (const w of workers) w.terminate();
