/**
 * Prisma ORM 7 on `runtime:db`'s PostgreSQL driver.
 *
 * ```js
 * import { connect, postgres } from "runtime:db";
 * import { prismaAdapter } from "@opentf/esrun-prisma/v7/postgres";
 * import { PrismaClient } from "./generated/prisma/client.ts";
 *
 * const pool = await connect(url, { driver: postgres, pool: true });
 * const prisma = new PrismaClient({ adapter: prismaAdapter(pool) });
 * ```
 */
import type { Connection, PgConnection, PgPooled } from "runtime:db";
import { createAdapter } from "../adapter.js";
import type { SqlDriverAdapterFactory } from "../driver.js";
import { describeError } from "./errors.js";
import { columnType, fromDriver, toParam } from "./values.js";

/** A PostgreSQL connection or pool from `runtime:db`. */
export type PostgresClient = PgConnection | PgPooled;

export interface PostgresAdapterOptions {
  /** The schema generated queries name. Default: `public`. */
  schema?: string;
}

/** The `adapter` for a `PrismaClient` over a PostgreSQL connection or pool. */
export function prismaAdapter(
  client: PostgresClient,
  options: PostgresAdapterOptions = {},
): SqlDriverAdapterFactory {
  if (client?.backend !== "postgres") {
    throw new TypeError(
      "prismaAdapter() takes a PostgreSQL connection from runtime:db: " +
        "await connect(url, { driver: postgres, pool: true })",
    );
  }
  const params = ({ args, argTypes }: { args: unknown[]; argTypes: never[] }) =>
    args.map((arg, i) => toParam(arg, argTypes[i]!));
  return createAdapter(
    {
      provider: "postgres",
      connectionInfo: {
        ...(options.schema === undefined ? {} : { schemaName: options.schema }),
        supportsRelationJoins: true,
      },
      params: params as never,
      describe: describeError,
      begin: (level) => [level === undefined ? "BEGIN" : `BEGIN ISOLATION LEVEL ${level}`],
      afterFailure: async () => "aborted",
      async query(connection, query) {
        const result = await connection.query(query.sql, params(query as never) as never);
        const columns = result.columns as unknown as readonly { name: string; oid: number }[];
        const rows = await result.toArray();
        return {
          columnNames: columns.map((column) => column.name),
          columnTypes: columns.map((column) => columnType(column.oid)),
          rows: rows.map((row) =>
            row.values().map((value, i) => fromDriver(value, columns[i]!.oid)),
          ),
        };
      },
    },
    client as unknown as Connection,
  );
}
