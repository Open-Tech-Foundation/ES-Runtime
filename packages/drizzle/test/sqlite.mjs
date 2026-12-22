import { connect, sqlite } from "runtime:db";
import { exit } from "runtime:process";
import { eq, relations, sql } from "drizzle-orm";
import { customType, integer, sqliteTable, text } from "drizzle-orm/sqlite-core";
import { drizzle } from "../dist/v0/sqlite/index.js";
import { is, ok, report, throws } from "./assert.mjs";

const bytes = customType({ dataType: () => "blob" });
const users = sqliteTable("users", {
  id: integer().primaryKey(),
  name: text().notNull().unique(),
  active: integer({ mode: "boolean" }).default(true),
  at: integer({ mode: "timestamp_ms" }),
  meta: text({ mode: "json" }),
  data: bytes(),
});
const posts = sqliteTable("posts", {
  id: integer().primaryKey(),
  userId: integer().references(() => users.id),
  title: text(),
});
const usersRelations = relations(users, ({ many }) => ({ posts: many(posts) }));
const postsRelations = relations(posts, ({ one }) => ({
  user: one(users, { fields: [posts.userId], references: [users.id] }),
}));

const client = await connect("sqlite::memory:", { driver: sqlite });
const logged = [];
const db = drizzle(client, {
  schema: { users, posts, usersRelations, postsRelations },
  logger: { logQuery: (query) => logged.push(query) },
});
await db.run(sql`CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE,
  active INTEGER DEFAULT 1, at INTEGER, meta TEXT, data BLOB)`);
await db.run(sql`CREATE TABLE posts (id INTEGER PRIMARY KEY, userId INTEGER, title TEXT)`);
const names = async () => (await db.select({ n: users.name }).from(users)).map((r) => r.n).sort();

// -- queries -------------------------------------------------------------------
const [ada] = await db
  .insert(users)
  .values({ name: "ada", at: new Date(5), meta: { x: [1] }, data: new Uint8Array([1, 2]) })
  .returning();
ok(ada.active === true && ada.at.getTime() === 5, "boolean and timestamp columns");
is(ada.meta, { x: [1] }, "a json column");
ok(ada.data instanceof Uint8Array && ada.data[1] === 2, "bytes through customType");
is((await db.insert(users).values({ name: "bob" })).changes, 1, "a write reports its changes");
await db.insert(posts).values({ userId: 1, title: "hi" });
is(
  await db
    .select({ n: users.name, t: posts.title })
    .from(users)
    .leftJoin(posts, eq(posts.userId, users.id)),
  [
    { n: "ada", t: "hi" },
    { n: "bob", t: null },
  ],
  "a join",
);
const found = await db.query.users.findFirst({ with: { posts: true }, columns: { name: true } });
is(found, { name: "ada", posts: [{ id: 1, userId: 1, title: "hi" }] }, "a relational query");
is(await db.query.users.findFirst({ where: eq(users.id, 99) }), undefined, "nothing found");
is(await db.$count(users), 2, "$count");
is(
  await db.all(sql`SELECT name FROM users WHERE id = 1`),
  [{ name: "ada" }],
  "raw rows are objects",
);
is(await db.get(sql`SELECT name FROM users WHERE id = 1`), { name: "ada" }, "raw get");
is(await db.values(sql`SELECT id, name FROM users WHERE id = 1`), [[1, "ada"]], "raw values");
const prepared = db
  .select()
  .from(users)
  .where(eq(users.id, sql.placeholder("id")))
  .prepare();
is((await prepared.all({ id: 2 }))[0].name, "bob", "a prepared query");
await throws(
  () => db.insert(users).values({ name: "ada" }),
  /ERR_DB_UNIQUE_VIOLATION/,
  "error code",
);
ok(logged.length > 5, "the logger hears every query");

// -- transactions --------------------------------------------------------------
await throws(
  () =>
    db.transaction(async (tx) => {
      await tx.insert(users).values({ name: "gone" });
      throw new Error("undo");
    }),
  /undo/,
  "the callback's error is the one thrown",
);
await db.transaction(
  async (tx) => {
    await tx.insert(users).values({ name: "outer" });
    await throws(
      () =>
        tx.transaction(async (inner) => {
          await inner.insert(users).values({ name: "inner" });
          inner.rollback();
        }),
      /Rollback/i,
      "a nested rollback",
    );
  },
  { behavior: "immediate" },
);
is(await names(), ["ada", "bob", "outer"], "rolled back, committed, and a savepoint undone");

// One connection, many requests: no transaction may see or undo another's work.
const outside = [];
await Promise.all([
  ...[1, 2, 3, 4].map((i) =>
    db
      .transaction(async (tx) => {
        await tx.insert(users).values({ name: `c${i}` });
        await new Promise((resolve) => setTimeout(resolve, 5));
        if (i % 2) throw new Error("odd");
      })
      .catch(() => {}),
  ),
  db.insert(users).values({ name: "beside" }),
  db
    .select()
    .from(users)
    .then((rows) => outside.push(...rows.map((r) => r.name))),
  drizzle(client).insert(users).values({ name: "other-db" }),
]);
is(
  await names(),
  ["ada", "beside", "bob", "c2", "c4", "other-db", "outer"],
  "concurrent transactions",
);
ok(!outside.includes("c1") && !outside.includes("c3"), "no dirty read");

const reentry = /used inside its own transaction/;
await throws(() => db.transaction(() => db.select().from(users)), reentry, "db inside its tx");
await throws(
  () => db.transaction(() => db.transaction(async () => {})),
  reentry,
  "db.transaction too",
);
is((await names()).length, 7, "and the connection still works");
const other = drizzle(await connect("sqlite::memory:", { driver: sqlite }));
await throws(
  () => db.transaction(() => other.transaction(() => db.select().from(users))),
  reentry,
  "found through another database's transaction",
);
is(await db.transaction(() => other.get(sql`SELECT 1 AS one`)), { one: 1 }, "another db is fine");

let leaked;
await db.transaction(async (tx) => {
  leaked = tx;
});
await throws(() => leaked.select().from(users), /already finished/, "a tx kept past its end");
await db.transaction(async (tx) => {
  tx.insert(users)
    .values({ name: "unawaited" })
    .then(() => {});
});
ok((await names()).includes("unawaited"), "a statement nobody awaited is still committed");

await throws(async () => drizzle({}), /takes a SQLite connection/, "not a connection");
await client.close();
await other.$client.close();
exit(report("sqlite"));
