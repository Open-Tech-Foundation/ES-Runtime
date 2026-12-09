//! `esdev test`: choosing and ordering what runs — shards, changed files, tags, name patterns, bail, shuffling, repeats, listing.

use super::*;

/// `--shard` splits the discovered files between runs: every file in exactly
/// one shard, a shard with none still passing with its report, and the
/// combinations that have no meaning refused.
#[test]
fn test_shard_splits_the_files_across_runs() {
    let dir = build_dir("t_shard");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    let body = "import { test } from \"runtime:test\";\ntest(\"t\", () => {});\n";
    let names = [
        "a/one.test.js",
        "a/two.test.js",
        "a/three.test.js",
        "b/four.test.js",
        "b/five.test.js",
    ];
    for name in names {
        write_in(&dir, name, body);
    }
    let mut ran: Vec<&&str> = Vec::new();
    for index in 1..=3 {
        let out = esdev_in(&dir)
            .args(["test", &format!("--shard={index}/3")])
            .output()
            .expect("spawn esdev test --shard");
        let (text, err) = (slash_paths(&stdout(&out)), stderr(&out));
        assert!(out.status.success(), "{text}{err}");
        let mine: Vec<_> = names.iter().filter(|name| text.contains(*name)).collect();
        assert!(
            err.contains(&format!("shard {index}/3: {} of 5 files", mine.len())),
            "{err}"
        );
        // Five over three: two, two, one.
        assert_eq!(mine.len(), if index == 3 { 1 } else { 2 }, "{text}");
        ran.extend(mine);
    }
    ran.sort();
    let mut all: Vec<_> = names.iter().collect();
    all.sort();
    assert_eq!(ran, all, "each file runs in exactly one shard");

    // More shards than files: an empty shard passes, and writes its report.
    let out = esdev_in(&dir)
        .args([
            "test",
            "--shard=6/6",
            "--reporter=junit",
            "--reporter-outfile=report.xml",
        ])
        .output()
        .expect("spawn esdev test --shard=6/6");
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    assert!(
        stderr(&out).contains("shard 6/6: 0 of 5 files"),
        "{}",
        stderr(&out)
    );
    let xml = std::fs::read_to_string(dir.join("report.xml")).expect("report written");
    assert!(
        xml.contains("tests=\"0\"") && xml.contains("time=\"0.000\""),
        "{xml}"
    );

    for (args, says) in [
        (vec!["--shard=0/3"], "--shard=0/3 is not a shard"),
        (vec!["--shard=4/3"], "counting from 1"),
        (vec!["--shard=2"], "Write <index>/<count>"),
        (
            vec!["--shard=1/2", "--watch"],
            "--watch re-runs it on this one",
        ),
        (
            vec!["--shard=1/2", "--file=a/one.test.js"],
            "nothing to shard",
        ),
    ] {
        let out = esdev_in(&dir)
            .arg("test")
            .args(&args)
            .output()
            .expect("spawn esdev test");
        assert!(!out.status.success(), "{args:?}");
        assert!(stderr(&out).contains(says), "{args:?}: {}", stderr(&out));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A git repository with two test files: `cart.test.ts` reaching
/// `price.ts` through `cart.ts`, and `other.test.ts` reaching `other.ts`. `None`
/// where git is not installed.
fn changed_project(name: &str) -> Option<PathBuf> {
    let dir = build_dir(name);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    write_in(
        &dir,
        "src/price.ts",
        "export const price = (n: number) => n * 2;\n",
    );
    write_in(
        &dir,
        "src/cart.ts",
        "import { price } from \"./price\";\nexport const cart = (xs: number[]) => xs.map(price);\n",
    );
    write_in(&dir, "src/other.ts", "export const other = 1;\n");
    write_in(
        &dir,
        "src/cart.test.ts",
        "import { expect, test } from \"runtime:test\";\nimport { cart } from \"./cart\";\n\
         test(\"cart\", () => expect(cart([1])).toEqual([2]));\n",
    );
    write_in(
        &dir,
        "src/other.test.ts",
        "import { expect, test } from \"runtime:test\";\nimport { other } from \"./other.ts\";\n\
         test(\"other\", () => expect(other).toBe(1));\n",
    );
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(&dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .is_ok_and(|out| out.status.success())
    };
    if !(git(&["init", "-q", "."]) && git(&["add", "-A"]) && git(&["commit", "-qm", "init"])) {
        eprintln!("git is not available; the --changed run did not happen");
        return None;
    }
    Some(dir)
}

/// `--changed` runs the test files that reach what git says changed, and
/// `--related` those that reach the files named.
#[test]
fn test_changed_and_related_run_the_files_a_change_reaches() {
    let Some(dir) = changed_project("t_changed") else {
        return;
    };
    let run = |args: &[&str]| {
        let out = esdev_in(&dir)
            .arg("test")
            .args(args)
            .output()
            .expect("spawn esdev test");
        assert!(
            out.status.success(),
            "{args:?}: {}{}",
            stdout(&out),
            stderr(&out)
        );
        (slash_paths(&stdout(&out)), stderr(&out))
    };

    // Nothing changed: nothing to run, and that is a pass.
    let (text, err) = run(&["--changed"]);
    assert!(
        err.contains("changed: 0 files uncommitted; 0 of 2 test files reach them"),
        "{err}"
    );
    assert!(!text.contains(".test.ts"), "{text}");

    // Two imports away.
    write_in(
        &dir,
        "src/price.ts",
        "export const price = (n: number) => n + n;\n",
    );
    let (text, err) = run(&["--changed"]);
    assert!(
        err.contains("changed: 1 file uncommitted; 1 of 2 test files reach it"),
        "{err}"
    );
    assert!(
        text.contains("src/cart.test.ts") && !text.contains("src/other.test.ts"),
        "{text}"
    );

    // A new, untracked test file is a change too.
    write_in(
        &dir,
        "src/new.test.ts",
        "import { test } from \"runtime:test\";\ntest(\"new\", () => {});\n",
    );
    let (text, _) = run(&["--changed"]);
    assert!(text.contains("src/new.test.ts"), "{text}");
    std::fs::remove_file(dir.join("src/new.test.ts")).unwrap();

    // Since a commit: what it and the working tree changed.
    Command::new("git")
        .args(["commit", "-qam", "edit"])
        .current_dir(&dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .status()
        .expect("git commit");
    let (text, err) = run(&["--changed=HEAD~1"]);
    assert!(err.contains("changed: 1 file since HEAD~1"), "{err}");
    assert!(
        text.contains("src/cart.test.ts") && !text.contains("src/other.test.ts"),
        "{text}"
    );

    // What decides every test's dependencies reaches every test.
    write_in(&dir, "package.json", "{}\n");
    let (text, _) = run(&["--changed"]);
    assert!(text.contains("2 files passed"), "{text}");
    std::fs::remove_file(dir.join("package.json")).unwrap();

    let (text, err) = run(&["--related", "src/other.ts"]);
    assert!(
        err.contains("related: 1 file named; 1 of 2 test files reach it"),
        "{err}"
    );
    assert!(
        text.contains("src/other.test.ts") && !text.contains("src/cart.test.ts"),
        "{text}"
    );

    for (args, says) in [
        (vec!["--related"], "none were"),
        (vec!["--changed", "--related", "src/a.ts"], "give one"),
        (
            vec!["--changed", "--watch"],
            "--watch has no such selection",
        ),
        (vec!["--changed=no-such-branch"], "failed"),
    ] {
        let out = esdev_in(&dir)
            .arg("test")
            .args(&args)
            .output()
            .expect("spawn esdev test");
        assert!(!out.status.success(), "{args:?}");
        assert!(stderr(&out).contains(says), "{args:?}: {}", stderr(&out));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Tags: from `test.tags`, a `describe`, a test's options and `@module-tag`;
/// selected by `--tags-filter`, giving their options, strict about names.
#[test]
fn test_tags_select_tests_and_give_them_options() {
    let dir = build_dir("t_tags");
    write_in(
        &dir,
        "esdev.json",
        r#"{ "test": { "tags": [
            { "name": "frontend", "description": "Tests written for frontend." },
            { "name": "db", "timeout": 5000 },
            { "name": "flaky", "retry": 2, "timeout": 30, "priority": 1 },
            { "name": "unit/components" },
            { "name": "acceptance" }
        ] } }"#,
    );
    write_in(
        &dir,
        "tagged.test.ts",
        r#"/**
 * @module-tag acceptance
 */
import { describe, expect, matchesTags, test } from "runtime:test";
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
test("renders", { tags: "frontend" }, () => {});
describe("queries", { tags: ["db"] }, () => {
  test("reads", () => {});
  // flaky's priority gives it flaky's 30ms, not db's 5000.
  test("flaky read", { tags: ["flaky"] }, async () => { await sleep(100); });
});
test("component", { tags: "unit/components" }, () => {});
let tries = 0;
test("retried by its tag", { tags: "flaky", timeout: 1000 }, () => { tries += 1; expect(tries).toBe(3); });
test("untagged", () => { console.log(`flaky selected: ${matchesTags(["flaky"])}`); });
"#,
    );
    let listed = |filter: &str| {
        let out = esdev_in(&dir)
            .args(["test", "--list", &format!("--tags-filter={filter}")])
            .output()
            .expect("spawn esdev test --list");
        assert!(out.status.success(), "{}", stderr(&out));
        stdout(&out)
            .lines()
            .filter(|line| {
                line.starts_with("  ") && !line.ends_with(" tests") && !line.ends_with(" test")
            })
            .map(|line| line.trim().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(listed("db"), ["queries > reads", "queries > flaky read"]);
    assert_eq!(listed("db && !flaky"), ["queries > reads"]);
    assert_eq!(listed("unit/*"), ["component"]);
    assert_eq!(
        listed("(frontend or unit/*) and acceptance"),
        ["renders", "component"]
    );
    assert!(
        listed("!acceptance").is_empty(),
        "the module tag is every test's"
    );

    let out = esdev_in(&dir)
        .arg("test")
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        // flaky's retries too: three attempts, each held to its 30ms.
        text.contains("FAIL queries > flaky read\n    failed 3 attempts; the last:\n    Error: the test did not finish within 30ms"),
        "{text}"
    );
    assert!(text.contains("flaky selected: true"), "{text}");
    assert!(text.contains("5 passed, 1 failed"), "{text}");

    let out = esdev_in(&dir)
        .args(["test", "--tags-filter=!flaky"])
        .output()
        .expect("spawn esdev test");
    assert!(out.status.success(), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("flaky selected: false"),
        "{}",
        stdout(&out)
    );
    assert!(
        stdout(&out).contains("filter: 2 other tests did not match"),
        "{}",
        stdout(&out)
    );

    let out = esdev_in(&dir)
        .args(["test", "--list-tags"])
        .output()
        .expect("spawn");
    assert_eq!(
        stdout(&out),
        "frontend: Tests written for frontend.\ndb\nflaky\nunit/components\nacceptance\n"
    );
    let out = esdev_in(&dir)
        .args(["test", "--list-tags=json"])
        .output()
        .expect("spawn");
    assert!(
        stdout(&out).starts_with(r#"{"tags":[{"name":"frontend""#),
        "{}",
        stdout(&out)
    );

    let out = esdev_in(&dir)
        .args(["test", "--tags-filter=db flaky"])
        .output()
        .expect("spawn");
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("two tags need `and` or `or` between them"),
        "{}",
        stderr(&out)
    );

    write_in(
        &dir,
        "typo.test.ts",
        "import { test } from \"runtime:test\";\ntest(\"typo\", { tags: \"fronted\" }, () => {});\n",
    );
    let out = esdev_in(&dir)
        .args(["test", "typo"])
        .output()
        .expect("spawn");
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains(
            r#"the tag "fronted" is not defined — test.tags in esdev.json defines frontend, db"#
        ),
        "{}",
        stderr(&out)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `-t` / `--test-name-pattern` and `--test-skip-pattern`: matched against a
/// test's full name, the tests left out counted rather than hidden, and a group
/// with nothing selected never set up.
#[test]
fn test_name_patterns_select_by_full_name() {
    let dir = build_dir("t_name_pattern");
    write_in(
        &dir,
        "f.test.js",
        r#"import { test, describe, beforeAll } from "runtime:test";
describe("auth", () => {
  beforeAll(() => console.log("auth setup ran"));
  test("logs in", () => {});
  test("logs out", () => {});
});
describe("billing", () => {
  beforeAll(() => console.log("billing setup ran"));
  test("charges", () => { throw new Error("not selected, never run"); });
});
"#,
    );
    let out = esdev_in(&dir)
        .args(["test", "-t=auth"])
        .output()
        .expect("spawn esdev test -t");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    assert!(text.contains("auth setup ran"), "{text}");
    assert!(!text.contains("billing setup ran"), "{text}");
    assert!(
        text.contains("  filter: 1 other test did not match\n  2 passed, 0 failed, 1 skipped"),
        "{text}"
    );

    let out = esdev_in(&dir)
        .args([
            "test",
            "--test-name-pattern=auth > logs",
            "--test-skip-pattern=out$",
        ])
        .output()
        .expect("spawn esdev test");
    assert!(
        stdout(&out).contains("1 passed, 0 failed, 2 skipped"),
        "{}",
        stdout(&out)
    );

    let out = esdev_in(&dir)
        .args(["test", "-t=auth", "--reporter=json"])
        .output()
        .expect("spawn esdev test --reporter=json");
    assert!(
        stdout(&out).contains(r#""passed":2,"failed":0,"skipped":1"#),
        "{}",
        stdout(&out)
    );

    let out = esdev_in(&dir)
        .args(["test", "-t=("])
        .output()
        .expect("spawn esdev test");
    assert!(!out.status.success());
    assert!(
        format!("{}{}", stdout(&out), stderr(&out))
            .contains("--test-name-pattern: Invalid regular expression"),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `--bail[=<n>]`: after `n` failed tests the rest are not run — the tests left
/// in the file counted as skipped, and the files not started said out loud —
/// with failures added up across files.
#[test]
fn bail_stops_after_the_failure_limit_across_files() {
    let dir = build_dir("t_bail");
    write_in(
        &dir,
        "a.test.js",
        "import { test } from \"runtime:test\";\n\
         test(\"a1\", () => { throw new Error(\"x\"); });\n\
         test(\"a2\", () => { throw new Error(\"y\"); });\n\
         test(\"a3\", () => {});\n",
    );
    write_in(
        &dir,
        "b.test.js",
        "import { test } from \"runtime:test\";\n\
         test(\"b1\", () => { throw new Error(\"z\"); });\n\
         test(\"b2\", () => {});\n",
    );
    write_in(
        &dir,
        "c.test.js",
        "import { test } from \"runtime:test\";\ntest(\"c1\", () => {});\n",
    );

    let out = esdev_in(&dir)
        .args(["test", "--bail", "--jobs=1"])
        .output()
        .expect("spawn esdev test --bail");
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains(
            "  bail: 2 tests did not run after the failure limit\n  0 passed, 1 failed, 2 skipped"
        ),
        "{text}"
    );
    assert!(
        text.contains("bail: 2 files did not run after the failure limit"),
        "{text}"
    );
    assert!(!text.contains("b.test.js"), "{text}");

    // Failures add up across files: a's two, then b's one reaches three.
    let out = esdev_in(&dir)
        .args(["test", "--bail=3", "--jobs=1"])
        .output()
        .expect("spawn esdev test --bail=3");
    let text = stdout(&out);
    assert!(text.contains("  1 passed, 2 failed\n"), "{text}");
    assert!(
        text.contains(
            "  bail: 1 test did not run after the failure limit\n  0 passed, 1 failed, 1 skipped"
        ),
        "{text}"
    );
    assert!(
        text.contains("bail: 1 file did not run after the failure limit"),
        "{text}"
    );

    let out = esdev_in(&dir)
        .args(["test", "--bail=2", "--isolation=none"])
        .output()
        .expect("spawn esdev test --bail=2 --isolation=none");
    assert!(
        stdout(&out).contains("bail: 4 tests did not run"),
        "{}",
        stdout(&out)
    );

    let out = esdev_in(&dir)
        .args(["test", "--bail=0"])
        .output()
        .expect("spawn");
    assert!(
        stderr(&out).contains("--bail=0 is not a number of failed tests"),
        "{}",
        stderr(&out)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `--randomize` / `--seed`: a shuffled order that a seed repeats exactly, that
/// the run prints so it can be repeated, and that never splits a group from
/// the hooks around it.
#[test]
fn randomize_shuffles_within_groups_and_a_seed_repeats_it() {
    let dir = build_dir("t_randomize");
    write_in(
        &dir,
        "r.test.js",
        r#"import { test, describe, beforeAll, afterAll } from "runtime:test";
const log = (s) => console.log(`order ${s}`);
describe("g1", () => {
  beforeAll(() => log("g1 open"));
  afterAll(() => log("g1 close"));
  for (const n of [1, 2, 3, 4, 5]) test(`g1-${n}`, () => log(`g1-${n}`));
});
describe("g2", () => {
  beforeAll(() => log("g2 open"));
  afterAll(() => log("g2 close"));
  for (const n of [1, 2, 3, 4, 5]) test(`g2-${n}`, () => log(`g2-${n}`));
});
"#,
    );
    let order = |seed: &str| {
        let out = esdev_in(&dir)
            .args(["test", &format!("--seed={seed}")])
            .output()
            .expect("spawn esdev test --seed");
        assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
        assert!(
            stderr(&out).contains(&format!(
                "randomize: seed={seed} (run this order again with --seed={seed})"
            )),
            "{}",
            stderr(&out)
        );
        stdout(&out)
            .lines()
            .filter_map(|line| line.strip_prefix("order "))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let first = order("7");
    assert_eq!(first, order("7"), "one seed is one order");
    assert_ne!(first, order("99"), "another seed is another order");
    let written: Vec<String> = ["g1", "g2"]
        .iter()
        .flat_map(|g| (1..=5).map(move |n| format!("{g}-{n}")))
        .collect();
    let tests: Vec<&String> = first.iter().filter(|s| !s.contains(' ')).collect();
    assert_ne!(
        tests,
        written.iter().collect::<Vec<_>>(),
        "not the written order: {first:?}"
    );
    // Each group's tests sit between its own open and close.
    for g in ["g1", "g2"] {
        let open = first
            .iter()
            .position(|s| *s == format!("{g} open"))
            .unwrap();
        let close = first
            .iter()
            .position(|s| *s == format!("{g} close"))
            .unwrap();
        assert_eq!(close - open, 6, "{first:?}");
        assert!(
            first[open + 1..close]
                .iter()
                .all(|s| s.starts_with(&format!("{g}-"))),
            "{first:?}"
        );
    }

    let out = esdev_in(&dir)
        .args(["test", "--randomize"])
        .output()
        .expect("spawn");
    assert!(
        stderr(&out).contains("randomize: seed="),
        "{}",
        stderr(&out)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `repeats` (and `--repeats`): `n` more runs after the first, as Vitest and
/// Bun count them, each with its hooks; the first failing run fails the test
/// and is named.
#[test]
fn repeats_run_a_test_again_and_name_the_failing_run() {
    let dir = build_dir("t_repeats");
    write_in(
        &dir,
        "rep.test.js",
        r#"import { test, beforeEach } from "runtime:test";
let each = 0, a = 0, b = 0;
beforeEach(() => { each++; });
test("stable", () => { a++; }, { repeats: 4 });
test("counted", () => { console.log(`stable ran ${a} times, beforeEach ${each}`); });
test("flaky", () => { b++; if (b === 3) throw new Error("third run fails"); }, { repeats: 5 });
"#,
    );
    let out = esdev_in(&dir)
        .arg("test")
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(text.contains("stable ran 5 times, beforeEach 6"), "{text}");
    assert!(
        text.contains("  FAIL flaky\n    failed on run 3 of 6\n    Error: third run fails"),
        "{text}"
    );

    write_in(
        &dir,
        "d.test.js",
        "import { test } from \"runtime:test\";\nlet n = 0;\n\
         test(\"x\", () => { n++; });\n\
         test(\"y\", () => { console.log(`x ran ${n} times`); }, { repeats: 0 });\n",
    );
    let out = esdev_in(&dir)
        .args(["test", "--repeats=2", "d"])
        .output()
        .expect("spawn");
    assert!(stdout(&out).contains("x ran 3 times"), "{}", stdout(&out));
    let out = esdev_in(&dir)
        .args(["test", "--repeats=-1"])
        .output()
        .expect("spawn");
    assert!(
        stderr(&out).contains("is not a number of repeats"),
        "{}",
        stderr(&out)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `--list`: every file's tests by full name, nothing run — no test, no hook —
/// and a filter narrowing what is named.
#[test]
fn list_names_the_tests_and_runs_none() {
    let dir = build_dir("t_list");
    write_in(
        &dir,
        "a.test.js",
        "import { test, describe, beforeAll } from \"runtime:test\";\n\
         beforeAll(() => console.log(\"hook ran\"));\n\
         describe(\"auth\", () => { test(\"logs in\", () => { throw new Error(\"ran\"); }); });\n\
         test.each([1, 2])(\"row %d\", () => {});\n",
    );
    write_in(
        &dir,
        "b.test.js",
        "import { test } from \"runtime:test\";\ntest(\"b one\", () => {});\n",
    );
    let out = esdev_in(&dir)
        .args(["test", "--list", "--jobs=1"])
        .output()
        .expect("spawn esdev test --list");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    assert!(
        text.contains("a.test.js\n  auth > logs in\n  row 1\n  row 2\n  3 tests\n"),
        "{text}"
    );
    assert!(text.contains("b.test.js\n  b one\n  1 test\n"), "{text}");
    assert!(text.contains("2 files listed"), "{text}");
    assert!(
        !text.contains("hook ran") && !text.contains("FAIL"),
        "{text}"
    );

    let out = esdev_in(&dir)
        .args(["test", "--list", "-t=auth", "--jobs=1"])
        .output()
        .expect("spawn esdev test --list -t");
    let text = stdout(&out);
    assert!(text.contains("  auth > logs in\n  1 test\n"), "{text}");
    assert!(!text.contains("row 1") && !text.contains("b one"), "{text}");

    let out = esdev_in(&dir)
        .args(["test", "--list", "--watch"])
        .output()
        .expect("spawn");
    assert!(
        stderr(&out).contains("nothing to watch"),
        "{}",
        stderr(&out)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
