//! `esdev test`: snapshot keys and inline snapshots.

use super::*;

/// Snapshot keys that stay put: a line break in a test's name, a named
/// snapshot after another is added before it, two tests sharing a name, a
/// skipped test's entries, and a retried attempt's result.
#[test]
fn snapshot_keys_survive_names_retries_and_skips() {
    let dir = build_dir("t_snapshot_stable_keys");
    let file = |body: &str| {
        write_in(
            &dir,
            "keys.test.js",
            &format!("import {{ test, expect }} from \"runtime:test\";\n{body}"),
        );
    };
    file(
        r#"test("named", () => { expect({ v: 1 }).toMatchSnapshot("body"); });
test("multi\nline", () => { expect(1).toMatchSnapshot(); });
test("later skipped", () => { expect(2).toMatchSnapshot(); });
test("retried", () => { expect("stable").toMatchSnapshot(); });
test("dup", () => { expect("first").toMatchSnapshot(); });
test("dup", () => { expect("second").toMatchSnapshot(); });
"#,
    );
    let first = esdev_in(&dir)
        .arg("test")
        .output()
        .expect("spawn esdev test");
    let text = format!("{}{}", stdout(&first), stderr(&first));
    // The second test with a taken name is refused rather than sharing.
    assert!(
        text.contains("another test in this file is also named \"dup\""),
        "{text}"
    );
    assert!(text.contains("5 passed, 1 failed"), "{text}");
    let stored = std::fs::read_to_string(dir.join("__snapshots__/keys.test.js.snap"))
        .expect("snapshots written");
    // A line break in a name is escaped, so the heading stays one line.
    assert!(
        stored.contains("=== multi\\nline: snapshot 1 [value]\n"),
        "{stored}"
    );

    file(
        r#"test("named", () => { expect(0).toMatchSnapshot(); expect({ v: 1 }).toMatchSnapshot("body"); });
test("multi\nline", () => { expect(1).toMatchSnapshot(); });
test.skip("later skipped", () => { expect(2).toMatchSnapshot(); });
let n = 0;
test("retried", () => { n++; expect(n === 1 ? "flaky" : "stable").toMatchSnapshot(); }, { retry: 1 });
test("dup", () => { expect("first").toMatchSnapshot(); });
"#,
    );
    let second = esdev_in(&dir)
        .arg("test")
        .output()
        .expect("spawn esdev test");
    let text = format!("{}{}", stdout(&second), stderr(&second));
    assert!(second.status.success(), "{text}");
    // The named snapshot kept its key; the new unnamed one is written beside it.
    // The escaped name was read back. The retried case's first attempt is not
    // counted. The skipped test's entry is not called obsolete.
    assert!(
        text.contains("snapshots: 4 matched, 0 failed, 1 written"),
        "{text}"
    );
    assert!(text.contains("named: snapshot 1"), "{text}");
    assert!(!text.contains("obsolete"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Inline snapshots, as Jest and Vitest write them: taken into the source on a
/// local run, matched after, refused in `--ci`, updated by
/// `--update-snapshots` — in a TypeScript file, whose lines the transform
/// reflows, so finding the call depends on the frame being mapped back.
#[test]
fn inline_snapshots_are_written_into_the_source_and_matched() {
    let dir = build_dir("t_inline_snapshots");
    let test = dir.join("inline.test.ts");
    write_in(
        &dir,
        "inline.test.ts",
        r#"import { test, expect } from "runtime:test";

type User = { id: number; name: string };

test("taken", () => {
  const user: User = { id: 7, name: "ada" };
  expect(user.id).toMatchInlineSnapshot();
  expect(user).toMatchInlineSnapshot({ id: expect.any(Number) });
});

test("written by another runner", () => {
  expect({ name: "ada", tags: ["a", "b"] }).toMatchInlineSnapshot(`
    {
      "name": "ada",
      "tags": [
        "a",
        "b",
      ],
    }
  `);
});
"#,
    );
    let ci = esdev_in(&dir)
        .args(["test", "--ci"])
        .output()
        .expect("spawn esdev test --ci");
    assert!(!ci.status.success());
    assert!(
        stdout(&ci).contains("no inline snapshot; a run in CI (--ci, or the CI environment variable) does not write them"),
        "{}",
        stdout(&ci)
    );
    assert!(
        std::fs::read_to_string(&test)
            .unwrap()
            .contains("toMatchInlineSnapshot();"),
        "--ci wrote into the source"
    );

    let first = esdev_in(&dir)
        .arg("test")
        .output()
        .expect("spawn esdev test");
    let text = format!("{}{}", stdout(&first), stderr(&first));
    assert!(first.status.success(), "{text}");
    // The literal written the way Jest writes one matched as it stands.
    assert!(
        text.contains("snapshots: 1 matched, 0 failed, 2 written"),
        "{text}"
    );
    let source = std::fs::read_to_string(&test).unwrap();
    assert!(
        source.contains("expect(user.id).toMatchInlineSnapshot(`7`);"),
        "{source}"
    );
    assert!(
        source.contains(
            "expect(user).toMatchInlineSnapshot({ id: expect.any(Number) }, `\n    {\n      \"id\": any(Number),\n      \"name\": \"ada\",\n    }\n  `);"
        ),
        "{source}"
    );

    let again = esdev_in(&dir)
        .arg("test")
        .output()
        .expect("spawn esdev test");
    assert!(
        stdout(&again).contains("snapshots: 3 matched, 0 failed, 0 written"),
        "{}",
        stdout(&again)
    );

    std::fs::write(
        &test,
        source.replace("name: \"ada\" };", "name: \"bob\" };"),
    )
    .unwrap();
    let changed = esdev_in(&dir)
        .arg("test")
        .output()
        .expect("spawn esdev test");
    let out = stdout(&changed);
    assert!(!changed.status.success(), "{out}");
    assert!(out.contains("inline snapshot changed"), "{out}");
    assert!(
        out.contains("inline.test.ts:8:"),
        "the call, on the line it was written: {out}"
    );
    assert!(
        out.contains("-   \"name\": \"ada\",\n    +   \"name\": \"bob\","),
        "{out}"
    );

    let updated = esdev_in(&dir)
        .args(["test", "--update-snapshots"])
        .output()
        .expect("spawn esdev test -u");
    assert!(updated.status.success(), "{}", stdout(&updated));
    assert!(
        std::fs::read_to_string(&test)
            .unwrap()
            .contains("\"name\": \"bob\",")
    );

    write_in(
        &dir,
        "loop.test.js",
        "import { test, expect } from \"runtime:test\";\n\
         test(\"loop\", () => { for (const n of [1, 2]) expect(n).toMatchInlineSnapshot(); });\n",
    );
    let looped = esdev_in(&dir)
        .args(["test", "loop"])
        .output()
        .expect("spawn esdev test");
    assert!(!looped.status.success());
    assert!(
        stdout(&looped).contains("cannot be taken in a loop"),
        "{}",
        stdout(&looped)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The command a failure offers works as printed, for a file in a directory
/// too.
#[test]
fn the_accept_hint_names_the_file_as_it_is_reached() {
    let dir = build_dir("t_snapshot_hint");
    std::fs::create_dir_all(dir.join("tests")).expect("create tests");
    let write = |value: u8| {
        write_in(
            &dir,
            "tests/snap.test.mjs",
            &format!(
                "import {{ test, expect }} from 'runtime:test';\n\
                 test('s', () => expect({{ v: {value} }}).toMatchSnapshot());\n"
            ),
        )
    };
    let run = |args: &[&str]| esdev_in(&dir).args(args).output().expect("spawn esdev");
    write(1);
    assert!(run(&["test"]).status.success());
    write(2);
    let out = run(&["test"]);
    let text = stdout(&out);
    let hint = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("accept with: esdev "))
        .unwrap_or_else(|| panic!("no hint: {text}"));
    let args: Vec<&str> = hint.split_whitespace().collect();
    let accepted = run(&args);
    assert!(accepted.status.success(), "{hint}: {}", stderr(&accepted));
    assert!(run(&["test"]).status.success());
    let _ = std::fs::remove_dir_all(&dir);
}
