// Node, Bun and Deno database adapter: postgres.js with the settings recorded
// in config.mjs. The query interface is the little surface app.mjs uses; the
// esrun adapter implements the same one over runtime:db.
//
// The query options matter: postgres.js's `sql.unsafe` defaults prepared
// statements off and selects the simple protocol whenever there are no
// parameters. Both adapters prepare every query; runtime:db additionally caps
// its per-connection cache (preparedStatementCacheSize) where postgres.js has
// no cache-size option.
import postgres from "postgres";
import { PG } from "../config.mjs";

const QUERY_OPTIONS = { prepare: true, simple: false };

export function createDb(url) {
  const sql = postgres(url, {
    max: PG.poolMax,
    idle_timeout: Math.round(PG.idleTimeoutMs / 1000),
    connect_timeout: Math.round(PG.connectTimeoutMs / 1000),
    prepare: true,
    fetch_types: false,
    ssl: false,
    onnotice: () => {},
    connection: {
      application_name: PG.applicationName,
      statement_timeout: PG.statementTimeoutMs,
    },
  });

  function wrap(conn) {
    return {
      async rows(text, params = []) {
        return await conn.unsafe(text, params, QUERY_OPTIONS);
      },
      async one(text, params = []) {
        const rows = await conn.unsafe(text, params, QUERY_OPTIONS);
        return rows.length ? rows[0] : null;
      },
      async execute(text, params = []) {
        const rows = await conn.unsafe(text, params, QUERY_OPTIONS);
        return { changes: rows.count ?? rows.length ?? 0 };
      },
    };
  }

  const base = wrap(sql);
  return {
    ...base,
    async transaction(fn) {
      return await sql.begin(async (tx) => await fn(wrap(tx)));
    },
    async close() {
      await sql.end({ timeout: 5 });
    },
  };
}
