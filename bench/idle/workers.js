// Twenty idle workers, each waiting for a message that never comes.
for (let i = 0; i < 20; i++) {
  new Worker(new URL("./worker.js", import.meta.url), { type: "module" });
}
