// The step of the prelude that runs in every isolate, after the snapshot is
// restored. wasm.js and worker.js say why each half waits until now.
//
// The two functions are cleared before they run, so guest code, which can read
// `__internal`, finds nothing here to call a second time.
(() => {
  "use strict";
  const { launch } = __internal;
  const { wasm, worker } = launch;
  launch.wasm = null;
  launch.worker = null;
  Object.freeze(launch);
  wasm();
  worker();
})();
