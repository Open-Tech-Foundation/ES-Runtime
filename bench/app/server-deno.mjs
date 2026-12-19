// Deno server: Deno.serve with the shared Hono handler.
import { createApp } from "./app.mjs";
import { createDb } from "./db/postgresjs.mjs";

const port = Number(Deno.env.get("BENCH_PORT")) || 3000;
const db = await createDb(Deno.env.get("APP_PG_URL"));
const app = createApp(db);

Deno.serve({ hostname: "127.0.0.1", port, onListen() {} }, app.fetch);
