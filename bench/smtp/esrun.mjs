// @opentf/esrun-smtp, under esrun. run.mjs stages the built package beside this
// file as .driver/, since a module outside the project root cannot be loaded.
import { file } from "runtime:fs";
import { args } from "runtime:process";
import { createTransport } from "./.driver/index.js";
import { main } from "./workload.mjs";

const client = {
  bytes: (size) => new Uint8Array(size),
  attachment: (path) => ({ content: file(path) }),
  open(port, { tls = false, login = false } = {}) {
    return createTransport({
      host: "127.0.0.1",
      port,
      maxConnections: 2,
      maxMessages: 1e9,
      timeout: 1000,
      dataTimeout: 1000,
      // A login is tried with the default security, which is what is being asked.
      ...(login
        ? { user: "app", password: "secret" }
        : { security: tls ? "tls" : "none" }),
    });
  },
};

console.log(JSON.stringify(await main(client, args)));
setTimeout(() => {}, 60_000);
