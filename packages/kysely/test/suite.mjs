// What every dialect is held to. `target` says what differs.
import { Kysely, sql } from "kysely";
import { Migrator } from "kysely/migration";
import { is, ok, throws } from "./assert.mjs";

export async function suite(label, { client, second, dialect, target }) {
  const at = (what) => `${label}: ${what}`;
  const logged = [];
  const open = (c) => new Kysely({ dialect: dialect(c), log: (event) => logged.push(event.level) });
  const db = open(client);
  const { returning, pooled } = target;

  await sql`DROP TABLE IF EXISTS ky_post`.execute(db);
  await sql`DROP TABLE IF EXISTS ky_user`.execute(db);
  await db.schema
    .createTable("ky_user")
    .addColumn("id", "integer", (c) => c.primaryKey())
    .addColumn("name", "varchar(40)", (c) => c.notNull().unique())
    .addColumn("visits", "integer", (c) => c.notNull().defaultTo(0))
    .execute();
  await db.schema
    .createTable("ky_post")
    .addColumn("id", "integer", (c) =>
      (target.autoIncrement ?? ((x) => x.autoIncrement()))(c).primaryKey(),
    )
    .addColumn("userId", "integer", (c) => c.notNull())
    .addColumn("title", "varchar(40)")
    .execute();
  ok(logged.length > 0, at("queries are logged"));

  // -- queries ---------------------------------------------------------------
  const inserted = await db
    .insertInto("ky_user")
    .values([
      { id: 1, name: "ada" },
      { id: 2, name: "bob" },
    ])
    .executeTakeFirst();
  is(String(inserted.numInsertedOrUpdatedRows), "2", at("an insert's count"));
  if (returning) {
    const row = await db
      .insertInto("ky_post")
      .values({ id: 1, userId: 1, title: "hi" })
      .returning(["id", "title"])
      .executeTakeFirst();
    is({ id: Number(row.id), title: row.title }, { id: 1, title: "hi" }, at("returning"));
  } else {
    const { insertId } = await db
      .insertInto("ky_post")
      .values({ userId: 1, title: "hi" })
      .executeTakeFirst();
    ok(insertId === 1n, at("insertId"));
  }
  const update = db.updateTable("ky_user").set({ visits: 5 }).where("id", "=", 2);
  ok((await update.executeTakeFirst()).numUpdatedRows === 1n, at("an update's count"));
  is(
    await db
      .selectFrom("ky_user as u")
      .innerJoin("ky_post as p", "p.userId", "u.id")
      .select(["u.name", "p.title"])
      .execute(),
    [{ name: "ada", title: "hi" }],
    at("a join"),
  );
  is(
    (await sql`SELECT name FROM ky_user WHERE id = ${1}`.execute(db)).rows,
    [{ name: "ada" }],
    at("raw SQL"),
  );
  ok(
    (await db.deleteFrom("ky_user").where("id", "=", 99).executeTakeFirst()).numDeletedRows === 0n,
    at("nothing deleted"),
  );
  await throws(
    () => db.insertInto("ky_user").values({ id: 3, name: "ada" }).execute(),
    /UNIQUE|Duplicate/i,
    at("a unique violation"),
  );
  is(
    (await db.introspection.getTables())
      .map((t) => t.name)
      .filter((n) => n.startsWith("ky_"))
      .sort(),
    ["ky_post", "ky_user"],
    at("introspection"),
  );

  // -- streaming -------------------------------------------------------------
  const many = Array.from({ length: 25 }, (_, i) => ({ id: 100 + i, name: `s${i}` }));
  await db.insertInto("ky_user").values(many).execute();
  const ids = db.selectFrom("ky_user").select("id").where("id", ">=", 100).orderBy("id");
  let seen = 0;
  for await (const _ of ids.stream(10)) seen++;
  is(seen, 25, at("every row is streamed"));
  for await (const _ of ids.stream(5)) break;
  is((await ids.execute()).length, 25, at("the connection is usable after leaving a stream"));
  await db.deleteFrom("ky_user").where("id", ">=", 100).execute();

  // -- transactions ----------------------------------------------------------
  const names = async () =>
    (await db.selectFrom("ky_user").select("name").orderBy("name").execute()).map((r) => r.name);
  const add = (on, id, name) => on.insertInto("ky_user").values({ id, name }).execute();
  await throws(
    () =>
      db.transaction().execute(async (trx) => {
        await add(trx, 3, "gone");
        throw new Error("undo");
      }),
    /undo/,
    at("a rollback"),
  );
  await db
    .transaction()
    .setIsolationLevel("serializable")
    .execute(async (trx) => {
      await add(trx, 3, "cat");
    });
  is(await names(), ["ada", "bob", "cat"], at("a commit"));

  const trx = await db.startTransaction().execute();
  await add(trx, 4, "dan");
  const inner = await trx.savepoint('odd "`name').execute();
  await throws(() => add(inner, 5, "ada"), /UNIQUE|Duplicate/i, at("a failure after a savepoint"));
  await inner.rollbackToSavepoint('odd "`name').execute();
  const kept = await trx.savepoint("two").execute();
  await add(kept, 5, "eve");
  await kept.releaseSavepoint("two").execute();
  await trx.commit().execute();
  is(await names(), ["ada", "bob", "cat", "dan", "eve"], at("savepoints"));

  const caught = db.transaction().execute(async (t) => {
    await add(t, 6, "fay");
    await add(t, 7, "ada").catch(() => {});
  });
  if (target.abortsOnFailure) {
    await throws(() => caught, /aborted/i, at("a caught failure is not reported as a commit"));
    ok(!(await names()).includes("fay"), at("and nothing of it is saved"));
  } else {
    await caught;
    ok((await names()).includes("fay"), at("a caught failure keeps the rest"));
  }

  await Promise.all(
    [0, 1, 2, 3, 4, 5].map((i) =>
      db
        .transaction()
        .execute(async (t) => {
          await add(t, 20 + i, `c${i}`);
          await new Promise((done) => setTimeout(done, 5));
          if (i % 2) throw new Error("odd");
        })
        .catch(() => {}),
    ),
  );
  is(
    (await names()).filter((n) => /^c\d/.test(n)),
    ["c0", "c2", "c4"],
    at("concurrent transactions"),
  );

  // -- cancelling ------------------------------------------------------------
  if (target.sleep) {
    for (const strategy of ["cancel query", ...(pooled ? ["kill session"] : [])]) {
      const started = performance.now();
      await throws(
        () =>
          sql.raw(target.sleep).execute(db, {
            signal: AbortSignal.timeout(100),
            inflightQueryAbortStrategy: strategy,
          }),
        /time/i,
        at(strategy),
      );
      await names();
      ok(performance.now() - started < 4000, at(`${strategy} stops it on the server`));
    }
  }

  // -- migrations ------------------------------------------------------------
  await sql`DROP TABLE IF EXISTS ky_m`.execute(db);
  await sql`DROP TABLE IF EXISTS kysely_migration`.execute(db);
  await sql`DROP TABLE IF EXISTS kysely_migration_lock`.execute(db);
  let runs = 0;
  const provider = {
    getMigrations: async () => ({
      "001_first": {
        async up(m) {
          runs++;
          await m.schema.createTable("ky_m").addColumn("id", "integer").execute();
        },
        down: (m) => m.schema.dropTable("ky_m").execute(),
      },
      "002_rows": {
        up: (m) => m.insertInto("ky_m").values({ id: 1 }).execute(),
        down: (m) => m.deleteFrom("ky_m").execute(),
      },
    }),
  };
  const other = second ? open(await second()) : db;
  const settings = { provider, ...target.migrator };
  const results = [];
  if (target.noLock) results.push(await new Migrator({ db, ...settings }).migrateToLatest());
  else {
    results.push(
      ...(await Promise.all(
        [db, other].map((d) => new Migrator({ db: d, ...settings }).migrateToLatest()),
      )),
    );
  }
  is(
    results.map((r) => r.error?.message),
    results.map(() => undefined),
    at("migrations run"),
  );
  is(runs, 1, at("each of them once"));
  is(
    results.flatMap((r) => r.results.map((m) => m.migrationName)),
    ["001_first", "002_rows"],
    at("in order"),
  );
  const down = await new Migrator({ db, ...settings }).migrateDown();
  is(down.results?.[0]?.status, "Success", at("one step down"));

  for (const table of ["ky_m", "ky_post", "ky_user", "kysely_migration", "kysely_migration_lock"]) {
    await db.schema.dropTable(table).execute();
  }
  if (pooled) is(client.pending, 0, at("nothing left waiting"));
  if (other !== db) await other.destroy();
  await db.destroy();
  await throws(() => client.query("SELECT 1"), /closed/i, at("destroy() closes the connection"));
}
