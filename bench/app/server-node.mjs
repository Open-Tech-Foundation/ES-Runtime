// Node server: Hono handler through @hono/node-server (node:http).
import { createAdaptorServer } from "@hono/node-server";
import { createApp } from "./app.mjs";
import { createDb } from "./db/postgresjs.mjs";

const port = Number(process.env.BENCH_PORT) || 3000;
const db = await createDb(process.env.APP_PG_URL);
const app = createApp(db);

const server = createAdaptorServer({ fetch: app.fetch });
server.keepAliveTimeout = 65_000;
server.headersTimeout = 66_000;
server.requestTimeout = 30_000;
server.listen(port, "127.0.0.1");
