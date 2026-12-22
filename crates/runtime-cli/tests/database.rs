//! End-to-end tests for `runtime:db` (DECISIONS.md D56).
//!
//! These drive the real `esrun` binary, so each one exercises the whole path:
//! the JS module, the parameter buffer, the op boundary and its capability
//! gates, the jailed VFS, and the engine writing real files.

use std::path::PathBuf;
use std::process::{Command, Output};

mod common;

fn dir(name: &str) -> PathBuf {
    let path = common::tmpdir().join(format!("db-{name}"));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create temp dir");
    path
}

fn esrun() -> Command {
    let mut command = Command::new(common::esrun_bin());
    // Run *from* the directory these fixtures are written into: the sandbox is
    // the working directory (D79), so a program is run from where it lives.
    command.current_dir(common::tmpdir());
    command
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Runs `source` in its own directory, so each test gets its own database and
/// its own jail.
///
/// Empty `flags` means the grants a file-backed SQLite database needs — esrun
/// grants nothing on its own (D65), and a `sqlite:` URL is a file. That is
/// fixture, not subject: the tests here are about `runtime:db`, and the ones
/// that *are* about the capability gate name their own flags.
fn run(name: &str, source: &str, flags: &[&str]) -> Output {
    let base = dir(name);
    let app = base.join("app.mjs");
    std::fs::write(&app, source).expect("write module");
    let grants: &[&str] = if flags.is_empty() {
        &["--allow-read", "--allow-write"]
    } else {
        flags
    };
    esrun()
        .current_dir(&base)
        .args(grants)
        .arg("app.mjs")
        .output()
        .unwrap()
}

#[test]
fn a_database_round_trips_every_value_kind() {
    let out = run(
        "values",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        await db.execute("CREATE TABLE t (i INTEGER, r REAL, s TEXT, b BLOB, n INTEGER)");
        await db.execute("INSERT INTO t VALUES (?, ?, ?, ?, ?)",
          [7, 1.5, "hi", new Uint8Array([1, 2]), null]);
        const row = await (await db.query("SELECT i, r, s, b, n FROM t")).first();
        console.log(row.i, row.r, row.s, [...row.b].join("-"), row.n);
        console.log(JSON.stringify(row));
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let lines: Vec<_> = stdout(&out).lines().map(str::to_string).collect();
    assert_eq!(lines[0], "7 1.5 hi 1-2 null");
    // Columns are enumerable, so a row serializes without a conversion step.
    assert_eq!(
        lines[1],
        r#"{"i":7,"r":1.5,"s":"hi","b":{"0":1,"1":2},"n":null}"#
    );
}

/// A 64-bit id does not fit a JS number. It crosses as eight bytes in both
/// directions and comes back as a bigint rather than as a rounded double —
/// which is the whole reason parameters are a buffer and not a value array.
#[test]
fn an_integer_too_large_for_a_number_survives_the_round_trip() {
    let out = run(
        "bigint",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        await db.execute("CREATE TABLE t (id INTEGER PRIMARY KEY)");
        await db.execute("INSERT INTO t VALUES (?)", [9007199254740993n]);
        const row = await (await db.query("SELECT id FROM t")).first();
        console.log(typeof row.id, row.id.toString());
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "bigint 9007199254740993");
}

/// An integer is read as two 32-bit halves when it fits in a number, and as a
/// BigInt only when it does not. The edges are where the two paths meet: the
/// safe range's own ends, one past each, and the halves' sign boundaries.
#[test]
fn an_integer_is_a_number_exactly_when_a_number_holds_it() {
    let out = run(
        "int-edges",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite::memory:", { driver: sqlite });
        await db.execute("CREATE TABLE t (i INTEGER, v INTEGER)");
        const values = [
          0n, 1n, -1n, 4294967295n, 4294967296n, -4294967296n, -4294967297n,
          9007199254740991n, -9007199254740991n, 9007199254740992n, -9007199254740992n,
          9223372036854775807n, -9223372036854775808n,
        ];
        for (const [i, v] of values.entries()) await db.execute("INSERT INTO t VALUES (?, ?)", [i, v]);
        for (const row of await (await db.query("SELECT v FROM t ORDER BY i")).toArray()) {
          console.log(typeof row.v, String(row.v));
        }
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "number 0\nnumber 1\nnumber -1\nnumber 4294967295\nnumber 4294967296\n\
         number -4294967296\nnumber -4294967297\nnumber 9007199254740991\n\
         number -9007199254740991\nbigint 9007199254740992\nbigint -9007199254740992\n\
         bigint 9223372036854775807\nbigint -9223372036854775808"
    );
}

/// `toArray()` takes whole batches and `for await` takes one row at a time;
/// both must see every row of a result spanning several batches, and a loop
/// that throws must close the cursor exactly as one that breaks does.
#[test]
fn every_way_of_reading_a_result_sees_the_same_rows_and_closes_it() {
    let out = run(
        "read-paths",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        await db.execute("CREATE TABLE t (a INTEGER, pad TEXT)");
        await db.transaction(async (tx) => {
          for (let i = 0; i < 3000; i++) {
            await tx.execute("INSERT INTO t VALUES (?, ?)", [i, "x".repeat(100)]);
          }
        });
        const all = await (await db.query("SELECT a, pad FROM t ORDER BY a")).toArray();
        let iterated = 0, inOrder = true;
        for await (const row of await db.query("SELECT a, pad FROM t ORDER BY a")) {
          if (row.a !== iterated++) inOrder = false;
        }
        let thrown = null;
        try {
          for await (const row of await db.query("SELECT a FROM t")) {
            if (row.a === 10) throw new Error("stop");
          }
        } catch (e) {
          thrown = e.message;
        }
        const first = await (await db.query("SELECT a FROM t ORDER BY a DESC")).first();
        const after = await (await db.query("SELECT count(*) AS n FROM t")).first();
        console.log(all.length, all[2999].a, iterated, inOrder, thrown, first.a, after.n);
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "3000 2999 3000 true stop 2999 3000");
}

#[test]
fn the_sql_tag_binds_every_interpolation_as_a_parameter() {
    let out = run(
        "sql-tag",
        r#"
        import { connect, sqlite, sql } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        await db.execute("CREATE TABLE t (name TEXT)");
        // The classic injection: as a parameter it is a name, not syntax.
        const hostile = "'); DROP TABLE t; --";
        await db.execute(sql`INSERT INTO t VALUES (${hostile})`);
        const row = await (await db.query(sql`SELECT name FROM t WHERE name = ${hostile}`)).first();
        console.log(row.name === hostile, (await (await db.query("SELECT count(*) AS n FROM t")).first()).n);
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "true 1");
}

#[test]
fn parameters_bind_by_position_and_by_name() {
    let out = run(
        "params",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        await db.execute("CREATE TABLE t (a INTEGER, b TEXT)");
        await db.execute("INSERT INTO t VALUES (:a, :b)", { a: 1, b: "one" });
        await db.execute("INSERT INTO t VALUES (?, ?)", [2, "two"]);
        for await (const row of await db.query("SELECT b FROM t ORDER BY a")) console.log(row.b);
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "one\ntwo");
}

/// The result set is pulled a batch at a time, so a table far larger than a
/// batch streams through at the cost of one — and stopping early is ordinary
/// code, not an error.
#[test]
fn a_result_set_streams_and_can_be_abandoned() {
    let out = run(
        "streaming",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        await db.execute("CREATE TABLE t (a INTEGER, pad TEXT)");
        await db.transaction(async (tx) => {
          for (let i = 0; i < 5000; i++) {
            await tx.execute("INSERT INTO t VALUES (?, ?)", [i, "x".repeat(200)]);
          }
        });
        let all = 0;
        for await (const _ of await db.query("SELECT a, pad FROM t")) all++;
        let some = 0;
        for await (const _ of await db.query("SELECT a, pad FROM t")) { if (++some === 3) break; }
        // The abandoned cursor is closed on the way out, so the connection is
        // still usable for the next statement.
        const after = await (await db.query("SELECT count(*) AS n FROM t")).first();
        console.log(all, some, after.n);
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "5000 3 5000");
}

#[test]
fn a_transaction_commits_or_rolls_back_and_nests_by_savepoint() {
    let out = run(
        "transactions",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        await db.execute("CREATE TABLE t (a INTEGER)");
        await db.transaction(async (tx) => { await tx.execute("INSERT INTO t VALUES (1)"); });
        try {
          await db.transaction(async (tx) => {
            await tx.execute("INSERT INTO t VALUES (2)");
            throw new Error("no");
          });
        } catch {}
        // A nested transaction becomes a savepoint: the inner one rolls back
        // without taking the outer one with it.
        await db.transaction(async (tx) => {
          await tx.execute("INSERT INTO t VALUES (3)");
          try {
            await tx.transaction(async (inner) => {
              await inner.execute("INSERT INTO t VALUES (4)");
              throw new Error("no");
            });
          } catch {}
        });
        const rows = await (await db.query("SELECT a FROM t ORDER BY a")).toArray();
        console.log(rows.map((r) => r.a).join(","));
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "1,3");
}

/// A denied capability stays a denied capability. Classifying it as a database
/// error would mean an application testing `ERR_CAPABILITY_DENIED` had to know
/// that this particular call went through a database.
#[test]
fn opening_a_database_is_gated_like_a_file() {
    let source = r#"
        import { connect, sqlite } from "runtime:db";
        const report = async (label, fn) => {
          try { await fn(); console.log(`${label}: ok`); }
          catch (e) { console.log(`${label}: ${e.code}`); }
        };
        await report("write", async () => {
          const db = await connect("sqlite:./app.db", { driver: sqlite });
          await db.execute("CREATE TABLE IF NOT EXISTS t (a INTEGER)");
          await db.close();
        });
        await report("read", async () => {
          const db = await connect("sqlite:./app.db", { driver: sqlite, readOnly: true });
          await (await db.query("SELECT count(*) AS n FROM t")).first();
          await db.close();
        });
    "#;

    let granted = run("caps-granted", source, &[]);
    assert!(granted.status.success(), "stderr: {}", stderr(&granted));
    assert_eq!(stdout(&granted).trim(), "write: ok\nread: ok");

    // The database exists now; a read-only grant may open it and may not write.
    let base = dir("caps-read");
    std::fs::write(base.join("app.mjs"), source).unwrap();
    let seed = esrun()
        .current_dir(&base)
        .args(["--allow-read", "--allow-write"])
        .arg("app.mjs")
        .output()
        .unwrap();
    assert!(seed.status.success(), "stderr: {}", stderr(&seed));
    let read_only = esrun()
        .current_dir(&base)
        .args(["--deny-all", "--allow-read"])
        .arg("app.mjs")
        .output()
        .unwrap();
    assert_eq!(
        stdout(&read_only).trim(),
        "write: ERR_CAPABILITY_DENIED\nread: ok"
    );

    let nothing = esrun()
        .current_dir(&base)
        .arg("--deny-all")
        .arg("app.mjs")
        .output()
        .unwrap();
    assert_eq!(
        stdout(&nothing).trim(),
        "write: ERR_CAPABILITY_DENIED\nread: ERR_CAPABILITY_DENIED"
    );
}

/// A crossing costs about the same whatever it carries, so a loop that crosses
/// once per row spends its time on the boundary rather than in the database.
/// `executeMany` crosses once and prepares once.
#[test]
fn execute_many_crosses_once_and_is_all_or_nothing() {
    let out = run(
        "execute-many",
        r#"
        import { connect, sqlite, sql, DbErrorCode } from "runtime:db";
        const db = await connect("sqlite::memory:", { driver: sqlite });
        await db.execute("CREATE TABLE t (a INTEGER PRIMARY KEY, b TEXT)");

        const rows = [];
        for (let i = 0; i < 5000; i++) rows.push([i, `row-${i}`]);
        const result = await db.executeMany("INSERT INTO t VALUES (?, ?)", rows);
        console.log("changes:", result.changes);
        console.log("count:", (await (await db.query("SELECT count(*) AS n FROM t")).first()).n);

        // All or nothing: the batch runs in its own transaction, so a set that
        // fails part-way leaves none of it behind.
        try {
          await db.executeMany("INSERT INTO t VALUES (?, ?)", [[9998, "ok"], [1, "clash"]]);
        } catch (e) {
          console.log("clash:", e.code === DbErrorCode.UniqueViolation);
        }
        console.log("after:", (await (await db.query("SELECT count(*) AS n FROM t")).first()).n);

        // Inside a transaction it joins that one rather than opening a second.
        await db.transaction(async (tx) => {
          await tx.executeMany("INSERT INTO t VALUES (?, ?)", [[10001, "a"], [10002, "b"]]);
        });
        console.log("joined:", (await (await db.query("SELECT count(*) AS n FROM t")).first()).n);

        // A template with values describes one row, so it is refused rather
        // than silently running the first row's values for every row.
        try {
          await db.executeMany(sql`INSERT INTO t VALUES (${1}, ${"x"})`, [[1, "x"]]);
        } catch (e) {
          console.log("template:", e.code === DbErrorCode.Unsupported);
        }
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "changes: 5000
count: 5000
clash: true
after: 5000
joined: 5002
template: true"
    );
}

/// A result that fits one batch comes back with the query itself — no cursor is
/// minted, so there is nothing to fetch and nothing to close. `exhausted` is
/// how a caller (or a pool) can tell.
#[test]
fn a_small_result_costs_one_crossing() {
    let out = run(
        "one-crossing",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite::memory:", { driver: sqlite });
        await db.execute("CREATE TABLE t (a INTEGER, pad TEXT)");
        const rows = [];
        for (let i = 0; i < 4000; i++) rows.push([i, "x".repeat(200)]);
        await db.executeMany("INSERT INTO t VALUES (?, ?)", rows);

        const small = await db.query("SELECT a FROM t WHERE a = 1");
        console.log("small exhausted:", small.exhausted);
        console.log("small rows:", (await small.toArray()).length);

        // Far more than one batch of 64 KiB, so this one keeps a cursor.
        const big = await db.query("SELECT a, pad FROM t");
        console.log("big exhausted:", big.exhausted);
        console.log("big rows:", (await big.toArray()).length);
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "small exhausted: true
small rows: 1
big exhausted: false
big rows: 4000"
    );
}

/// `sqlite:` can genuinely interrupt a running statement, so `{ signal }` means
/// the same thing there as on a networked backend: the work stops, and the
/// connection survives it.
#[test]
fn a_signal_cancels_a_running_statement_and_leaves_the_connection_usable() {
    let out = run(
        "signal",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite::memory:", { driver: sqlite });
        await db.execute("CREATE TABLE t (a INTEGER)");
        const rows = [];
        for (let i = 0; i < 40000; i++) rows.push([i]);
        await db.executeMany("INSERT INTO t VALUES (?)", rows);

        // A cross join over 40k rows is long enough to be interrupted rather
        // than merely finished before the signal is noticed.
        const controller = new AbortController();
        setTimeout(() => controller.abort(new Error("enough")), 200);
        const started = performance.now();
        let outcome = "completed";
        try {
          await db.query(
            "SELECT count(*) AS n FROM t a, t b WHERE a.a < b.a",
            [],
            { signal: controller.signal },
          ).then((r) => r.first());
        } catch (e) {
          outcome = e.message;
        }
        const elapsed = performance.now() - started;
        console.log("aborted:", outcome === "enough");
        console.log("promptly:", elapsed < 5000);
        // The whole point of cancelling rather than hanging up.
        console.log("usable:", (await (await db.query("SELECT count(*) AS n FROM t")).first()).n);
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "aborted: true
promptly: true
usable: 40000"
    );
}

/// A cancelled statement does not always fail: MySQL ends an interrupted
/// `SELECT SLEEP(n)` with the row `1`. Aborted while it ran is aborted all the
/// same, so the call rejects with the caller's reason — and only once the cancel
/// has been answered, so it cannot land on the next statement.
#[test]
fn a_signal_rejects_even_when_the_cancelled_statement_answers() {
    let out = run(
        "signal-answers",
        r#"
        import { connect, defineDriver, BaseConnection, Dialect } from "runtime:db";

        const log = [];
        const dialect = new Dialect({ name: "sleepy", placeholder: () => "?" });
        class SleepyConnection extends BaseConnection {
          #wake = null;
          constructor() { super({ dialect, backend: "sleepy" }); }
          // Runs until cancelled, then answers as if it had finished.
          #sleep(answer) {
            return new Promise((resolve) => {
              const timer = setTimeout(() => resolve(answer), 5000);
              this.#wake = () => { clearTimeout(timer); resolve(answer); };
            });
          }
          _query() {
            return this.#sleep({ exhausted: false, close: async () => log.push("closed") });
          }
          _execute() { return this.#sleep({ changes: 1, lastInsertRowid: null }); }
          async _cancel() {
            this.#wake?.();
            await new Promise((r) => setTimeout(r, 50));
            log.push("cancel answered");
          }
          async _close() {}
        }
        const sleepy = defineDriver({
          name: "sleepy",
          schemes: ["sleepy"],
          dialect,
          open: async () => new SleepyConnection(),
        });
        const db = await connect("sleepy://x", { driver: sleepy });

        for (const call of ["execute", "query"]) {
          log.length = 0;
          const started = performance.now();
          let outcome;
          try {
            await db[call]("SELECT SLEEP(5)", [], { signal: AbortSignal.timeout(100) });
            outcome = "resolved";
          } catch (e) {
            log.push("rejected");
            outcome = e.name;
          }
          console.log(call, outcome, performance.now() - started < 2000, log.join(" > "));
        }
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "execute TimeoutError true cancel answered > rejected
query TimeoutError true cancel answered > closed > rejected"
    );
}

/// The pool is protocol-blind: it knows how to make a thing and how to destroy
/// one, and it cannot know whether a returned one is fit to reuse. So the driver
/// says, and anything not explicitly clean is thrown away — which is the rule
/// that stops an aborted transaction leaking from one request into the next.
#[test]
fn a_pool_reuses_what_is_clean_and_discards_everything_else() {
    let out = run(
        "pool",
        r#"
        import { Pool, DbErrorCode } from "runtime:db";

        let made = 0;
        const destroyed = [];
        const pool = new Pool({
          create: async () => ({ id: ++made }),
          destroy: (r) => destroyed.push(r.id),
          max: 2,
          acquireTimeout: 200,
        });

        // Clean goes back to the pool; the next caller gets that very one.
        const a = await pool.acquire();
        pool.release(a, { clean: true });
        const again = await pool.acquire();
        console.log("reused:", again.id === a.id, "| made:", made);

        // Not clean is destroyed, and the caller after that gets a new one.
        pool.release(again, { clean: false });
        console.log("destroyed:", destroyed.join(","));
        const fresh = await pool.acquire();
        console.log("fresh:", fresh.id !== a.id);

        // The default is destroy: when nobody said it was clean, it is not.
        pool.release(fresh);
        console.log("default discards:", destroyed.length === 2);

        // A full pool queues, and a release lets the queued caller through.
        const one = await pool.acquire();
        const two = await pool.acquire();
        let third = "waiting";
        const queued = pool.acquire().then((r) => { third = "got it"; return r; });
        console.log("pending:", pool.pending, "| size:", pool.size);
        pool.release(one, { clean: true });
        const got = await queued;
        console.log("queued through:", third);

        // A pool that stays full refuses rather than waiting forever. `two` is
        // still borrowed, so taking the one just released fills it again.
        pool.release(got, { clean: true });
        const hold = await pool.acquire();
        try {
          await pool.acquire();
          console.log("timeout: none (should not happen)");
        } catch (e) {
          console.log("timeout:", e.code === DbErrorCode.Timeout);
        }

        // Closing refuses everyone still waiting rather than leaving them parked.
        const parked = pool.acquire().then(() => "resolved", (e) => e.code);
        await pool.close();
        console.log("closed waiter:", await parked === DbErrorCode.Closed);
        void two; void hold;
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "reused: true | made: 1
destroyed: 1
fresh: true
default discards: true
pending: 1 | size: 2
queued through: got it
timeout: true
closed waiter: true"
    );
}

/// `pool: true` is a property of the call rather than a different object
/// reached a different way, and what comes back answers the same surface one
/// connection does.
#[test]
fn pooling_is_an_option_on_connect() {
    let out = run(
        "pooled",
        r#"
        import { connect, sqlite, DbErrorCode } from "runtime:db";

        const pool = await connect("sqlite:./app.db", { driver: sqlite, pool: { max: 2 } });
        console.log("empty until used:", pool.size === 0);
        await pool.execute("CREATE TABLE t (n INTEGER)");
        await pool.executeMany("INSERT INTO t VALUES (?)", [[1], [2], [3]]);
        console.log("rows:", (await (await pool.query("SELECT count(*) AS n FROM t")).first()).n);
        console.log("one connection, returned:", pool.size === 1 && pool.idle === 1);
        console.log("same surface:", pool.backend, pool.dialect.name);

        // A transaction holds one connection for the whole of it.
        await pool.transaction(async (tx) => { await tx.execute("INSERT INTO t VALUES (4)"); });
        console.log("after commit:", (await (await pool.query("SELECT count(*) AS n FROM t")).first()).n);
        await pool.close();

        // Every `sqlite::memory:` open is its own database, so a pool of them
        // would be a pool of unrelated databases. Refused by name.
        try {
          await connect("sqlite::memory:", { driver: sqlite, pool: true });
          console.log("memory pool: allowed");
        } catch (e) {
          console.log("memory pool:", e.code === DbErrorCode.Unsupported);
        }
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "empty until used: true
rows: 3
one connection, returned: true
same surface: sqlite sqlite
after commit: 4
memory pool: true"
    );
}

/// A resource the driver rejects on the way out is not handed to the next
/// caller, and a create that fails must still wake whoever was queued behind
/// the slot it freed — otherwise a pool whose connections all fail parks every
/// caller forever.
#[test]
fn a_pool_validates_on_the_way_out_and_recovers_from_a_failed_create() {
    let out = run(
        "pool-validate",
        r#"
        import { Pool } from "runtime:db";

        let made = 0;
        const pool = new Pool({
          create: async () => ({ id: ++made, ok: true }),
          destroy: () => {},
          validate: (r) => r.ok,
          max: 4,
        });

        const a = await pool.acquire();
        a.ok = false;                      // it went bad while borrowed
        pool.release(a, { clean: true });  // the driver still thought it fine
        const b = await pool.acquire();
        console.log("stale one not reused:", b.id !== a.id);
        pool.release(b, { clean: true });

        let failing = 0;
        const broken = new Pool({
          create: async () => {
            failing++;
            throw new Error("refused");
          },
          destroy: () => {},
          max: 1,
          acquireTimeout: 500,
        });
        const first = broken.acquire().then(() => "ok", () => "failed");
        const second = broken.acquire().then(() => "ok", () => "failed");
        console.log("both fail:", (await first) === "failed", (await second) === "failed");
        console.log("attempts:", failing >= 2);
        await pool.close();
        await broken.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "stale one not reused: true
both fail: true true
attempts: true"
    );
}

/// The suite a third-party driver runs to show it behaves like the built-ins.
/// The built-ins run it too — a conformance suite the reference backend does
/// not pass is a description of nothing.
#[test]
fn the_built_in_backend_passes_its_own_conformance_suite() {
    for (name, url, flags) in [
        (
            "conformance-file",
            "sqlite:./app.db",
            &["--allow-read", "--allow-write"][..],
        ),
        ("conformance-memory", "sqlite::memory:", &["--deny-all"][..]),
    ] {
        let base = dir(name);
        std::fs::write(
            base.join("app.mjs"),
            format!(
                r#"
                import {{ connect, sqlite, runBackendConformance }} from "runtime:db";
                const report = await runBackendConformance(() => connect("{url}", {{ driver: sqlite }}));
                for (const f of report.failures) console.log(`FAIL ${{f.name}}: ${{f.error}}`);
                console.log(`ok=${{report.ok}} passed=${{report.passed}} skipped=${{report.skipped}}`);
                "#
            ),
        )
        .unwrap();
        let out = esrun()
            .current_dir(&base)
            .args(flags)
            .arg("app.mjs")
            .output()
            .unwrap();
        assert!(out.status.success(), "{name} stderr: {}", stderr(&out));
        assert_eq!(
            stdout(&out).trim(),
            "ok=true passed=17 skipped=0",
            "{name} did not pass its own suite"
        );
    }
}

/// A row is a lazy view over its batch. That buys a query which selects more
/// columns than it reads, and it costs the spread shorthand — so the explicit
/// spelling has to work, and spreading must not reach the batch buffer.
#[test]
fn a_row_materializes_explicitly_and_leaks_nothing() {
    let out = run(
        "row-shape",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite::memory:", { driver: sqlite });
        await db.execute("CREATE TABLE t (a INTEGER, b TEXT)");
        await db.execute("INSERT INTO t VALUES (1, 'x')");
        const row = await (await db.query("SELECT a, b FROM t")).first();
        console.log(JSON.stringify(row.toObject()));
        console.log(JSON.stringify(row));
        console.log(row.values().join(","));
        const spread = { ...row };
        console.log(Object.keys(spread).length, Object.getOwnPropertySymbols(spread).length);
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "{\"a\":1,\"b\":\"x\"}\n{\"a\":1,\"b\":\"x\"}\n1,x\n0 0"
    );
}

/// An in-memory database reaches no filesystem, so it needs no filesystem
/// grant — it is the one open that works under `--deny-all`. Which is also the
/// reason its op takes no path: an ungated op that accepted one would be a way
/// to open any database on disk without `FileRead`.
#[test]
fn an_in_memory_database_needs_no_capability_and_leaves_no_files() {
    let base = dir("memory");
    std::fs::write(
        base.join("app.mjs"),
        r#"
        import { connect, sqlite, DbErrorCode } from "runtime:db";
        const db = await connect("sqlite::memory:", { driver: sqlite });
        await db.execute("CREATE TABLE t (a INTEGER)");
        await db.execute("INSERT INTO t VALUES (1)");
        console.log("rows:", (await (await db.query("SELECT count(*) AS n FROM t")).first()).n);

        // Each connection gets its own, so nothing is shared by name — which is
        // why the named spelling is refused rather than quietly not sharing.
        const other = await connect("sqlite::memory:", { driver: sqlite });
        try {
          await other.query("SELECT a FROM t");
          console.log("shared: yes");
        } catch (e) {
          console.log("independent:", e.code === DbErrorCode.UndefinedTable);
        }
        await db.close();
        await other.close();

        try {
          await connect("sqlite::memory:named", { driver: sqlite });
        } catch (e) {
          console.log("named:", e.code === DbErrorCode.Unsupported);
        }
        "#,
    )
    .unwrap();
    let out = esrun()
        .current_dir(&base)
        .arg("--deny-all")
        .arg("app.mjs")
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "rows: 1\nindependent: true\nnamed: true"
    );

    // The engine picks its storage from the IO it is handed, not from the path,
    // so getting this wrong writes a *file* called `:memory:` and reports the
    // database as in-memory anyway. Nothing but the module should be here.
    let left: Vec<_> = std::fs::read_dir(&base)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["app.mjs"], "an in-memory database wrote files");
}

/// The jail is the same one `runtime:fs` uses, so a path outside it is refused
/// for a database exactly as it is for a file — and it says *jail escape*
/// rather than the blunter "capability denied", because the grant was held and
/// the path was the problem.
#[test]
fn a_database_outside_the_scope_is_refused() {
    let out = run(
        "scope",
        r#"
        import { connect, sqlite } from "runtime:db";
        try {
          await connect("sqlite:/etc/passwd.db", { driver: sqlite });
          console.log("opened");
        } catch (e) {
          console.log(e.code);
        }
        "#,
        &["--deny-all", "--allow-read=.", "--allow-write=."],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "ERR_JAIL_ESCAPE");
}

/// Keys in URLs end up in logs, error messages and stack traces. The refusal is
/// the point: honouring it quietly is how a key gets into all three.
#[test]
fn a_key_in_the_connection_string_is_refused() {
    let out = run(
        "url-key",
        r#"
        import { connect, sqlite, DbErrorCode } from "runtime:db";
        try {
          await connect("sqlite:./app.db?key=hunter2", { driver: sqlite });
        } catch (e) {
          console.log(e.code === DbErrorCode.Unsupported, /options object/.test(e.message));
        }
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "true true");
}

#[test]
fn an_encrypted_database_needs_its_key() {
    let out = run(
        "encrypted",
        r#"
        import { connect, sqlite } from "runtime:db";
        const key = new Uint8Array(32).fill(7);
        const db = await connect("sqlite:./secret.db", { driver: sqlite, key });
        await db.execute("CREATE TABLE t (a INTEGER)");
        await db.execute("INSERT INTO t VALUES (1)");
        await db.close();

        const again = await connect("sqlite:./secret.db", { driver: sqlite, key });
        console.log("with key:", (await (await again.query("SELECT a FROM t")).first()).a);
        await again.close();

        try {
          const plain = await connect("sqlite:./secret.db", { driver: sqlite });
          await (await plain.query("SELECT a FROM t")).first();
          console.log("without key: opened");
        } catch (e) {
          console.log("without key:", e.code !== undefined);
        }
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "with key: 1\nwithout key: true");
}

#[test]
fn a_backend_maps_its_errors_onto_the_portable_codes() {
    let out = run(
        "errors",
        r#"
        import { connect, sqlite, DbErrorCode } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        await db.execute("CREATE TABLE t (a INTEGER PRIMARY KEY, b TEXT NOT NULL)");
        await db.execute("INSERT INTO t VALUES (1, 'x')");
        const code = async (sql) => {
          try { await db.execute(sql); return "no error"; } catch (e) { return e.code; }
        };
        console.log(await code("INSERT INTO t VALUES (1, 'y')") === DbErrorCode.UniqueViolation);
        console.log(await code("INSERT INTO t VALUES (2, NULL)") === DbErrorCode.NotNullViolation);
        console.log(await code("SELECT * FROM nope") === DbErrorCode.UndefinedTable);
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "true\ntrue\ntrue");
}

/// A driver is a value, and that is the whole extension story: a third party
/// defines one and hands it to `connect`, which needs no knowledge of it and no
/// registry to look it up in.
#[test]
fn a_third_party_driver_is_just_a_value() {
    let out = run(
        "driver",
        r#"
        import { connect, sqlite, defineDriver, BaseConnection, Dialect } from "runtime:db";

        const dialect = new Dialect({ name: "toy", placeholder: (i) => `$${i}` });
        class ToyConnection extends BaseConnection {
          constructor() { super({ dialect, backend: "toy" }); }
          async _query({ text, positional }) { return { text, positional }; }
          async _execute({ text }) { return { text }; }
          async _close() {}
        }
        const toy = defineDriver({
          name: "toy",
          schemes: ["toy"],
          dialect,
          open: async () => new ToyConnection(),
        });

        const db = await connect("toy://anywhere", { driver: toy });
        // The dialect renders the placeholders, so one template targets any
        // backend: this one numbers them, sqlite writes `?`.
        const { text, positional } = await db.query(
          (await import("runtime:db")).sql`SELECT ${1} , ${2}`,
        );
        console.log(text, positional.join(","));
        console.log("backend:", db.backend, "| schemes:", toy.schemes.join(","));

        // The scheme is checked against the driver, so a URL and a driver that
        // do not belong together are caught at the call rather than inside a
        // parser that was never meant to see it.
        for (const [url, driver, label] of [
          ["postgres://x", toy, "wrong driver"],
          ["sqlite::memory:", toy, "wrong driver"],
        ]) {
          try { await connect(url, { driver }); console.log(`${label}: allowed`); }
          catch (e) { console.log(`${label}: refused (${e.code})`); }
        }
        // And a connect with no driver at all names the fix.
        try { await connect("toy://x"); }
        catch (e) { console.log("no driver:", e.message.slice(0, 20)); }
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "SELECT $1 , $2 1,2
backend: toy | schemes: toy
wrong driver: refused (ERR_DB_UNSUPPORTED)
wrong driver: refused (ERR_DB_UNSUPPORTED)
no driver: a driver is required"
    );
}

/// The families `runtime:db` has no backend for yet — a document store, a
/// vector index, a graph — are the ones most likely to find the driver tier
/// shaped around SQL over a socket. This is one of them, written the way a
/// third party would write it: no SQL, no transactions, values that are already
/// JavaScript, a generated key that is a string, and a capability of its own to
/// declare.
///
/// It is a test rather than a paragraph because D56's own lesson was that an
/// extension point with no consumer is a comment.
#[test]
fn a_backend_that_is_not_a_sql_database_over_a_socket() {
    let out = run(
        "docdb",
        r#"
        import {
          BaseConnection, Dialect, DbError, DbErrorCode, Rows,
          connect, defineDriver, queryAst,
        } from "runtime:db";

        const dialect = new Dialect({
          name: "docdb",
          placeholder: () => {
            throw new DbError("docdb has no placeholders", { code: DbErrorCode.QueryForm });
          },
          // The three the kit acts on, and one of this backend's own — which an
          // ORM written before this backend existed can still branch on.
          supports: { queryText: false, queryAst: true, transactions: false, vectorSearch: true },
        });

        const store = new Map();
        let seq = 0;

        class DocConnection extends BaseConnection {
          constructor() { super({ dialect, backend: "docdb" }); }

          async _query(q) {
            const op = q.ast;
            if (op.find !== undefined) {
              const docs = [...store.values()].filter((d) =>
                Object.entries(op.find).every(([k, v]) => d[k] === v));
              // The documents are already objects: they are handed over, not
              // encoded into the batch layout for a decoder to undo.
              return Rows.fromObjects(docs);
            }
            const scored = [...store.values()]
              .map((d) => ({ ...d, score: distance(d.embedding, op.nearest) }))
              .sort((a, b) => a.score - b.score)
              .slice(0, op.k ?? 3);
            return Rows.fromObjects(scored);
          }

          async _execute(q) {
            const op = q.ast;
            if (op.get !== undefined) {
              // A key-value or document store is asked for one named thing, and
              // either has it or does not. That is not an empty result set —
              // the query did not match nothing, the document is absent — which
              // is the distinction ERR_DB_NOT_FOUND exists to carry.
              if (!store.has(op.get)) {
                throw new DbError(`no document ${op.get}`, { code: DbErrorCode.NotFound });
              }
              return { changes: 0, lastInsertRowid: op.get };
            }
            const id = `doc_${++seq}`;
            store.set(id, { id, ...op.insert });
            return { changes: 1, lastInsertRowid: id };
          }

          async _close() {}
        }

        function distance(a, b) {
          let sum = 0;
          for (let i = 0; i < b.length; i++) sum += (a[i] - b[i]) ** 2;
          return Math.sqrt(sum);
        }

        const driver = defineDriver({
          name: "docdb", schemes: ["docdb"], dialect,
          open: async () => new DocConnection(),
        });

        const db = await connect("docdb://memory", { driver });
        const written = await db.execute(queryAst({ insert: { name: "ada", embedding: [1, 0, 0] } }));
        await db.execute(queryAst({ insert: { name: "grace", embedding: [0, 1, 0] } }));
        // A generated key that is not a rowid, which is what every backend
        // outside SQLite's family has.
        console.log("key:", written.lastInsertRowid);

        const [row] = await (await db.query(queryAst({ find: { name: "ada" } }))).toArray();
        // A nested value survives as itself. Through the byte layout it would
        // have had to be flattened or JSON-encoded on the way in and parsed on
        // the way back out.
        console.log("nested:", Array.isArray(row.embedding), JSON.stringify(row.toObject()));

        const near = await (await db.query(queryAst({ nearest: [0.9, 0.1, 0], k: 2 }))).toArray();
        console.log("nearest:", near.map((r) => r.name).join(","));

        // A batch of inserts against a backend that generates keys: the
        // aggregate can only carry the last one, so the per-set results are
        // where the rest are.
        const batch = await db.executeMany(queryAst({ insert: {} }), [{}, {}]);
        console.log("batch keys:", batch.results.map((r) => r.lastInsertRowid).join(","));

        try {
          await db.execute(queryAst({ get: "doc_404" }));
        } catch (e) {
          console.log("absent:", e.code);
        }

        // The columns are the union of the documents' keys, in first-seen order:
        // a document store's rows do not have to agree on a shape.
        const all = await db.query(queryAst({ find: { name: "ada" } }));
        console.log("columns:", all.columns.map((c) => c.name).join(","));
        await all.close();

        console.log("capability:", db.dialect.supports.vectorSearch,
          "| before connecting:", driver.dialect.supports.vectorSearch);

        // The portable surface, on a connection and on a pool alike.
        const pool = await connect("docdb://memory", { driver, pool: true });
        console.log("withConnection:", typeof db.withConnection, typeof pool.withConnection);
        console.log("usable/reusable:", db.usable, db.reusable, pool.usable, pool.reusable);
        console.log("held:", await pool.withConnection(async (c) => c.backend));
        await pool.close();

        for (const [what, attempt] of [
          ["text", () => db.query("SELECT 1")],
          ["transaction", () => db.transaction(async () => {})],
          ["subscribe", () => db.subscribe("changes")],
        ]) {
          try { await attempt(); console.log(`${what}: allowed`); }
          catch (e) { console.log(`${what}: refused (${e.code})`); }
        }
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "key: doc_1
nested: true {\"id\":\"doc_1\",\"name\":\"ada\",\"embedding\":[1,0,0]}
nearest: ada,grace
batch keys: doc_3,doc_4
absent: ERR_DB_NOT_FOUND
columns: id,name,embedding
capability: true | before connecting: true
withConnection: function function
usable/reusable: true true true true
held: docdb
text: refused (ERR_DB_QUERY_FORM)
transaction: refused (ERR_DB_UNSUPPORTED)
subscribe: refused (ERR_DB_UNSUPPORTED)"
    );
}

/// `executeMany` means the same thing on every backend from the day the backend
/// exists. A driver overrides the batch path to make it fast; not overriding it
/// must leave the *semantics* intact, not raise a TypeError naming a private
/// method at an application developer.
#[test]
fn a_backend_that_does_not_optimize_batching_still_supports_it() {
    let out = run(
        "batch-default",
        r#"
        import { connect, defineDriver, BaseConnection, Dialect } from "runtime:db";

        const dialect = new Dialect({ name: "toy", placeholder: (i) => `$${i}` });
        const seen = [];
        class Toy extends BaseConnection {
          constructor() { super({ dialect, backend: "toy" }); }
          async _query() { return { columns: [], async *[Symbol.asyncIterator]() {} }; }
          async _execute({ text, positional }) {
            seen.push(`${text}|${positional.join(",")}`);
            return { changes: 1, lastInsertRowid: null };
          }
          async _close() {}
        }
        const toy = defineDriver({ name: "toy", schemes: ["toy"], dialect, open: async () => new Toy() });

        const db = await connect("toy://x", { driver: toy });
        const result = await db.executeMany("INSERT INTO t VALUES ($1)", [[1], [2], [3]]);
        console.log("changes:", result.changes);
        // The default is a loop over _execute — and it is still wrapped in the
        // transaction, so the batch is atomic on a backend that never thought
        // about batching.
        console.log("calls:", seen.length);
        console.log("bracketed:", seen[0] === "BEGIN|" && seen[seen.length - 1] === "COMMIT|");
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "changes: 3
calls: 5
bracketed: true"
    );
}

/// The AST form is in the contract from the first release, so an engine that
/// never speaks SQL can be a first-class backend later. The backends that ship
/// today refuse it by name rather than by a type error somewhere downstream.
#[test]
fn a_query_ast_is_refused_by_name() {
    let out = run(
        "ast",
        r#"
        import { connect, sqlite, queryAst, DbErrorCode } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        try {
          await db.query(queryAst({ select: ["a"], from: "t" }));
        } catch (e) {
          console.log(e.code === DbErrorCode.QueryForm, /takes SQL text/.test(e.message));
        }
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "true true");
}

/// The built-in PostgreSQL driver (D147) holds no authority of its own: it
/// reaches the server through the agent's network provider. So connecting
/// needs `net`; an address outside `--allow-net`'s list is refused with the
/// same code `runtime:net` gives; and without `env` the `PG*` defaults are
/// simply absent — the connection is attempted, and fails only because nothing
/// listens on port 1. No server is needed for any of it.
#[test]
fn the_postgres_driver_connects_only_with_what_net_grants() {
    let source = r#"
        import { connect, postgres } from "runtime:db";
        try {
          await connect("postgres://u@127.0.0.1:1/x?sslmode=disable", { driver: postgres });
          console.log("connected");
        } catch (e) {
          console.log(e.code);
        }
    "#;
    let cases: [(&str, &[&str], &str); 3] = [
        ("pg-no-net", &["--allow-read"], "ERR_CAPABILITY_DENIED"),
        (
            "pg-allowlist",
            &["--allow-net=127.0.0.1:2"],
            "ERR_PERMISSION_DENIED",
        ),
        ("pg-no-env", &["--allow-net"], "ERR_DB_CONNECTION_LOST"),
    ];
    for (name, flags, expected) in cases {
        let out = run(name, source, flags);
        assert!(out.status.success(), "{name}: {}", stderr(&out));
        assert_eq!(stdout(&out).trim(), expected, "{name}");
    }
}

/// The racing program: a tight loop opens and closes a database under `dir`
/// while a Worker flips `dir` between a real directory and a symlink to a
/// directory outside the jail. It reports how many opens succeeded or were
/// refused, then terminates the Worker so the process can exit mid-race.
#[cfg(unix)]
const DB_RACE_MAIN_JS: &str = r#"
import { connect, sqlite } from "runtime:db";

const worker = new Worker("./swapper.mjs", { permissions: "inherit" });
// Let the swapper take hold before the first attempt.
await new Promise((r) => setTimeout(r, 50));

let ok = 0, refused = 0;
const deadline = Date.now() + 3000;
while (Date.now() < deadline) {
  try {
    const db = await connect("sqlite:./dir/app.db", { driver: sqlite });
    await db.execute("CREATE TABLE IF NOT EXISTS t (a INTEGER)");
    await db.close();
    ok++;
  } catch {
    refused++;
  }
}
worker.terminate();
console.log("DBRACE " + JSON.stringify({ ok, refused }));
"#;

/// The toggler. It works only inside the jail; the symlink it writes is the
/// escape route. Every step is awaited and swallowed on failure, so the Worker
/// stays alive for the whole run — a dead swapper would let the program look
/// safe by never racing the jail at all.
#[cfg(unix)]
const DB_RACE_SWAPPER_JS: &str = r#"
import * as fs from "runtime:fs";

const OUTSIDE = "__OUTSIDE__";

let flips = 0;
for (;;) {
  try {
    await fs.rename("dir", "dir.real");
    await fs.symlink(OUTSIDE, "dir", { type: "dir" });
    await fs.remove("dir");
    await fs.rename("dir.real", "dir");
  } catch {
    try { await fs.rename("dir.real", "dir"); } catch {}
  }
  flips++;
  if ((flips & 0x3ff) === 0) await new Promise((r) => setTimeout(r, 0));
}
"#;

/// A regression for the check-then-use race in `runtime:db`'s jailed VFS.
///
/// The VFS resolved a path and then handed the engine the *name* to open, so a
/// directory swapped for a symlink between the two let the engine create and
/// write a database outside the jail — a preopen the guest was never granted.
/// On Unix the jail now opens the file by descriptor and the engine reopens
/// that, so no swap can redirect it.
///
/// The race is real concurrency, so the assertion is "never escapes": anchored,
/// an empty outside directory is the only possible result. Unanchored, the same
/// loop leaves a database behind it.
#[cfg(unix)]
#[test]
fn the_jailed_vfs_cannot_follow_a_swapped_directory_out_of_the_jail() {
    let base = dir("vfs-race");
    std::fs::create_dir_all(base.join("dir")).unwrap();

    let outside = common::tmpdir().join(format!("db-vfs-race-outside-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(&outside).unwrap();

    std::fs::write(base.join("app.mjs"), DB_RACE_MAIN_JS).unwrap();
    std::fs::write(
        base.join("swapper.mjs"),
        DB_RACE_SWAPPER_JS.replace("__OUTSIDE__", &outside.to_string_lossy()),
    )
    .unwrap();

    let out = Command::new(common::esrun_bin())
        .current_dir(&base)
        .arg("--allow-all")
        .arg("app.mjs")
        .output()
        .expect("failed to spawn esrun");

    let leaked: Vec<_> = std::fs::read_dir(&outside)
        .expect("read outside dir")
        .map(|entry| entry.unwrap().file_name())
        .collect();
    let _ = std::fs::remove_dir_all(&outside);

    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let stdout = stdout(&out);
    let race = stdout
        .lines()
        .find(|l| l.starts_with("DBRACE "))
        .unwrap_or_else(|| panic!("no DBRACE line in stdout: {stdout}"));
    assert!(
        leaked.is_empty(),
        "the engine wrote outside the jail: {leaked:?}"
    );
    // Liveness: the loop must actually have opened a database (proving the path
    // works), and must have been refused at least once (proving the swapper
    // really ran). Without these, an empty outside directory is vacuous.
    assert!(
        !race.contains("\"ok\":0"),
        "the loop never opened a database: {race}"
    );
    assert!(
        !race.contains("\"refused\":0"),
        "the swapper never raced the jail: {race}"
    );
}

/// The built-in MySQL driver (D147) holds no authority of its own either: the
/// same three answers as PostgreSQL's, from the same network provider.
#[test]
fn the_mysql_driver_connects_only_with_what_net_grants() {
    let source = r#"
        import { connect, mysql } from "runtime:db";
        try {
          await connect("mysql://root@127.0.0.1:1/x?ssl-mode=DISABLED", { driver: mysql });
          console.log("connected");
        } catch (e) {
          console.log(e.code);
        }
    "#;
    let cases: [(&str, &[&str], &str); 3] = [
        ("my-no-net", &["--allow-read"], "ERR_CAPABILITY_DENIED"),
        (
            "my-allowlist",
            &["--allow-net=127.0.0.1:2"],
            "ERR_PERMISSION_DENIED",
        ),
        ("my-no-env", &["--allow-net"], "ERR_DB_CONNECTION_LOST"),
    ];
    for (name, flags, expected) in cases {
        let out = run(name, source, flags);
        assert!(out.status.success(), "{name}: {}", stderr(&out));
        assert_eq!(stdout(&out).trim(), expected, "{name}");
    }
}

/// A database file is held by one process at a time. The engine's lock is a
/// POSIX `fcntl` lock, which the OS drops when a process closes *any*
/// descriptor for the file — so the jail's anchoring descriptor must be closed
/// before the lock is taken, not after, or the lock is gone the moment the
/// open returns and a second process gets in.
/// Connecting to MongoDB reaches nowhere `runtime:net` could not: no `net`, no
/// connection; a host outside the allowlist, refused; with `net`, an unreachable
/// server is a lost connection, not a capability error. A TLS CA file is read
/// through `runtime:fs`, so it needs `read` too.
#[test]
fn the_mongodb_driver_connects_only_with_what_net_and_read_grant() {
    let source = r#"
        import { connect, mongodb } from "runtime:db";
        try {
          await connect(globalThis.URL_TO_TRY ?? "mongodb://127.0.0.1:1/", { driver: mongodb });
          console.log("connected");
        } catch (e) {
          console.log(e.code);
        }
    "#;
    let cases: [(&str, &[&str], &str); 3] = [
        ("mongo-no-net", &["--allow-write"], "ERR_CAPABILITY_DENIED"),
        (
            "mongo-allowlist",
            &["--allow-net=127.0.0.1:2"],
            "ERR_PERMISSION_DENIED",
        ),
        (
            "mongo-unreachable",
            &["--allow-net"],
            "ERR_DB_CONNECTION_LOST",
        ),
    ];
    for (name, flags, expected) in cases {
        let out = run(name, source, flags);
        assert!(out.status.success(), "{name}: {}", stderr(&out));
        assert_eq!(stdout(&out).trim(), expected, "{name}");
    }
    let ca = source.replace(
        "globalThis.URL_TO_TRY",
        "\"mongodb://127.0.0.1:1/?tlsCAFile=ca.pem\"",
    );
    let out = run("mongo-ca-no-read", &ca, &["--allow-net"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "ERR_CAPABILITY_DENIED");
}

/// What the connection string can say is checked before anything connects, and
/// a setting the driver cannot honour is refused by name rather than ignored.
#[test]
fn a_mongodb_connection_string_is_checked_before_connecting() {
    let out = run(
        "mongo-uri",
        r#"
        import { connect, mongodb } from "runtime:db";
        for (const url of [
          "mongodb://a:1,b:2/?directConnection=true",
          "mongodb+srv://cluster.example.com/",
          "mongodb://h/?tlsAllowInvalidCertificates=true",
          "mongodb://h/?readPreferenceTags=dc:ny",
          "mongodb://h/?readPreference=secondary&maxStalenessSeconds=0",
          "mongodb://h/?heartbeatFrequencyMS=100",
          "mongodb://h/?loadBalanced=true",
          "mongodb://h/?authMechanism=MONGODB-X509",
          "mongodb://h/?maxPoolSize=many",
          "mongodb://h/?tls=true&ssl=false",
          "mongodb://h:99999/",
          "mongodb://us:er:pass@h/",
          "mongodb://h/?bogus=1",
        ]) {
          try { await connect(url, { driver: mongodb }); console.log("connected"); }
          catch (e) { console.log(e.code, "|", e.message); }
        }
        "#,
        &["--allow-net"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let lines: Vec<String> = stdout(&out).lines().map(str::to_owned).collect();
    assert_eq!(lines.len(), 13, "{lines:?}");
    for line in &lines {
        assert!(line.starts_with("ERR_DB_UNSUPPORTED |"), "{line}");
    }
    assert!(lines[0].contains("more than one host"), "{}", lines[0]);
    assert!(lines[1].contains("mongodb+srv"), "{}", lines[1]);
    assert!(lines[2].contains("certificate checks"), "{}", lines[2]);
    assert!(lines[3].contains("primary"), "{}", lines[3]);
    assert!(lines[12].contains("bogus"), "{}", lines[12]);
}

#[test]
fn a_second_process_cannot_open_a_database_another_holds() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    struct Kill(std::process::Child);
    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let base = dir("held");
    std::fs::write(
        base.join("hold.mjs"),
        r#"import { connect, sqlite } from "runtime:db";
           const db = await connect("sqlite:./app.db", { driver: sqlite });
           await db.execute("CREATE TABLE t (x)");
           console.log("HOLDING");
           await new Promise((r) => setTimeout(r, 3600000)); // held open until killed (D248)"#,
    )
    .expect("write holder");
    std::fs::write(
        base.join("second.mjs"),
        r#"import { connect, sqlite } from "runtime:db";
           try {
             const db = await connect("sqlite:./app.db", { driver: sqlite });
             await db.execute("INSERT INTO t VALUES (1)");
             console.log("ALLOWED");
           } catch (e) {
             console.log(/lock/i.test(e.message) ? "LOCKED" : e.message);
           }"#,
    )
    .expect("write second");

    let mut holder = Kill(
        esrun()
            .current_dir(&base)
            .args(["--allow-read", "--allow-write", "hold.mjs"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn holder"),
    );
    let out = holder.0.stdout.take().expect("piped stdout");
    let first = BufReader::new(out)
        .lines()
        .next()
        .expect("a line")
        .expect("read");
    assert_eq!(first, "HOLDING");

    let second = esrun()
        .current_dir(&base)
        .args(["--allow-read", "--allow-write", "second.mjs"])
        .output()
        .unwrap();
    assert!(second.status.success(), "stderr: {}", stderr(&second));
    assert_eq!(stdout(&second).trim(), "LOCKED");
}

// D201: a driver's client certificate is `sslCert` and `sslKey` (MongoDB:
// `cert` and `key`), together or not at all, and MONGODB-X509 needs one. Each
// is refused before anything reaches the network.
#[test]
fn driver_client_certificates_are_checked_before_connecting() {
    let source = r#"
        import { connect, postgres, mysql, mongodb } from "runtime:db";
        const attempt = async (url, options) => {
          try { await connect(url, options); return "connected"; }
          catch (e) { return /cert|key|X509/.test(e.message) ? "refused" : `other:${e.message}`; }
        };
        const results = [
          await attempt("postgres://u@127.0.0.1:1/x", { driver: postgres, sslCert: "PEM" }),
          await attempt("postgres://u@127.0.0.1:1/x", { driver: postgres, sslKey: "PEM" }),
          await attempt("mysql://u@127.0.0.1:1/x", { driver: mysql, sslCert: "PEM" }),
          await attempt("mongodb://127.0.0.1:1/", { driver: mongodb, cert: "PEM" }),
          await attempt("mongodb://127.0.0.1:1/?authMechanism=MONGODB-X509&tls=true", { driver: mongodb }),
        ];
        console.log(results.join(","));
    "#;
    let out = run("driver-client-certs", source, &["--allow-net"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "refused,refused,refused,refused,refused"
    );
}

/// `VACUUM INTO` is refused (D263): `turso_core` opens its output around the
/// connection's jailed VFS, so it wrote a copy of the database outside the
/// project root, and its existence check answered for any path on the host.
#[test]
fn vacuum_into_cannot_write_around_the_jail() {
    let out = run(
        "vacuum-into",
        r#"import { connect, sqlite } from "runtime:db";
           const db = await connect("sqlite:./app.db", { driver: sqlite });
           await db.execute("CREATE TABLE t(x)");
           for (const target of ["../escaped.db", "./inside.db", "/etc/passwd"]) {
             try { await db.execute(`VACUUM INTO '${target}'`); console.log("wrote", target); }
             catch (e) { console.log(e.code); }
           }"#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).lines().collect::<Vec<_>>(),
        [
            "ERR_DB_UNSUPPORTED",
            "ERR_DB_UNSUPPORTED",
            "ERR_DB_UNSUPPORTED"
        ]
    );
    let base = common::tmpdir().join("db-vacuum-into");
    assert!(
        !base.join("../escaped.db").exists(),
        "written outside the root"
    );
    assert!(!base.join("inside.db").exists());
}

/// Parameter counts travel as 16-bit integers: past 32767 they wrapped, and
/// 70000 values bound as 4464. Too many is refused before the host.
#[test]
fn more_parameters_than_the_count_can_carry_are_refused() {
    let out = run(
        "too_many_params",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        try {
          await db.query("SELECT ?", new Array(70000).fill(1));
          console.log("bound");
        } catch (e) {
          console.log(e.name + ": " + e.message);
        }
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let s = stdout(&out);
    assert!(
        s.contains("a statement takes at most 32767 positional parameters; this one has 70000"),
        "{s}"
    );
    assert!(!s.contains("bound"), "{s}");
}

/// A server that turns TLS down and records whether the client went on without
/// it. PostgreSQL: answer `N` to `SSLRequest`, then report whether a startup
/// packet (which leads to the password) arrived. MySQL: a protocol-10 greeting
/// with no `SSL` capability, then report whether a handshake response
/// arrived. One entry per connection, in order.
fn tls_declining_server(mysql: bool) -> (u16, std::sync::mpsc::Receiver<&'static str>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            if mysql {
                let mut body = vec![10u8];
                body.extend_from_slice(b"8.4.0\0");
                body.extend_from_slice(&1u32.to_le_bytes());
                body.extend_from_slice(b"abcdefgh\0");
                // PROTOCOL_41 | SECURE_CONNECTION | PLUGIN_AUTH, and no SSL.
                let caps: u32 = 0x0200 | 0x8000 | 0x0008_0000;
                body.extend_from_slice(&(caps as u16).to_le_bytes());
                body.push(255);
                body.extend_from_slice(&2u16.to_le_bytes());
                body.extend_from_slice(&((caps >> 16) as u16).to_le_bytes());
                body.push(21);
                body.extend_from_slice(&[0; 10]);
                body.extend_from_slice(b"ijklmnopqrst\0");
                body.extend_from_slice(b"caching_sha2_password\0");
                let mut packet = (body.len() as u32).to_le_bytes()[..3].to_vec();
                packet.push(0);
                packet.extend_from_slice(&body);
                let _ = stream.write_all(&packet);
            } else {
                let mut request = [0u8; 8];
                if stream.read_exact(&mut request).is_err() {
                    let _ = tx.send("nothing");
                    continue;
                }
                assert_eq!(request, [0, 0, 0, 8, 4, 210, 22, 47], "SSLRequest");
                let _ = stream.write_all(b"N");
            }
            let mut next = [0u8; 4];
            let went_on = stream.read_exact(&mut next).is_ok();
            let _ = tx.send(if went_on { "plaintext" } else { "nothing" });
        }
    });
    (port, rx)
}

/// TLS is required unless the connection says otherwise (D274, F24): a server
/// that declines it is refused before anything is sent in the clear, `prefer`
/// must be asked for by name, cannot be paired with a certificate option, and
/// an sslmode the driver does not know is an error rather than a fallback.
#[test]
fn a_database_connection_requires_tls_unless_told_otherwise() {
    for (mysql, scheme, driver) in [(false, "postgres", "postgres"), (true, "mysql", "mysql")] {
        let (port, seen) = tls_declining_server(mysql);
        let source = format!(
            r#"
            import {{ connect, {driver} }} from "runtime:db";
            const base = "{scheme}://u:secret@127.0.0.1:{port}/x";
            const attempt = async (url, options = {{}}) => {{
              try {{ await connect(url, {{ driver: {driver}, connectTimeout: 5000, ...options }}); return "connected"; }}
              catch (e) {{ return e instanceof TypeError ? "TypeError" : e.code; }}
            }};
            console.log([
              await attempt(base),
              await attempt(base + "?sslmode=verify-full"),
              await attempt(base + "?sslmode=prefer"),
              await attempt(base, {{ sslmode: "prefer", sslRootCert: "PEM" }}),
              await attempt(base + "?sslmode=allow"),
              await attempt(base, {{ sslmode: "bogus" }}),
            ].join(","));
            "#
        );
        let out = run(&format!("{scheme}-tls-default"), &source, &["--allow-net"]);
        assert!(out.status.success(), "{scheme}: {}", stderr(&out));
        let results: Vec<String> = stdout(&out).trim().split(',').map(String::from).collect();
        assert_eq!(results[0], "ERR_DB_UNSUPPORTED", "{scheme} default");
        assert_eq!(results[1], "ERR_DB_UNSUPPORTED", "{scheme} verify-full");
        assert_ne!(results[2], "ERR_DB_UNSUPPORTED", "{scheme} prefer goes on");
        assert_eq!(
            &results[3..],
            ["TypeError", "TypeError", "TypeError"],
            "{scheme}"
        );
        let order: Vec<&str> = (0..3)
            .map(|_| {
                seen.recv_timeout(std::time::Duration::from_secs(10))
                    .unwrap()
            })
            .collect();
        assert_eq!(
            order,
            ["nothing", "nothing", "plaintext"],
            "{scheme}: what reached the server"
        );
    }
}

/// What the embedded engine keeps behind a flag of its own shell (`ATTACH`) is
/// reported as unsupported, not as advice to pass a flag `esrun` does not have
/// (F16); a SQLite `file:` URI is refused by name rather than reaching the
/// engine's file layer (F17).
#[test]
fn engine_only_features_and_file_uris_are_refused_by_name() {
    let source = r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite:./a.db", { driver: sqlite });
        try { await db.execute("ATTACH DATABASE 'b.db' AS b"); console.log("attached"); }
        catch (e) { console.log(e.code, e.message); }
        await db.close();
        try { await connect("sqlite:file:/etc/passwd?mode=ro", { driver: sqlite }); console.log("opened"); }
        catch (e) { console.log(e.code, e.message); }
    "#;
    let out = run("engine-only", source, &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("ERR_DB_UNSUPPORTED ATTACH is not supported by this runtime's SQLite engine"),
        "{text}"
    );
    assert!(!text.contains("--experimental"), "{text}");
    assert!(
        text.contains("ERR_DB_UNSUPPORTED file: URIs are not supported in a sqlite: URL"),
        "{text}"
    );
}

/// The engine prepares the first statement of a text and drops the rest, so a
/// second one was skipped while the call reported success.
#[test]
fn a_second_statement_is_refused_rather_than_skipped() {
    let out = run(
        "multi-statement",
        r#"
        import { connect, sqlite, DbErrorCode } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        await db.execute("CREATE TABLE t (n INTEGER);");
        const two = "INSERT INTO t VALUES (1); INSERT INTO t VALUES (2)";
        for (const call of [() => db.execute(two), () => db.query(two), () => db.executeMany(two, [[], []])]) {
          await call().then(
            () => console.log("ran"),
            (e) => console.log(e.code === DbErrorCode.Syntax, e.message),
          );
        }
        console.log((await (await db.query("SELECT count(*) AS n FROM t")).first()).n);
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let refused =
        "true multiple statements in one query: run a script with executeScript()\n".repeat(3);
    assert_eq!(stdout(&out), format!("{refused}0\n"));
}

#[test]
fn a_script_runs_every_statement_and_reports_each() {
    let out = run(
        "script",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        const show = (v) => console.log(JSON.stringify(v));
        const count = async (c = db) => (await (await c.query("SELECT count(*) AS n FROM t")).first()).n;

        show((await db.executeScript(`
          CREATE TABLE t (id INTEGER PRIMARY KEY, s TEXT); -- a comment; with a semicolon
          INSERT INTO t (s) VALUES ('a;b'), ('c');
          CREATE TABLE log (n INTEGER);
          CREATE TRIGGER tr AFTER DELETE ON t BEGIN
            INSERT INTO log VALUES (1); INSERT INTO log VALUES (2);
          END;
          SELECT * FROM t;
          DELETE FROM t WHERE id = 1;
        `)).map((r) => r.changes));
        show([await db.executeScript(""), await db.executeScript(" ; -- nothing\n")]);

        // Stops at the failure; what ran before it stays, unless rolled back.
        await db.executeScript("INSERT INTO t (s) VALUES ('d'); INSERT INTO nope VALUES (1); INSERT INTO t (s) VALUES ('e')")
          .catch((e) => console.log(e.code));
        show(await count());
        await db.transaction((tx) => tx.executeScript("DELETE FROM t; SELECT * FROM nope")).catch((e) => console.log(e.code));
        show(await count());

        await db.executeScript("DELETE FROM t WHERE id = ?").catch((e) => console.log(e.message));
        await db.executeScript("DELETE FROM t; VACUUM INTO 'out.db'").catch((e) => console.log(e.code));
        await db.executeScript("SELECT 1", { signal: AbortSignal.abort(new Error("stop")) }).catch((e) => console.log(e.message));
        show(await count());
        await db.close();

        const pool = await connect("sqlite:./app.db", { driver: sqlite, pool: true });
        show((await pool.executeScript("INSERT INTO t (s) VALUES ('p'); INSERT INTO t (s) VALUES ('q')")).length);
        show([await count(pool), pool.idle]);
        await pool.close();
        await db.executeScript("SELECT 1").catch((e) => console.log(e.code));
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).lines().collect::<Vec<_>>(),
        [
            "[0,2,0,0,0,1]",
            "[[],[]]",
            "ERR_DB_UNDEFINED_TABLE",
            "2",
            "ERR_DB_UNDEFINED_TABLE",
            "2",
            "a script takes no parameters: run this statement with execute()",
            "ERR_DB_UNSUPPORTED",
            "stop",
            "2",
            "2",
            "[4,1]",
            "ERR_DB_CLOSED",
        ]
    );
}

/// An idle resource being validated was counted neither as idle nor as
/// borrowed, so each burst of callers opened more, past `max`.
#[test]
fn a_pool_never_exceeds_its_maximum() {
    let out = run(
        "pool-max",
        r#"
        import { Pool, connect, sqlite } from "runtime:db";
        let open = 0, most = 0, made = 0;
        const verdicts = [];
        const pool = new Pool({
          create: async () => { most = Math.max(most, ++open); return { id: ++made }; },
          destroy: () => { open--; },
          validate: async () => { await null; const v = verdicts.shift() ?? true; if (v === "throw") throw new Error("broken"); return v; },
          max: 3,
        });
        const use = async () => { const r = await pool.acquire(); await null; pool.release(r, { clean: true }); };
        for (let round = 0; round < 5; round++) await Promise.all(Array.from({ length: 10 }, use));
        console.log(most, pool.size, pool.idle, pool.pending);

        // Ones found unfit, and a check that throws, give their place back.
        verdicts.push(false, "throw", false);
        const settled = await Promise.allSettled(Array.from({ length: 10 }, use));
        console.log(settled.filter((r) => r.status === "rejected").map((r) => r.reason.message).join());
        await Promise.all(Array.from({ length: 10 }, use));
        console.log(most, pool.size === open, pool.pending);
        await pool.close();
        console.log(open);

        const db = await connect("sqlite:./app.db", { driver: sqlite, pool: { max: 2 } });
        for (let round = 0; round < 3; round++) {
          await Promise.all(Array.from({ length: 6 }, () => db.query("SELECT 1")));
        }
        console.log(db.size <= 2);
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "3 3 3 0\nbroken\n3 true 0\n0\ntrue\n");
}

/// The engine recorded an `UPDATE` or `DELETE` target under its written name
/// and looked its columns up in lower case, so `User.id` was "no such table:
/// user" — which is how an ORM writes every column.
#[test]
fn update_and_delete_find_columns_of_a_table_with_capitals_in_its_name() {
    let out = run(
        "capitals",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        await db.executeScript(`
          CREATE TABLE User (id INTEGER PRIMARY KEY, v INT);
          CREATE TABLE "Log Book" (id INTEGER PRIMARY KEY, n INT);
          INSERT INTO User VALUES (1, 1), (2, 2), (3, 3);
          INSERT INTO "Log Book" VALUES (1, 10);
        `);
        const rows = async (q, p) => (await (await db.query(q, p)).toArray()).map((r) => r.values().join(":")).join(" ");
        for (const q of [
          'UPDATE User SET v = User.v + 1 WHERE User.id = 1 RETURNING User.v',
          'UPDATE `main`.`User` SET `v` = `main`.`User`.`v` + 1 WHERE (`main`.`User`.`id` = 1 AND 1=1) RETURNING `v` AS `v`',
          'UPDATE USER SET v = user.v + 1 WHERE User.id = 1 RETURNING v',
          'UPDATE User AS U SET v = U.v + 1 WHERE u.id = 1 RETURNING v',
          'UPDATE User SET v = "Log Book".n FROM "Log Book" WHERE "Log Book".id = User.id RETURNING User.v',
          'WITH Pick AS (SELECT 2 AS id) UPDATE User SET v = 0 WHERE User.id IN (SELECT id FROM Pick) RETURNING User.id',
          'UPDATE User SET v = (SELECT max(L.n) FROM "Log Book" L WHERE L.id < User.id) WHERE User.id = 3 RETURNING v',
          'DELETE FROM "Log Book" WHERE EXISTS (SELECT 1 FROM User WHERE User.id = "Log Book".id) RETURNING id',
          'DELETE FROM User WHERE User.id = 3 RETURNING User.id',
        ]) console.log(await rows(q));

        // The cached statement is compiled again when the schema changes.
        const add = "UPDATE User SET v = User.v + ? WHERE User.id = ?";
        await db.execute(add, [1, 2]);
        await db.execute("ALTER TABLE User ADD COLUMN extra TEXT");
        await db.execute(add, [1, 2]);
        await db.executeScript("UPDATE User SET v = User.v * 10 WHERE User.id = 2; DELETE FROM User WHERE User.id = 1");
        console.log(await rows("SELECT User.id, User.v FROM User"));
        await db.execute("UPDATE User SET v = Nope.v").catch((e) => console.log(e.code));
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).lines().collect::<Vec<_>>(),
        [
            "2",
            "3",
            "4",
            "5",
            "10",
            "2",
            "10",
            "1",
            "3",
            "2:20",
            "ERR_DB_UNDEFINED_TABLE"
        ]
    );
}

/// The same inside a trigger, whose statements have no alias to give.
#[test]
fn a_trigger_finds_columns_of_a_table_with_capitals_in_its_name() {
    let out = run(
        "trigger-capitals",
        r#"
        import { connect, sqlite } from "runtime:db";
        const open = () => connect("sqlite:./app.db", { driver: sqlite });
        let db = await open();
        await db.executeScript(`
          CREATE TABLE User (id INTEGER PRIMARY KEY, posts INT DEFAULT 0);
          CREATE TABLE "Order" (id INTEGER PRIMARY KEY, userId INT);
          CREATE TABLE Post (id INTEGER PRIMARY KEY, userId INT);
          INSERT INTO User (id) VALUES (1), (2);
          CREATE TRIGGER Added AFTER INSERT ON Post BEGIN
            UPDATE User SET posts = User.posts + 1 WHERE User.id = NEW.userId;
            INSERT INTO "Order" VALUES (NEW.id, NEW.userId);
          END;
          CREATE TRIGGER Removed AFTER DELETE ON Post BEGIN
            DELETE FROM "Order" WHERE "Order".id = OLD.id;
          END;
        `);
        const show = async () => {
          const users = await (await db.query("SELECT User.posts FROM User ORDER BY id")).toArray();
          const orders = await (await db.query('SELECT id FROM "Order"')).toArray();
          console.log(users.map((r) => r.posts).join(","), orders.map((r) => r.id).join(","));
        };
        await db.execute("INSERT INTO Post VALUES (10, 1), (11, 2), (12, 2)");
        await show();
        // Read back from the file, and after the table is renamed.
        await db.close();
        db = await open();
        await db.execute("DELETE FROM Post WHERE Post.id = 11");
        await show();
        await db.execute("ALTER TABLE User RENAME TO Member");
        await db.execute("INSERT INTO Post VALUES (13, 1)");
        console.log((await (await db.query("SELECT posts FROM Member WHERE id = 1")).first()).posts);
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).lines().collect::<Vec<_>>(),
        ["1,2 10,11,12", "1,2 10,12", "2"]
    );
}

/// Each of these ended the process with a stack overflow (D292). A tree of
/// replies is ordinary data; the rest are what someone who controls the SQL
/// could send.
#[test]
fn deep_data_and_deep_statements_do_not_end_the_process() {
    let out = run(
        "deep-sql",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        await db.execute("PRAGMA foreign_keys = ON");
        await db.executeScript(`
          CREATE TABLE comments (id INTEGER PRIMARY KEY,
            parent INTEGER REFERENCES comments (id) ON DELETE CASCADE);
          INSERT INTO comments WITH RECURSIVE s (i) AS
            (SELECT 1 UNION ALL SELECT i + 1 FROM s WHERE i < 1000)
            SELECT i, nullif(i - 1, 0) FROM s;
          CREATE TABLE t0 (id INTEGER PRIMARY KEY);
          INSERT INTO t0 VALUES (1);
          CREATE VIEW v0 AS SELECT 7 AS x;
        `);
        await db.execute("DELETE FROM comments WHERE id = 1");
        const one = async (sql) => (await (await db.query(sql)).toArray())[0];
        console.log("tree", (await one("SELECT count(*) AS n FROM comments")).n);

        let tables = "", views = "";
        for (let i = 1; i <= 200; i++) {
          tables += `CREATE TABLE t${i} (id INTEGER PRIMARY KEY REFERENCES t${i - 1} (id) ON DELETE CASCADE);
                     INSERT INTO t${i} VALUES (1);`;
          views += `CREATE VIEW v${i} AS SELECT * FROM v${i - 1};`;
        }
        await db.executeScript(tables + views);
        await db.execute("DELETE FROM t0");
        console.log("chain", (await one("SELECT count(*) AS n FROM t200")).n);
        console.log("views", (await one("SELECT x FROM v200")).x);

        const text = {
          union: (n) => "SELECT 1" + " UNION ALL SELECT 1".repeat(n),
          from: (n) => "SELECT * FROM (".repeat(n) + "SELECT 1" + ")".repeat(n),
          with: (n) => "WITH a AS (".repeat(n) + "SELECT 1" + ") SELECT * FROM a".repeat(n),
          ctes: (n) => "WITH c0 AS (SELECT 1)" + Array.from({ length: n }, (_, i) =>
            `, c${i + 1} AS (SELECT * FROM c${i})`).join("") + ` SELECT * FROM c${n}`,
          plus: (n) => "SELECT 1" + "+1".repeat(n),
        };
        for (const [name, make] of Object.entries(text)) {
          const said = [];
          for (const n of [90, 400, 100_000]) {
            try {
              await (await db.query(make(n))).toArray();
              said.push("ok");
            } catch (e) {
              said.push(/nested too deeply|too large/.test(e.message) ? "refused" : e.message);
            }
          }
          console.log(name, said.join(" "));
        }
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).lines().collect::<Vec<_>>(),
        [
            "tree 0",
            "chain 0",
            "views 7",
            "union ok ok refused",
            "from ok ok refused",
            "with ok ok refused",
            "ctes ok ok refused",
            "plus ok refused refused",
        ]
    );
}

/// The engine ignores `PRAGMA foreign_key_check`, so it found nothing in any
/// database. The engine keeps table names in lower case, so those are the
/// names here.
#[test]
fn foreign_key_check_reports_rows_without_a_parent() {
    let out = run(
        "fk-check",
        r#"
        import { connect, sqlite } from "runtime:db";
        const db = await connect("sqlite:./app.db", { driver: sqlite });
        const check = async (q = "PRAGMA foreign_key_check") => {
          const rows = await (await db.query(q)).toArray();
          console.log(rows.map((r) => r.values().join(":")).sort().join(" ") || "none");
        };
        await check();
        await db.executeScript(`
          CREATE TABLE User (id INTEGER PRIMARY KEY, email TEXT COLLATE NOCASE UNIQUE);
          CREATE TABLE Pair (a INT, b INT, PRIMARY KEY (b, a));
          CREATE TABLE "It's ""odd""" (id INTEGER PRIMARY KEY, "user id" INT REFERENCES User,
            email TEXT REFERENCES User (email));
          CREATE TABLE Child (id INTEGER PRIMARY KEY, x INT, y INT, up INT REFERENCES Child (id),
            FOREIGN KEY (x, y) REFERENCES Pair);
          CREATE TABLE Lost (id INTEGER PRIMARY KEY, n INT REFERENCES Nowhere (id));
          INSERT INTO User VALUES (1, 'Ada@x');
          INSERT INTO Pair VALUES (1, 2);
          INSERT INTO "It's ""odd""" VALUES (1, 1, 'ada@X'), (2, 9, NULL), (3, NULL, 'bob@x');
          INSERT INTO Child VALUES (1, 2, 1, 1), (2, 1, 2, 1), (3, 1, NULL, 8);
          INSERT INTO Lost VALUES (5, 1), (6, NULL);
        `);
        await check();
        await check("pragma main.Foreign_Key_Check('child') -- one table");
        await check("PRAGMA foreign_key_check(User)");
        const rows = await db.query("PRAGMA foreign_key_check(Lost)");
        console.log(rows.columns.map((c) => c.name).join(","));
        console.log(JSON.stringify((await rows.toArray())[0].toObject()));
        // Asked again, it looks again: at the rows, and at the schema.
        await db.executeScript("DELETE FROM Lost; CREATE TABLE Nowhere (id INTEGER PRIMARY KEY)");
        await check("PRAGMA foreign_key_check(Lost)");
        await db.execute("INSERT INTO Lost VALUES (7, 1)");
        await check("PRAGMA foreign_key_check(Lost)");
        console.log((await (await db.query("SELECT 'foreign_key_check' AS a")).first()).a);
        // As many keys as a large schema has.
        const many = Array.from({ length: 600 }, (_, i) =>
          `CREATE TABLE t${i} (id INTEGER PRIMARY KEY, u INT REFERENCES User (id));`);
        await db.executeScript(many.join("") + "INSERT INTO t599 VALUES (1, 77)");
        console.log((await (await db.query("PRAGMA foreign_key_check")).toArray()).length);
        await db.execute("CREATE TABLE Bad (x INT REFERENCES Pair)");
        await check("PRAGMA foreign_key_check(Bad)").catch((e) => console.log(e.message));
        await db.close();
        "#,
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).lines().collect::<Vec<_>>(),
        [
            "none",
            "child:2:pair:0 child:3:child:1 it's \"odd\":2:user:1 it's \"odd\":3:user:0 lost:5:nowhere:0",
            "child:2:pair:0 child:3:child:1",
            "none",
            "table,rowid,parent,fkid",
            r#"{"table":"lost","rowid":5,"parent":"nowhere","fkid":0}"#,
            "none",
            "lost:7:nowhere:0",
            "foreign_key_check",
            "6",
            "foreign key mismatch - \"bad\" referencing \"pair\"",
        ]
    );
}
