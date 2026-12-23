//! What esdev says when something is wrong: the line that matters, and none of
//! its own machinery.

use super::*;

/// A mistyped command or option is one short error naming the nearest, not the
/// whole of `--help`.
#[test]
fn a_mistyped_command_or_option_names_the_nearest() {
    let dir = build_dir("m_typo");
    let said = |args: &[&str]| {
        let out = esdev_in(&dir).args(args).output().expect("spawn esdev");
        assert!(!out.status.success(), "{args:?}");
        stderr(&out)
    };
    let err = said(&["biuld"]);
    assert!(err.contains("Did you mean `esdev build`?"), "{err}");
    for (args, near) in [
        (&["--wach", "a.js"][..], "`--watch`"),
        (&["test", "--wach"], "`--watch`"),
        (&["start", "--prot=1"], "`--port`"),
        (&["build", "--minfy"], "`--minify`"),
        (&["init", "--no-instal"], "`--no-install`"),
    ] {
        let err = said(args);
        assert!(err.contains(near), "{args:?}: {err}");
        assert!(err.lines().count() < 6, "{args:?}: {err}");
    }
    // A path that is missing is still a missing file.
    let err = said(&["biuld.js"]);
    assert!(!err.contains("Did you mean"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file with a command's typo for a name, and no extension, still runs.
#[test]
fn a_file_without_an_extension_is_not_a_mistyped_command() {
    let dir = build_dir("m_bare_file");
    write_in(&dir, "biuld", "console.log('RAN');\n");
    let out = esdev_in(&dir).arg("biuld").output().expect("spawn esdev");
    assert!(stdout(&out).contains("RAN"), "{}", stderr(&out));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A failed comparison says which members differ, and names the test's own
/// frames and none of the runner's.
#[test]
fn a_failed_comparison_shows_the_difference_and_the_tests_frames() {
    let dir = build_dir("m_diff");
    write_in(
        &dir,
        "a.test.js",
        "import { assertEquals, expect, test } from \"runtime:test\";\n\
         test(\"object\", () => expect({ name: \"y\", id: 7, list: [1, 2] })\n\
           .toEqual({ list: [1, 2, 3], id: expect.any(Number), name: \"x\" }));\n\
         test(\"text\", () => expect(\"a\\nb\\nc\").toBe(\"a\\nB\\nc\"));\n\
         test(\"short\", () => expect(1).toBe(2));\n\
         test(\"assert\", () => assertEquals([1, 2], [1, 3]));\n",
    );
    let out = esdev_in(&dir).arg("test").output().expect("spawn esdev");
    let said = stdout(&out);
    assert!(
        said.contains("- expected") && said.contains("+ received"),
        "{said}"
    );
    for line in [
        "-   \"name\": \"x\",",
        "+   \"name\": \"y\",",
        "-     3,",
        "- B",
        "+ b",
        "-   3,",
        "+   2,",
    ] {
        assert!(said.contains(line), "{line:?} is not in\n{said}");
    }
    // The message itself stays one line.
    assert!(said.contains("\"id\":any(Number)"), "{said}");
    // A matcher that holds is not a difference.
    assert!(!said.contains("-   \"id\""), "{said}");
    // Two short values are compared by the message itself.
    assert_eq!(said.matches("- expected").count(), 3, "{said}");
    assert!(!said.contains("runtime:test:"), "{said}");
    assert!(said.contains("a.test.js:3:2"), "{said}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A plugin that fails to load is named, without the program that loads it.
#[test]
fn a_plugin_that_fails_to_load_is_named() {
    let dir = build_dir("m_plugin");
    write_in(&dir, "i.js", "console.log(1);\n");
    write_in(
        &dir,
        "esdev.json",
        r#"{ "plugins": ["./p.js"], "build": { "targets": { "a": { "entry": "i.js", "out": "o.js" } } } }"#,
    );
    let said = |source: &str| {
        write_in(&dir, "p.js", source);
        let out = esdev_in(&dir).arg("build").output().expect("spawn esdev");
        assert!(!out.status.success());
        let err = stderr(&out);
        assert!(!err.contains("<eval>") && !err.contains("[eval]"), "{err}");
        assert!(!err.contains("runtime:build"), "{err}");
        err
    };
    let err = said("export default () => { throw new TypeError(\"bad config\"); };\n");
    assert!(err.contains("TypeError: ./p.js: bad config"), "{err}");
    assert!(err.contains("p.js:1:"), "{err}");
    let err = said("import \"missing-one\";\nexport default () => ({ name: \"p\" });\n");
    assert!(
        err.contains("./p.js: ") && err.contains("missing-one"),
        "{err}"
    );
    let err = said("export default () => { throw \"just text\"; };\n");
    assert!(err.contains("just text"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `jsx` in `esdev.json` beside the same thing in `tsconfig.json`, which `tsc`
/// needs, is how a project with JSX is set up and is no warning.
#[test]
fn jsx_in_both_configs_is_not_a_warning() {
    let dir = build_dir("m_jsx_both");
    std::fs::create_dir_all(dir.join("node_modules/pre")).expect("create the package");
    write_in(
        &dir,
        "node_modules/pre/package.json",
        r#"{ "name": "pre", "type": "module", "exports": { "./jsx-runtime": "./j.js" } }"#,
    );
    write_in(
        &dir,
        "node_modules/pre/j.js",
        "export const jsx = (tag) => tag, jsxs = jsx;\n",
    );
    write_in(&dir, "i.tsx", "console.log(<a />);\n");
    write_in(
        &dir,
        "tsconfig.json",
        r#"{ "compilerOptions": { "jsx": "react-jsx", "jsxImportSource": "pre" } }"#,
    );
    write_in(
        &dir,
        "esdev.json",
        r#"{ "jsx": { "importSource": "pre" }, "build": { "targets": { "a": { "entry": "i.tsx", "out": "o.js" } } } }"#,
    );
    let out = esdev_in(&dir).arg("build").output().expect("spawn esdev");
    let err = stderr(&out);
    assert!(out.status.success(), "{err}");
    assert!(!err.contains("CONFLICT"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}
