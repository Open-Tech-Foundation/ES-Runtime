//! End-to-end tests for `runtime:queue` (DECISIONS.md D305).
//!
//! They drive the real `esrun` binary: what the module promises is about
//! processes that end and are started again. Most serve and add in one program,
//! which every platform can; the ones over a Unix socket are `cfg(unix)`.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

mod common;

fn dir(name: &str) -> PathBuf {
    let path = common::tmpdir().join(format!("queue-{name}"));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create temp dir");
    path
}

const GRANTS: [&str; 4] = [
    "--allow-read",
    "--allow-write",
    "--allow-imports",
    "--allow-workers",
];

fn command(base: &Path, name: &str, source: &str, more: &[String]) -> Command {
    std::fs::write(base.join(name), source).expect("write module");
    let mut command = Command::new(common::esrun_bin());
    command
        .current_dir(base)
        .args(if more.is_empty() {
            GRANTS.map(str::to_owned).to_vec()
        } else {
            more.to_vec()
        })
        .arg(name)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn finish(out: &Output) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "esrun failed: {stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

/// Runs a program to its end. One that never ends is a failure with its output,
/// not a suite that hangs.
fn output(command: &mut Command) -> String {
    let child = command.spawn().expect("spawn esrun");
    let id = child.id();
    let (done, waiting) = std::sync::mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        let late = waiting.recv_timeout(Duration::from_secs(25)).is_err();
        if late {
            end(id);
        }
        late
    });
    let out = child.wait_with_output().expect("run esrun");
    let _ = done.send(());
    let late = watchdog.join().expect("watchdog");
    assert!(
        !late,
        "did not end: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    finish(&out)
}

/// Ends a process by its id: `wait_with_output` has the `Child`.
fn end(id: u32) {
    let id = id.to_string();
    let _ = if cfg!(windows) {
        Command::new("taskkill").args(["/F", "/PID", &id]).output()
    } else {
        Command::new("kill").args(["-9", &id]).output()
    };
}

fn run(base: &Path, source: &str) -> String {
    output(&mut command(base, "app.mjs", source, &[]))
}

/// A program left running. It ends with the test, however the test ends.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Ends a program the way a crash does.
fn kill(running: Running) {
    drop(running);
}

/// Starts a program and reads its output up to the line `until`, then leaves it
/// running. Answers with what it said so far.
fn start(base: &Path, name: &str, source: &str, more: &[String], until: &str) -> (Running, String) {
    let mut running = Running(
        command(base, name, source, more)
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn esrun"),
    );
    let mut said = String::new();
    let mut out = BufReader::new(running.0.stdout.as_mut().expect("piped stdout"));
    loop {
        let mut line = String::new();
        let read = out.read_line(&mut line).expect("read stdout");
        assert!(read > 0, "ended before {until:?}: {said}");
        said.push_str(&line);
        if line.trim() == until {
            return (running, said);
        }
    }
}

/// The start every program shares. `serve` fills in the store and the module.
const HEAD: &str = r#"
    import { TaskQueue, sqlite, QueueError } from "runtime:queue";
    const failures = [];
    const serve = (options = {}) => TaskQueue.serve({
      store: sqlite("./q.db"),
      module: new URL("./tasks.mjs", import.meta.url),
      onError: (e, task) => failures.push([task?.name ?? null, task?.attempts ?? null, e.code ?? e.name]),
      ...options,
    });
    // Resolves with the events once `done` says there are enough.
    const watch = (queue, done) => {
      const seen = [];
      const all = (async () => {
        for await (const e of queue.events()) {
          seen.push(e);
          if (done(seen)) return seen;
        }
      })();
      // The listener is in place once the generator has first run.
      return new Promise((r) => setTimeout(() => r({ all, seen }), 0));
    };
    const count = (type, n) => (seen) => seen.filter((e) => e.type === type).length === n;
    const code = (p) => p.then(() => "none", (e) => e.code ?? e.name);
    // Resolves once a handler has written `n` lines to `name`'s log.
    const lines = async (name, n) => {
      const { file } = await import("runtime:fs");
      for (;;) {
        const text = await file(`./${name}.log`).text().catch(() => "");
        if (text.split("\n").length > n) return;
        await new Promise((r) => setTimeout(r, 5));
      }
    };
"#;

/// Writes `tasks.mjs` and runs `body` as the program.
fn program(name: &str, tasks: &str, body: &str) -> String {
    let base = dir(name);
    write_tasks(&base, tasks);
    run(&base, &format!("{HEAD}{body}"))
}

fn write_tasks(base: &Path, tasks: &str) {
    std::fs::write(
        base.join("tasks.mjs"),
        format!(r#"import {{ defineTask, PermanentError }} from "runtime:queue"; {tasks}"#),
    )
    .expect("write tasks");
}

/// A task that writes a line to a file named after it: what ran, seen from
/// outside every process.
const LOG: &str = r#"
    import { exists, write } from "runtime:fs";
    const log = (name, text) => write(`./${name}.log`, text + "\n", { append: true });
"#;

fn logged(base: &Path, name: &str) -> Vec<String> {
    std::fs::read_to_string(base.join(format!("{name}.log")))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

// ---- running a task ---------------------------------------------------------

#[test]
fn a_task_runs_with_the_payload_it_was_added_with() {
    let out = program(
        "runs",
        r#"defineTask("echo", async (payload, { id, name, attempt, signal, progress }) => {
             progress({ payload, id, name, attempt, signal: signal instanceof AbortSignal });
           });"#,
        r#"const q = await serve();
           const { all } = await watch(q, count("done", 1));
           const payload = { text: "ü\n", list: [1, null, true, { deep: 0.5 }] };
           const { id, added } = await q.add("echo", payload);
           const got = (await all).find((e) => e.type === "progress").progress;
           console.log(added, got.id === id, got.name, got.attempt, got.signal);
           console.log(JSON.stringify(got.payload) === JSON.stringify(payload));
           console.log(await q.get(id), JSON.stringify(await q.stats()));
           await q.stop();"#,
    );
    assert_eq!(
        out,
        "true true echo 1 true\ntrue\nnull {\"waiting\":0,\"running\":0,\"failed\":0,\"paused\":false,\"pausedTasks\":[]}\n"
    );
}

#[test]
fn a_payload_too_large_to_keep_in_memory_arrives_whole() {
    let out = program(
        "large",
        r#"defineTask("size", async (p, { progress }) => progress([p.length, p.at(-1)]));"#,
        r#"const q = await serve();
           await q.pause();
           const { all } = await watch(q, count("done", 2));
           await q.add("size", "a".repeat(100_000) + "z");
           await q.resume();
           await q.add("size", "b".repeat(5000) + "y");
           console.log(JSON.stringify((await all).filter((e) => e.type === "progress").map((e) => e.progress).sort()));
           await q.stop();"#,
    );
    assert_eq!(out, "[[100001,\"z\"],[5001,\"y\"]]\n");
}

#[test]
fn values_json_would_change_and_bad_options_are_refused_where_they_are_added() {
    let out = program(
        "refused",
        r#"defineTask("t", async () => {});"#,
        r#"const q = await serve({ maxTasks: 3 });
           const says = (p) => p.then(() => "added", (e) => `${e.name} ${e.code ?? ""} ${e.message}`);
           for (const p of [new Date(0), new Map(), 1n, NaN, { a: [undefined] }, { a: new Uint8Array(1) }, { toJSON() {} }]) {
             console.log(await says(q.add("t", p)));
           }
           const loop = {}; loop.self = loop;
           console.log(await says(q.add("t", loop)));
           console.log(await says(q.add("t", { gone: undefined })));
           console.log(await code(q.add("t", "x".repeat(128 * 1024))));
           console.log(await code(q.add("t", "é".repeat(70 * 1024))));
           console.log(await says(q.add("nope")));
           for (const o of [{ dealy: 1 }, { delay: "soon" }, { delay: 1, runAt: 1 }, { priority: 1.5 }, { key: "" }, { keepKey: "1d" }, { runAt: "tomorrow" }]) {
             console.log(await code(q.add("t", null, o)));
           }
           await q.pause();
           console.log(await code(q.addMany([1, 2, 3, 4].map((payload) => ({ task: "t", payload })))), (await q.stats()).waiting);
           await q.stop();"#,
    );
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].contains("payload is a Date"), "{out}");
    assert!(lines[1].contains("payload is a Map"), "{out}");
    assert!(lines[2].contains("a bigint"), "{out}");
    assert!(lines[3].contains("NaN"), "{out}");
    assert!(lines[4].contains("payload.a[0] is undefined"), "{out}");
    assert!(lines[5].contains("payload.a is a Uint8Array"), "{out}");
    assert!(
        lines[6].contains("function") || lines[6].contains("toJSON"),
        "{out}"
    );
    assert!(lines[7].contains("holds itself"), "{out}");
    assert_eq!(lines[8], "added");
    assert_eq!(lines[9], "ERR_QUEUE_PAYLOAD_TOO_LARGE");
    assert_eq!(lines[10], "ERR_QUEUE_PAYLOAD_TOO_LARGE");
    assert!(
        lines[11].contains("ERR_QUEUE_UNKNOWN_TASK")
            && lines[11].contains("the queue's tasks: \"t\""),
        "{out}"
    );
    assert_eq!(&lines[12..19], &["TypeError"; 7], "{out}");
    assert_eq!(lines[19], "ERR_QUEUE_FULL 0", "all of them or none");
}

// ---- failing ----------------------------------------------------------------

#[test]
fn a_failure_is_retried_then_kept_and_can_be_put_back() {
    let out = program(
        "retries",
        r#"defineTask("flaky", { retries: 2, backoff: { delay: 10 } }, async (p, { attempt }) => {
             if (attempt <= p) { const e = new RangeError(`try ${attempt}`); e.code = "E_TRY"; throw e; }
           });
           defineTask("never", { retries: 5 }, async () => { throw new PermanentError("no use"); });"#,
        r#"const q = await serve();
           const { all } = await watch(q, (s) => s.filter((e) => e.type === "done" || e.type === "failed").length === 3);
           await q.add("flaky", 2);
           const lost = await q.add("flaky", 9);
           await q.add("never");
           const seen = await all;
           console.log(seen.filter((e) => e.type === "retry").length, JSON.stringify(failures.sort()));
           const kept = await q.get(lost.id);
           console.log(kept.state, kept.attempts, JSON.stringify(kept.error));
           const [first, second, ...none] = await q.failed();
           console.log(none.length, first.payload, second.payload, (await q.failed({ before: first.id })).length);
           const again = await watch(q, count("failed", 1));
           console.log(await q.retry(lost.id), await q.retry(lost.id + "0"));
           console.log((await again.all).filter((e) => e.type === "started").map((e) => e.attempt).join());
           console.log(await q.discard(lost.id), await q.discard(lost.id), (await q.stats()).failed);
           await q.stop();"#,
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[0],
        r#"4 [["flaky",3,"E_TRY"],["never",1,"PermanentError"]]"#
    );
    assert_eq!(
        lines[1],
        r#"failed 3 {"name":"RangeError","message":"try 3","code":"E_TRY"}"#
    );
    assert!(
        lines[2].starts_with("0 ") && lines[2].ends_with(" 1"),
        "{out}"
    );
    assert_eq!(lines[3], "true false");
    assert_eq!(lines[4], "1,2,3", "a task put back has all its tries");
    assert_eq!(lines[5], "true false 1");
}

#[test]
fn a_handler_past_its_timeout_is_told_and_one_that_ignores_it_loses_its_worker() {
    // `stuck` never returns to its event loop. `beside` shares its worker, and
    // is run again without being charged a try.
    let base = dir("timeout");
    write_tasks(
        &base,
        &format!(
            r#"{LOG}
            defineTask("polite", {{ retries: 0, timeout: 100 }}, (p, {{ signal }}) =>
              new Promise((_, reject) => signal.addEventListener("abort", () => reject(new Error(signal.reason.code)))));
            defineTask("beside", {{ retries: 0, timeout: "1m" }}, async (p, {{ attempt }}) => {{
              await log("beside", String(attempt));
              if (!(await exists("./again"))) {{
                await write("./again", "x");
                await new Promise(() => {{}});
              }}
            }});
            defineTask("stuck", {{ retries: 0, timeout: 100 }}, () => {{ for (;;); }});"#
        ),
    );
    let out = run(
        &base,
        &format!(
            r#"{HEAD}
            const q = await serve({{ workers: 1, permissions: ["read", "write"] }});
            const polite = await watch(q, count("failed", 1));
            await q.add("polite");
            await polite.all;
            const {{ all }} = await watch(q, (s) => count("failed", 1)(s) && count("done", 1)(s));
            await q.add("beside");
            await lines("beside", 1);
            await q.add("stuck");
            await all;
            console.log(JSON.stringify(failures));
            await q.stop();"#
        ),
    );
    assert_eq!(
        out,
        "[[\"polite\",1,\"ERR_QUEUE_TIMEOUT\"],[\"stuck\",1,\"ERR_QUEUE_TIMEOUT\"]]\n"
    );
    assert_eq!(logged(&base, "beside"), ["1", "1"]);
}

#[test]
fn a_worker_that_ends_is_replaced_and_its_task_tried_again() {
    let out = program(
        "worker-lost",
        r#"defineTask("crash", { retries: 1, backoff: { delay: 10 } }, async () => {
             setTimeout(() => { throw new Error("nobody catches this"); }, 0);
             await new Promise(() => {});
           });
           defineTask("fine", async () => {});"#,
        r#"const q = await serve({ workers: 1 });
           const { all } = await watch(q, (s) => count("failed", 1)(s) && count("done", 1)(s));
           await q.add("crash");
           await q.add("fine", null, { delay: 200 });
           await all;
           console.log(JSON.stringify(failures));
           await q.stop();"#,
    );
    assert_eq!(out, "[[\"crash\",2,\"ERR_QUEUE_WORKER_LOST\"]]\n");
}

/// The module throws from its second evaluation on, so the worker that ended can
/// never be replaced. The queue says so, and still stops at once.
#[test]
fn a_queue_stops_at_once_while_a_worker_cannot_be_replaced() {
    let base = dir("irreplaceable");
    write_tasks(
        &base,
        r#"import { exists, write } from "runtime:fs";
           if (await exists("./started")) throw new Error("only once");
           await write("./started", "x");
           defineTask("crash", { retries: 0 }, async () => {
             setTimeout(() => { throw new Error("nobody catches this"); }, 0);
             await new Promise(() => {});
           });"#,
    );
    let out = run(
        &base,
        &format!(
            r#"{HEAD}
            const q = await serve({{ workers: 1, permissions: ["read", "write"] }});
            await q.add("crash");
            while (failures.length < 2 || !failures.some((f) => f[0] === "crash")) await new Promise((r) => setTimeout(r, 5));
            // Which is heard first depends on the disk.
            const of = (name) => JSON.stringify(failures.find((f) => f[0] === name));
            console.log(of("crash"), of(null));
            const at = performance.now();
            await q.stop();
            console.log(performance.now() - at < 1000);"#
        ),
    );
    assert_eq!(
        out,
        "[\"crash\",1,\"ERR_QUEUE_WORKER_LOST\"] [null,null,\"ERR_QUEUE_WORKER_LOST\"]\ntrue\n"
    );
}

#[test]
fn a_module_that_cannot_be_served_says_why() {
    let base = dir("module");
    let try_with = |tasks: &str| {
        write_tasks(&base, tasks);
        run(
            &base,
            &format!(
                r#"{HEAD} console.log(await serve().then((q) => q.stop().then(() => "served"), (e) => e.message));"#
            ),
        )
    };
    assert!(try_with("").contains("defines no tasks"));
    assert!(try_with(r#"throw new Error("bad config");"#).contains("bad config"));
    assert!(
        try_with(r#"defineTask("a", () => {}); defineTask("a", () => {});"#)
            .contains("already defined")
    );
    assert!(
        try_with(r#"defineTask("a", { retry: 1 }, () => {});"#)
            .contains("unknown option \"retry\"")
    );
    // And the file is not left locked behind it.
    assert_eq!(try_with(r#"defineTask("a", () => {});"#).trim(), "served");
}

// ---- keys -------------------------------------------------------------------

#[test]
fn a_key_admits_one_unfinished_task_and_is_kept_after_when_asked() {
    let out = program(
        "keys",
        r#"defineTask("t", async (p) => { if (p === "fail") throw new PermanentError("x"); });"#,
        r#"const q = await serve();
           await q.pause();
           const many = await Promise.all(Array.from({ length: 50 }, () => q.add("t", 1, { key: "a" })));
           console.log(many.filter((r) => r.added).length, new Set(many.map((r) => r.id)).size);
           const pair = await q.addMany([{ task: "t", key: "b" }, { task: "t", key: "b" }]);
           console.log(pair[0].added, pair[1].added, pair[0].id === pair[1].id);
           const kept = await q.add("t", 1, { key: "c", keepKey: "1h" });
           const brief = await q.add("t", 1, { key: "d", keepKey: 1 });
           const bad = await q.add("t", "fail", { key: "e", keepKey: "1h" });
           const { all } = await watch(q, (s) => count("done", 4)(s) && count("failed", 1)(s));
           await q.resume();
           await all;
           await new Promise((r) => setTimeout(r, 20));
           await q.pause();
           const again = async (key) => { const r = await q.add("t", 1, { key }); return [r.added, r.id]; };
           console.log((await again("a"))[0], (await again("d"))[0], (await again("e"))[0]);
           const c = await again("c");
           console.log(c[0], c[1] === kept.id, await q.get(kept.id));
           console.log(await code(q.retry(bad.id)));
           await q.stop();"#,
    );
    assert_eq!(
        out,
        "1 1\ntrue false true\ntrue true true\nfalse true null\nERR_QUEUE_KEY_IN_USE\n"
    );
}

// ---- choosing ---------------------------------------------------------------

#[test]
fn tasks_start_by_priority_then_time_and_not_before_they_are_due() {
    let out = program(
        "order",
        r#"defineTask("a", async () => {}); defineTask("b", async () => {});"#,
        r#"const q = await serve({ workers: 1, concurrency: 1 });
           await q.pause();
           const ids = {};
           const add = async (label, ...args) => { ids[(await q.add(...args)).id] = label; };
           const due = Date.now() + 300;
           await add("late", "a", null, { runAt: due, priority: -2 });
           await add("first", "a");
           await add("second", "b");
           await add("urgent", "b", null, { priority: 5 });
           await add("least", "a", null, { priority: -1 });
           await add("overdue", "b", null, { runAt: new Date(1000) });
           const { all } = await watch(q, count("done", 6));
           await q.resume();
           const begun = (await all).filter((e) => e.type === "started");
           console.log(begun.map((e) => ids[e.id]).join(" "), begun.at(-1).at >= due);
           await q.stop();"#,
    );
    assert_eq!(out, "urgent overdue first second least late true\n");
}

/// With room for 50 tasks of each name rather than 10,000: what is under test is
/// the seam between memory and disk, and a debug build is slow at filling it.
#[test]
fn a_backlog_larger_than_memory_keeps_its_order_and_loses_nothing() {
    let base = dir("backlog");
    opened_module(&base, &[("const WINDOW = 10_000;", "const WINDOW = 50;")]);
    write_tasks(
        &base,
        r#"defineTask("t", async () => {}); defineTask("u", async () => {});"#,
    );
    let out = run(
        &base,
        r#"
        import { TaskQueue, sqlite } from "./inside.mjs";
        const q = await TaskQueue.serve({ store: sqlite("./q.db"), module: new URL("./tasks.mjs", import.meta.url), workers: 2, concurrency: 7 });
        await q.pause();
        const priority = new Map();
        const N = 700;
        const add = async (task, given) => {
          for (let at = 0; at < N; at += 35) {
            const tasks = Array.from({ length: 35 }, (_, i) => ({ task, ...given(at + i) }));
            (await q.addMany(tasks)).forEach((r, i) => priority.set(r.id, tasks[i].priority));
          }
        };
        await add("t", (i) => ({ priority: (i * 7) % 5 }));
        // Due over the next moments, and not in the order they are added.
        const soon = Date.now() + 600;
        await add("u", (i) => ({ runAt: soon + ((i * 37) % N) }));
        console.log((await q.stats()).waiting);
        let done = 0, wrong = 0, last = 9;
        const seen = new Set();
        const finished = (async () => {
          for await (const e of q.events()) {
            if (e.type === "started") {
              if (seen.has(e.id)) wrong++;
              seen.add(e.id);
              const p = priority.get(e.id);
              if (p !== undefined) { if (p > last) wrong++; last = p; }
            }
            if (e.type === "done" && ++done === 2 * N + 100) return;
          }
        })();
        await new Promise((r) => setTimeout(r, 0));
        await q.resume();
        // More arrive while it runs, some ahead of what is on disk.
        for (let i = 0; i < 100; i++) priority.set((await q.add("u", null, { priority: i % 2 ? 9 : -9 })).id, undefined);
        await finished;
        console.log(done, seen.size, wrong, (await q.stats()).waiting);
        await q.stop();"#,
    );
    assert_eq!(out, "1400\n1500 1500 0 0\n");
}

#[test]
fn a_task_has_its_own_limits_on_how_many_run_and_how_often() {
    let out = program(
        "limits",
        r#"let now = 0, most = 0;
           defineTask("narrow", { concurrency: 2 }, async (p, { progress }) => {
             most = Math.max(most, ++now);
             await new Promise((r) => setTimeout(r, 20));
             now--; progress(most);
           });
           defineTask("rated", { rate: { max: 3, per: 400 } }, async () => {});"#,
        r#"const q = await serve({ workers: 1, concurrency: 20 });
           const { all } = await watch(q, count("done", 14));
           await Promise.all([
             ...Array.from({ length: 7 }, () => q.add("narrow")),
             ...Array.from({ length: 7 }, () => q.add("rated")),
           ]);
           const seen = await all;
           console.log(Math.max(...seen.filter((e) => e.type === "progress").map((e) => e.progress)));
           const at = seen.filter((e) => e.type === "started" && e.name === "rated").map((e) => e.at);
           console.log(at[3] - at[0] >= 380, at[6] - at[3] >= 380, at[2] - at[0] < 380);
           await q.stop();"#,
    );
    assert_eq!(out, "2\ntrue true true\n");
}

#[test]
fn a_waiting_task_is_cancelled_and_a_running_one_told() {
    let out = program(
        "cancel",
        r#"defineTask("wait", { retries: 9 }, (p, { signal }) =>
             new Promise((_, reject) => signal.addEventListener("abort", () => reject(signal.reason))));"#,
        r#"const q = await serve();
           const { all } = await watch(q, count("cancelled", 2));
           const running = await q.add("wait", null, { key: "r" });
           const waiting = await q.add("wait", null, { delay: "1h", key: "w" });
           while ((await q.get(running.id)).state !== "running") await new Promise((r) => setTimeout(r, 5));
           console.log(await q.cancel(running.id), await q.cancel(waiting.id), await q.cancel(waiting.id), await q.cancel("other-1"));
           await all;
           console.log(await q.get(running.id), await q.get(waiting.id), JSON.stringify(failures));
           await q.pause();
           console.log((await q.add("wait", null, { key: "r" })).added, (await q.add("wait", null, { key: "w" })).added);
           await q.stop();"#,
    );
    assert_eq!(out, "true true false false\nnull null []\ntrue true\n");
}

// ---- processes that end -----------------------------------------------------

/// Killed while one task runs and others wait: every task that was answered for
/// runs in the next process, the interrupted one as its second try.
#[test]
fn everything_answered_for_survives_a_kill() {
    let base = dir("kill");
    write_tasks(
        &base,
        &format!(
            r#"{LOG}
            defineTask("t", {{ retries: 1 }}, async (p, {{ attempt, id }}) => {{
              await log("ran", `${{p}} ${{attempt}} ${{id}}`);
              if (p === "hang" && attempt === 1) await new Promise(() => {{}});
            }});
            defineTask("last", {{ retries: 0 }}, async () => {{ await log("last", "x"); await new Promise(() => {{}}); }});"#
        ),
    );
    let first = format!(
        r#"{HEAD}
        const q = await serve({{ permissions: ["read", "write"] }});
        const {{ all }} = await watch(q, count("started", 2));
        const hang = await q.add("t", "hang", {{ key: "h" }});
        await q.add("last");
        await all;
        await lines("ran", 1); await lines("last", 1);
        await q.pause("t");
        for (let i = 0; i < 20; i++) await q.add("t", i, {{ delay: i % 2 ? 100 : 0 }});
        console.log(hang.id);
        console.log("READY");"#
    );
    let (child, said) = start(&base, "one.mjs", &first, &[], "READY");
    kill(child);
    assert_eq!(logged(&base, "last"), ["x"]);
    let hang = said.lines().next().expect("the id");

    let out = run(
        &base,
        &format!(
            r#"{HEAD}
            const q = await serve({{ permissions: ["read", "write"] }});
            console.log(JSON.stringify(await q.stats()));
            const {{ all }} = await watch(q, count("done", 21));
            await q.resume("t");
            await all;
            console.log(JSON.stringify(failures));
            await q.stop();"#
        ),
    );
    assert!(
        out.contains(r#""pausedTasks":["t"]"#),
        "a pause outlives its process: {out}"
    );
    assert!(
        out.contains(r#"[["last",1,"ERR_QUEUE_INTERRUPTED"]]"#),
        "{out}"
    );
    let mut ran = logged(&base, "ran");
    assert_eq!(ran.len(), 22, "{ran:?}");
    assert_eq!(ran[0], format!("hang 1 {hang}"));
    assert!(
        ran.contains(&format!("hang 2 {hang}")),
        "the same id: {ran:?}"
    );
    ran.retain(|l| !l.starts_with("hang"));
    let mut numbers: Vec<u32> = ran
        .iter()
        .map(|l| {
            l.split(' ')
                .next()
                .expect("payload")
                .parse()
                .expect("number")
        })
        .collect();
    numbers.sort_unstable();
    assert_eq!(numbers, (0..20).collect::<Vec<_>>());
}

#[test]
fn a_stop_waits_and_what_it_cuts_short_runs_again_uncharged() {
    let base = dir("stop");
    write_tasks(
        &base,
        &format!(
            r#"{LOG}
            defineTask("quick", async () => {{ await new Promise((r) => setTimeout(r, 150)); await log("quick", "done"); }});
            defineTask("long", {{ retries: 0 }}, async (p, {{ attempt }}) => {{
              await log("long", String(attempt));
              if (logged++ === 0 && p === "first") await new Promise(() => {{}});
            }});
            let logged = 0;"#
        ),
    );
    let body = |add: &str| {
        format!(
            r#"{HEAD}
            const q = await serve({{ permissions: ["read", "write"], workers: 1 }});
            {add}
            const stopping = q.stop({{ grace: 600 }});
            console.log(await code(q.add("quick")));
            await stopping;
            console.log(JSON.stringify(failures));"#
        )
    };
    let started = r#"const { all } = await watch(q, count("started", 2));
        await q.add("quick"); await q.add("long", "first"); await all; await lines("long", 1);"#;
    assert_eq!(run(&base, &body(started)), "ERR_QUEUE_STOPPED\n[]\n");
    assert_eq!(logged(&base, "quick"), ["done"]);
    assert_eq!(logged(&base, "long"), ["1"]);
    run(&base, &body(r#"await lines("long", 2);"#));
    assert_eq!(logged(&base, "long"), ["1", "1"]);
}

#[test]
fn ids_are_not_reused_after_a_restart() {
    let base = dir("ids");
    write_tasks(&base, r#"defineTask("t", async () => {});"#);
    let source = format!(
        r#"{HEAD}
        const q = await serve();
        const {{ all }} = await watch(q, count("done", 1));
        console.log((await q.add("t")).id);
        await all;
        await q.stop();"#
    );
    let ids: Vec<String> = (0..3).map(|_| run(&base, &source)).collect();
    assert!(
        ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2],
        "{ids:?}"
    );
}

#[test]
fn a_second_process_is_refused_the_same_file() {
    let base = dir("locked");
    write_tasks(&base, r#"defineTask("t", async () => {});"#);
    let holder = format!(r#"{HEAD} const q = await serve(); console.log("READY");"#);
    let (child, _) = start(&base, "one.mjs", &holder, &[], "READY");
    let ask = format!(r#"{HEAD} console.log(await code(serve())); "#);
    assert_eq!(run(&base, &ask), "ERR_QUEUE_LOCKED\n");
    kill(child);
}

// ---- schedules --------------------------------------------------------------

#[test]
fn a_schedule_adds_its_task_and_one_missed_while_down_runs_once() {
    let base = dir("schedule");
    write_tasks(
        &base,
        r#"defineTask("tick", async (p, { progress }) => progress(p));"#,
    );
    let out = run(
        &base,
        &format!(
            r#"{HEAD}
            const q = await serve({{ schedules: [
              {{ task: "tick", every: "1s", payload: "every" }},
              {{ name: "yearly", task: "tick", cron: "0 0 1 1 *", timeZone: "Asia/Kolkata", payload: "cron" }},
            ] }});
            const {{ all }} = await watch(q, count("done", 2));
            console.log((await all).filter((e) => e.type === "progress").map((e) => e.progress).join());
            await q.stop();
            console.log(await code(serve({{ schedules: [{{ task: "tick", every: "1h" }}, {{ task: "tick", every: "2h" }}] }})));
            console.log(await code(serve({{ schedules: [{{ task: "none", every: "1h" }}] }})));"#
        ),
    );
    assert_eq!(out, "every,every\nTypeError\nERR_QUEUE_UNKNOWN_TASK\n");

    // As if the process had been down over the turn of three years.
    let out = run(
        &base,
        &format!(
            r#"{HEAD}
            import {{ connect, sqlite as driver }} from "runtime:db";
            const db = await connect("sqlite:./q.db", {{ driver }});
            const row = async () => JSON.parse((await (await db.query("SELECT value FROM meta WHERE key = 'schedule:yearly'")).first()).value);
            const next = await row();
            const at = Temporal.Instant.fromEpochMilliseconds(next.next).toZonedDateTimeISO("Asia/Kolkata");
            console.log(at.month, at.day, at.hour, at.minute);
            await db.execute("UPDATE meta SET value = ? WHERE key = 'schedule:yearly'", [JSON.stringify({{ ...next, next: next.next - 3 * 366 * 86400000 }})]);
            await db.close();
            const q = await serve({{ schedules: [{{ name: "yearly", task: "tick", cron: "0 0 1 1 *", timeZone: "Asia/Kolkata", payload: "cron" }}] }});
            await new Promise((r) => setTimeout(r, 0));
            const {{ seen }} = await watch(q, () => false);
            await q.add("tick", "mark");
            await new Promise((r) => setTimeout(r, 400));
            await q.stop();
            const again = await connect("sqlite:./q.db", {{ driver }});
            const left = await (await again.query("SELECT value FROM meta WHERE key LIKE 'schedule:%'")).toArray();
            const last = Number((await (await again.query("SELECT value FROM meta WHERE key = 'last_id'")).first()).value);
            console.log(left.length, JSON.parse(left[0].toObject().value).next === next.next, last);"#
        ),
    );
    // Ids 1 and 2 were the two ticks; 3 is the missed one and 4 the mark.
    assert_eq!(out, "1 1 0 0\n1 true 4\n");
}

/// The module's own source with its inner parts exported: the calendar needs
/// dates no test can wait for, and a disk that fails cannot be asked for.
fn opened_module(base: &Path, changes: &[(&str, &str)]) {
    let mut source = concat!(
        include_str!("../../runtime/src/runtime_modules/queue.js"),
        include_str!("../../runtime/src/runtime_modules/queue_schedule.js"),
        "\nexport { cron, storeOf, SqliteStore };\n"
    )
    .to_owned();
    for (from, to) in changes {
        assert!(source.contains(from), "the module no longer says {from}");
        source = source.replace(from, to);
    }
    std::fs::write(base.join("inside.mjs"), source).expect("write module");
}

#[test]
fn cron_expressions_name_the_times_cron_says_they_do() {
    let base = dir("cron");
    opened_module(&base, &[]);
    let out = run(
        &base,
        r#"
        import { cron } from "./inside.mjs";
        const next = (expression, from, zone = "UTC", n = 1) => {
          const f = cron(expression, zone);
          let at = Temporal.Instant.from(from).epochMilliseconds;
          const out = [];
          for (; n > 0; n--) out.push(Temporal.Instant.fromEpochMilliseconds((at = f(at))).toZonedDateTimeISO(zone).toString().slice(0, 22));
          console.log(out.join(" "));
        };
        next("*/20 * * * *", "2026-01-01T00:05:00Z", "UTC", 3);
        next("0 6 * * *", "2026-01-01T06:00:00Z");
        next("0 6 * * 1-5", "2026-01-02T07:00:00Z");
        next("30 9 1,15 * MON", "2026-01-01T10:00:00Z", "UTC", 2);
        next("0 0 29 2 *", "2096-03-01T00:00:00Z");
        next("0 0 * JAN SUN", "2026-01-31T00:00:00Z");
        next("0 0 * * 7", "2026-01-01T00:00:00Z");
        next("5 10-14/2 * * *", "2026-01-01T10:05:00Z", "UTC", 3);
        // Berlin skips 02:00-03:00 on 2026-03-29 and repeats it on 2026-10-25.
        next("30 2 * * *", "2026-03-28T12:00:00Z", "Europe/Berlin", 2);
        next("30 2 * * *", "2026-10-24T12:00:00Z", "Europe/Berlin", 2);
        next("30 * * * *", "2026-10-24T23:45:00Z", "Europe/Berlin", 3);
        for (const bad of ["* * * *", "60 * * * *", "*/0 * * * *", "5-1 * * * *", "a * * * *", "0 0 31 2 *", "0 0 * FOO *"]) {
          try { cron(bad, "UTC")(0); console.log("accepted", bad); } catch (e) { console.log(e.name); }
        }"#,
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        &lines[..11],
        &[
            "2026-01-01T00:20:00+00 2026-01-01T00:40:00+00 2026-01-01T01:00:00+00",
            "2026-01-02T06:00:00+00",
            "2026-01-05T06:00:00+00",
            "2026-01-05T09:30:00+00 2026-01-12T09:30:00+00",
            "2104-02-29T00:00:00+00",
            "2027-01-03T00:00:00+00",
            "2026-01-04T00:00:00+00",
            "2026-01-01T12:05:00+00 2026-01-01T14:05:00+00 2026-01-02T10:05:00+00",
            "2026-03-29T03:30:00+02 2026-03-30T02:30:00+02",
            "2026-10-25T02:30:00+02 2026-10-26T02:30:00+01",
            "2026-10-25T02:30:00+02 2026-10-25T02:30:00+01 2026-10-25T03:30:00+01",
        ],
        "{out}"
    );
    assert_eq!(&lines[11..], &["TypeError"; 7], "{out}");
}

// ---- a store that fails -----------------------------------------------------

/// A commit that fails is an add refused, never one lost or one half made; and
/// an outcome that could not be written is written later, not run again.
#[test]
fn a_store_that_refuses_a_write_loses_and_repeats_nothing() {
    let base = dir("storage");
    opened_module(&base, &[]);
    write_tasks(
        &base,
        r#"defineTask("t", async (p, { progress }) => progress(p));"#,
    );
    let out = run(
        &base,
        r#"
        import { TaskQueue, storeOf, SqliteStore } from "./inside.mjs";
        let failing = false;
        class Failing extends SqliteStore {
          commit(batch) { return failing ? Promise.reject(new Error("disk full")) : super.commit(batch); }
        }
        const store = {};
        storeOf.set(store, () => new Failing("./q.db"));
        const problems = [];
        const q = await TaskQueue.serve({ store, module: new URL("./tasks.mjs", import.meta.url), onError: (e, t) => problems.push([e.code, t]) });
        const ran = [];
        (async () => { for await (const e of q.events()) if (e.type === "progress") { ran.push(e.progress); if (e.progress === "a") failing = true; } })();
        await new Promise((r) => setTimeout(r, 0));
        const later = await q.add("t", "later", { delay: "1h", key: "k" });
        await q.add("t", "a");
        while (!failing) await new Promise((r) => setTimeout(r, 1));
        console.log(await q.add("t", "b", { key: "b" }).then(() => "added", (e) => e.code));
        console.log(await q.cancel(later.id).then(() => "cancelled", (e) => e.code));
        console.log(await q.pause().then(() => "paused", (e) => e.code), (await q.stats()).paused);
        failing = false;
        console.log((await q.add("t", "b", { key: "b" })).added, (await q.add("t", "x", { key: "k" })).added);
        console.log(await q.cancel(later.id));
        while (ran.length < 2 || (await q.stats()).running > 0) await new Promise((r) => setTimeout(r, 5));
        console.log(ran.join(), (await q.stats()).waiting, problems.every(([c, t]) => c === "ERR_QUEUE_STORAGE" && t === null));
        await q.stop();"#,
    );
    assert_eq!(
        out,
        "ERR_QUEUE_STORAGE\nERR_QUEUE_STORAGE\nERR_QUEUE_STORAGE false\ntrue false\ntrue\na,b 0 true\n"
    );
}

// ---- over a socket ----------------------------------------------------------

#[cfg(unix)]
mod socket {
    use super::*;

    /// A path short enough for `sun_path`, and the grants to use it: with leave
    /// to look at the socket's directory, and without.
    fn socket(name: &str) -> (String, Vec<String>, Vec<String>) {
        let at = std::env::temp_dir().join(format!("esrun-queue-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        std::fs::create_dir_all(&at).expect("create socket dir");
        let path = at.join("q.sock").display().to_string();
        let grants = |fs: &str| {
            vec![
                format!("--allow-read={fs}"),
                format!("--allow-write={fs}"),
                "--allow-imports".to_owned(),
                "--allow-workers".to_owned(),
                format!("--allow-listen=unix:{path}"),
                format!("--allow-net=unix:{path}"),
            ]
        };
        let seeing = grants(&format!(".,{}", at.display()));
        let blind = grants(".");
        (path, seeing, blind)
    }

    fn ask(base: &Path, grants: &[String], source: &str) -> String {
        output(&mut command(
            base,
            "client.mjs",
            &format!("{HEAD}{source}"),
            grants,
        ))
    }

    fn served(path: &str) -> String {
        format!(r#"{HEAD} const q = await serve({{ path: "{path}" }}); console.log("READY");"#)
    }

    #[test]
    fn an_application_adds_from_its_own_process_and_finds_a_queue_that_restarted() {
        let base = dir("socket");
        let (path, serve, _) = socket("socket");
        write_tasks(&base, r#"defineTask("t", async (p, c) => c.progress(p));"#);
        let (queue, _) = start(&base, "queue.mjs", &served(&path), &serve, "READY");
        let mut client = command(
            &base,
            "client.mjs",
            &format!(
                r#"{HEAD}
                import {{ stdin }} from "runtime:process";
                const q = await TaskQueue.connect({{ path: "{path}" }});
                const {{ all }} = await watch(q, count("done", 300));
                await new Promise((r) => setTimeout(r, 100));
                const added = await Promise.all(Array.from({{ length: 300 }}, (_, i) => q.add("t", i)));
                const got = (await all).filter((e) => e.type === "progress").map((e) => e.progress);
                console.log(new Set(added.map((a) => a.id)).size, new Set(got).size);
                console.log(await code(q.add("nope")), await code(q.get("")));
                console.log("READY");
                const typed = stdin.lines()[Symbol.asyncIterator]();
                await typed.next();
                // The first may still meet the connection as it ends.
                const first = await code(q.add("t", 1));
                console.log(["ERR_QUEUE_CONNECTION_LOST", "ERR_QUEUE_UNAVAILABLE"].includes(first), await code(q.add("t", 1)));
                console.log("DOWN");
                await typed.next();
                console.log(await code(q.add("t", 1)));
                await q.close();
                console.log(await code(q.add("t", 1)));"#
            ),
            &serve,
        )
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn client");
        let mut out = BufReader::new(client.stdout.take().expect("stdout"));
        let mut until = |marker: &str| {
            let mut said = String::new();
            loop {
                let mut line = String::new();
                assert!(out.read_line(&mut line).expect("read") > 0, "ended: {said}");
                if line.trim() == marker {
                    return said;
                }
                said.push_str(&line);
            }
        };
        assert_eq!(
            until("READY"),
            "300 300\nERR_QUEUE_UNKNOWN_TASK TypeError\n"
        );
        kill(queue);
        let mut say = client.stdin.take().expect("stdin");
        use std::io::Write;
        say.write_all(b"\n").expect("write");
        assert_eq!(until("DOWN"), "true ERR_QUEUE_UNAVAILABLE\n");
        // It may read the socket's directory, so it can tell the file the killed
        // process left is its own, and replace it.
        assert!(Path::new(&path).exists(), "the kill left it");
        let (queue, _) = start(&base, "queue.mjs", &served(&path), &serve, "READY");
        say.write_all(b"\n").expect("write");
        drop(say);
        let mut rest = String::new();
        std::io::Read::read_to_string(&mut out, &mut rest).expect("read");
        assert_eq!(rest, "none\nERR_QUEUE_STOPPED\n");
        assert!(client.wait().expect("reap").success());
        kill(queue);
    }

    #[test]
    fn a_leftover_socket_that_is_not_known_to_be_ours_is_left_alone() {
        let base = dir("stale");
        let (path, seeing, blind) = socket("stale");
        write_tasks(&base, r#"defineTask("t", async () => {});"#);
        let ask_serve = format!(
            r#"console.log(await serve({{ path: "{path}" }}).then((q) => q.stop().then(() => "served"), (e) => e.code));"#
        );
        // Served without leave to look at the socket, so nothing was recorded.
        let (queue, _) = start(&base, "queue.mjs", &served(&path), &blind, "READY");
        kill(queue);
        assert_eq!(ask(&base, &seeing, &ask_serve), "ERR_ADDRESS_IN_USE\n");
        // Another program's socket, where ours was.
        std::fs::remove_file(&path).expect("remove");
        let (queue, _) = start(&base, "queue.mjs", &served(&path), &seeing, "READY");
        kill(queue);
        std::fs::remove_file(&path).expect("remove");
        std::thread::sleep(Duration::from_millis(20));
        let other = std::os::unix::net::UnixListener::bind(&path).expect("bind");
        assert_eq!(ask(&base, &seeing, &ask_serve), "ERR_ADDRESS_IN_USE\n");
        drop(other);
        assert!(Path::new(&path).exists());
        std::fs::remove_file(&path).expect("remove");
        assert_eq!(ask(&base, &seeing, &ask_serve), "served\n");
        assert!(!Path::new(&path).exists(), "a stop removes its socket");
    }

    /// A client that is not ours gets no answer, does no harm, and holds nothing
    /// up; and the checks do not depend on the client having made them.
    #[test]
    fn what_arrives_over_the_socket_is_not_trusted() {
        let base = dir("untrusted");
        let (path, seeing, _) = socket("untrusted");
        write_tasks(&base, r#"defineTask("t", async () => {});"#);
        let (queue, _) = start(&base, "queue.mjs", &served(&path), &seeing, "READY");
        let out = ask(
            &base,
            &seeing,
            &format!(
                r#"
            import {{ connect }} from "runtime:net";
            const say = async (...lines) => {{
              const s = connect({{ path: "{path}" }});
              const w = s.writable.getWriter();
              const wrote = w.write(new TextEncoder().encode(lines.map((l) => typeof l === "string" ? l : JSON.stringify(l)).join("\n") + "\n")).catch(() => {{}});
              let text = "";
              const wanted = lines.length;
              const read = (async () => {{
                for await (const c of s.readable) {{ text += new TextDecoder().decode(c); if (text.split("\n").length > wanted) return; }}
                text += "(closed)";
              }})().catch(() => (text += "(closed)"));
              await wrote; await read; await s.close().catch(() => {{}});
              return text.split("\n").filter(Boolean).map((l) => {{ try {{ const m = JSON.parse(l); return m.e ? (m.e.code ?? m.e.name) : "ok"; }} catch {{ return l; }} }}).join(" ");
            }};
            const hello = {{ i: 1, op: "hello", protocol: 1 }};
            const add = (task) => ({{ i: 2, op: "add", a: [task] }});
            console.log(await say("not json"));
            console.log(await say({{ i: 1, op: "add", a: [] }}));
            console.log(await say({{ ...hello, protocol: 99 }}));
            console.log(await say(hello, add({{ name: "t", payload: 5 }})));
            console.log(await say(hello, add({{ name: "t", payload: "{{}}", priority: 1e9 }})));
            console.log(await say(hello, add(null)));
            console.log(await say(hello, add({{ name: "t", payload: JSON.stringify("x".repeat(200000)) }})));
            console.log(await say(hello, {{ i: 2, op: "constructor" }}));
            console.log(await say(hello, {{ i: 2, op: "stop" }}));
            console.log(await say(hello, "x".repeat(6 * 1024 * 1024)));
            const q = await TaskQueue.connect({{ path: "{path}" }});
            console.log((await q.add("t")).added);
            await q.close();"#
            ),
        );
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(
            lines,
            [
                "(closed)",
                "ERR_QUEUE_PROTOCOL",
                "ERR_QUEUE_PROTOCOL",
                "ok TypeError",
                "ok TypeError",
                "ok TypeError",
                "ok ERR_QUEUE_PAYLOAD_TOO_LARGE",
                "ok ERR_QUEUE_PROTOCOL",
                "ok ERR_QUEUE_PROTOCOL",
                "ok (closed)",
                "true"
            ]
        );
        kill(queue);
    }

    #[test]
    fn each_end_needs_its_grant_for_the_path() {
        let base = dir("grants");
        let (path, _, blind) = socket("grants");
        write_tasks(&base, r#"defineTask("t", async () => {});"#);
        let without = |flag: &str| -> Vec<String> {
            blind
                .iter()
                .filter(|g| !g.starts_with(flag))
                .cloned()
                .collect()
        };
        let serve = format!(r#"console.log(await code(serve({{ path: "{path}" }})));"#);
        assert_eq!(
            ask(&base, &without("--allow-listen"), &serve),
            "ERR_CAPABILITY_DENIED\n"
        );
        let connect = format!(
            r#"console.log(await TaskQueue.connect({{ path: "{path}" }}).then(() => "none", (e) => `${{e.code}} ${{e.cause.code}}`));"#
        );
        assert_eq!(
            ask(&base, &without("--allow-net"), &connect),
            "ERR_QUEUE_UNAVAILABLE ERR_CAPABILITY_DENIED\n"
        );
    }
}
