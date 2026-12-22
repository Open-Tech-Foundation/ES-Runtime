//! `esdev test`: type checking, reporters, per-file grants and DOM globs.

use super::*;

/// `esdev test --typecheck` runs the project's `tsc --noEmit` before the
/// tests, and its failure fails a run whose tests pass. A fake `npm` stands in
/// for the package manager, as in `esdev typecheck`'s own test.
#[cfg(unix)]
#[test]
fn test_typecheck_fails_a_run_whose_types_do_not_check() {
    use std::os::unix::fs::PermissionsExt;

    let dir = build_dir("t_typecheck");
    write_in(
        &dir,
        "package.json",
        r#"{ "packageManager": "npm@1.0.0", "devDependencies": { "typescript": "^5" } }"#,
    );
    std::fs::create_dir_all(dir.join("node_modules/typescript")).expect("create ts");
    write_in(&dir, "node_modules/typescript/package.json", "{}");
    write_in(
        &dir,
        "types.test.ts",
        "import { expectTypeOf, test } from \"runtime:test\";\n\
         test(\"runs\", () => { expectTypeOf(1).toBeNumber(); });\n",
    );
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).expect("create bin");
    let npm = bin.join("npm");
    std::fs::write(
        &npm,
        "#!/bin/sh\ncase \"$*\" in\n*--listFilesOnly*) for f in $ESDEV_CHECK_LISTS; do echo \"$PWD/$f\"; done; exit 0;;\n\
         esac\necho \"types.test.ts(2,1): error TS2349\"\nexit \"${ESDEV_CHECK_EXIT:-0}\"\n",
    )
    .expect("write fake npm");
    std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let run = |exit: &str, args: &[&str]| {
        esdev_in(&dir)
            .arg("test")
            .arg("--typecheck")
            .args(args)
            .env("PATH", &path)
            .env("ESDEV_CHECK_EXIT", exit)
            .env("ESDEV_CHECK_LISTS", "types.test.ts")
            .output()
            .expect("spawn esdev test --typecheck")
    };

    let out = run("0", &[]);
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    assert!(
        stderr(&out).contains("typecheck: tsc --noEmit"),
        "{}",
        stderr(&out)
    );

    let out = run("2", &[]);
    assert!(!out.status.success(), "a type error passed the run");
    assert!(
        stdout(&out).contains("1 passed, 0 failed"),
        "the tests ran too: {}",
        stdout(&out)
    );
    assert!(
        stderr(&out).contains("typecheck: tsc failed (exit code 2)"),
        "{}",
        stderr(&out)
    );

    // A test file `tsc` does not read was not checked, so the run says so and
    // fails; a filter leaves it out of the question, and JavaScript never was.
    std::fs::create_dir_all(dir.join("tests")).expect("create tests");
    write_in(
        &dir,
        "tests/more.test.ts",
        "import { test } from \"runtime:test\";\ntest(\"more\", () => {});\n",
    );
    write_in(
        &dir,
        "tests/plain.test.js",
        "import { test } from \"runtime:test\";\ntest(\"plain\", () => {});\n",
    );
    let out = run("0", &[]);
    assert!(!out.status.success(), "an unchecked test file passed");
    let err = stderr(&out);
    assert!(
        err.contains("1 test file is not type-checked") && err.contains("\n  tests/more.test.ts\n"),
        "{err}"
    );
    assert!(!err.contains("plain"), "{err}");
    let out = run("0", &["types"]);
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    // `esdev typecheck` is about the project, so there it is a warning.
    let typecheck = |args: &[&str]| {
        esdev_in(&dir)
            .arg("typecheck")
            .args(args)
            .env("PATH", &path)
            .env("ESDEV_CHECK_LISTS", "types.test.ts")
            .output()
            .expect("spawn esdev typecheck")
    };
    let out = typecheck(&[]);
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    assert!(
        stderr(&out).contains("warning: 1 test file is not type-checked"),
        "{}",
        stderr(&out)
    );
    let out = typecheck(&["-p", "other.json"]);
    assert!(!stderr(&out).contains("warning"), "{}", stderr(&out));
    std::fs::remove_dir_all(dir.join("tests")).expect("remove the extra tests");

    // Under a machine reporter, what tsc prints stays off stdout.
    let out = run("2", &["--reporter=json"]);
    assert!(!out.status.success());
    assert!(!stdout(&out).contains("TS2349"), "{}", stdout(&out));
    assert!(stderr(&out).contains("TS2349"), "{}", stderr(&out));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The machine reporters: stdout holds the report and nothing else — what a
/// test prints goes to stderr — and `--reporter-outfile` writes the report to a
/// file while the terminal keeps the human one.
#[test]
fn reporters_write_json_junit_tap_and_dots() {
    let dir = build_dir("t_reporters");
    write_in(
        &dir,
        "a.test.js",
        "import { test, describe } from \"runtime:test\";\n\
         describe(\"math\", () => {\n\
           test(\"adds\", () => { console.log(\"noise from a test\"); });\n\
           test(\"fails <b>\", () => { throw new TypeError(\"bad & worse\"); });\n\
           test.skip(\"later\", () => {});\n\
         });\n",
    );
    let run = |args: &[&str]| {
        esdev_in(&dir)
            .arg("test")
            .args(args)
            .output()
            .expect("spawn esdev test")
    };

    let json = run(&["--reporter=json"]);
    let out = stdout(&json);
    for line in out.lines() {
        let _: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|err| panic!("not JSON ({err}): {line}\n{out}"));
    }
    assert!(
        out.contains(r#""passed":1,"failed":1,"skipped":1"#),
        "{out}"
    );
    assert!(
        out.ends_with("{\"type\":\"summary\",\"files\":1,\"failed\":1}\n"),
        "{out}"
    );
    assert!(
        stderr(&json).contains("noise from a test"),
        "{}",
        stderr(&json)
    );

    let junit = stdout(&run(&["--reporter=junit"]));
    assert!(
        junit.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n"),
        "{junit}"
    );
    assert!(
        junit.contains(
            "<testsuites name=\"esdev test\" tests=\"3\" failures=\"1\" errors=\"0\" skipped=\"1\""
        ),
        "{junit}"
    );
    assert!(
        junit.contains("<testcase classname=\"a.test.js\" name=\"math &gt; fails &lt;b&gt;\""),
        "{junit}"
    );
    assert!(
        junit.contains("<failure message=\"TypeError: bad &amp; worse\" type=\"TypeError\">"),
        "{junit}"
    );
    assert!(!junit.contains("noise"), "{junit}");

    let tap = stdout(&run(&["--reporter=tap"]));
    assert!(tap.starts_with("TAP version 13\n1..3\nok 1 - a.test.js > math > adds\nnot ok 2 - a.test.js > math > fails <b>\n  ---\n  error: |-\n    TypeError: bad & worse\n"), "{tap}");
    assert!(
        tap.contains("ok 3 - a.test.js > math > later # SKIP"),
        "{tap}"
    );

    let dots = stdout(&run(&["--reporter=dots"]));
    assert!(dots.starts_with(".x-\n"), "{dots}");
    assert!(dots.ends_with("1 passed, 1 failed, 1 skipped\n"), "{dots}");

    let file = run(&["--reporter=junit", "--reporter-outfile=reports/junit.xml"]);
    let terminal = stdout(&file);
    assert!(
        terminal.contains("  1 passed, 1 failed, 1 skipped"),
        "{terminal}"
    );
    assert!(terminal.contains("noise from a test"), "{terminal}");
    let written = std::fs::read_to_string(dir.join("reports/junit.xml")).expect("junit written");
    assert!(written.contains("tests=\"3\" failures=\"1\""), "{written}");

    let refused = run(&["--reporter=junit", "--isolation=none"]);
    assert!(
        stderr(&refused).contains("no per-file results for a machine reporter"),
        "{}",
        stderr(&refused)
    );
    let refused = run(&["--reporter=tap", "--list"]);
    assert!(
        stderr(&refused).contains("--list names tests"),
        "{}",
        stderr(&refused)
    );
    let refused = run(&["--reporter=xml"]);
    assert!(stderr(&refused).contains("junit"), "{}", stderr(&refused));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `@permissions` gives a file its own grant, written as its deployment's
/// esrun flags: what it grants is reachable, nothing else is, and the command
/// line's rehearsal applies only to files that declare none. A mistake in it
/// fails that file; `--isolation=none` and browser runs refuse it.
#[test]
fn test_files_run_under_the_grant_they_declare() {
    let dir = build_dir("t_file_permissions");
    std::fs::create_dir_all(dir.join("config")).unwrap();
    write_in(&dir, "config/app.json", r#"{ "port": 3000 }"#);
    write_in(&dir, "secret.txt", "secret");
    write_in(&dir, "port.ts", "export const fallback = 8080;\n");
    write_in(
        &dir,
        "config.test.ts",
        r#"/**
 * The config loader reads its directory and nothing else.
 * @permissions --allow-imports --allow-read=./config
 */
import { expect, test } from "runtime:test";
import { file } from "runtime:fs";
import { env } from "runtime:process";
import { fallback } from "./port.ts";
test("reads its config", async () => {
  expect((await file("config/app.json").json()).port).not.toBe(fallback);
});
test("reads nothing else", async () => {
  await expect(file("secret.txt").text()).rejects.toThrow("read");
});
test("has no environment", () => {
  expect(() => env.HOME).toThrow();
});
"#,
    );
    write_in(
        &dir,
        "open.test.ts",
        r#"import { expect, test } from "runtime:test";
import { file } from "runtime:fs";
test("reads anything", async () => {
  expect(await file("secret.txt").text()).toBe("secret");
});
"#,
    );
    let run = |args: &[&str]| {
        let out = esdev_in(&dir)
            .arg("test")
            .args(args)
            .output()
            .expect("spawn esdev test");
        (out.status.success(), stdout(&out), stderr(&out))
    };
    let (ok, out, err) = run(&[]);
    assert!(ok, "{out}{err}");
    assert!(
        out.contains("config.test.ts\n  3 passed, 0 failed"),
        "{out}"
    );

    // The command line's rehearsal narrows the file that declares nothing,
    // and leaves the one that does as it declared.
    let (ok, out, _) = run(&["--deny-read"]);
    assert!(!ok);
    assert!(
        out.contains("config.test.ts\n  3 passed, 0 failed"),
        "{out}"
    );
    assert!(out.contains("FAIL reads anything"), "{out}");

    write_in(
        &dir,
        "typo.test.ts",
        "/** @permissions --allow-imports --allow-reed=./x */\n\
         import { test } from \"runtime:test\";\ntest(\"x\", () => {});\n",
    );
    let (ok, out, err) = run(&["typo"]);
    assert!(!ok);
    assert!(
        format!("{out}{err}").contains("@permissions: unknown option: --allow-reed"),
        "{out}{err}"
    );
    std::fs::remove_file(dir.join("typo.test.ts")).unwrap();

    let (ok, _, err) = run(&["--isolation=none"]);
    assert!(!ok);
    assert!(
        err.contains("config.test.ts declares @permissions"),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `test.dom` gives the DOM to the files its globs name — a folder, a naming
/// convention — and to no others; `--isolation=none`, one realm for every
/// file, refuses a set that disagrees (D225).
#[test]
fn test_dom_globs_give_the_dom_to_the_files_they_name() {
    let dir = build_dir("test_dom_globs");
    for sub in ["src/ui", "src/lib"] {
        std::fs::create_dir_all(dir.join(sub)).expect("mkdir");
    }
    write_in(
        &dir,
        "esdev.json",
        r#"{ "test": { "dom": ["src/ui/**", "**/*.dom.test.js"] } }"#,
    );
    let with = "import { test, assertEquals } from 'runtime:test';\n\
                test('has a document', () => { assertEquals(typeof document, 'object'); });\n";
    let without = "import { test, assertEquals } from 'runtime:test';\n\
                   test('has no document', () => { assertEquals(typeof document, 'undefined'); });\n";
    write_in(&dir, "src/ui/button.test.js", with);
    write_in(&dir, "src/lib/form.dom.test.js", with);
    write_in(&dir, "src/lib/math.test.js", without);
    let ran = esdev_in(&dir)
        .arg("test")
        .output()
        .expect("spawn esdev test");
    assert!(ran.status.success(), "{}{}", stdout(&ran), stderr(&ran));
    let report = format!("{}{}", stdout(&ran), stderr(&ran));
    assert!(report.contains("3 files passed"), "{report}");

    let shared = esdev_in(&dir)
        .args(["test", "--isolation=none"])
        .output()
        .expect("spawn esdev test --isolation=none");
    assert!(!shared.status.success(), "a split set shared one realm");
    assert!(
        stderr(&shared).contains("--isolation=none runs every file in one realm"),
        "{}",
        stderr(&shared)
    );

    write_in(&dir, "esdev.json", r#"{ "test": { "dom": ["src/[ui"] } }"#);
    let bad = esdev_in(&dir)
        .arg("test")
        .output()
        .expect("spawn esdev test");
    assert!(!bad.status.success());
    assert!(stderr(&bad).contains("`test`'s `dom`"), "{}", stderr(&bad));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A test file that calls `exit()` fails and says so, whatever the code: an
/// `exit(0)` that passed would hide every test after it. What had finished is
/// still reported.
#[test]
fn a_test_file_that_exits_fails_and_says_why() {
    for code in [0, 3] {
        let dir = build_dir(&format!("t_exit_{code}"));
        write_in(
            &dir,
            "exits.test.mjs",
            &format!(
                "import {{ test }} from 'runtime:test';\n\
                 import {{ exit }} from 'runtime:process';\n\
                 test('finishes', () => {{}});\n\
                 test('leaves', () => exit({code}));\n\
                 test('never runs', () => {{}});\n"
            ),
        );
        for extra in [&[][..], &["--jobs=1"][..], &["--isolation=none"][..]] {
            let out = esdev_in(&dir)
                .arg("test")
                .args(extra)
                .output()
                .expect("spawn esdev test");
            let text = format!("{}{}", stdout(&out), stderr(&out));
            assert!(
                !out.status.success(),
                "exit({code}) {extra:?} passed: {text}"
            );
            assert!(
                text.contains(&format!("FAIL exit({code}) was called")),
                "{extra:?}: {text}"
            );
        }
        let out = esdev_in(&dir)
            .args(["test", "--reporter=json"])
            .output()
            .expect("spawn esdev test --reporter=json");
        assert!(!out.status.success());
        assert!(
            stdout(&out).contains(&format!("exit({code}) was called")),
            "{}",
            stdout(&out)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// `esdev test | head`: the reader leaves before the run is over. Its own exit
/// code stands, and nothing panics.
#[test]
fn a_closed_stdout_is_not_a_panic() {
    use std::io::Read;
    let dir = build_dir("t_closed_stdout");
    for n in 0..3 {
        write_in(
            &dir,
            &format!("t{n}.test.mjs"),
            &format!(
                "import {{ test, expect }} from 'runtime:test';\n\
                 test('t', () => expect({n}).toBeLessThan(2));\n"
            ),
        );
    }
    for (filter, code) in [("t0", 0), ("t", 1)] {
        let mut child = esdev_in(&dir)
            .args(["test", filter])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn esdev test");
        drop(child.stdout.take());
        let mut text = String::new();
        child
            .stderr
            .take()
            .expect("stderr")
            .read_to_string(&mut text)
            .expect("read stderr");
        let status = child.wait().expect("wait");
        assert!(!text.contains("panicked"), "{text}");
        assert_eq!(status.code(), Some(code), "{filter}: {text}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
