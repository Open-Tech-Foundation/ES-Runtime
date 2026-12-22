// Behind a connection pooler in transaction mode, which gives each transaction
// whichever server session is free (D293). Run by pooler.sh, which starts two
// PgBouncers: PG_POOLER_URL does not track prepared statements, as poolers
// before PgBouncer 1.21 did not, and PG_TRACKING_POOLER_URL does.
import { connect, sql } from "runtime:db";
import { env, exit } from "runtime:process";
import { driver as postgres } from "../dist/index.js";
import { is, ok, report } from "./assert.mjs";

const CLIENTS = 12;
const ROUNDS = 40;

/** Every client sends a text of its own, so another number is another client's query. */
async function mixed(url, options) {
  const clients = await Promise.all(
    Array.from({ length: CLIENTS }, () => connect(url, { driver: postgres, ...options })),
  );
  const seen = { right: 0, wrong: 0, failed: 0 };
  for (let round = 0; round < ROUNDS; round++) {
    await Promise.all(
      clients.map(async (client, i) => {
        try {
          const row = await (
            await client.query(`SELECT ${i} AS who, $1::int AS n`, [round])
          ).first();
          if (row.who === i && row.n === round) seen.right++;
          else seen.wrong++;
        } catch {
          seen.failed++;
        }
      }),
    );
  }
  for (const client of clients) await client.close();
  return seen;
}

const all = { right: CLIENTS * ROUNDS, wrong: 0, failed: 0 };
for (const [name, url] of [
  ["plain pooler", env.PG_POOLER_URL],
  ["tracking pooler", env.PG_TRACKING_POOLER_URL],
]) {
  is(
    await mixed(url, { preparedStatementCacheSize: 0 }),
    all,
    `${name}: no cache, every query is its own`,
  );
  is(await mixed(url, {}), all, `${name}: default cache, every query is its own`);

  const pool = await connect(url, {
    driver: postgres,
    pool: { max: 12 },
    preparedStatementCacheSize: 0,
  });
  await pool.execute("DROP TABLE IF EXISTS pooled");
  await pool.execute("CREATE TABLE pooled (id int PRIMARY KEY, note text)");
  const outcomes = await Promise.allSettled(
    Array.from({ length: 40 }, (_, i) =>
      pool.transaction(async (tx) => {
        await tx.execute(sql`INSERT INTO pooled VALUES (${i}, ${`n${i}`})`);
        const row = await (await tx.query(sql`SELECT note FROM pooled WHERE id = ${i}`)).first();
        if (row.note !== `n${i}`) throw new Error(`read ${row.note}`);
        if (i % 4 === 0) throw new Error("roll back");
      }),
    ),
  );
  is(
    outcomes.filter((o) => o.status === "fulfilled").length,
    30,
    `${name}: transactions keep one session`,
  );
  const kept = await (await pool.query("SELECT count(*)::int AS n FROM pooled")).first();
  is(kept.n, 30, `${name}: and roll back`);
  // More than one batch, so the session is held while the rows are read.
  const rows = await (
    await pool.query("SELECT i, repeat('x', 100) AS pad FROM generate_series(1, 20000) i")
  ).toArray();
  ok(rows.length === 20000 && rows[19999].i === 20000, `${name}: a long result arrives whole`);
  await pool.execute("DROP TABLE pooled");
  await pool.close();
}
if (report("pooler") > 0) exit(1);
