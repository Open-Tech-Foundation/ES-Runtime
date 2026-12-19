// Bun server: Bun.serve with the shared Hono handler.
import { createApp } from "./app.mjs";
import { createDb } from "./db/postgresjs.mjs";

const port = Number(process.env.BENCH_PORT) || 3000;
const db = await createDb(process.env.APP_PG_URL);
const app = createApp(db);

Bun.serve({
  hostname: "127.0.0.1",
  port,
  fetch: app.fetch,
  idleTimeout: 60,
});
