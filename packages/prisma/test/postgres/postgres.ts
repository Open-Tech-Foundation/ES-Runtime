// Prisma over a real PostgreSQL. Empties the `public` schema of `PG_URL`.
import { connect, postgres } from "runtime:db";
import { file } from "runtime:fs";
import { env, exit } from "runtime:process";
import { prismaAdapter } from "../../dist/v7/postgres/index.js";
import { Prisma, PrismaClient } from "../.generated/postgres/client.ts";
import { is, ok, report, throws } from "../assert.mjs";
import { json, scenarios } from "./scenarios.ts";

const url = env.PG_URL;
// Beside the bundle, which is in test/.generated.
const fixture = (name: string) => file(new URL(`../postgres/${name}`, import.meta.url));

const pool = await connect(url, { driver: postgres, pool: { max: 4 } });
const reset = async () => {
  await pool.executeScript("DROP SCHEMA public CASCADE; CREATE SCHEMA public");
  await pool.executeScript(await fixture("schema.sql").text());
};

// -- the same answers as Prisma's own adapter ----------------------------------

await reset();
const db = new PrismaClient({ adapter: prismaAdapter(pool) });
const expected = await fixture("expected.json").json();
// PostgreSQL names the column, and Prisma's adapter does not pass it on.
expected.null.cause.constraint = { fields: ["name"] };
const seen = new Set<string>();
await scenarios(db, Prisma, (name, value) => {
  seen.add(name);
  is(json(value) ?? "null", JSON.stringify(expected[name]), name);
});
is([...seen], Object.keys(expected), "every expected result was produced");

// -- dates do not depend on the session's time zone ----------------------------

const at = new Date("2026-03-04T05:06:07.089Z");
const zoned = await connect(url, { driver: postgres });
await zoned.execute("SET TIME ZONE 'Asia/Kolkata'");
const abroad = new PrismaClient({ adapter: prismaAdapter(zoned) });
const dates = { ts: at, tstz: at, tstzs: [at], timetz: at };
is(
  json(
    await abroad.everything.create({
      data: { id: 3, ...dates },
      select: { ts: true, tstz: true, tstzs: true },
    }),
  ),
  json({ ts: at, tstz: at, tstzs: [at] }),
  "written and read in another time zone",
);
is(
  json(
    await db.everything.findUnique({
      where: { id: 3 },
      select: { ts: true, tstz: true, tstzs: true },
    }),
  ),
  json({ ts: at, tstz: at, tstzs: [at] }),
  "and read back in UTC",
);
is(await abroad.everything.count({ where: { id: 3, tstz: at } }), 1, "a timestamptz filter");

const legacy = await connect(url, { driver: postgres, temporal: false });
is(
  json(
    await new PrismaClient({ adapter: prismaAdapter(legacy) }).everything.findUnique({
      where: { id: 1 },
    }),
  ),
  json(await db.everything.findUnique({ where: { id: 1 } })),
  "a connection with temporal: false reads the same",
);
await legacy.close();

// -- values only raw SQL returns -----------------------------------------------

const [raw] = await db.$queryRaw<Record<string, unknown>[]>`
  SELECT '-1234.50'::money AS m, '1 day 02:00'::interval AS i, to_tsvector('simple', 'a b') AS v,
    pg_advisory_xact_lock(1) AS nothing, ARRAY[]::text[] AS none, ARRAY['a', NULL, 'NULL'] AS nulls`;
is(String(raw!.m), "-1234.5", "negative money");
is(raw!.i, "P1DT2H", "an interval is text");
is(raw!.v, "'a':1 'b':2", "a type Prisma does not know is text");
is(raw!.nothing, "", "a void function");
is(raw!.none, [], "an empty array");
is(raw!.nulls, ["a", null, "NULL"], "nulls in an array");
is(await db.$queryRaw`SELECT 1 AS n WHERE false`, [], "no rows");

// -- transactions --------------------------------------------------------------

const count = (email: string) => db.user.count({ where: { email: { startsWith: email } } });

await throws(
  () =>
    db.$transaction(async (tx) => {
      await tx.user.create({ data: { email: "lost" } });
      await tx.user.create({ data: { email: "ann@x" } }).catch(() => {});
    }),
  /the transaction was rolled back: a statement in it failed/,
  "a caught failure is not reported as a commit",
);
is(await count("lost"), 0, "and nothing of it is saved");

await Promise.all(
  Array.from({ length: 12 }, (_, i) =>
    db
      .$transaction(async (tx) => {
        await tx.user.create({ data: { email: `many${i}` } });
        if (i % 2 === 1) throw new Error("odd");
      })
      .catch((e) => is(e.message, "odd", "only its own error")),
  ),
);
is(await count("many"), 6, "12 transactions on 4 connections, half of them rolled back");

await db.$transaction(async (tx) => {
  await tx.user.create({ data: { email: "unseen" } });
  is(await count("unseen"), 0, "another connection does not see an open transaction");
});

await throws(
  () =>
    db.$transaction(
      async (tx) => {
        await tx.user.create({ data: { email: "slow" } });
        await new Promise((done) => setTimeout(done, 300));
        await tx.user.count();
      },
      { timeout: 100 },
    ),
  /expired transaction|timeout for this transaction/i,
  "a transaction that takes too long",
);
is(await count("slow"), 0, "is rolled back");

// Every connection is busy, so a fifth transaction gives up waiting. The one it
// asked for arrives later and must be handed back.
const gate = Promise.withResolvers<void>();
const busy = Array.from({ length: 4 }, () =>
  db.$transaction(async (tx) => {
    await tx.user.count();
    await gate.promise;
  }),
);
await new Promise((done) => setTimeout(done, 100));
await throws(
  () => db.$transaction((tx) => tx.user.count(), { maxWait: 50 }),
  /Unable to start a transaction in the given time/,
  "no connection in time",
);
gate.resolve();
await Promise.all(busy);
is(
  (await Promise.all(Array.from({ length: 8 }, () => db.tag.count()))).length,
  8,
  "the pool is whole after it",
);
is(pool.pending, 0, "nobody is left waiting");
ok(pool.size <= 4, "the pool kept to its maximum");

const conflicts = await Promise.allSettled(
  [1, 2].map(() =>
    db.$transaction(
      async (tx) => {
        const { visits } = await tx.user.findUniqueOrThrow({ where: { id: 1 } });
        await new Promise((done) => setTimeout(done, 100));
        await tx.user.update({ where: { id: 1 }, data: { visits: visits + 1 } });
      },
      { isolationLevel: "Serializable" },
    ),
  ),
);
const lost = conflicts.filter((r) => r.status === "rejected");
is(lost.length, 1, "one of two conflicting transactions fails");
is((lost[0] as PromiseRejectedResult).reason.code, "P2034", "with Prisma's write-conflict code");

// A constraint checked at COMMIT.
await pool.executeScript(
  `CREATE TABLE late (id int PRIMARY KEY, ref int REFERENCES late DEFERRABLE INITIALLY DEFERRED)`,
);
await throws(
  () => db.$transaction((tx) => tx.$executeRaw`INSERT INTO late VALUES (1, 99)`),
  /ForeignKeyConstraintViolation/,
  "a COMMIT that fails",
);
is(await db.$queryRaw`SELECT * FROM late`, [], "saves nothing");

// -- a single connection -------------------------------------------------------

await zoned.execute("SET TIME ZONE 'UTC'");
await Promise.all([
  abroad
    .$transaction(async (tx) => {
      await tx.user.create({ data: { email: "single-rolled" } });
      await new Promise((done) => setTimeout(done, 50));
      throw new Error("undo");
    })
    .catch(() => {}),
  abroad.user.create({ data: { email: "single-kept" } }),
  abroad.$transaction((tx) => tx.user.create({ data: { email: "single-too" } })),
]);
is(
  (
    await db.user.findMany({
      where: { email: { startsWith: "single" } },
      orderBy: { email: "asc" },
    })
  ).map((u) => u.email),
  ["single-kept", "single-too"],
  "others wait for a transaction instead of joining it",
);

// -- options and refusals ------------------------------------------------------

await pool.executeScript(
  `CREATE SCHEMA other; CREATE TABLE other."Tag" (LIKE "Tag" INCLUDING ALL)`,
);
const other = new PrismaClient({ adapter: prismaAdapter(pool, { schema: "other" }) });
is(await other.tag.count(), 0, "the schema option");
await pool.executeScript("DROP SCHEMA other CASCADE");

await throws(
  () => prismaAdapter({ backend: "sqlite" } as never),
  /takes a PostgreSQL connection/,
  "another backend",
);
await throws(
  () => prismaAdapter(undefined as never),
  /takes a PostgreSQL connection/,
  "no connection",
);

await db.$disconnect();
is((await db.tag.count()) > 0, true, "$disconnect leaves the pool to the program");

await pool
  .withConnection(async (connection) => {
    await zoned.execute("SELECT pg_terminate_backend($1)", [
      (await (await connection.query("SELECT pg_backend_pid() AS pid")).first())!.pid as number,
    ]);
  })
  .catch(() => {});
is(
  (await db.tag.count().catch(() => db.tag.count())) > 0,
  true,
  "recovers from a dropped connection",
);

await zoned.close();
await pool.close();
await throws(() => db.tag.count(), /closed/i, "a closed pool");
exit(report("postgres") === 0 ? 0 : 1);
