import { connect, postgres } from "runtime:db";
import { env, exit } from "runtime:process";
import { eq, relations, sql } from "drizzle-orm";
import {
  bigint,
  boolean,
  date,
  integer,
  interval,
  json,
  jsonb,
  numeric,
  pgTable,
  serial,
  text,
  time,
  timestamp,
  uuid,
} from "drizzle-orm/pg-core";
import { drizzle } from "../dist/v0/postgres/index.js";
import { migrate } from "../dist/v0/postgres/migrator.js";
import { is, ok, report, throws } from "./assert.mjs";

const users = pgTable("dz_users", {
  id: serial().primaryKey(),
  name: text().notNull().unique(),
  active: boolean().default(true),
  at: timestamp({ withTimezone: true }).defaultNow(),
  local: timestamp(),
  atText: timestamp({ withTimezone: true, mode: "string" }),
  day: date(),
  clock: time(),
  gap: interval(),
  big: bigint({ mode: "bigint" }),
  price: numeric(),
  meta: jsonb(),
  plain: json(),
  tags: text().array(),
  times: timestamp({ withTimezone: true }).array(),
  key: uuid().defaultRandom(),
});
const posts = pgTable("dz_posts", {
  id: serial().primaryKey(),
  userId: integer().references(() => users.id),
  title: text(),
});
const usersRelations = relations(users, ({ many }) => ({ posts: many(posts) }));
const postsRelations = relations(posts, ({ one }) => ({
  user: one(users, { fields: [posts.userId], references: [users.id] }),
}));
const schema = { users, posts, usersRelations, postsRelations };

const DDL = `DROP TABLE IF EXISTS dz_posts, dz_users;
  CREATE TABLE dz_users (id serial PRIMARY KEY, name text NOT NULL UNIQUE, active boolean DEFAULT true,
    at timestamptz DEFAULT now(), local timestamp, "atText" timestamptz, day date, clock time,
    gap interval, big bigint, price numeric, meta jsonb, plain json, tags text[], times timestamptz[],
    key uuid DEFAULT gen_random_uuid());
  CREATE TABLE dz_posts (id serial PRIMARY KEY, "userId" int REFERENCES dz_users(id), title text)`;

async function suite(label, options) {
  const client = await connect(env.PG_URL, { driver: postgres, ...options });
  const cockroach = await client.withConnection(async (c) => {
    const { crdb_version } = c.parameters;
    // Its serial is a large random-looking number unless it is asked for this.
    if (crdb_version) await c.execute("SET serial_normalization = 'sql_sequence'");
    for (const statement of DDL.split(";")) await c.executeScript(statement);
    return crdb_version !== undefined;
  });
  const db = drizzle(client, { schema });
  const at = (what) => `${label}: ${what}`;
  const names = async () => (await db.select({ n: users.name }).from(users)).map((r) => r.n).sort();

  const when = new Date("2026-01-02T03:04:05.678Z");
  const [row] = await db
    .insert(users)
    .values({
      name: "ada",
      at: when,
      local: when,
      atText: "2026-01-02T03:04:05.678Z",
      day: "2026-01-02",
      clock: "10:20:30",
      gap: "1 day",
      big: 9007199254740993n,
      price: "1.50",
      meta: { x: [1] },
      plain: "123",
      tags: ["a", "b,c"],
      times: [when],
    })
    .returning();
  ok(row.at instanceof Date && row.at.getTime() === when.getTime(), at("timestamptz is a Date"));
  ok(row.local instanceof Date && row.local.getTime() === when.getTime(), at("so is timestamp"));
  is(row.atText, "2026-01-02 03:04:05.678+00", at("string mode"));
  is([row.day, row.clock], ["2026-01-02", "10:20:30"], at("date and time"));
  ok(typeof row.gap === "string", at("interval is text"));
  ok(row.big === 9007199254740993n && row.price === "1.50", at("bigint and numeric keep digits"));
  is(row.meta, { x: [1] }, at("jsonb"));
  ok(row.plain === "123", at("a JSON string that looks like a number stays a string"));
  is(row.tags, ["a", "b,c"], at("text[]"));
  ok(
    row.times[0] instanceof Date && row.times[0].getTime() === when.getTime(),
    at("timestamptz[]"),
  );
  const kind = await db.execute(sql`SELECT jsonb_typeof(meta) AS k FROM dz_users`);
  is(kind, { rows: [{ k: "object" }], rowCount: 1 }, at("jsonb is stored as a document"));

  is(
    await db.insert(users).values([{ name: "bob" }, { name: "eve" }]),
    { rows: [], rowCount: 2 },
    at("a write's count"),
  );
  is(
    (await db.update(users).set({ active: false }).where(eq(users.name, "eve"))).rowCount,
    1,
    at("an update's"),
  );
  is(
    (await db.execute(sql`SET application_name = 'x'`)).rowCount,
    null,
    at("raw SQL without columns"),
  );
  await db.insert(posts).values({ userId: 1, title: "hi" });
  const found = await db.query.users.findFirst({
    columns: { name: true, at: true },
    with: { posts: true },
  });
  is(
    [found.name, found.at.getTime(), found.posts],
    ["ada", when.getTime(), [{ id: 1, userId: 1, title: "hi" }]],
    at("relational"),
  );
  is(await db.$count(users), 3, at("$count"));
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
      const { rows } = await tx.execute(sql`SHOW transaction_isolation`);
      is(rows[0].transaction_isolation, "serializable", at("isolation level"));
      await tx.insert(users).values({ name: "outer" });
      // The failure stays inside the savepoint, so the outer work survives it.
      await throws(
        () => tx.transaction((inner) => inner.insert(users).values({ name: "ada" })),
        /UNIQUE/,
        at("nested"),
      );
      await Promise.all([1, 2, 3].map(() => tx.select().from(users)));
    },
    { isolationLevel: "serializable", accessMode: "read write", deferrable: false },
  );
  is(await names(), ["ada", "bob", "eve", "outer"], at("what was kept"));

  await throws(
    () =>
      db.transaction(async (tx) => {
        await tx.insert(users).values({ name: "lost" });
        await tx
          .insert(users)
          .values({ name: "ada" })
          .catch(() => {});
      }),
    /was rolled back: a statement in it failed/,
    at("an aborted transaction does not pass as committed"),
  );

  // Refused here, before the server saw it: the transaction is still good.
  await db.transaction(async (tx) => {
    await tx.execute(sql`SELECT ${Symbol("no")}`).catch(() => {});
    await tx.execute(sql`SELECT 1`);
  });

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

  let leaked;
  await db.transaction(async (tx) => {
    leaked = tx;
  });
  await throws(() => leaked.select().from(users), /already finished/, at("a tx kept past its end"));
  if (options.pool) {
    is(
      (await db.transaction(() => db.select().from(users))).length,
      7,
      at("db inside a tx is another connection"),
    );
    is(client.pending, 0, at("nothing left waiting"));
  } else {
    await throws(
      () => db.transaction(() => db.select().from(users)),
      /inside its own transaction/,
      at("reentry"),
    );
  }
  if (cockroach) {
    await throws(
      () => migrate(db, { migrationsFolder: new URL("./cockroach-migrations", import.meta.url) }),
      /drizzle-kit migrate/,
      at("migrate() refuses CockroachDB"),
    );
  }
  await client.withConnection((c) => c.executeScript("DROP TABLE dz_posts, dz_users"));
  await client.close();
}

await suite("pool", { pool: { max: 3 } });
await suite("connection", {});
await suite("temporal: false", { pool: { max: 2 }, temporal: false });
await throws(async () => drizzle({}), /takes a PostgreSQL connection/, "not a connection");
exit(report("postgres"));
