// A type test for `runtime:db`'s SQLite driver (D285). Compiled by `tsc -p .`, never run.

import type { ExecuteResult } from "runtime:db";
import { connect, sqlite } from "runtime:db";

const db = await connect("sqlite:./app.db", { driver: sqlite });
const results: ExecuteResult[] = await db.executeScript("SELECT 1; SELECT 2");
await db.transaction((tx) => tx.executeScript("SELECT 1"));
await db.withConnection((c) => c.executeScript("SELECT 1"));
// @ts-expect-error a script takes no parameters
await db.executeScript("SELECT ?", [1]);

const pool = await connect("sqlite:./app.db", { driver: sqlite, pool: true });
await pool.executeScript("SELECT 1", { signal: AbortSignal.timeout(5) });
await pool.transaction((tx) => tx.executeScript("SELECT 1"));

export { results };
