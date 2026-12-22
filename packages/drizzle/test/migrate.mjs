import { connect, postgres, sqlite } from "runtime:db";
import { makeTempDir, mkdir, remove, write } from "runtime:fs";
import { env, exit } from "runtime:process";
import * as pg from "../dist/v0/postgres/index.js";
import { migrate as migratePg } from "../dist/v0/postgres/migrator.js";
import * as lite from "../dist/v0/sqlite/index.js";
import { migrate as migrateLite } from "../dist/v0/sqlite/migrator.js";
import { is, ok, report, throws } from "./assert.mjs";

const root = await makeTempDir({ dir: new URL("./", import.meta.url) });
let folders = 0;

/** Writes a folder the way `drizzle-kit generate` does. */
async function folder(files) {
  const dir = `${root}/m${folders++}`;
  await mkdir(`${dir}/meta`, { recursive: true });
  const entries = Object.keys(files).map((tag, idx) => ({
    idx,
    version: "7",
    when: 1000 + idx,
    tag,
    breakpoints: true,
  }));
  await write(`${dir}/meta/_journal.json`, JSON.stringify({ version: "7", entries }));
  for (const [tag, text] of Object.entries(files)) {
    if (text !== null) await write(`${dir}/${tag}.sql`, text);
  }
  return dir;
}

const BREAK = "\n--> statement-breakpoint\n";
const first = {
  "0000_first": `CREATE TABLE mig_a (id INTEGER PRIMARY KEY);${BREAK}CREATE TABLE mig_b (id INTEGER PRIMARY KEY, a INTEGER REFERENCES mig_a(id) ON DELETE CASCADE);`,
};
const second = {
  ...first,
  "0001_rows":
    "INSERT INTO mig_a VALUES (1); INSERT INTO mig_a VALUES (2);\nINSERT INTO mig_b VALUES (1, 1);",
};

try {
  // -- sqlite ------------------------------------------------------------------
  {
    const client = await connect("sqlite::memory:", { driver: sqlite });
    const db = lite.drizzle(client);
    const count = async (table) =>
      (await (await client.query(`SELECT count(*) n FROM ${table}`)).first()).n;

    is(
      await migrateLite(db, { migrationsFolder: await folder(first) }),
      { applied: ["0000_first"] },
      "first run",
    );
    const both = await folder(second);
    is(
      await migrateLite(db, { migrationsFolder: both }),
      { applied: ["0001_rows"] },
      "only what is new",
    );
    is(await count("mig_a"), 2, "every statement of a file runs, not only its first");
    is(
      await migrateLite(db, { migrationsFolder: new URL(`file://${both}`) }),
      { applied: [] },
      "nothing left, from a URL",
    );
    is(await count("__drizzle_migrations"), 2, "each is recorded once");

    const broken = await folder({
      ...second,
      "0002_ok": "CREATE TABLE mig_c (id INTEGER)",
      "0003_bad": "CREATE TABLE mig_d (id INTEGER); NOT SQL",
    });
    await throws(
      () => migrateLite(db, { migrationsFolder: broken }),
      /migration 0003_bad failed/,
      "the failure is named",
    );
    await throws(() => count("mig_c"), /no such table/i, "and nothing of that run is kept");

    // drizzle-kit's table rebuild, on a connection that enforces foreign keys.
    await client.execute("PRAGMA foreign_keys = ON");
    const rebuild = await folder({
      ...second,
      "0002_rebuild": [
        "PRAGMA foreign_keys=OFF;",
        "CREATE TABLE __new_mig_a (id INTEGER PRIMARY KEY, n TEXT);",
        "INSERT INTO __new_mig_a (id) SELECT id FROM mig_a;",
        "DROP TABLE mig_a;",
        "ALTER TABLE __new_mig_a RENAME TO mig_a;",
        "PRAGMA foreign_keys=ON;",
      ].join(BREAK),
    });
    is(
      await migrateLite(db, { migrationsFolder: rebuild }),
      { applied: ["0002_rebuild"] },
      "a rebuild",
    );
    is(await count("mig_b"), 1, "does not cascade into the tables that reference it");
    is(
      (await (await client.query("PRAGMA foreign_keys")).first()).foreign_keys,
      1,
      "and enforcement is back on",
    );

    const custom = await folder(first);
    const other = lite.drizzle(await connect("sqlite::memory:", { driver: sqlite }));
    await migrateLite(other, { migrationsFolder: custom, migrationsTable: "my table" });
    ok(
      (await (await other.$client.query(`SELECT count(*) n FROM "my table"`)).first()).n === 1,
      "a table of another name",
    );
    await throws(
      () => migrateLite(other, { migrationsFolder: root }),
      /no meta\/_journal.json/,
      "no journal",
    );
    const missing = await folder({ "0000_gone": null });
    await throws(
      () => migrateLite(other, { migrationsFolder: missing }),
      /0000_gone.sql does not exist/,
      "a file missing",
    );
    await client.close();
    await other.$client.close();
  }

  // -- postgres ----------------------------------------------------------------
  if (env.PG_URL === undefined) {
    console.log("  skipped the postgres half: PG_URL is not set");
  } else {
    const client = await connect(env.PG_URL, { driver: postgres, pool: { max: 4 } });
    const reset = () =>
      client.withConnection((c) =>
        c.executeScript(
          "DROP TABLE IF EXISTS mig_b, mig_a, mig_c, mig_d; DROP SCHEMA IF EXISTS drizzle, mig_s CASCADE",
        ),
      );
    const db = pg.drizzle(client);
    const count = async (table) =>
      Number((await (await client.query(`SELECT count(*) n FROM ${table}`)).first()).n);
    await reset();

    is(
      await migratePg(db, { migrationsFolder: await folder(first) }),
      { applied: ["0000_first"] },
      "pg: first run",
    );
    const both = await folder(second);
    const runs = await Promise.all([1, 2, 3].map(() => migratePg(db, { migrationsFolder: both })));
    is(
      runs.flatMap((r) => r.applied),
      ["0001_rows"],
      "pg: three at once apply it once",
    );
    is(await count("mig_a"), 2, "pg: every statement of a file runs");
    is(await count("drizzle.__drizzle_migrations"), 2, "pg: each is recorded once");

    const broken = await folder({
      ...second,
      "0002_ok": "CREATE TABLE mig_c (id INTEGER)",
      "0003_bad": "NOT SQL",
    });
    await throws(
      () => migratePg(db, { migrationsFolder: broken }),
      /migration 0003_bad failed/,
      "pg: the failure is named",
    );
    await throws(() => count("mig_c"), /mig_c/, "pg: and nothing of that run is kept");

    await reset();
    await migratePg(db, {
      migrationsFolder: await folder(first),
      migrationsSchema: "mig_s",
      migrationsTable: "ran",
    });
    is(await count("mig_s.ran"), 1, "pg: a schema and table of other names");
    await reset();
    await client.close();
  }
} finally {
  await remove(root, { recursive: true });
}
exit(report("migrate"));
