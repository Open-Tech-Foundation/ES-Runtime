/**
 * Drizzle ORM 0.45 on `runtime:db`'s MySQL driver, for MySQL and MariaDB.
 *
 * ```js
 * import { connect, mysql } from "runtime:db";
 * import { drizzle } from "@opentf/esrun-drizzle/v0/mysql";
 *
 * const pool = await connect(url, { driver: mysql, pool: true });
 * const db = drizzle(pool, { schema, mode: "default" });
 * ```
 */
import "../version.js";
import type { Connection, ExecuteResult, MySqlConnection, MySqlPooled } from "runtime:db";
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
  Mode,
  MySqlDialect,
  MySqlPreparedQueryConfig,
  MySqlPreparedQueryHKT,
  MySqlQueryResultHKT,
  MySqlTransactionConfig,
  PreparedQueryKind,
  SelectedFieldsOrdered,
} from "drizzle-orm/mysql-core";
import * as core from "drizzle-orm/mysql-core";
import * as proxy from "drizzle-orm/mysql-proxy/session";
import { ClientLane, type Lane, savepoint } from "../../shared/lane.js";
import { resolveLogger, resolveSchema } from "../config.js";
import { toDriverValue } from "./values.js";

/** What a statement that returns no rows did. */
export interface MySqlResultHeader {
  /** Rows inserted, deleted, or matched by an update. */
  affectedRows: number;
  /** The first `AUTO_INCREMENT` value the statement generated, or `0`. */
  insertId: number;
}

/** What a write resolves to. */
export type MySqlWriteResult = [MySqlResultHeader];

export interface MySqlResultHKT extends MySqlQueryResultHKT {
  type: MySqlWriteResult;
}

export interface MySqlPreparedHKT extends MySqlPreparedQueryHKT {
  type: PreparedQuery<orm.Assume<this["config"], MySqlPreparedQueryConfig>>;
}

/** A MySQL or MariaDB connection or pool from `runtime:db`. */
export type MySqlClient = MySqlConnection | MySqlPooled;

/** Drizzle's options. `mode` is needed with a `schema`. */
export type MySqlDrizzleConfig<TSchema extends Record<string, unknown> = Record<string, never>> =
  Omit<DrizzleConfig<TSchema>, "schema"> &
    (
      | {
          schema: TSchema;
          /**
           * How relational queries are written: `"default"` for MySQL, and
           * `"planetscale"`, without lateral joins, for MariaDB and PlanetScale.
           */
          mode: Mode;
        }
      | { schema?: undefined; mode?: Mode }
    );

type QueryMetadata = {
  type: "select" | "update" | "delete" | "insert";
  tables: string[];
};

interface SessionOptions {
  logger: Logger | undefined;
  cache: Cache | undefined;
  mode: Mode;
}

type Relational<TSchema extends TablesRelationalConfig> =
  | RelationalSchemaConfig<TSchema>
  | undefined;

export class PreparedQuery<T extends MySqlPreparedQueryConfig> extends proxy.PreparedQuery<T> {
  // biome-ignore lint/correctness/useYield: it only refuses
  override async *iterator(): AsyncGenerator<T["iterator"]> {
    throw new Error("iterator() is not supported: read a large result in pages, with limit()");
  }
}

class MySqlSession<
  TFullSchema extends Record<string, unknown>,
  TSchema extends TablesRelationalConfig,
> extends core.MySqlSession<MySqlResultHKT, MySqlPreparedHKT, TFullSchema, TSchema> {
  readonly #lane: Lane;
  readonly #schema: Relational<TSchema>;
  readonly #options: SessionOptions;
  readonly #logger: Logger;
  readonly #cache: Cache;

  constructor(
    lane: Lane,
    dialect: MySqlDialect,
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

  override prepareQuery<T extends MySqlPreparedQueryConfig, THKT extends MySqlPreparedQueryHKT>(
    query: Query,
    fields: SelectedFieldsOrdered | undefined,
    customResultMapper?: (rows: unknown[][]) => T["execute"],
    generatedIds?: Record<string, unknown>[],
    returningIds?: SelectedFieldsOrdered,
    metadata?: QueryMetadata,
    cacheConfig?: WithCacheConfig,
  ): PreparedQueryKind<THKT, T> {
    const fixes = columnFixes(fields);
    const run = (sql: string, params: unknown[], method: "all" | "execute") =>
      this.#lane.run(async (connection) => {
        const result = await (connection as unknown as MySqlConnection).query(sql, params as never);
        const { columns, outcome } = result;
        const rows = (await result.toArray()).map((row) =>
          (row.values() as unknown[]).map((value, i) => toDriverValue(value, columns[i]!)),
        );
        if (method === "all") {
          for (const row of rows) for (const [i, fix] of fixes) row[i] = fix(row[i], columns[i]!);
          return { rows };
        }
        if (outcome !== undefined) return { rows: [header(outcome)] };
        const objects = rows.map((row) =>
          Object.fromEntries(row.map((value, i) => [columns[i]!.name, value])),
        );
        return { rows: [objects] };
      });
    return new PreparedQuery<T>(
      run,
      query.sql,
      query.params,
      this.#logger,
      this.#cache,
      metadata,
      cacheConfig,
      fields,
      customResultMapper,
      generatedIds,
      returningIds,
    ) as PreparedQueryKind<THKT, T>;
  }

  override async all<T = unknown>(query: SQL): Promise<T[]> {
    return (await this.execute<[T[]]>(query))[0];
  }

  override async transaction<T>(
    body: (tx: MySqlTransaction<TFullSchema, TSchema>) => Promise<T>,
    config?: MySqlTransactionConfig,
  ): Promise<T> {
    // Only a database's own session is asked; a transaction nests by itself.
    const lane = this.#lane as ClientLane;
    return lane.transaction({ begin: beginStatements(config), afterFailure }, (held) => {
      const session = new MySqlSession<TFullSchema, TSchema>(
        held,
        this.dialect,
        this.#schema,
        this.#options,
      );
      const { mode } = this.#options;
      return body(new MySqlTransaction(this.dialect, session, this.#schema, 0, mode, held));
    });
  }
}

export class MySqlTransaction<
  TFullSchema extends Record<string, unknown>,
  TSchema extends TablesRelationalConfig,
> extends core.MySqlTransaction<MySqlResultHKT, MySqlPreparedHKT, TFullSchema, TSchema> {
  readonly #dialect: MySqlDialect;
  readonly #session: MySqlSession<TFullSchema, TSchema>;
  readonly #lane: Lane;

  /** @internal */
  constructor(
    dialect: MySqlDialect,
    session: MySqlSession<TFullSchema, TSchema>,
    schema: Relational<TSchema>,
    depth: number,
    mode: Mode,
    lane: Lane,
  ) {
    super(dialect, session as never, schema, depth, mode);
    this.#dialect = dialect;
    this.#session = session;
    this.#lane = lane;
  }

  override async transaction<T>(
    body: (tx: MySqlTransaction<TFullSchema, TSchema>) => Promise<T>,
  ): Promise<T> {
    const depth = this.nestedIndex + 1;
    const schema = this.schema as Relational<TSchema>;
    return savepoint(this.#lane, depth, () =>
      body(
        new MySqlTransaction(this.#dialect, this.#session, schema, depth, this.mode, this.#lane),
      ),
    );
  }
}

export class MySqlDatabase<
  TSchema extends Record<string, unknown> = Record<string, never>,
> extends core.MySqlDatabase<MySqlResultHKT, MySqlPreparedHKT, TSchema> {}

/** Drizzle over a `runtime:db` MySQL or MariaDB connection or pool. */
export function drizzle<TSchema extends Record<string, unknown> = Record<string, never>>(
  client: MySqlClient,
  config: MySqlDrizzleConfig<TSchema> = {},
): MySqlDatabase<TSchema> & { $client: MySqlClient } {
  if (client?.backend !== "mysql") {
    throw new TypeError(
      "drizzle() takes a MySQL connection from runtime:db: " +
        "await connect(url, { driver: mysql, pool: true })",
    );
  }
  if (config.schema !== undefined && config.mode === undefined) {
    throw new TypeError(
      'drizzle() needs a mode with a schema: "default" for MySQL, "planetscale" for MariaDB and PlanetScale',
    );
  }
  const mode = config.mode ?? "default";
  const dialect = new core.MySqlDialect(
    config.casing === undefined ? {} : { casing: config.casing },
  );
  const schema = resolveSchema(config.schema as TSchema | undefined);
  const session = new MySqlSession<TSchema, ExtractTablesWithRelations<TSchema>>(
    new ClientLane(client as unknown as Connection),
    dialect,
    schema,
    { logger: resolveLogger(config.logger), cache: config.cache, mode },
  );
  const db = new MySqlDatabase<TSchema>(dialect, session as never, schema as never, mode);
  const { cache } = config;
  if (cache !== undefined) {
    db.$cache = Object.assign(cache, { invalidate: cache.onMutate }) as never;
  }
  return Object.assign(db, { $client: client });
}

function header({ changes, lastInsertRowid }: ExecuteResult): MySqlResultHeader {
  return { affectedRows: changes, insertId: Number(lastInsertRowid ?? 0) };
}

/** A deadlock ends the transaction, and a refused value does not. */
async function afterFailure(connection: Connection): Promise<"open" | "ended"> {
  // The server says which with its next answer.
  await connection.execute("DO 0");
  return connection.reusable ? "ended" : "open";
}

function beginStatements(config: MySqlTransactionConfig | undefined): string[] {
  const options: string[] = [];
  if (config?.withConsistentSnapshot) options.push("WITH CONSISTENT SNAPSHOT");
  if (config?.accessMode) options.push(config.accessMode);
  const begin = ["START TRANSACTION", options.join(", ")].join(" ").trim();
  if (!config?.isolationLevel) return [begin];
  return [`SET TRANSACTION ISOLATION LEVEL ${config.isolationLevel}`, begin];
}

type Fix = (value: unknown, column: { type: number }) => unknown;

const JSON_TYPE = 0xf5;
const decoder = new TextDecoder();

/** What some columns still need, by position, before Drizzle reads them. */
function columnFixes(fields: SelectedFieldsOrdered | undefined): [number, Fix][] {
  const fixes: [number, Fix][] = [];
  fields?.forEach(({ field }, i) => {
    if (orm.is(field, core.MySqlJson)) {
      // MariaDB keeps JSON as text, and a MySQL column was parsed already.
      fixes.push([
        i,
        (value, { type }) =>
          typeof value === "string" && type !== JSON_TYPE ? JSON.parse(value) : value,
      ]);
    } else if (orm.is(field, core.MySqlBinary) || orm.is(field, core.MySqlVarBinary)) {
      // Drizzle types these as text, and would need Node's Buffer to read them.
      fixes.push([i, (value) => (value instanceof Uint8Array ? decoder.decode(value) : value)]);
    }
  });
  return fixes;
}
