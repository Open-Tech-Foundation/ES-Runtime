// Kysely over a real MySQL or MariaDB. Uses a database of its own,
// `esrun_kysely`, on `MYSQL_URL`'s server.
import { connect, mysql } from "runtime:db";
import { env, exit } from "runtime:process";
import { Kysely, sql } from "kysely";
import { dialect } from "../dist/v0/mysql.js";
import { is, ok, report, throws } from "./assert.mjs";
import { suite } from "./suite.mjs";

const url = new URL(env.MYSQL_URL);
const admin = await connect(url.href, { driver: mysql });
await admin.executeScript("DROP DATABASE IF EXISTS esrun_kysely; CREATE DATABASE esrun_kysely");
url.pathname = "/esrun_kysely";
const open = (options) => connect(url.href, { driver: mysql, ...options });

const target = { sleep: "SELECT SLEEP(5)" };
await suite("pool", {
  client: await open({ pool: { max: 3 } }),
  second: () => open({ pool: { max: 3 } }),
  dialect,
  target: { ...target, pooled: true },
});
await suite("connection", { client: await open(), second: open, dialect, target });

// Each takes the row the other needs next. The server ends one of them, and a
// statement after that would otherwise be saved on its own.
const db = new Kysely({ dialect: dialect(await open({ pool: { max: 3 } })) });
await sql`CREATE TABLE ky_lock (id int PRIMARY KEY, v int)`.execute(db);
await sql`INSERT INTO ky_lock VALUES (1, 0), (2, 0)`.execute(db);
const met = [Promise.withResolvers(), Promise.withResolvers()];
const results = await Promise.allSettled(
  [0, 1].map((me) =>
    db.transaction().execute(async (trx) => {
      const touch = (id) =>
        trx.updateTable("ky_lock").set({ v: me }).where("id", "=", id).execute();
      await touch(me + 1).finally(() => met[me].resolve());
      await met[1 - me].promise;
      await touch(2 - me).catch(() => {});
      await trx
        .insertInto("ky_lock")
        .values({ id: 10 + me, v: 0 })
        .execute()
        .catch(() => {});
    }),
  ),
);
const lost = results.filter((r) => r.status === "rejected");
is(lost.length, 1, "a caught deadlock is not reported as a commit");
ok(/abort/i.test(lost[0]?.reason.message), `and says so: ${lost[0]?.reason.message}`);
const after = await db.selectFrom("ky_lock").select("id").where("id", ">=", 10).execute();
is(after.length, 1, "nothing runs outside it");
await db.destroy();

await throws(async () => dialect({}), /takes a MySQL connection/, "not a connection");
await admin.execute("DROP DATABASE esrun_kysely");
const name = admin.mariadb ? "mariadb" : "mysql";
await admin.close();
exit(report(name));
