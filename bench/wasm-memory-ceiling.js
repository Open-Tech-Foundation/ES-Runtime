// One worker touches a wasm memory against its `memory` ceiling (D273).
//
//   esrun --allow-workers --allow-imports bench/wasm-memory-ceiling.js <memoryMB> <wasmMiB>
//
// The worker makes a `WebAssembly.Memory` of <wasmMiB> and touches every page.
// Inside the ceiling it finishes; past it, it is ended by the watchdog's next
// check. The program then waits, so bench/probe-wasm-memory.sh can read the
// process's peak resident set before it exits.
import { args } from "runtime:process";

const [memory, wasmMiB] = args.map(Number);
const w = new Worker(new URL("./wasm-memory-worker.js", import.meta.url), { memory });
const started = performance.now();
const outcome = await new Promise((done) => {
  w.onmessage = (e) => done(e.data);
  w.onerror = (e) => { e.preventDefault(); done(e.error.code); };
  w.postMessage(wasmMiB);
});
w.terminate();
console.log(`memory ${memory} MB, wasm ${wasmMiB} MiB: ${outcome} after ${(performance.now() - started).toFixed(0)} ms`);
await new Promise((r) => setTimeout(r, 500));
