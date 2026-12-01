//! What esdev reads as an entry or writes stays inside the project (D265).

use super::*;

fn project(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("root_rule")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/app.js"), "console.log(1);\n").unwrap();
    std::fs::write(
        dir.join("src/app.test.js"),
        "import { test } from \"runtime:test\";\ntest(\"ok\", () => {});\n",
    )
    .unwrap();
    dir
}

#[test]
fn a_build_target_or_flag_that_leaves_the_project_is_refused() {
    let dir = project("build");
    let outside = dir.parent().unwrap();
    for (target, key) in [
        (r#""entry":"../elsewhere.js","out":"dist/a.js""#, "`entry`"),
        (r#""entry":"src/app.js","out":"../escaped.js""#, "`out`"),
        (r#""entry":"src/app.js","outDir":"../escaped""#, "`outDir`"),
        (r#""entry":"src/app.js","out":"/tmp/escaped.js""#, "`out`"),
    ] {
        std::fs::write(
            dir.join("esdev.json"),
            format!(r#"{{"build":{{"targets":{{"a":{{{target}}}}}}}}}"#),
        )
        .unwrap();
        let out = esdev_in(&dir).arg("build").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{target} built");
        assert!(
            err.contains(key) && err.contains("outside the project"),
            "{err}"
        );
    }
    assert!(!outside.join("escaped.js").exists() && !outside.join("escaped").exists());

    // `..` that stays inside is a path like any other.
    std::fs::write(
        dir.join("esdev.json"),
        r#"{"build":{"targets":{"a":{"entry":"src/app.js","out":"src/../dist/a.js"}}}}"#,
    )
    .unwrap();
    let out = esdev_in(&dir).arg("build").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.join("dist/a.js").exists());

    // A one-off build is held to the same rule.
    std::fs::remove_file(dir.join("esdev.json")).unwrap();
    for args in [
        vec!["build", "src/app.js", "--out=../escaped.js"],
        vec!["build", "../elsewhere.js"],
    ] {
        let out = esdev_in(&dir).args(&args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{args:?}");
        assert!(err.contains("outside the project"), "{err}");
    }
    assert!(!outside.join("escaped.js").exists());
}

#[test]
fn a_reporter_outfile_is_a_machine_report_inside_the_project_or_the_run_fails() {
    let dir = project("outfile");
    std::fs::create_dir_all(dir.join("reports")).unwrap();
    for (args, needle) in [
        (vec!["--reporter-outfile=r.json"], "machine report"),
        (
            vec!["--reporter=json", "--reporter-outfile=../r.json"],
            "outside the project",
        ),
        (
            vec!["--reporter=json", "--reporter-outfile=reports"],
            "is a directory",
        ),
    ] {
        let out = esdev_in(&dir).arg("test").args(&args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{args:?} passed");
        assert!(err.contains(needle), "{args:?}: {err}");
    }
    assert!(!dir.parent().unwrap().join("r.json").exists());

    // A report that cannot be written fails a run whose tests passed.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let file = dir.join("reports/locked.json");
        std::fs::write(&file, "").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
        let out = esdev_in(&dir)
            .args([
                "test",
                "--reporter=json",
                "--reporter-outfile=reports/locked.json",
            ])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        // Root ignores file modes; the check only means something otherwise.
        if std::fs::write(&file, "x").is_err() {
            assert!(!out.status.success(), "{err}");
            assert!(err.contains("cannot write"), "{err}");
        }
    }
}
