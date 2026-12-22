import type { Connection, MySqlConnection } from "runtime:db";
import { ClientLane } from "../../shared/lane.js";
import {
  applyEach,
  type MigrateResult,
  type MigrationsConfig,
  readMigrations,
} from "../../shared/migrations.js";
import type { MySqlClient, MySqlDatabase } from "./index.js";

export type { MigrateResult, MigrationsConfig } from "../../shared/migrations.js";

/** A year: longer than any migration, and a wait both servers accept. */
const LOCK_SECONDS = 31_536_000;

/**
 * Applies the migrations `drizzle-kit generate` wrote that this database has
 * not had yet, and records each as it completes. Processes that start together
 * take turns, so each migration runs once.
 *
 * MySQL commits a change to a table at once, so a migration that fails halfway
 * keeps what it did before the failure.
 */
export async function migrate<TSchema extends Record<string, unknown>>(
  db: MySqlDatabase<TSchema> & { $client: MySqlClient },
  config: MigrationsConfig,
): Promise<MigrateResult> {
  const migrations = await readMigrations(config.migrationsFolder);
  const client = db.$client as unknown as Connection;
  const name = config.migrationsTable ?? "__drizzle_migrations";
  const table = client.dialect.quoteIdent(name);

  return new ClientLane(client).run(async (connection) => {
    // The lock's name is the whole server's, and at most 64 characters.
    const lock = "CONCAT('esrun-drizzle:', SHA1(CONCAT(DATABASE(), '.', ?)))";
    const taken = await (
      await connection.query(`SELECT GET_LOCK(${lock}, ${LOCK_SECONDS}) AS taken`, [name])
    ).first();
    if (taken!["taken"] !== 1) throw new Error("could not take the lock that guards migrations");
    try {
      await connection.execute(
        `CREATE TABLE IF NOT EXISTS ${table} ` +
          "(id SERIAL PRIMARY KEY, hash text NOT NULL, created_at bigint)",
      );
      const last = await (
        await connection.query(`SELECT max(created_at) AS at FROM ${table}`)
      ).first();
      const since = last!["at"] === null ? -Infinity : Number(last!["at"]);

      return await applyEach(
        migrations.filter((migration) => migration.when > since),
        ({ chunks, hash, when }) =>
          // Undoes the rows of a migration that changes no table.
          connection.transaction(async (tx) => {
            for (const chunk of chunks) {
              if (chunk.trim() !== "") {
                await (tx as unknown as MySqlConnection).executeScript(chunk);
              }
            }
            await tx.execute(`INSERT INTO ${table} (hash, created_at) VALUES (?, ?)`, [hash, when]);
          }),
      );
    } finally {
      await connection.execute(`DO RELEASE_LOCK(${lock})`, [name]).catch(() => {});
    }
  });
}
