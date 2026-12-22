/**
 * Kysely 0.29 on `runtime:db`'s SQLite.
 *
 * ```js
 * import { connect, sqlite } from "runtime:db";
 * import { Kysely } from "kysely";
 * import { dialect } from "@opentf/esrun-kysely/v0/sqlite";
 *
 * const connection = await connect("sqlite:./app.db", { driver: sqlite });
 * const db = new Kysely({ dialect: dialect(connection) });
 * ```
 */
import type { Connection } from "runtime:db";
import { type Dialect, SqliteAdapter, SqliteIntrospector, SqliteQueryCompiler } from "kysely";
import { isPool } from "../shared/source.js";
import { RuntimeDbDriver, runCounted } from "./driver.js";

/** The `dialect` for a `Kysely` over a SQLite connection. */
export function dialect(connection: Connection): Dialect {
  if (connection?.backend !== "sqlite" || isPool(connection)) {
    throw new TypeError(
      "dialect() takes a single SQLite connection from runtime:db, not a pool: " +
        'await connect("sqlite:./app.db", { driver: sqlite })',
    );
  }
  return {
    createAdapter: () => new SqliteAdapter(),
    createQueryCompiler: () => new SqliteQueryCompiler(),
    createIntrospector: (db) => new SqliteIntrospector(db),
    createDriver: () =>
      new RuntimeDbDriver(connection, {
        begin({ isolationLevel, accessMode }) {
          if ((isolationLevel ?? "serializable") !== "serializable" || accessMode === "read only") {
            throw new Error("SQLite transactions are always serializable and read-write");
          }
          return ["BEGIN"];
        },
        run: runCounted,
        cancels: false,
      }),
  };
}
