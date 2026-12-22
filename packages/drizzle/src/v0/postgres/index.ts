/**
 * Drizzle ORM 0.45 on `runtime:db`'s PostgreSQL driver.
 *
 * ```js
 * import { connect, postgres } from "runtime:db";
 * import { drizzle } from "@opentf/esrun-drizzle/v0/postgres";
 *
 * const pool = await connect(url, { driver: postgres, pool: true });
 * const db = drizzle(pool, { schema });
 * ```
 */
import "../version.js";
import type { Connection, PgConnection, PgPooled } from "runtime:db";
import type {
  DrizzleConfig,
  ExtractTablesWithRelations,
  Logger,
  Query,
  RelationalSchemaConfig,
  SQL,
  TablesRelationalConfig,
} from "drizzle-orm";
import * as orm from "drizzle-orm";
import type { Cache } from "drizzle-orm/cache/core";
import * as caches from "drizzle-orm/cache/core";
import type { WithCacheConfig } from "drizzle-orm/cache/core/types";
import type {
  PgDialect,
  PgPreparedQuery,
  PgQueryResultHKT,
  PgTransactionConfig,
  PreparedQueryConfig,
  SelectedFieldsOrdered,
} from "drizzle-orm/pg-core";
import * as pg from "drizzle-orm/pg-core";
import * as proxy from "drizzle-orm/pg-proxy/session";
import { ClientLane, type Lane, savepoint } from "../../shared/lane.js";
import { resolveLogger, resolveSchema } from "../config.js";
import { toDriverValue } from "./values.js";

/** What `db.execute()`, and a write without `.returning()`, resolves to. */
export interface PostgresQueryResult<TRow = Record<string, unknown>> {
  rows: TRow[];
  /**
   * Rows returned, or rows changed by an insert, update or delete built with
   * Drizzle. `null` for raw SQL that returns no columns.
   */
  rowCount: number | null;
}

export interface PostgresQueryResultHKT extends PgQueryResultHKT {
  type: PostgresQueryResult<this["row"]>;
}

/** A PostgreSQL connection or pool from `runtime:db`. */
export type PostgresClient = PgConnection | PgPooled;

type QueryMetadata = {
  type: "select" | "update" | "delete" | "insert";
  tables: string[];
};

interface SessionOptions {
  logger: Logger | undefined;
  cache: Cache | undefined;
}

type Relational<TSchema extends TablesRelationalConfig> =
  | RelationalSchemaConfig<TSchema>
  | undefined;

class PostgresSession<
  TFullSchema extends Record<string, unknown>,
  TSchema extends TablesRelationalConfig,
> extends pg.PgSession<PostgresQueryResultHKT, TFullSchema, TSchema> {
  readonly #lane: Lane;
  readonly #schema: Relational<TSchema>;
  readonly #options: SessionOptions;
  readonly #logger: Logger;
  readonly #cache: Cache;

  constructor(
    lane: Lane,
    dialect: PgDialect,
    schema: Relational<TSchema>,
    options: SessionOptions,
  ) {
    super(dialect);
    this.#lane = lane;
    this.#schema = schema;
    this.#options = options;
    this.#logger = options.logger ?? new orm.NoopLogger();
    this.#cache = options.cache ?? new caches.NoopCache();
  }

  override prepareQuery<T extends PreparedQueryConfig>(
    query: Query,
    fields: SelectedFieldsOrdered | undefined,
    _name: string | undefined,
    isResponseInArrayMode: boolean,
    customResultMapper?: (rows: unknown[][]) => T["execute"],
    metadata?: QueryMetadata,
    cacheConfig?: WithCacheConfig,
  ): PgPreparedQuery<T> {
    const json = jsonColumns(fields);
    const write = metadata !== undefined && metadata.type !== "select";
    const run = (sql: string, params: unknown[], method: "all" | "execute") =>
      this.#lane.run(async (connection) => {
        if (method === "execute" && write) {
          const { changes } = await connection.execute(sql, params as never);
          return { rows: { rows: [], rowCount: changes } as never };
        }
        const result = await connection.query(sql, params as never);
        const columns = result.columns as unknown as readonly { name: string; oid: number }[];
        const rows = (await result.toArray()).map((row) =>
          row.values().map((value, i) => toDriverValue(value, columns[i]!.oid)),
        );
        if (method === "all") {
          for (const row of rows) {
            // Drizzle parses a JSON column's string, and this one was parsed
            // already: without its quotes the string "1" would become 1.
            for (const i of json) if (typeof row[i] === "string") row[i] = JSON.stringify(row[i]);
          }
          return { rows };
        }
        const objects = rows.map((row) =>
          Object.fromEntries(row.map((value, i) => [columns[i]!.name, value])),
        );
        const rowCount = columns.length === 0 ? null : objects.length;
        return { rows: { rows: objects, rowCount } as never };
      });
    return new proxy.PreparedQuery<T>(
      run,
      query.sql,
      query.params,
      undefined,
      this.#logger,
      this.#cache,
      metadata,
      cacheConfig,
      fields,
      isResponseInArrayMode,
      customResultMapper,
    );
  }

  override async all<T = unknown>(query: SQL): Promise<T[]> {
    return (await this.execute<PostgresQueryResult<T>>(query)).rows;
  }

  override async count(query: SQL): Promise<number> {
    const { rows } = await this.execute<PostgresQueryResult<{ count: unknown }>>(query);
    return Number(rows[0]!.count);
  }

  override async transaction<T>(
    body: (tx: PostgresTransaction<TFullSchema, TSchema>) => Promise<T>,
    config?: PgTransactionConfig,
  ): Promise<T> {
    // Only a database's own session is asked; a transaction nests by itself.
    const lane = this.#lane as ClientLane;
    const plan = { begin: [beginStatement(config)], afterFailure: async () => "aborted" as const };
    return lane.transaction(plan, (held) => {
      const session = new PostgresSession<TFullSchema, TSchema>(
        held,
        this.dialect,
        this.#schema,
        this.#options,
      );
      return body(new PostgresTransaction(this.dialect, session, this.#schema, 0, held));
    });
  }
}

export class PostgresTransaction<
  TFullSchema extends Record<string, unknown>,
  TSchema extends TablesRelationalConfig,
> extends pg.PgTransaction<PostgresQueryResultHKT, TFullSchema, TSchema> {
  readonly #dialect: PgDialect;
  readonly #session: PostgresSession<TFullSchema, TSchema>;
  readonly #lane: Lane;

  /** @internal */
  constructor(
    dialect: PgDialect,
    session: PostgresSession<TFullSchema, TSchema>,
    schema: Relational<TSchema>,
    depth: number,
    lane: Lane,
  ) {
    super(dialect, session, schema, depth);
    this.#dialect = dialect;
    this.#session = session;
    this.#lane = lane;
  }

  override async transaction<T>(
    body: (tx: PostgresTransaction<TFullSchema, TSchema>) => Promise<T>,
  ): Promise<T> {
    const depth = this.nestedIndex + 1;
    const schema = this.schema as Relational<TSchema>;
    return savepoint(this.#lane, depth, () =>
      body(new PostgresTransaction(this.#dialect, this.#session, schema, depth, this.#lane)),
    );
  }
}

export class PostgresDatabase<
  TSchema extends Record<string, unknown> = Record<string, never>,
> extends pg.PgDatabase<PostgresQueryResultHKT, TSchema> {}

/** Drizzle over a `runtime:db` PostgreSQL connection or pool. */
export function drizzle<TSchema extends Record<string, unknown> = Record<string, never>>(
  client: PostgresClient,
  config: DrizzleConfig<TSchema> = {},
): PostgresDatabase<TSchema> & { $client: PostgresClient } {
  if (client?.backend !== "postgres") {
    throw new TypeError(
      "drizzle() takes a PostgreSQL connection from runtime:db: " +
        "await connect(url, { driver: postgres, pool: true })",
    );
  }
  const dialect = new pg.PgDialect(config.casing === undefined ? {} : { casing: config.casing });
  const schema = resolveSchema(config.schema);
  const session = new PostgresSession<TSchema, ExtractTablesWithRelations<TSchema>>(
    new ClientLane(client as unknown as Connection),
    dialect,
    schema,
    { logger: resolveLogger(config.logger), cache: config.cache },
  );
  const db = new PostgresDatabase<TSchema>(dialect, session, schema as never);
  const { cache } = config;
  if (cache !== undefined) {
    db.$cache = Object.assign(cache, { invalidate: cache.onMutate }) as never;
  }
  return Object.assign(db, { $client: client });
}

function beginStatement(config: PgTransactionConfig | undefined): string {
  let begin = "BEGIN";
  if (config?.isolationLevel) begin += ` ISOLATION LEVEL ${config.isolationLevel}`;
  if (config?.accessMode) begin += ` ${config.accessMode}`;
  if (config?.deferrable !== undefined)
    begin += config.deferrable ? " DEFERRABLE" : " NOT DEFERRABLE";
  return begin;
}

/** The positions of the columns Drizzle parses as JSON. */
function jsonColumns(fields: SelectedFieldsOrdered | undefined): number[] {
  const positions: number[] = [];
  fields?.forEach(({ field }, i) => {
    if (orm.is(field, pg.PgJsonb) || orm.is(field, pg.PgJson)) positions.push(i);
  });
  return positions;
}
