// esrun database adapter: runtime:db with the package's built-in PostgreSQL
// driver staged at ../.driver/index.js by bench/app/run.sh (the same pattern
// as bench/db/pg/qps-esrun.mjs).
import { connect } from "runtime:db";
import { env } from "runtime:process";
import { driver as postgres } from "../.driver/index.js";
import { PG } from "../config.mjs";

export async function createDb(url) {
  const db = await connect(url ?? env.APP_PG_URL, {
    driver: postgres,
    sslmode: "disable",
    connectTimeout: PG.connectTimeoutMs,
    statementTimeout: PG.statementTimeoutMs,
    applicationName: PG.applicationName,
    preparedStatementCacheSize: PG.preparedStatementCacheSize,
    pool: {
      max: PG.poolMax,
      idleTimeout: PG.idleTimeoutMs,
      acquireTimeout: PG.acquireTimeoutMs,
    },
  });

  function wrap(conn) {
    return {
      async rows(text, params = []) {
        const result = await conn.query(text, params);
        const out = [];
        for await (const row of result) out.push(row.toObject());
        return out;
      },
      async one(text, params = []) {
        const row = await (await conn.query(text, params)).first();
        return row ? row.toObject() : null;
      },
      async execute(text, params = []) {
        const result = await conn.execute(text, params);
        return { changes: result.changes ?? 0 };
      },
    };
  }

  const base = wrap(db);
  return {
    ...base,
    async transaction(fn) {
      return await db.transaction(async (tx) => await fn(wrap(tx)));
    },
    async close() {
      await db.close();
    },
  };
}
