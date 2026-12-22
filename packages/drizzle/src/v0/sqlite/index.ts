/**
 * Drizzle ORM 0.45 on `runtime:db`'s SQLite.
 *
 * ```js
 * import { connect, sqlite } from "runtime:db";
 * import { drizzle } from "@opentf/esrun-drizzle/v0/sqlite";
 *
 * const db = drizzle(await connect("sqlite:./app.db", { driver: sqlite }), { schema });
 * ```
 */
import "../version.js";
import type { Connection, ExecuteResult } from "runtime:db";
import type {
  DrizzleConfig,
  ExtractTablesWithRelations,
  Logger,
  Query,
  RelationalSchemaConfig,
  TablesRelationalConfig,
} from "drizzle-orm";
import * as orm from "drizzle-orm";
import type { Cache } from "drizzle-orm/cache/core";
import * as caches from "drizzle-orm/cache/core";
import type { WithCacheConfig } from "drizzle-orm/cache/core/types";
import type {
  PreparedQueryConfig,
  SelectedFieldsOrdered,
  SQLiteAsyncDialect,
  SQLiteExecuteMethod,
  SQLitePreparedQuery,
  SQLiteTransactionConfig,
} from "drizzle-orm/sqlite-core";
import * as lite from "drizzle-orm/sqlite-core";
import * as proxy from "drizzle-orm/sqlite-proxy/session";
import { ClientLane, type Lane, savepoint } from "../../shared/lane.js";
import { resolveLogger, resolveSchema } from "../config.js";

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

class SqliteSession<
  TFullSchema extends Record<string, unknown>,
  TSchema extends TablesRelationalConfig,
> extends lite.SQLiteSession<"async", ExecuteResult, TFullSchema, TSchema> {
  readonly #lane: Lane;
  readonly #dialect: SQLiteAsyncDialect;
  readonly #schema: Relational<TSchema>;
  readonly #options: SessionOptions;
  readonly #logger: Logger;
  readonly #cache: Cache;

  constructor(
    lane: Lane,
    dialect: SQLiteAsyncDialect,
    schema: Relational<TSchema>,
    options: SessionOptions,
  ) {
    super(dialect as never);
    this.#lane = lane;
    this.#dialect = dialect;
    this.#schema = schema;
    this.#options = options;
    this.#logger = options.logger ?? new orm.NoopLogger();
    this.#cache = options.cache ?? new caches.NoopCache();
  }

  override prepareQuery(
    query: Query,
    fields: SelectedFieldsOrdered | undefined,
    executeMethod: SQLiteExecuteMethod,
    isResponseInArrayMode: boolean,
    customResultMapper?: (rows: unknown[][]) => unknown,
    metadata?: QueryMetadata,
    cacheConfig?: WithCacheConfig,
  ): SQLitePreparedQuery<PreparedQueryConfig & { type: "async" }> {
    // Raw SQL has no columns to map to, so its rows come back as objects.
    const raw = fields === undefined && customResultMapper === undefined;
    const run = (sql: string, params: unknown[], method: "run" | "all" | "values" | "get") =>
      this.#lane.run(async (connection) => {
        if (method === "run") return (await connection.execute(sql, params as never)) as never;
        const rows = (await (await connection.query(sql, params as never)).toArray()).map((row) =>
          raw && method !== "values" ? row.toObject() : row.values(),
        );
        return { rows: (method === "get" ? rows[0] : rows) as never };
      });
    return new proxy.RemotePreparedQuery(
      run,
      query,
      this.#logger,
      this.#cache,
      metadata,
      cacheConfig,
      fields,
      executeMethod,
      isResponseInArrayMode,
      customResultMapper,
    ) as never;
  }

  override async transaction<T>(
    body: (tx: SqliteTransaction<TFullSchema, TSchema>) => Promise<T>,
    config?: SQLiteTransactionConfig,
  ): Promise<T> {
    // Only a database's own session is asked; a transaction nests by itself.
    const lane = this.#lane as ClientLane;
    const begin = config?.behavior ? `BEGIN ${config.behavior}` : "BEGIN";
    return lane.transaction({ begin, abortsOnError: false }, (held) => {
      const session = new SqliteSession<TFullSchema, TSchema>(
        held,
        this.#dialect,
        this.#schema,
        this.#options,
      );
      return body(new SqliteTransaction(this.#dialect, session, this.#schema, 0, held));
    });
  }
}

export class SqliteTransaction<
  TFullSchema extends Record<string, unknown>,
  TSchema extends TablesRelationalConfig,
> extends lite.SQLiteTransaction<"async", ExecuteResult, TFullSchema, TSchema> {
  readonly #dialect: SQLiteAsyncDialect;
  readonly #session: SqliteSession<TFullSchema, TSchema>;
  readonly #lane: Lane;

  /** @internal */
  constructor(
    dialect: SQLiteAsyncDialect,
    session: SqliteSession<TFullSchema, TSchema>,
    schema: Relational<TSchema>,
    depth: number,
    lane: Lane,
  ) {
    super("async", dialect as never, session as never, schema, depth);
    this.#dialect = dialect;
    this.#session = session;
    this.#lane = lane;
  }

  override async transaction<T>(
    body: (tx: SqliteTransaction<TFullSchema, TSchema>) => Promise<T>,
  ): Promise<T> {
    const depth = this.nestedIndex + 1;
    const schema = this.schema as Relational<TSchema>;
    return savepoint(this.#lane, depth, () =>
      body(new SqliteTransaction(this.#dialect, this.#session, schema, depth, this.#lane)),
    );
  }
}

export class SqliteDatabase<
  TSchema extends Record<string, unknown> = Record<string, never>,
> extends lite.BaseSQLiteDatabase<"async", ExecuteResult, TSchema> {}

/** Drizzle over a `runtime:db` SQLite connection. */
export function drizzle<TSchema extends Record<string, unknown> = Record<string, never>>(
  client: Connection,
  config: DrizzleConfig<TSchema> = {},
): SqliteDatabase<TSchema> & { $client: Connection } {
  if (client?.backend !== "sqlite") {
    throw new TypeError(
      "drizzle() takes a SQLite connection from runtime:db: " +
        'await connect("sqlite:./app.db", { driver: sqlite })',
    );
  }
  const dialect = new lite.SQLiteAsyncDialect(
    config.casing === undefined ? {} : { casing: config.casing },
  );
  const schema = resolveSchema(config.schema);
  const session = new SqliteSession<TSchema, ExtractTablesWithRelations<TSchema>>(
    new ClientLane(client),
    dialect,
    schema,
    { logger: resolveLogger(config.logger), cache: config.cache },
  );
  const db = new SqliteDatabase<TSchema>(
    "async",
    dialect as never,
    session as never,
    schema as never,
  );
  const { cache } = config;
  if (cache !== undefined) {
    db.$cache = Object.assign(cache, { invalidate: cache.onMutate }) as never;
  }
  return Object.assign(db, { $client: client });
}
