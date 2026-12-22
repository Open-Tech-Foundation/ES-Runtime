import type { Connection, PgConnection } from "runtime:db";
import { ClientLane } from "../../shared/lane.js";
import {
  applyEach,
  type MigrateResult,
  type MigrationsConfig,
  readMigrations,
} from "../../shared/migrations.js";
import type { PostgresClient, PostgresDatabase } from "./index.js";

export type { MigrateResult } from "../../shared/migrations.js";

export interface PostgresMigrationsConfig extends MigrationsConfig {
  /** The schema that table is in. Default `drizzle`. */
  migrationsSchema?: string;
}

/**
 * Applies the migrations `drizzle-kit generate` wrote that this database has
 * not had yet, all in one transaction. Processes that start together take
 * turns, so each migration runs once.
 */
export async function migrate<TSchema extends Record<string, unknown>>(
  db: PostgresDatabase<TSchema> & { $client: PostgresClient },
  config: PostgresMigrationsConfig,
): Promise<MigrateResult> {
  const migrations = await readMigrations(config.migrationsFolder);
  const client = db.$client as unknown as Connection;
  const quote = (name: string) => client.dialect.quoteIdent(name);
  const schema = quote(config.migrationsSchema ?? "drizzle");
  const table = `${schema}.${quote(config.migrationsTable ?? "__drizzle_migrations")}`;

  const run = async (tx: Connection): Promise<MigrateResult> => {
    // No advisory locks, and a transaction that ends at each schema change.
    if ((tx as unknown as PgConnection).parameters["crdb_version"] !== undefined) {
      throw new Error(
        "migrate() cannot make sure each migration runs once on CockroachDB: " +
          "apply them with `drizzle-kit migrate` before starting the program",
      );
    }
    await tx.execute("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", [
      `esrun-drizzle:${table}`,
    ]);
    // Looked for first: creating a schema needs a privilege even when it is
    // there, and a deployment's role may only have been given the table.
    const found = await (await tx.query("SELECT to_regclass($1) AS name", [table])).first();
    if (found!["name"] === null) {
      await tx.execute(`CREATE SCHEMA IF NOT EXISTS ${schema}`);
      await tx.execute(
        `CREATE TABLE ${table} (id SERIAL PRIMARY KEY, hash text NOT NULL, created_at bigint)`,
      );
    }
    const last = await (await tx.query(`SELECT max(created_at) AS at FROM ${table}`)).first();
    const since = last!["at"] === null ? -Infinity : Number(last!["at"]);

    return applyEach(
      migrations.filter((migration) => migration.when > since),
      async ({ chunks, hash, when }) => {
        for (const chunk of chunks) {
          if (chunk.trim() !== "") await (tx as unknown as PgConnection).executeScript(chunk);
        }
        await tx.execute(`INSERT INTO ${table} (hash, created_at) VALUES ($1, $2)`, [hash, when]);
      },
    );
  };
  return new ClientLane(client).run((connection) => connection.transaction(run));
}
