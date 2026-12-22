import { connect, sqlite } from "runtime:db";
import { exit } from "runtime:process";
import { Kysely } from "kysely";
import { dialect } from "../dist/v0/sqlite.js";
import { report, throws } from "./assert.mjs";
import { suite } from "./suite.mjs";

const open = () => connect("sqlite::memory:", { driver: sqlite });
await suite("sqlite", { client: await open(), dialect, target: { returning: true } });

const connection = await open();
const db = new Kysely({ dialect: dialect(connection) });
await throws(
  () =>
    db
      .transaction()
      .setIsolationLevel("read committed")
      .execute(async () => {}),
  /always serializable/,
  "an isolation level SQLite lacks",
);
await db.destroy();

for (const wrong of [undefined, { backend: "postgres" }, { backend: "sqlite", pending: 0 }]) {
  await throws(async () => dialect(wrong), /single SQLite connection/, "not one connection");
}
exit(report("sqlite"));
