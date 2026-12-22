/**
 * Kysely 0.29 on `runtime:db`'s PostgreSQL driver.
 *
 * ```js
 * import { connect, postgres } from "runtime:db";
 * import { Kysely } from "kysely";
 * import { dialect } from "@opentf/esrun-kysely/v0/postgres";
 *
 * const pool = await connect(url, { driver: postgres, pool: true });
 * const db = new Kysely({ dialect: dialect(pool) });
 * ```
 */
import type { Connection, PgConnection, PgPooled } from "runtime:db";
import {
  type Dialect,
  type Kysely,
  type MigrationLockOptions,
  PostgresAdapter,
  PostgresIntrospector,
  PostgresQueryCompiler,
  sql,
} from "kysely";
import { RuntimeDbDriver, runCounted } from "./driver.js";

export interface PostgresDialectOptions {
  /**
   * Whether migrations take a lock, so that processes starting together run
   * each one once. CockroachDB has no such lock: turn it off there, and run
   * migrations from one place. Default: `true`.
   */
  migrationLock?: boolean;
}

/** The `dialect` for a `Kysely` over a PostgreSQL connection or pool. */
export function dialect(
  client: PgConnection | PgPooled,
  options: PostgresDialectOptions = {},
): Dialect {
  if (client?.backend !== "postgres") {
    throw new TypeError(
      "dialect() takes a PostgreSQL connection from runtime:db: " +
        "await connect(url, { driver: postgres, pool: true })",
    );
  }
  return {
    createAdapter: () => new Adapter(options.migrationLock ?? true),
    createQueryCompiler: () => new PostgresQueryCompiler(),
    createIntrospector: (db) => new PostgresIntrospector(db),
    createDriver: () =>
      new RuntimeDbDriver(client as unknown as Connection, {
        begin({ isolationLevel, accessMode }) {
          let begin = "BEGIN";
          if (isolationLevel) begin += ` ISOLATION LEVEL ${isolationLevel}`;
          if (accessMode) begin += ` ${accessMode}`;
          return [begin];
        },
        run: runCounted,
        afterFailure: async () => "aborted",
        cancels: true,
      }),
  };
}

class Adapter extends PostgresAdapter {
  readonly #lock: boolean;

  constructor(lock: boolean) {
    super();
    this.#lock = lock;
  }

  override async acquireMigrationLock(db: Kysely<any>, options: MigrationLockOptions) {
    if (!this.#lock) return;
    const { rows } = await sql<{ version: string }>`select version() as version`.execute(db);
    if (rows[0]?.version.startsWith("CockroachDB")) {
      throw new Error(
        "CockroachDB has no lock for migrations: run them from one place, " +
          "with dialect(client, { migrationLock: false })",
      );
    }
    await super.acquireMigrationLock(db, options);
  }

  override async releaseMigrationLock(db: Kysely<any>, options: MigrationLockOptions) {
    if (this.#lock) await super.releaseMigrationLock(db, options);
  }
}
