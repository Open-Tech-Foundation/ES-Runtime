/**
 * Kysely 0.29 on `runtime:db`'s MySQL driver, for MySQL and MariaDB.
 *
 * ```js
 * import { connect, mysql } from "runtime:db";
 * import { Kysely } from "kysely";
 * import { dialect } from "@opentf/esrun-kysely/v0/mysql";
 *
 * const pool = await connect(url, { driver: mysql, pool: true });
 * const db = new Kysely({ dialect: dialect(pool) });
 * ```
 */
import type { Connection, MySqlConnection, MySqlPooled } from "runtime:db";
import { type Dialect, MysqlAdapter, MysqlIntrospector, MysqlQueryCompiler } from "kysely";
import { RuntimeDbDriver } from "./driver.js";

/** The `dialect` for a `Kysely` over a MySQL or MariaDB connection or pool. */
export function dialect(client: MySqlConnection | MySqlPooled): Dialect {
  if (client?.backend !== "mysql") {
    throw new TypeError(
      "dialect() takes a MySQL connection from runtime:db: " +
        "await connect(url, { driver: mysql, pool: true })",
    );
  }
  return {
    createAdapter: () => new MysqlAdapter(),
    createQueryCompiler: () => new MysqlQueryCompiler(),
    createIntrospector: (db) => new MysqlIntrospector(db),
    createDriver: () =>
      new RuntimeDbDriver(client as unknown as Connection, {
        begin({ isolationLevel, accessMode }) {
          const begin = accessMode ? `START TRANSACTION ${accessMode}` : "BEGIN";
          return isolationLevel
            ? [`SET TRANSACTION ISOLATION LEVEL ${isolationLevel}`, begin]
            : [begin];
        },
        async run(connection, { sql, parameters }) {
          const result = await (connection as unknown as MySqlConnection).query(
            sql,
            parameters as never,
          );
          const { outcome } = result;
          if (outcome === undefined) {
            return { rows: (await result.toArray()).map((row) => row.toObject() as never) };
          }
          const id = outcome.lastInsertRowid;
          return {
            rows: [],
            numAffectedRows: BigInt(outcome.changes),
            ...(id === null ? {} : { insertId: BigInt(id) }),
          };
        },
        async afterFailure(connection) {
          // A deadlock ends the transaction, and a refused value does not. The
          // server says which with its next answer.
          await connection.execute("DO 0");
          return connection.reusable ? "ended" : "open";
        },
        cancels: true,
      }),
  };
}
