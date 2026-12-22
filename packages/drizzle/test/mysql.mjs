// Drizzle over a real MySQL or MariaDB. Uses a database of its own,
// `esrun_drizzle`, on `MYSQL_URL`'s server.
import { connect, mysql } from "runtime:db";
import { env, exit } from "runtime:process";
import { eq, relations, sql } from "drizzle-orm";
import {
  bigint,
  binary,
  boolean,
  customType,
  date,
  datetime,
  decimal,
  double,
  float,
  int,
  json,
  mysqlEnum,
  mysqlTable,
  serial,
  text,
  time,
  timestamp,
  varbinary,
  varchar,
  year,
} from "drizzle-orm/mysql-core";
import { drizzle } from "../dist/v0/mysql/index.js";
import { is, ok, report, throws } from "./assert.mjs";

const blob = customType({ dataType: () => "blob" });
const users = mysqlTable("dz_users", {
  id: serial().primaryKey(),
  name: varchar({ length: 40 }).notNull().unique(),
  active: boolean().default(true),
  at: timestamp({ fsp: 3 }),
  local: datetime({ fsp: 3 }),
  atText: timestamp({ fsp: 6, mode: "string" }),
  day: date(),
  dayText: date({ mode: "string" }),
  clock: time({ fsp: 1 }),
  year: year(),
  big: bigint({ mode: "bigint", unsigned: true }),
  small: bigint({ mode: "number" }),
  price: decimal({ precision: 30, scale: 10 }),
  ratio: float(),
  exact: double(),
  meta: json(),
  plain: json(),
  code: varbinary({ length: 8 }),
  fixed: binary({ length: 3 }),
  bytes: blob(),
  kind: mysqlEnum(["a", "b"]),
});
const posts = mysqlTable("dz_posts", {
  id: int().autoincrement().primaryKey(),
  userId: bigint({ mode: "number", unsigned: true }).references(() => users.id),
  title: text(),
});
const comments = mysqlTable("dz_comments", {
  id: int().autoincrement().primaryKey(),
  postId: int().references(() => posts.id),
  body: json(),
});
const keyed = mysqlTable("dz_keyed", {
  id: varchar({ length: 36 })
    .primaryKey()
    .$defaultFn(() => crypto.randomUUID()),
});
const schema = {
  users,
  posts,
  comments,
  usersRelations: relations(users, ({ many }) => ({ posts: many(posts) })),
  postsRelations: relations(posts, ({ one, many }) => ({
    user: one(users, { fields: [posts.userId], references: [users.id] }),
    comments: many(comments),
  })),
  commentsRelations: relations(comments, ({ one }) => ({
    post: one(posts, { fields: [comments.postId], references: [posts.id] }),
  })),
};

const DDL = `DROP TABLE IF EXISTS dz_comments, dz_posts, dz_users, dz_keyed;
  CREATE TABLE dz_users (id serial PRIMARY KEY, name varchar(40) NOT NULL UNIQUE, active boolean DEFAULT true,
    at timestamp(3) NULL, local datetime(3), atText timestamp(6) NULL, day date, dayText date, clock time(1),
    year year, big bigint unsigned, small bigint, price decimal(30,10), ratio float, exact double, meta json,
    plain json, code varbinary(8), fixed binary(3), bytes blob, kind enum('a','b'));
  CREATE TABLE dz_posts (id int AUTO_INCREMENT PRIMARY KEY, userId bigint unsigned, title text,
    FOREIGN KEY (userId) REFERENCES dz_users(id));
  CREATE TABLE dz_comments (id int AUTO_INCREMENT PRIMARY KEY, postId int, body json,
    FOREIGN KEY (postId) REFERENCES dz_posts(id));
  CREATE TABLE dz_keyed (id varchar(36) PRIMARY KEY)`;

const url = new URL(env.MYSQL_URL);
const admin = await connect(url.href, { driver: mysql });
const { mariadb } = admin;
await admin.executeScript("DROP DATABASE IF EXISTS esrun_drizzle; CREATE DATABASE esrun_drizzle");
url.pathname = "/esrun_drizzle";

async function suite(label, options, mode) {
  const client = await connect(url.href, { driver: mysql, ...options });
  await client.executeScript(DDL);
  const db = drizzle(client, { schema, mode });
  const at = (what) => `${label}: ${what}`;
  const names = async () => (await db.select({ n: users.name }).from(users)).map((r) => r.n).sort();

  const when = new Date("2026-01-02T03:04:05.678Z");
  const values = {
    name: "ada",
    at: when,
    local: when,
    atText: "2026-01-02 03:04:05.678901",
    day: new Date("2026-01-02"),
    dayText: "2026-01-02",
    clock: "-101:20:30.5",
    year: 2026,
    big: 18446744073709551615n,
    small: 7,
    price: "12345678901234567890.5000000000",
    ratio: 1.1,
    exact: 0.1,
    meta: { x: [1, null] },
    plain: "123",
    code: "héy",
    fixed: "abc",
    bytes: new Uint8Array([0, 255]),
    kind: "b",
  };
  is(
    await db.insert(users).values(values),
    [{ affectedRows: 1, insertId: 1 }],
    at("an insert's result"),
  );
  const [row] = await db.select().from(users);
  // A `Date`, which `temporal: false` asks for, stops at milliseconds.
  if (options.temporal === false) values.atText = "2026-01-02 03:04:05.678";
  for (const [name, value] of Object.entries(values)) {
    const same = value instanceof Date ? row[name]?.getTime() === value.getTime() : undefined;
    if (typeof value === "bigint") ok(row[name] === value, at(name));
    else if (same !== undefined) ok(same, at(`${name} is ${row[name]}`));
    else is([typeof row[name], row[name]], [typeof value, value], at(name));
  }
  ok(row.active === true, at("a boolean"));
  ok(row.bytes instanceof Uint8Array, at("a custom type gets bytes"));
  is(
    await db.execute(sql`SELECT JSON_TYPE(meta) AS k FROM dz_users WHERE id = ${1}`),
    [[{ k: "OBJECT" }]],
    at("raw rows"),
  );

  is(
    await db
      .insert(users)
      .values([{ name: "bob" }, { name: "eve" }])
      .$returningId(),
    [{ id: 2 }, { id: 3 }],
    at("$returningId"),
  );
  const [{ id: key }] = await db.insert(keyed).values({}).$returningId();
  is(key.length, 36, at("$returningId with a key made here"));
  is(
    (await db.update(users).set({ active: false }).where(eq(users.name, "eve")))[0].affectedRows,
    1,
    at("an update's count"),
  );
  is(
    await db.execute(sql`INSERT INTO dz_posts (userId, title) VALUES (1, 'hi')`),
    [{ affectedRows: 1, insertId: 1 }],
    at("a raw insert"),
  );
  await db
    .insert(users)
    .values({ name: "bob" })
    .onDuplicateKeyUpdate({ set: { small: 9 } });
  is((await db.select().from(users).where(eq(users.name, "bob")))[0].small, 9, at("upsert"));

  await db.insert(comments).values({ postId: 1, body: { deep: ["x", 1] } });
  const found = await db.query.users.findFirst({
    columns: { name: true, at: true },
    with: { posts: { with: { comments: true } } },
  });
  is(
    [found.name, found.at.getTime(), found.posts],
    [
      "ada",
      when.getTime(),
      [
        {
          id: 1,
          userId: 1,
          title: "hi",
          comments: [{ id: 1, postId: 1, body: { deep: ["x", 1] } }],
        },
      ],
    ],
    at("relational"),
  );
  is(await db.$count(users), 3, at("$count"));
  const paged = db
    .select({ n: users.name })
    .from(users)
    .orderBy(users.id)
    .limit(sql.placeholder("n"))
    .prepare();
  is(await paged.execute({ n: 1 }), [{ n: "ada" }], at("a prepared query with a limit"));
  await throws(() => paged.iterator({ n: 1 }).next(), /not supported/, at("iterator"));
  await throws(
    () => db.insert(users).values({ name: "ada" }),
    /ERR_DB_UNIQUE_VIOLATION/,
    at("error code"),
  );

  await throws(
    () =>
      db.transaction(async (tx) => {
        await tx.insert(users).values({ name: "gone" });
        throw new Error("undo");
      }),
    /undo/,
    at("rollback"),
  );
  await db.transaction(
    async (tx) => {
      await tx.insert(users).values({ name: "outer" });
      await throws(
        () =>
          tx.transaction(async (inner) => {
            await inner.insert(users).values({ name: "inner" });
            await inner.insert(users).values({ name: "ada" });
          }),
        /UNIQUE/,
        at("nested"),
      );
      await tx
        .insert(users)
        .values({ name: "ada" })
        .catch(() => {});
      await Promise.all([1, 2, 3].map(() => tx.select().from(users)));
    },
    { isolationLevel: "serializable", accessMode: "read write", withConsistentSnapshot: true },
  );
  is(await names(), ["ada", "bob", "eve", "outer"], at("a caught failure keeps the rest"));
  await throws(
    () =>
      db.transaction((tx) => tx.insert(users).values({ name: "no" }), {
        isolationLevel: "read committed",
        accessMode: "read only",
      }),
    /read.only/i,
    at("access mode"),
  );

  await Promise.all(
    [1, 2, 3, 4, 5, 6].map((i) =>
      db
        .transaction(async (tx) => {
          await tx.insert(users).values({ name: `c${i}` });
          await new Promise((resolve) => setTimeout(resolve, 5));
          if (i % 2) throw new Error("odd");
        })
        .catch(() => {}),
    ),
  );
  is(
    await names(),
    ["ada", "bob", "c2", "c4", "c6", "eve", "outer"],
    at("concurrent transactions"),
  );

  if (options.pool) {
    // Each takes the row the other needs next. The server ends one of them, and
    // a statement after that would otherwise be saved on its own.
    const met = [Promise.withResolvers(), Promise.withResolvers()];
    const results = await Promise.allSettled(
      [0, 1].map((me) =>
        db.transaction(async (tx) => {
          const [mine, other] = me === 0 ? ["ada", "bob"] : ["bob", "ada"];
          const touch = (name) => tx.update(users).set({ small: me }).where(eq(users.name, name));
          await touch(mine).finally(() => met[me].resolve());
          await met[1 - me].promise;
          await touch(other).catch(() => {});
          await tx
            .insert(posts)
            .values({ userId: 1, title: "after" })
            .catch(() => {});
        }),
      ),
    );
    const lost = results.filter((r) => r.status === "rejected");
    is(lost.length, 1, at("a caught deadlock is not reported as a commit"));
    ok(/rolled back.*Run the whole/.test(lost[0]?.reason.message), at("and says what to do"));
    is(await db.$count(posts, eq(posts.title, "after")), 1, at("nothing runs outside it"));
    is(client.pending, 0, at("nothing left waiting"));
  } else {
    await throws(
      () => db.transaction(() => db.select().from(users)),
      /inside its own transaction/,
      at("reentry"),
    );
  }
  await client.close();
}

const mode = mariadb ? "planetscale" : "default";
await suite("pool", { pool: { max: 3 } }, mode);
await suite("connection", {}, "planetscale");
await suite("temporal: false", { pool: { max: 2 }, temporal: false }, mode);
await throws(async () => drizzle({}), /takes a MySQL connection/, "not a connection");
await throws(async () => drizzle(admin, { schema }), /needs a mode/, "a schema without a mode");
await admin.execute("DROP DATABASE esrun_drizzle");
await admin.close();
exit(report(mariadb ? "mariadb" : "mysql"));
