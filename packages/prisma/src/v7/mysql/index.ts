/**
 * Prisma ORM 7 on `runtime:db`'s MySQL driver, for MySQL and MariaDB.
 *
 * ```js
 * import { connect, mysql } from "runtime:db";
 * import { prismaAdapter } from "@opentf/esrun-prisma/v7/mysql";
 * import { PrismaClient } from "./generated/prisma/client.ts";
 *
 * const pool = await connect(url, { driver: mysql, pool: true });
 * const prisma = new PrismaClient({ adapter: prismaAdapter(pool) });
 * ```
 */
import type { Connection, MySqlConnection, MySqlPooled } from "runtime:db";
import { createAdapter } from "../adapter.js";
import type { SqlDriverAdapterFactory } from "../driver.js";
import { describeError } from "./errors.js";
import { columnType, fromDriver, toParam } from "./values.js";

/** A MySQL or MariaDB connection or pool from `runtime:db`. */
export type MySqlClient = MySqlConnection | MySqlPooled;

/** The `adapter` for a `PrismaClient` over a MySQL or MariaDB connection or pool. */
export function prismaAdapter(client: MySqlClient): SqlDriverAdapterFactory {
  if (client?.backend !== "mysql") {
    throw new TypeError(
      "prismaAdapter() takes a MySQL connection from runtime:db: " +
        "await connect(url, { driver: mysql, pool: true })",
    );
  }
  return createAdapter(
    {
      provider: "mysql",
      connectionInfo: { supportsRelationJoins: false },
      params: ({ args, argTypes }) => args.map((arg, i) => toParam(arg, argTypes[i]!)),
      describe: describeError,
      begin: (level) =>
        level === undefined ? ["BEGIN"] : [`SET TRANSACTION ISOLATION LEVEL ${level}`, "BEGIN"],
      async afterFailure(connection) {
        // A deadlock ends the transaction, and a refused value does not. The
        // server says which with its next answer.
        await connection.execute("DO 0");
        return connection.reusable ? "ended" : "open";
      },
      async prepare(source) {
        const [mariadb, version] = await source.run(async (connection) => {
          const { mariadb, serverVersion } = connection as unknown as MySqlConnection;
          return [mariadb, serverVersion] as const;
        });
        // LATERAL, which MySQL has since 8.0.14 and MariaDB does not.
        const [major = 0, minor = 0, patch = 0] = version.split(/[.-]/).map(Number);
        this.connectionInfo = {
          supportsRelationJoins:
            !mariadb && (major > 8 || (major === 8 && (minor > 0 || patch >= 14))),
        };
      },
      async query(connection, query) {
        const result = await (connection as unknown as MySqlConnection).query(
          query.sql,
          this.params(query) as never,
        );
        const rows = (await result.toArray()).map((row) => row.values() as unknown[]);
        const types = result.columns.map((column, i) =>
          columnType(
            column,
            rows.values().map((row) => row[i]),
          ),
        );
        const id = result.outcome?.lastInsertRowid;
        return {
          columnNames: result.columns.map((column) => column.name),
          columnTypes: types as never,
          rows: rows.map((row) => row.map((value, i) => fromDriver(value, types[i]!))),
          ...(id == null ? {} : { lastInsertId: String(id) }),
        };
      },
    },
    client as unknown as Connection,
  );
}
