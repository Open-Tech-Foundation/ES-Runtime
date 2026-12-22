import { file } from "runtime:fs";

export interface MigrationsConfig {
  /**
   * The folder `drizzle-kit generate` writes: a path, or a `file:` URL. A
   * relative path starts from the program's directory, as in `runtime:fs`.
   */
  migrationsFolder: string | URL;
  /** The table that records what ran. Default `__drizzle_migrations`. */
  migrationsTable?: string;
}

export interface MigrateResult {
  /** The names of the migrations this call applied, in order. */
  applied: string[];
}

export interface Migration {
  tag: string;
  /** The file's pieces, split at drizzle-kit's breakpoints. */
  chunks: string[];
  when: number;
  hash: string;
}

interface Journal {
  entries: { tag: string; when: number }[];
}

/** Reads a drizzle-kit folder: its journal, and each file the journal names. */
export async function readMigrations(folder: string | URL): Promise<Migration[]> {
  const base = String(folder).replace(/[\\/]+$/, "");
  const at = (name: string) =>
    file(folder instanceof URL ? new URL(`${base}/${name}`) : `${base}/${name}`);

  const journalFile = at("meta/_journal.json");
  if (!(await journalFile.exists())) {
    throw new Error(
      `no meta/_journal.json in ${base}: name the folder \`drizzle-kit generate\` wrote. ` +
        "A relative path starts from the program's directory, not the current one.",
    );
  }
  const journal = JSON.parse(await journalFile.text()) as Journal;

  const migrations: Migration[] = [];
  for (const { tag, when } of journal.entries) {
    const source = at(`${tag}.sql`);
    if (!(await source.exists())) {
      throw new Error(`the migrations journal names ${tag}, but ${base}/${tag}.sql does not exist`);
    }
    const text = await source.text();
    const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
    migrations.push({
      tag,
      when,
      chunks: text.split("--> statement-breakpoint"),
      hash: new Uint8Array(digest).toHex(),
    });
  }
  return migrations;
}

/** Applies `migrations` in order, naming the one that failed. */
export async function applyEach(
  migrations: readonly Migration[],
  apply: (migration: Migration) => Promise<void>,
): Promise<MigrateResult> {
  const applied: string[] = [];
  for (const migration of migrations) {
    try {
      await apply(migration);
    } catch (cause) {
      const reason = cause instanceof Error ? cause.message : String(cause);
      throw new Error(`migration ${migration.tag} failed: ${reason}`, { cause });
    }
    applied.push(migration.tag);
  }
  return { applied };
}
