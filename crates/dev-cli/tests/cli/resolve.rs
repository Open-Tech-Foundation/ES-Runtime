//! How a run without a bundle finds modules: the conditions it asserts, a
//! package's own CommonJS, paths into dot folders, and what refusals say (D311).

use super::*;

/// A project whose `#where` and package `where` say which condition was taken.
fn conditioned(name: &str) -> PathBuf {
    let dir = build_dir(name);
    let package = dir.join("node_modules/where");
    std::fs::create_dir_all(&package).expect("mkdir");
    let map = r#"{ "node": "./node.mjs", "worker": "./worker.mjs", "default": "./default.mjs" }"#;
    write_in(
        &package,
        "package.json",
        &format!(r#"{{"name":"where","exports":{map}}}"#),
    );
    write_in(
        &dir,
        "package.json",
        &format!(r##"{{"name":"app","type":"module","imports":{{"#where":{map}}}}}"##),
    );
    for condition in ["node", "worker", "default"] {
        let source = format!("export default '{condition}';\n");
        write_in(&package, &format!("{condition}.mjs"), &source);
        write_in(&dir, &format!("{condition}.mjs"), &source);
    }
    write_in(
        &dir,
        "app.js",
        "import a from 'where';\nimport b from '#where';\nconsole.log(a, b);\n",
    );
    dir
}

/// `esdev <file>`, `esdev test` and `esdev build` load the same file of a
/// package; `esrun` keeps to the standard conditions (D40).
#[test]
fn a_run_asserts_what_the_build_does() {
    let dir = conditioned("r_conditions");
    let run = esdev_in(&dir).arg("app.js").output().expect("spawn esdev");
    assert_eq!(stdout(&run).trim(), "worker worker", "{}", stderr(&run));

    write_in(
        &dir,
        "where.test.js",
        "import { test, expect } from 'runtime:test';\n\
         import a from 'where';\n\
         import b from '#where';\n\
         test('the build\\'s file', () => expect([a, b]).toEqual(['worker', 'worker']));\n",
    );
    let test = esdev_in(&dir).arg("test").output().expect("spawn esdev");
    assert!(test.status.success(), "{}{}", stdout(&test), stderr(&test));

    let build = esdev_in(&dir)
        .args(["build", "app.js"])
        .output()
        .expect("spawn esdev build");
    assert!(build.status.success(), "{}", stderr(&build));
    if let Some(esrun) = sibling_binary("esrun") {
        let run = |args: &[&str]| {
            let out = Command::new(&esrun)
                .current_dir(&dir)
                .args(args)
                .output()
                .expect("spawn esrun");
            stdout(&out).trim().to_string()
        };
        assert_eq!(run(&["dist/app.js"]), "worker worker");
        assert_eq!(run(&["--allow-imports", "app.js"]), "default default");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `worker` is where some frameworks publish a server build, which cannot
/// mount a component, so a test with a document does not ask for it.
#[test]
fn a_test_with_a_document_does_not_assert_worker() {
    let dir = conditioned("r_conditions_dom");
    write_in(
        &dir,
        "where.test.js",
        "import { test, expect } from 'runtime:test';\n\
         import a from 'where';\n\
         test('not the server\\'s file', () => expect(a).toBe('default'));\n",
    );
    let out = esdev_in(&dir)
        .args(["test", "--dom"])
        .output()
        .expect("spawn esdev");
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A package shaped like `pg`: its `import` entry is an ES module over its own
/// CommonJS files, so everything resolves and nothing is refused.
#[test]
fn an_es_module_over_a_packages_own_commonjs_loads() {
    let dir = build_dir("r_wrapper");
    let package = dir.join("node_modules/wrapped");
    std::fs::create_dir_all(package.join("esm")).expect("mkdir");
    std::fs::create_dir_all(package.join("lib")).expect("mkdir");
    write_in(&dir, "package.json", r#"{"name":"app","type":"module"}"#);
    write_in(
        &package,
        "package.json",
        r#"{"name":"wrapped","exports":{"import":"./esm/index.mjs","require":"./lib/index.js"}}"#,
    );
    write_in(
        &package,
        "esm/index.mjs",
        "import '../lib/setup.js';\n\
         import lib from '../lib/index.js';\n\
         import { plain } from '../lib/plain.js';\n\
         export const Client = lib.Client;\n\
         export { plain };\n\
         export default lib;\n",
    );
    write_in(
        &package,
        "lib/index.js",
        "'use strict';\nconst name = require('./name');\nmodule.exports = { Client: class { name = name; } };\n",
    );
    write_in(&package, "lib/name.js", "module.exports = 'client';\n");
    // Neither kind of module: run as it is, top-level await included.
    write_in(
        &package,
        "lib/setup.js",
        "globalThis.ready = await Promise.resolve('ready');\n",
    );
    // An ES module the manifest does not say is one: loaded as it is.
    write_in(&package, "lib/plain.js", "export const plain = 'esm';\n");
    write_in(
        &dir,
        "app.js",
        "import wrapped, { Client, plain } from 'wrapped';\n\
         console.log(new Client().name, plain, wrapped.Client === Client, ready);\n",
    );
    // Twice: the second reads the conversion the first left.
    for _ in 0..2 {
        let out = esdev_in(&dir).arg("app.js").output().expect("spawn esdev");
        assert_eq!(
            stdout(&out).trim(),
            "client esm true ready",
            "{}",
            stderr(&out)
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A package that cannot run here names what does the same work.
#[test]
fn a_package_that_needs_node_names_its_replacement() {
    let dir = build_dir("r_pg");
    let package = dir.join("node_modules/pg");
    std::fs::create_dir_all(&package).expect("mkdir");
    write_in(&dir, "package.json", r#"{"name":"app","type":"module"}"#);
    write_in(
        &package,
        "package.json",
        r#"{"name":"pg","main":"index.js"}"#,
    );
    write_in(
        &package,
        "index.js",
        "const net = require('net');\nmodule.exports = { net };\n",
    );
    write_in(&dir, "app.js", "import pg from 'pg';\nconsole.log(pg);\n");
    let out = esdev_in(&dir).arg("app.js").output().expect("spawn esdev");
    let err = stderr(&out);
    assert!(!out.status.success());
    assert!(
        err.contains("package \"pg\" requires \"net\"")
            && err.contains("use \"runtime:db\" in place of \"pg\""),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// CommonJS in the project's own files says so, with the file and line, from a
/// run and from a test; a build still converts it.
#[test]
fn commonjs_in_the_projects_own_code_is_named() {
    let dir = build_dir("r_own_cjs");
    write_in(&dir, "package.json", r#"{"name":"app"}"#);
    write_in(&dir, "lib.js", "\nmodule.exports = { a: 1 };\n");
    write_in(
        &dir,
        "app.js",
        "const lib = require('./lib.js');\nconsole.log(lib.a);\n",
    );
    write_in(
        &dir,
        "mixed.js",
        "import lib from './lib.js';\nconsole.log(lib.a);\n",
    );
    write_in(
        &dir,
        "own.test.js",
        "const { test } = require('runtime:test');\ntest('t', () => {});\n",
    );
    for (args, place) in [
        (["app.js"].as_slice(), "`require` at app.js:1 is CommonJS"),
        (
            ["mixed.js"].as_slice(),
            "`module.exports` at lib.js:2 is CommonJS",
        ),
        (
            ["test"].as_slice(),
            "`require` at own.test.js:1 is CommonJS",
        ),
    ] {
        let out = esdev_in(&dir).args(args).output().expect("spawn esdev");
        assert!(!out.status.success(), "{args:?}");
        let said = format!("{}{}", stdout(&out), stderr(&out));
        assert!(said.contains(place), "{args:?}: {said}");
    }
    let out = esdev_in(&dir)
        .args(["build", "app.js"])
        .output()
        .expect("spawn esdev build");
    assert!(out.status.success(), "{}", stderr(&out));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An entry in a folder whose name starts with a dot builds as any other, with
/// `./` or without, to a file or to a directory.
#[test]
fn a_build_entry_in_a_dot_folder_is_found() {
    let dir = build_dir("r_dot_build");
    std::fs::create_dir_all(dir.join(".dev/app")).expect("mkdir");
    write_in(&dir, "package.json", r#"{"name":"app","type":"module"}"#);
    write_in(&dir, ".dev/app/server.js", "console.log('built');\n");
    for (entry, out_flag, built) in [
        (".dev/app/server.js", "--out=one/a.js", "one/a.js"),
        ("./.dev/app/server.js", "--out=two/a.js", "two/a.js"),
    ] {
        let out = esdev_in(&dir)
            .args(["build", entry, out_flag])
            .output()
            .expect("spawn esdev build");
        assert!(out.status.success(), "{entry}: {}", stderr(&out));
        assert!(dir.join(built).is_file(), "{entry}");
    }
    write_in(
        &dir,
        "esdev.json",
        r#"{"build":{"targets":{"app":{"entry":".dev/app/server.js","outDir":"three"}}}}"#,
    );
    let out = esdev_in(&dir).arg("build").output().expect("spawn esdev");
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(dir.join("three/server.js").is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A test in a dot folder runs when its path, or its folder's, is given, and
/// not otherwise.
#[test]
fn a_test_in_a_dot_folder_runs_when_it_is_named() {
    let dir = build_dir("r_dot_test");
    std::fs::create_dir_all(dir.join(".dev/app")).expect("mkdir");
    write_in(&dir, "package.json", r#"{"name":"app","type":"module"}"#);
    let body = "import { test } from 'runtime:test';\ntest('t', () => {});\n";
    write_in(&dir, ".dev/app/hidden.test.js", body);
    write_in(&dir, "plain.test.js", body);
    for (filter, ran) in [
        (".dev/app/hidden.test.js", [true, false]),
        ("./.dev/app/hidden.test.js", [true, false]),
        (".dev/app", [true, false]),
        ("./plain.test.js", [false, true]),
    ] {
        let out = esdev_in(&dir)
            .args(["test", filter])
            .output()
            .expect("spawn esdev");
        let text = stdout(&out);
        assert!(out.status.success(), "{filter}: {text}{}", stderr(&out));
        assert_eq!(
            [
                text.contains("hidden.test.js"),
                text.contains("plain.test.js")
            ],
            ran,
            "{filter}: {text}"
        );
    }
    let all = esdev_in(&dir).arg("test").output().expect("spawn esdev");
    assert!(!stdout(&all).contains("hidden.test.js"), "{}", stdout(&all));
    let _ = std::fs::remove_dir_all(&dir);
}
