// Same JSON hello-world req/s shape as hono.js, but served through h3 v2 — the
// framework underneath Nitro/Nuxt. h3 v2 is Web-standard (`app.fetch(request)
// -> Response`), so it plugs straight into every runtime's native server; Node
// has no Web-standard server, so it shares the same @hono/node-server bridge as
// the other two. h3 v2 ships pure ESM (esrun resolves its `default` export
// condition, which imports no `node:` builtins), so unlike Elysia this fixture
// runs from source on every runtime — no esdev bundle.
//
// Install once (in bench/):  pnpm add h3
import { H3 } from "h3";

// Port from BENCH_PORT (rps.sh picks a free one per run); see helloserver.js.
async function benchEnv(name) {
  if (typeof Deno !== "undefined") return Deno.env.get(name);
  if (typeof process !== "undefined" && process.env) return process.env[name];
  const { env } = await import("runtime:process");
  return env[name];
}

const PORT = Number(await benchEnv("BENCH_PORT")) || 3000;
const responseMode = (await benchEnv("BENCH_RESPONSE_MODE")) || "json";
const createApp = () => {
  const app = new H3();
  app.get("/", () =>
    responseMode === "text" ? "Hello, World!" : { message: "Hello, World!" },
  );
  return app;
};

if (typeof Deno !== "undefined") {
  const app = createApp();
  Deno.serve({ hostname: "127.0.0.1", port: PORT, onListen() {} }, app.fetch);
} else if (typeof Bun !== "undefined") {
  const app = createApp();
  Bun.serve({ hostname: "127.0.0.1", port: PORT, fetch: app.fetch });
} else if (typeof process !== "undefined" && process.versions && process.versions.node) {
  const app = createApp();
  const { serve } = await import("@hono/node-server");
  serve({ fetch: app.fetch, hostname: "127.0.0.1", port: PORT });
} else {
  const app = createApp();
  const { serve } = await import("runtime:http");
  serve({ hostname: "127.0.0.1", port: PORT }, app.fetch);
}
