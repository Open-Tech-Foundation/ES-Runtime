// Prisma over `runtime:db`'s SQLite.
import { connect, sqlite } from "runtime:db";
import { file } from "runtime:fs";
import { exit } from "runtime:process";
import { prismaAdapter } from "../../dist/v7/sqlite/index.js";
import { Prisma, PrismaClient } from "../.generated/sqlite/client.ts";
import { is, report, throws } from "../assert.mjs";

const connection = await connect("sqlite::memory:", { driver: sqlite });
// Beside the bundle, which is in test/.generated.
await connection.executeScript(await file(new URL("../sqlite/schema.sql", import.meta.url)).text());
const db = new PrismaClient({ adapter: prismaAdapter(connection) });
const at = new Date("2026-03-04T05:06:07.089Z");

const code = async (work: Promise<unknown>) => {
  try {
    await work;
    return "resolved";
  } catch (error) {
    const { code, message } = error as { code?: string; message: string };
    return `${code} ${message.split("\n").at(-1)}`;
  }
};

// -- queries -------------------------------------------------------------------

const ann = await db.user.create({
  data: {
    email: "ann@x",
    name: "Ann",
    created: at,
    posts: { create: [{ title: "one", tags: { create: [{ name: "js" }] } }, { title: "two" }] },
  },
  include: { posts: { include: { tags: true } } },
});
is(
  ann,
  {
    id: 1,
    email: "ann@x",
    name: "Ann",
    visits: 0,
    created: at,
    posts: [
      { id: 1, title: "one", authorId: 1, tags: [{ id: 1, name: "js" }] },
      { id: 2, title: "two", authorId: 1, tags: [] },
    ],
  },
  "nested create",
);
is(
  await db.user.createMany({ data: [{ email: "bob@x" }, { email: "cat@x", visits: 5 }] }),
  { count: 2 },
  "createMany",
);
is(
  await db.tag.createManyAndReturn({ data: [{ name: "a" }] }),
  [{ id: 2, name: "a" }],
  "createManyAndReturn",
);
is(
  await db.user.findMany({
    where: { email: { contains: "@x" }, visits: { in: [0, 5] } },
    orderBy: [{ visits: "desc" }, { email: "asc" }],
    skip: 1,
    take: 2,
    select: { email: true, _count: { select: { posts: true } } },
  }),
  [
    { email: "ann@x", _count: { posts: 2 } },
    { email: "bob@x", _count: { posts: 0 } },
  ],
  "filter, order, page and count",
);
is(
  await db.post.findMany({
    where: { tags: { some: { name: "js" } }, author: { name: "Ann" } },
    select: { title: true },
  }),
  [{ title: "one" }],
  "relation filters",
);
is(
  (await db.user.update({ where: { id: 2 }, data: { visits: { increment: 3 } } })).visits,
  3,
  "increment",
);
is(
  await db.user.updateMany({ where: { visits: { gt: 1 } }, data: { name: "busy" } }),
  { count: 2 },
  "updateMany",
);
is(
  (
    await db.user.upsert({
      where: { email: "bob@x" },
      update: { visits: 9 },
      create: { email: "bob@x" },
    })
  ).visits,
  9,
  "upsert",
);
is(
  await db.user.aggregate({
    _sum: { visits: true },
    _avg: { visits: true },
    _max: { created: true },
    where: { id: 1 },
  }),
  { _sum: { visits: 0 }, _avg: { visits: 0 }, _max: { created: at } },
  "aggregate",
);
is(
  await db.user.groupBy({ by: ["name"], _count: true, orderBy: { name: "asc" } }),
  [
    { _count: 1, name: "Ann" },
    { _count: 2, name: "busy" },
  ],
  "groupBy",
);

// -- values --------------------------------------------------------------------

const everything = {
  bool: true,
  int: -7,
  float: 0.5,
  dec: "12.5",
  string: "it's ü",
  json: { a: [1, "x", null] },
  date: at,
};
await db.everything.create({
  data: { id: 1, ...everything, big: 9007199254740993n, bytes: new Uint8Array([0, 1, 255]) },
});
const stored = (await db.everything.findUnique({ where: { id: 1 } }))!;
is(stored.big === 9007199254740993n, true, "a BigInt beyond a number");
is([...stored.bytes!], [0, 1, 255], "bytes");
is(stored.bytes instanceof Uint8Array, true, "bytes are a Uint8Array");
is(
  stored.made instanceof Date && Math.abs(Date.now() - +stored.made) < 60_000,
  true,
  "CURRENT_TIMESTAMP is read as UTC",
);
is(
  { ...stored, big: 0, bytes: 0, made: 0 },
  {
    id: 1,
    bool: true,
    int: -7,
    big: 0,
    float: 0.5,
    dec: "12.5",
    string: "it's ü",
    json: { a: [1, "x", null] },
    bytes: 0,
    date: at,
    made: 0,
  },
  "the other types",
);
await db.everything.create({ data: { id: 2, big: 5n, float: 3, bool: false } });
const small = (await db.everything.findUnique({ where: { id: 2 } }))!;
is(
  [small.big === 5n, small.float, small.bool, small.dec, small.json, small.date],
  [true, 3, false, null, null, null],
  "small values and nulls",
);
is(
  await db.everything.count({
    where: {
      big: 9007199254740993n,
      date: at,
      bool: true,
      dec: "12.5",
      bytes: new Uint8Array([0, 1, 255]),
    },
  }),
  1,
  "filters by type",
);
is(
  await db.everything.count({ where: { json: { equals: Prisma.DbNull } } }),
  1,
  "a JSON null filter",
);

const raw = await db.$queryRaw<
  Record<string, unknown>[]
>`SELECT count(*) AS n, ${"a"} AS s, 1.5 AS f, x'01' AS b, NULL AS z, max(big) AS big FROM "Everything"`;
is(raw.length, 1, "queryRaw");
is(
  [
    Number(raw[0]!.n),
    raw[0]!.s,
    raw[0]!.f,
    [...(raw[0]!.b as Uint8Array)],
    raw[0]!.z,
    String(raw[0]!.big),
  ],
  [2, "a", 1.5, [1], null, "9007199254740993"],
  "raw values",
);
is(await db.$queryRaw`SELECT 1 AS n WHERE 0`, [], "no rows");
is(await db.$executeRaw`UPDATE "User" SET visits = 1 WHERE id < ${3}`, 2, "executeRaw");

// -- dates written by Prisma's older engine ------------------------------------

await connection.execute(`UPDATE "Everything" SET date = ? WHERE id = 1`, [+at]);
is((await db.everything.findUnique({ where: { id: 1 } }))!.date, at, "milliseconds are read");
const old = new PrismaClient({
  adapter: prismaAdapter(connection, { timestampFormat: "unixepoch-ms" }),
});
await old.everything.update({ where: { id: 2 }, data: { date: at } });
is(
  (await (await connection.query(`SELECT date FROM "Everything" WHERE id = 2`)).first())!.date,
  +at,
  "and written on request",
);
is(await old.everything.count({ where: { date: at } }), 2, "and filtered by");

// -- errors --------------------------------------------------------------------

is(
  await code(db.user.create({ data: { email: "ann@x" } })),
  "P2002 Unique constraint failed on the fields: (`email`)",
  "unique",
);
is(
  await code(db.post.create({ data: { title: "one", authorId: 1 } })),
  "P2002 Unique constraint failed on the fields: (`authorId`, `title`)",
  "compound unique",
);
is(
  (await code(db.post.create({ data: { title: "x", authorId: 99 } }))).slice(0, 5),
  "P2003",
  "foreign key",
);
is(
  (await code(db.user.delete({ where: { id: 1 } }))).slice(0, 5),
  "P2003",
  "a row that is still referenced",
);
is(
  (await code(db.user.update({ where: { id: 99 }, data: { name: "x" } }))).slice(0, 5),
  "P2025",
  "not found",
);
is(
  (await code(db.$executeRaw`INSERT INTO "Tag" (name) VALUES (NULL)`)).slice(0, 5),
  "P2010",
  "null",
);
is((await code(db.$queryRaw`SELEC 1`)).slice(0, 5), "P2010", "syntax");
await connection.execute(`ALTER TABLE "Tag" RENAME TO "Gone"`);
is(
  await code(db.tag.count()),
  "P2021 The table `main.Tag` does not exist in the current database.",
  "no table",
);
await connection.execute(`ALTER TABLE "Gone" RENAME TO "Tag"`);

// -- transactions --------------------------------------------------------------

const count = () => db.user.count();
is(await count(), 3, "before");
await db.$transaction(async (tx) => {
  await Promise.all([1, 2].map((n) => tx.user.create({ data: { email: `t${n}` } })));
});
is(await count(), 5, "commit");
is(
  await code(
    db.$transaction(async (tx) => {
      await tx.user.create({ data: { email: "gone" } });
      throw new Error("no");
    }),
  ),
  "undefined no",
  "a rollback gives the caller's error",
);
is(await count(), 5, "rollback");
is(
  (
    await code(
      db.$transaction([
        db.user.create({ data: { email: "gone" } }),
        db.user.create({ data: { email: "ann@x" } }),
      ]),
    )
  ).slice(0, 5),
  "P2002",
  "a batch fails whole",
);
is(await count(), 5, "and saves nothing");
await db.$transaction(async (tx) => {
  await tx.user.create({ data: { email: "kept" } });
  await tx.user.create({ data: { email: "ann@x" } }).catch(() => {});
});
is(await count(), 6, "SQLite commits around a caught failure");

await Promise.all([
  db
    .$transaction(async (tx) => {
      await tx.user.create({ data: { email: "rolled" } });
      await new Promise((done) => setTimeout(done, 50));
      throw new Error("undo");
    })
    .catch(() => {}),
  db.user.create({ data: { email: "beside" } }),
  old.user.create({ data: { email: "another client" } }),
  db.$transaction((tx) => tx.user.create({ data: { email: "next" } })),
]);
is(await count(), 9, "others wait for a transaction instead of joining it");

await db.$transaction((tx) => tx.user.count(), { isolationLevel: "Serializable" });
await throws(
  () => db.$transaction((tx) => tx.user.count(), { isolationLevel: "ReadCommitted" as never }),
  /READ COMMITTED/,
  "an isolation level SQLite lacks",
);
await throws(
  () =>
    db.$transaction(
      async () => {
        await db.user.count();
      },
      { timeout: 100 },
    ),
  /expired transaction|timeout for this transaction|already closed/i,
  "waiting for itself ends at the timeout",
);
is(await count(), 9, "and the connection is free again");

// -- refusals ------------------------------------------------------------------

const pool = await connect("sqlite:./test/.generated/pool.db", { driver: sqlite, pool: true });
await throws(() => prismaAdapter(pool as never), /not a pool/, "a pool");
await pool.close();
await throws(
  () => prismaAdapter({ backend: "postgres" } as never),
  /single SQLite connection/,
  "another backend",
);
await throws(
  () => prismaAdapter(connection, { timestampFormat: "x" as never }),
  /timestampFormat must be/,
  "an unknown option",
);
await db.$disconnect();
is(await count(), 9, "$disconnect leaves the connection to the program");
await connection.close();
await throws(count, /closed/i, "a closed connection");
exit(report("sqlite") === 0 ? 0 : 1);
