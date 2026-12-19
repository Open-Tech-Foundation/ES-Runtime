// esrun server: runtime:http with the shared Hono handler.
//
// Invoked from the workspace root with a `bench/app/server-esrun.mjs` entry so
// the sandbox includes the workspace's node_modules store (see bench/rps.sh).
import { serve } from "runtime:http";
import { env } from "runtime:process";
import { createApp } from "./app.mjs";
import { createDb } from "./db/esrun.mjs";

const port = Number(env.BENCH_PORT) || 3000;
const db = await createDb(env.APP_PG_URL);
const app = createApp(db);

serve({ hostname: "127.0.0.1", port }, app.fetch);
