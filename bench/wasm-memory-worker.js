// The worker half of bench/wasm-memory-ceiling.js: makes a wasm memory of the
// MiB it is sent and touches every page.
self.onmessage = (e) => {
  const pages = e.data * 16;
  const m = new WebAssembly.Memory({ initial: pages, maximum: pages });
  const v = new Uint8Array(m.buffer);
  for (let i = 0; i < v.length; i += 4096) v[i] = 1;
  postMessage("finished");
};
