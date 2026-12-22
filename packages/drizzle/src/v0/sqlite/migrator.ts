import type { Connection } from "runtime:db";
import { ClientLane } from "../../shared/lane.js";
import {
  applyEach,
  type MigrateResult,
  type MigrationsConfig,
  readMigrations,
} from "../../shared/migrations.js";
import { splitStatements } from "../../shared/sqlite-script.js";
import type { SqliteDatabase } from "./index.js";

export type { MigrateResult, MigrationsConfig } from "../../shared/migrations.js";

/**
 * Applies the migrations `drizzle-kit generate` wrote that this database has
 * not had yet, all in one transaction.
 */
export async function migrate<TSchema extends Record<string, unknown>>(
  db: SqliteDatabase<TSchema> & { $client: Connection },
  config: MigrationsConfig,
): Promise<MigrateResult> {
  const migrations = await readMigrations(config.migrationsFolder);
  const table = db.$client.dialect.quoteIdent(config.migrationsTable ?? "__drizzle_migrations");

  return new ClientLane(db.$client).run(async (connection) => {
    const first = async (sql: string) => (await connection.query(sql)).first();

    // drizzle-kit changes a column by rebuilding its table, and dropping the
    // old one would cascade into the tables that reference it. Its files turn
    // foreign keys off for that, which SQLite ignores inside a transaction.
    const enforced = (await first("PRAGMA foreign_keys"))?.["foreign_keys"] === 1;
    if (enforced) await connection.execute("PRAGMA foreign_keys = OFF");
    try {
      // IMMEDIATE takes the write lock before reading what already ran.
      await connection.execute("BEGIN IMMEDIATE");
      try {
        await connection.execute(
          `CREATE TABLE IF NOT EXISTS ${table} ` +
            "(id INTEGER PRIMARY KEY, hash text NOT NULL, created_at numeric)",
        );
        const at = (await first(`SELECT max(created_at) AS at FROM ${table}`))?.["at"];
        const since = at == null ? -Infinity : Number(at);

        const result = await applyEach(
          migrations.filter((migration) => migration.when > since),
          async ({ chunks, hash, when }) => {
            for (const statement of chunks.flatMap(splitStatements)) {
              await connection.execute(statement);
            }
            await connection.execute(`INSERT INTO ${table} (hash, created_at) VALUES (?, ?)`, [
              hash,
              when,
            ]);
          },
        );
        await connection.execute("COMMIT");
        return result;
      } catch (error) {
        try {
          await connection.execute("ROLLBACK");
        } catch {
          // The first failure is the one to report.
        }
        throw error;
      }
    } finally {
      if (enforced) await connection.execute("PRAGMA foreign_keys = ON");
    }
  });
}
