// Kysely over a real PostgreSQL or CockroachDB, named by `PG_URL`.
import { connect, postgres } from "runtime:db";
import { env, exit } from "runtime:process";
import { Kysely, sql } from "kysely";
import { jsonArrayFrom } from "kysely/helpers/postgres";
import { Migrator } from "kysely/migration";
import { dialect } from "../dist/v0/postgres.js";
import { is, ok, report, throws } from "./assert.mjs";
import { suite } from "./suite.mjs";

const open = (options) => connect(env.PG_URL, { driver: postgres, ...options });
const probe = await open();
const cockroach = probe.parameters.crdb_version !== undefined;
await probe.close();

const target = {
  returning: true,
  abortsOnFailure: true,
  autoIncrement: (c) => c,
  sleep: "SELECT pg_sleep(5)",
  ...(cockroach ? { noLock: true, migrator: { disableTransactions: true } } : {}),
};
const make = (client) => dialect(client, { migrationLock: !cockroach });
await suite("pool", {
  client: await open({ pool: { max: 3 } }),
  second: () => open({ pool: { max: 3 } }),
  dialect: make,
  target: { ...target, pooled: true },
});
await suite("connection", { client: await open(), second: open, dialect: make, target });

const db = new Kysely({ dialect: dialect(await open({ pool: { max: 2 } })) });
const { rows } = await sql`SELECT now() AS at, 12345678901234567890.5::numeric AS n`.execute(db);
ok(rows[0].at instanceof Temporal.Instant, "values are the driver's own");
is(rows[0].n, "12345678901234567890.5", "numeric keeps its digits");
const range = (eb) => eb.selectFrom(sql`generate_series(1, 2)`.as("n")).select(sql`n`.as("n"));
is(
  await db.selectNoFrom((eb) => jsonArrayFrom(range(eb)).as("list")).execute(),
  [{ list: [{ n: 1 }, { n: 2 }] }],
  "nested JSON is parsed",
);
if (cockroach) {
  const provider = { getMigrations: async () => ({ a: { up: async () => {} } }) };
  const { error } = await new Migrator({ db, provider }).migrateToLatest();
  ok(/migrationLock: false/.test(error?.message), `the lock CockroachDB lacks: ${error?.message}`);
  await sql`DROP TABLE kysely_migration, kysely_migration_lock`.execute(db);
}
await db.destroy();
await throws(async () => dialect({}), /takes a PostgreSQL connection/, "not a connection");
exit(report(cockroach ? "cockroach" : "postgres"));
