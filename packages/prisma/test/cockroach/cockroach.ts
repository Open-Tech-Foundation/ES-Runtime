// Prisma over a real CockroachDB, through the PostgreSQL adapter. Drops and
// creates the database `esrun_prisma` on `COCKROACH_URL`'s server.
import { connect, postgres } from "runtime:db";
import { file } from "runtime:fs";
import { env, exit } from "runtime:process";
import { prismaAdapter } from "../../dist/v7/postgres/index.js";
import { Prisma, PrismaClient } from "../.generated/cockroach/client.ts";
import { is, ok, report, throws } from "../assert.mjs";
import { json, scenarios } from "../postgres/scenarios.ts";

const url = new URL(env.COCKROACH_URL!);
const admin = await connect(url.href, { driver: postgres });
await admin.execute("DROP DATABASE IF EXISTS esrun_prisma CASCADE");
await admin.execute("CREATE DATABASE esrun_prisma");
url.pathname = "/esrun_prisma";
// Beside the bundle, which is in test/.generated.
const fixture = (name: string) => file(new URL(`../cockroach/${name}`, import.meta.url));

const pool = await connect(url.href, { driver: postgres, pool: { max: 4 } });
await pool.executeScript(await fixture("schema.sql").text());
const db = new PrismaClient({ adapter: prismaAdapter(pool) });

// -- the same answers as Prisma's own adapter ----------------------------------

const expected = await fixture("expected.json").json();
const seen = new Set<string>();
// The column types CockroachDB does not have, or Prisma does not offer for it.
const missing = ["money", "monies", "xml", "timetz", "jsons"];
await scenarios(
  db,
  Prisma,
  (name, value) => {
    seen.add(name);
    is(json(value) ?? "null", JSON.stringify(expected[name]), name);
  },
  missing,
);
is([...seen], Object.keys(expected), "every expected result was produced");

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

// Both read before either writes, so one has to be run again.
const read = [Promise.withResolvers<void>(), Promise.withResolvers<void>()];
const conflicts = await Promise.allSettled(
  read.map((mine, i) =>
    db.$transaction(async (tx) => {
      const { visits } = await tx.user.findUniqueOrThrow({ where: { id: 1 } });
      mine.resolve();
      await read[1 - i]!.promise;
      await tx.user.update({ where: { id: 1 }, data: { visits: visits + 1 } });
    }),
  ),
);
const lost = conflicts.filter((r) => r.status === "rejected");
is(lost.length, 1, "one of two conflicting transactions fails");
is((lost[0] as PromiseRejectedResult)?.reason.code, "P2034", "with Prisma's write-conflict code");

await Promise.all(
  Array.from({ length: 8 }, (_, i) =>
    db
      .$transaction(async (tx) => {
        await tx.user.create({ data: { email: `many${i}` } });
        if (i % 2 === 1) throw new Error("odd");
      })
      .catch((e) => is(e.message, "odd", "only its own error")),
  ),
);
is(await count("many"), 4, "8 transactions on 4 connections, half of them rolled back");
ok(pool.size <= 4 && pool.pending === 0, "the pool is whole after them");

await db.$disconnect();
await pool.close();
await admin.execute("DROP DATABASE esrun_prisma CASCADE");
await admin.close();
exit(report("cockroach") === 0 ? 0 : 1);
