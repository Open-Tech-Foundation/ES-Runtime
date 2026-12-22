// Prisma over a real MySQL or MariaDB. Drops and creates the database
// `esrun_prisma` on `MYSQL_URL`'s server.
import { connect, mysql } from "runtime:db";
import { file } from "runtime:fs";
import { env, exit } from "runtime:process";
import { prismaAdapter } from "../../dist/v7/mysql/index.js";
import { Prisma, PrismaClient } from "../.generated/mysql/client.ts";
import { is, ok, report, throws } from "../assert.mjs";
import { json } from "../postgres/scenarios.ts";
import { scenarios } from "./scenarios.ts";

const url = new URL(env.MYSQL_URL!);
const admin = await connect(url.href, { driver: mysql });
await admin.executeScript("DROP DATABASE IF EXISTS esrun_prisma; CREATE DATABASE esrun_prisma");
url.pathname = "/esrun_prisma";
const server = admin.mariadb ? "mariadb" : "mysql";
// Beside the bundle, which is in test/.generated.
const fixture = (name: string) => file(new URL(`../mysql/${name}`, import.meta.url));

const pool = await connect(url.href, { driver: mysql, pool: { max: 4 } });
await pool.executeScript(await fixture("schema.sql").text());

// -- the same answers as Prisma's own adapter ----------------------------------

const db = new PrismaClient({ adapter: prismaAdapter(pool) });
const expected = JSON.parse(
  (await fixture(`expected.${server}.json`).text()).replaceAll(/\boracle\b/g, "esrun_prisma"),
);
const seen = new Set<string>();
await scenarios(db, Prisma, (name, value) => {
  seen.add(name);
  is(json(value) ?? "null", JSON.stringify(expected[name]), `${server}: ${name}`);
});
is([...seen], Object.keys(expected), "every expected result was produced");

const at = new Date("2026-03-04T05:06:07.089Z");
const legacy = await connect(url.href, { driver: mysql, temporal: false });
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
  SELECT ${at} AS t, CAST('01:02:03.5' AS TIME(6)) AS clock, ST_GeomFromText('POINT(1 2)') AS g,
    CAST(NULL AS CHAR) AS nothing, '' AS blank, CAST(18446744073709551615 AS UNSIGNED) AS u`;
is(raw!.clock, new Date("1970-01-01T01:02:03.500Z"), "a time of day");
await throws(
  () => db.$queryRaw`SELECT CAST('-101:02:03' AS TIME) AS t`,
  /not one a DateTime can hold/,
  "a TIME longer than a day",
);
ok(raw!.g instanceof Uint8Array, "a geometry is bytes");
is([raw!.nothing, raw!.blank], [null, ""], "null and empty text");
ok(raw!.u === 18446744073709551615n, "an unsigned bigint");
await pool.withConnection(async (c) => {
  await c.executeScript(`SET SESSION sql_mode = ''; CREATE TABLE zero (d DATETIME, n DATE);
    INSERT INTO zero VALUES ('0000-00-00 00:00:00', '2026-00-00'); SET SESSION sql_mode = DEFAULT`);
});
await throws(() => db.$queryRaw`SELECT d FROM zero`, /not one a DateTime can hold/, "a zero date");
await throws(() => db.$queryRaw`SELECT n FROM zero`, /not one a DateTime can hold/, "a zero month");
await db.$executeRaw`DROP TABLE zero`;

// -- transactions --------------------------------------------------------------

const count = (email: string) => db.user.count({ where: { email: { startsWith: email } } });
const pause = (ms: number) => new Promise((done) => setTimeout(done, ms));

await db.$transaction(async (tx) => {
  await tx.user.create({ data: { email: "kept" } });
  await tx.user.create({ data: { email: "ann@x" } }).catch(() => {});
});
is(await count("kept"), 1, "a caught failure leaves the rest of the transaction");

for (const level of ["ReadUncommitted", "ReadCommitted", "RepeatableRead", "Serializable"]) {
  const run = (tx: any) => tx.user.count();
  const options = { isolationLevel: level as never };
  ok((await db.$transaction(run, options)) > 0, `isolation level ${level}`);
}

// Two transactions take the same two rows in opposite order. The server picks
// one, and rolls all of it back.
await db.$transaction([
  db.tag.create({ data: { id: 501, name: "d1" } }),
  db.tag.create({ data: { id: 502, name: "d2" } }),
]);
const met = [Promise.withResolvers<void>(), Promise.withResolvers<void>()];
const deadlock = (me: 0 | 1, caught: boolean) =>
  db.$transaction(async (tx) => {
    const [first, second] = me === 0 ? [501, 502] : [502, 501];
    try {
      await tx.user.create({ data: { email: `${caught ? "caught" : "thrown"}${me}` } });
      await tx.$executeRaw`UPDATE Tag SET name = ${`${me}a`} WHERE id = ${first}`;
    } finally {
      met[me].resolve();
    }
    await met[1 - me]!.promise;
    const work = tx.$executeRaw`UPDATE Tag SET name = ${`${me}b`} WHERE id = ${second}`;
    if (!caught) return void (await work);
    await work.catch(() => {});
    await tx.user.create({ data: { email: `after${me}` } }).catch(() => {});
  });
let results = await Promise.allSettled([deadlock(0, false), deadlock(1, false)]);
let losers = results.filter((r) => r.status === "rejected");
is(losers.length, 1, "one of two deadlocked transactions fails");
ok(
  /P2034|1213/.test(`${losers[0]?.reason.code} ${losers[0]?.reason.message}`),
  `a deadlock is a write conflict: ${losers[0]?.reason.message}`,
);
is(await count("thrown"), 1, "and saves nothing");

for (const i of [0, 1]) met[i] = Promise.withResolvers<void>();
results = await Promise.allSettled([deadlock(0, true), deadlock(1, true)]);
losers = results.filter((r) => r.status === "rejected");
is(losers.length, 1, "a caught deadlock is not reported as a commit");
ok(/rolled back/.test(losers[0]?.reason.message), "and the error says what happened");
is([await count("caught"), await count("after")], [1, 1], "nothing runs outside it afterwards");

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

await throws(
  () =>
    db.$transaction(
      async (tx) => {
        await tx.user.create({ data: { email: "slow" } });
        await pause(300);
        await tx.user.count();
      },
      { timeout: 100 },
    ),
  /expired transaction|timeout for this transaction/i,
  "a transaction that takes too long",
);
is(await count("slow"), 0, "is rolled back");
ok(pool.size <= 4 && pool.pending === 0, "the pool is whole after it");

// -- a single connection -------------------------------------------------------

const one = await connect(url.href, { driver: mysql });
const single = new PrismaClient({ adapter: prismaAdapter(one) });
await Promise.all([
  single
    .$transaction(async (tx) => {
      await tx.user.create({ data: { email: "single-rolled" } });
      await pause(50);
      throw new Error("undo");
    })
    .catch(() => {}),
  single.user.create({ data: { email: "single-kept" } }),
  single.$transaction((tx) => tx.user.create({ data: { email: "single-too" } })),
]);
is(await count("single"), 2, "others wait for a transaction instead of joining it");
await one.close();

// -- refusals ------------------------------------------------------------------

for (const wrong of [undefined, { backend: "postgres" }]) {
  await throws(() => prismaAdapter(wrong as never), /takes a MySQL connection/, "not MySQL");
}
await db.$disconnect();
ok((await db.tag.count()) > 0, "$disconnect leaves the pool to the program");
await pool.close();
await throws(() => db.tag.count(), /closed/i, "a closed pool");

url.password = "wrong";
await throws(
  () =>
    connect(url.href, { driver: mysql, pool: true }).then((p) =>
      new PrismaClient({ adapter: prismaAdapter(p) }).tag.count(),
    ),
  /Authentication failed|AuthenticationFailed/i,
  "a wrong password, in Prisma's terms",
);

await admin.execute("DROP DATABASE esrun_prisma");
await admin.close();
exit(report(server) === 0 ? 0 : 1);
