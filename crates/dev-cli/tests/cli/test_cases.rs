//! `esdev test`: fixtures, concurrent cases and leak detection.

use super::*;

/// `test.extend`: fixtures a test names are set up for it and torn down after
/// its `afterEach`, in both Vitest's builder and Playwright's object syntax;
/// file-scoped ones once, and torn down when the file's tests are done.
#[test]
fn test_fixtures_are_set_up_for_the_tests_that_name_them() {
    let dir = build_dir("t_fixtures");
    write_in(
        &dir,
        "fx.test.ts",
        r#"import { afterAll, afterEach, beforeEach, expect, test } from "runtime:test";

const log: string[] = [];

const withDb = test
  .extend("config", { port: 3000 })
  .extend("db", { scope: "file" }, async ({ config }, { onCleanup }) => {
    log.push(`db up on ${config.port}`);
    onCleanup(() => log.push("db down"));
    return { rows: [] as number[] };
  })
  .extend("user", async ({ db }, { onCleanup }) => {
    db.rows.push(1);
    log.push("user up");
    onCleanup(() => log.push("user down"));
    return { name: "ada" };
  });

const withPage = withDb.extend({
  page: async ({ user }: { user: { name: string } }, use: (v: string) => Promise<void>) => {
    log.push("page up");
    await use(`page for ${user.name}`);
    log.push("page down");
  },
  untouched: async ({}, use: (v: number) => Promise<void>) => {
    log.push("untouched up");
    await use(1);
  },
});

afterEach(() => log.push("afterEach"));

withDb("a fixture is set up for a test that names it", ({ user, config }) => {
  expect(user.name).toBe("ada");
  expect(config.port).toBe(3000);
});
withDb("a test that names none sets none up", () => {
  log.push("bare test");
});
withPage("object syntax hands its value to use, and tears down after", ({ page, task }) => {
  expect(page).toBe("page for ada");
  expect(task.name).toContain("object syntax");
});
withDb("a file fixture is set up once", ({ db }) => {
  expect(db.rows).toEqual([1, 1]);
});
test("context.skip stops and skips", ({ skip }) => {
  skip();
  throw new Error("unreachable");
});
test("context.skip with a false condition runs", ({ skip }) => {
  skip(false);
});
withDb.each([[1], [2]])("each still works with %d", (n) => {
  expect(typeof n).toBe("number");
});
test("the order", () => {
  expect(log).toEqual([
    "db up on 3000", "user up", "afterEach", "user down",
    "bare test", "afterEach",
    "user up", "page up", "afterEach", "page down", "user down",
    // Names only the file's db: no user is set up for it.
    "afterEach",
    "afterEach", "afterEach", "afterEach", "afterEach",
  ]);
});
afterAll(() => {
  // afterAll runs before the file's fixtures are torn down.
  if (log.includes("db down")) throw new Error("db torn down too early");
});
"#,
    );
    write_in(
        &dir,
        "teardown.test.js",
        r#"import { test } from "runtime:test";
import { write } from "runtime:fs";
const fileTest = test.extend("shared", { scope: "file" }, ({}, { onCleanup }) => {
  onCleanup(() => write("torn-down.txt", "yes"));
  return 1;
});
fileTest("uses it", ({ shared }) => { if (shared !== 1) throw new Error("no"); });
fileTest("uses it again", ({ shared }) => { if (shared !== 1) throw new Error("no"); });
"#,
    );
    let out = esdev_in(&dir)
        .args(["test", "fx", "teardown"])
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    assert!(
        text.contains("fx.test.ts\n  8 passed, 0 failed, 1 skipped"),
        "{text}"
    );
    assert!(
        text.contains("teardown.test.js\n  2 passed, 0 failed"),
        "{text}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("torn-down.txt")).unwrap_or_default(),
        "yes",
        "the file fixture was not torn down"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A failing assertion points at the source line, as the other runners do:
/// the line is shown with `>` and the column is marked, not just buried in a
/// stack whose first frames are the harness's own.
#[test]
fn test_failure_shows_the_source_line() {
    let dir = build_dir("t_source_frame");
    write_in(
        &dir,
        "frame.test.js",
        r#"import { expect, test } from "runtime:test";

test("shows where", () => {
  expect(2).toBe(3);
});
"#,
    );
    let out = esdev_in(&dir)
        .args(["test"])
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("> 4 |   expect(2).toBe(3);"),
        "the failing source line is not shown:\n{text}"
    );
    assert!(
        text.lines()
            .any(|line| line.trim_start().starts_with("|") && line.contains('^')),
        "the failing column is not marked:\n{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A fixture that cannot be set up says why, in the test that needed it.
#[test]
fn test_fixture_mistakes_are_named() {
    let dir = build_dir("t_fixture_mistakes");
    write_in(
        &dir,
        "bad.test.js",
        r#"import { expect, test } from "runtime:test";
const loop = test.extend("a", ({ b }) => b).extend("b", ({ a }) => a);
loop("a cycle is named", ({ a }) => {});
const forgot = test.extend({ x: async ({}, use) => {} });
forgot("use() never called", ({ x }) => {});
const twice = test.extend("y", ({}, { onCleanup }) => { onCleanup(() => {}); onCleanup(() => {}); });
twice("onCleanup twice", ({ y }) => {});
const cross = test.extend("perTest", () => 1).extend("shared", { scope: "file" }, ({ perTest }) => perTest);
cross("file needs test", ({ shared }) => {});
"#,
    );
    let out = esdev_in(&dir)
        .arg("test")
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(!out.status.success());
    for says in [
        "FAIL a cycle is named\n    Error: fixture a needs itself: a → b → a",
        "Error: fixture x returned without calling use(value)",
        "Error: fixture y: onCleanup can be called once; split it into two fixtures",
        "Error: the file-scoped fixture shared needs perTest, which is set up for each test",
    ] {
        assert!(text.contains(says), "{says} in\n{text}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `test.concurrent`: consecutive concurrent cases overlap, at most
/// `maxConcurrency` at once, and each keeps its own assertions, snapshots and
/// `beforeAll` — even through the global `expect` after an await.
#[test]
fn test_concurrent_cases_overlap_and_keep_their_own_state() {
    let dir = build_dir("t_concurrent");
    write_in(
        &dir,
        "conc.test.ts",
        r#"import { beforeAll, describe, expect, test } from "runtime:test";
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
let inFlight = 0;
let most = 0;
const track = async (ms: number) => {
  inFlight += 1;
  most = Math.max(most, inFlight);
  await sleep(ms);
  inFlight -= 1;
};

describe.concurrent("overlapping", () => {
  let opened = 0;
  beforeAll(async () => { await sleep(20); opened += 1; });
  for (let i = 0; i < 8; i++) {
    test(`case ${i}`, async () => {
      expect(opened).toBe(1);
      expect.assertions(3);
      await track(50);
      // Global expect, after an await, still counts for this test.
      expect(i).toBeGreaterThanOrEqual(0);
      expect(i).toMatchSnapshot();
    });
  }
});
test("at most five ran at once, and more than one did", () => {
  expect(most).toBe(5);
});
let order: string[] = [];
test("sequential one", async () => { order.push("a start"); await sleep(10); order.push("a end"); });
test("sequential two", async () => { order.push("b start"); order.push("b end"); });
test("sequential cases still do not overlap", () => {
  expect(order).toEqual(["a start", "a end", "b start", "b end"]);
});
test.concurrent("a lone concurrent case fails on its own", async () => {
  await sleep(5);
  expect.assertions(2);
  expect(1).toBe(1);
});
"#,
    );
    write_in(
        &dir,
        "most.test.ts",
        r#"import { expect, test } from "runtime:test";
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
let inFlight = 0, most = 0;
for (let i = 0; i < 6; i++) test.concurrent(`c${i}`, async () => { inFlight++; most = Math.max(most, inFlight); await sleep(30); inFlight--; });
test("limit", () => { console.log("most at once:", most); });
"#,
    );
    let out = esdev_in(&dir)
        .args(["test", "conc"])
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("12 passed, 1 failed"), "{text}");
    assert!(
        text.contains("FAIL a lone concurrent case fails on its own\n    Error: expected 2 assertions, and 1 ran"),
        "{text}"
    );
    let snap =
        std::fs::read_to_string(dir.join("__snapshots__/conc.test.ts.snap")).expect("snapshots");
    for i in 0..8 {
        assert!(
            snap.contains(&format!(
                "=== overlapping > case {i}: snapshot 1 [value]\n{i}\n"
            )),
            "{snap}"
        );
    }

    let most = |args: &[&str]| {
        let out = esdev_in(&dir)
            .args(["test", "most"])
            .args(args)
            .output()
            .expect("spawn");
        assert!(out.status.success(), "{}", stdout(&out));
        stdout(&out)
    };
    assert!(most(&[]).contains("most at once: 5"));
    assert!(most(&["--max-concurrency=2"]).contains("most at once: 2"));
    write_in(&dir, "esdev.json", r#"{ "test": { "maxConcurrency": 3 } }"#);
    assert!(most(&[]).contains("most at once: 3"));
    let out = esdev_in(&dir)
        .args(["test", "--max-concurrency=0"])
        .output()
        .expect("spawn");
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("a whole number above zero"),
        "{}",
        stderr(&out)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `--detect-async-leaks`: what a file's tests leave running fails the file,
/// named as the test would name it and at the line that started it — and the
/// file then ends rather than waiting on it.
#[test]
fn test_detect_async_leaks_names_what_a_file_left_running() {
    let dir = build_dir("t_async_leaks");
    write_in(
        &dir,
        "timers.test.ts",
        r#"import { test } from "runtime:test";

function poll(): void {
  setInterval(() => {}, 1000);
}
test("starts a poller and forgets it", () => {
  poll();
  setTimeout(() => {}, 5000);
});
test("cleans up", () => {
  const id = setTimeout(() => {}, 10);
  clearTimeout(id);
});
"#,
    );
    write_in(
        &dir,
        "clean.test.js",
        r#"import { test } from "runtime:test";
test("waits properly", async () => { await new Promise((r) => setTimeout(r, 5)); });
"#,
    );
    write_in(
        &dir,
        "server.test.js",
        r#"import { test } from "runtime:test";
import { serve } from "runtime:http";
test("starts a server and forgets it", () => {
  serve({ port: 0 }, () => new Response("hi"));
});
"#,
    );
    // Let go on purpose, so not a leak.
    write_in(
        &dir,
        "beat.test.js",
        "import { test } from \"runtime:test\";\nimport { unrefTimer } from \"runtime:process\";\n\
         test(\"a background heartbeat\", () => { unrefTimer(setInterval(() => {}, 1000)); });\n",
    );
    let out = esdev_in(&dir)
        .args(["test", "--detect-async-leaks", "--timeout=30000"])
        .output()
        .expect("spawn esdev test --detect-async-leaks");
    let text = slash_paths(&stdout(&out));
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("  FAIL async leak: a setInterval\n    a setInterval was still pending after the file's tests finished\n        at poll ("),
        "{text}"
    );
    assert!(text.contains("timers.test.ts:4:3)\n"), "{text}");
    assert!(text.contains("  FAIL async leak: a setTimeout\n"), "{text}");
    assert!(text.contains("timers.test.ts:8:3\n"), "{text}");
    // The runner's own frames are not the test's to change.
    assert!(!text.contains("runAttempt"), "{text}");
    assert!(
        text.contains("  FAIL async leak: an HTTP server\n"),
        "{text}"
    );
    assert!(text.contains("close it in afterAll"), "{text}");
    assert!(
        text.contains("clean.test.js\n  1 passed, 0 failed"),
        "{text}"
    );
    assert!(
        text.contains("beat.test.js\n  1 passed, 0 failed"),
        "{text}"
    );
    assert!(text.contains("2 of 4 files failed"), "{text}");

    // A top-level `await` between tests is not a leak: the file is not over
    // while it is still loading (D298).
    write_in(
        &dir,
        "await.test.js",
        "import { test } from \"runtime:test\";\ntest(\"one\", () => {});\n\
         await new Promise((done) => setTimeout(done, 50));\ntest(\"two\", () => {});\n",
    );
    let out = esdev_in(&dir)
        .args(["test", "--detect-async-leaks", "await"])
        .output()
        .expect("spawn esdev test");
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    assert!(
        stdout(&out).contains("2 passed, 0 failed"),
        "{}",
        stdout(&out)
    );

    let out = esdev_in(&dir)
        .args(["test", "--detect-async-leaks", "--isolation=none"])
        .output()
        .expect("spawn esdev test");
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("share one event loop"),
        "{}",
        stderr(&out)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file ends when its tests have, whatever they left running (D298). The
/// budget is what the old behaviour ran into.
#[test]
fn a_file_ends_though_its_tests_left_something_running() {
    let dir = build_dir("t_left_running");
    let run = |file: &str, args: &[&str]| {
        let out = esdev_in(&dir)
            .args(["test", file])
            .args(args)
            .output()
            .expect("spawn esdev test");
        (out.status.success(), stdout(&out), stderr(&out))
    };
    let note = "note: something was still running 1s after the tests finished";
    let head = "import { test } from \"runtime:test\";\n";

    // Nothing it is waiting for could happen soon, so it is not waited for.
    write_in(
        &dir,
        "far.test.js",
        &format!("{head}test(\"caches\", () => {{ setTimeout(() => {{}}, 295_000); }});\n"),
    );
    let (passed, out, err) = run("far", &["--timeout=20000"]);
    assert!(passed && out.contains("1 passed, 0 failed"), "{out}{err}");
    assert!(!err.contains("note:"), "{err}");

    // An interval and a server run for ever, and the file says it stopped them.
    write_in(
        &dir,
        "open.test.js",
        &format!(
            "{head}import {{ serve }} from \"runtime:http\";\n\
             test(\"polls\", () => {{ setInterval(() => {{}}, 20); }});\n\
             test(\"serves\", () => {{ serve({{ port: 0 }}, () => new Response(\"\")); }});\n"
        ),
    );
    for args in [&["--timeout=20000"] as &[&str], &["--isolation=none"]] {
        let (passed, out, err) = run("open", args);
        assert!(passed && out.contains("2 passed, 0 failed"), "{out}{err}");
        assert!(err.contains(note), "{err}");
        // The flag it names is refused in a shared process, so it says that.
        assert_eq!(
            err.contains("without --isolation=none"),
            args[0] == "--isolation=none",
            "{err}"
        );
    }

    // What fails just after its test is still a failure.
    write_in(
        &dir,
        "late.test.js",
        &format!(
            "{head}test(\"forgets an await\", () => {{\n\
             setTimeout(() => {{ throw new Error(\"late\"); }}, 100);\n}});\n"
        ),
    );
    let (passed, out, err) = run("late", &["--timeout=20000"]);
    assert!(!passed && err.contains("Error: late"), "{out}{err}");

    // And a test registered just after still runs, for as long as it takes.
    write_in(
        &dir,
        "more.test.js",
        &format!(
            "{head}test(\"first\", () => {{}});\n\
             setTimeout(() => test(\"second\", async () => {{\n\
             await new Promise((done) => setTimeout(done, 1500));\n}}), 50);\n"
        ),
    );
    let (passed, out, err) = run("more", &["--timeout=20000"]);
    assert!(passed && out.contains("2 passed, 0 failed"), "{out}{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A child process a test forgot ends with the file rather than outliving it.
#[cfg(unix)]
#[test]
fn a_child_process_a_test_left_ends_with_the_file() {
    let dir = build_dir("t_left_child");
    write_in(
        &dir,
        "child.test.js",
        r#"import { test } from "runtime:test";
import { Command } from "runtime:system";
import { file } from "runtime:fs";
test("spawns", async () => {
  const child = new Command("sleep", { args: ["300"] }).spawn();
  await file("./pid").write(String(child.pid));
});
"#,
    );
    let out = esdev_in(&dir)
        .args(["test", "--timeout=20000"])
        .output()
        .expect("spawn esdev test");
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    let pid = std::fs::read_to_string(dir.join("pid")).expect("the pid");
    let alive = || {
        std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .output()
            .is_ok_and(|out| out.status.success())
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while alive() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(!alive(), "sleep {pid} outlived the test file");
    let _ = std::fs::remove_dir_all(&dir);
}
