/**
 * Prisma ORM 7 on `runtime:db`'s SQLite.
 *
 * ```js
 * import { connect, sqlite } from "runtime:db";
 * import { prismaAdapter } from "@opentf/esrun-prisma/v7/sqlite";
 * import { PrismaClient } from "./generated/prisma/client.ts";
 *
 * const db = await connect("sqlite:./app.db", { driver: sqlite });
 * const prisma = new PrismaClient({ adapter: prismaAdapter(db) });
 * ```
 */
import type { Connection } from "runtime:db";
import { isPool } from "../../shared/source.js";
import { createAdapter } from "../adapter.js";
import { DriverAdapterError, type SqlDriverAdapterFactory } from "../driver.js";
import { describeError } from "./errors.js";
import { columnTypes, fromDriver, type TimestampFormat, toParam } from "./values.js";

export type { TimestampFormat };

export interface SqliteAdapterOptions {
  /**
   * How a `DateTime` is written: ISO 8601 text, or milliseconds since 1970,
   * which is what Prisma's older built-in engine wrote. Both are read.
   * Default: `"iso8601"`.
   */
  timestampFormat?: TimestampFormat;
}

/** The `adapter` for a `PrismaClient` over a SQLite connection. */
export function prismaAdapter(
  client: Connection,
  options: SqliteAdapterOptions = {},
): SqlDriverAdapterFactory {
  if (client?.backend !== "sqlite" || isPool(client)) {
    throw new TypeError(
      "prismaAdapter() takes a single SQLite connection from runtime:db, not a pool: " +
        'await connect("sqlite:./app.db", { driver: sqlite })',
    );
  }
  const { timestampFormat = "iso8601" } = options;
  if (timestampFormat !== "iso8601" && timestampFormat !== "unixepoch-ms") {
    throw new TypeError('timestampFormat must be "iso8601" or "unixepoch-ms"');
  }
  return createAdapter(
    {
      provider: "sqlite",
      abortsOnError: false,
      connectionInfo: { supportsRelationJoins: false },
      params: ({ args, argTypes }) =>
        args.map((arg, i) => toParam(arg, argTypes[i]!, timestampFormat)),
      describe: describeError,
      begin(level) {
        if (level !== undefined && level !== "SERIALIZABLE") {
          throw new DriverAdapterError({ kind: "InvalidIsolationLevel", level });
        }
        return "BEGIN";
      },
      async prepare(source) {
        // SQLite checks foreign keys only when asked, and Prisma's relations
        // count on it.
        await source.run((connection) => connection.execute("PRAGMA foreign_keys = ON"));
      },
      async query(connection, query) {
        const result = await connection.query(query.sql, this.params(query) as never);
        const { columns } = result;
        const rows = (await result.toArray()).map((row) => row.values());
        const types = columnTypes(columns, rows);
        return {
          columnNames: columns.map((column) => column.name),
          columnTypes: types,
          rows: rows.map((row) => row.map((value, i) => fromDriver(value, types[i]!))),
        };
      },
    },
    client,
  );
}
