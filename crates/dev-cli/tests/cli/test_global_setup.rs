//! `esdev test`: `globalSetup` — once around the files, its failures, and teardown on interrupt.

use super::*;

/// A project whose global setup is two modules, each noting its teardown in
/// `teardown-order.txt`, and two test files that inject what they provided.
fn global_setup_project(name: &str) -> PathBuf {
    let dir = build_dir(name);
    std::fs::create_dir_all(dir.join("test")).unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    write_in(
        &dir,
        "esdev.json",
        r#"{ "test": { "globalSetup": ["./test/first.ts", "./test/second.ts"] } }"#,
    );
    write_in(
        &dir,
        "test/first.ts",
        r#"import { file, write } from "runtime:fs";
const note = async (line: string) => { const f = file("teardown-order.txt"); const before = (await f.exists()) ? await f.text() : ""; await write("teardown-order.txt", before + line); };
export async function setup({ provide }: { provide(k: string, v: unknown): void }) {
  console.log("first setup");
  provide("port", 4321);
  provide("db", { name: "test", tables: ["a"] });
}
export async function teardown() {
  console.log("first teardown");
  await note("first\n");
}
"#,
    );
    write_in(
        &dir,
        "test/second.ts",
        r#"import { file, write } from "runtime:fs";
const note = async (line: string) => { const f = file("teardown-order.txt"); const before = (await f.exists()) ? await f.text() : ""; await write("teardown-order.txt", before + line); };
export default function (context: { provide(k: string, v: unknown): void }) {
  console.log("second setup");
  context.provide("second", true);
  return async () => {
    console.log("second teardown");
    await note("second\n");
  };
}
"#,
    );
    for file in ["src/a.test.ts", "src/b.test.ts"] {
        write_in(
            &dir,
            file,
            r#"import { expect, inject, test } from "runtime:test";
test("sees what global setup provided", () => {
  expect(inject("port")).toBe(4321);
  expect(inject("db")).toEqual({ name: "test", tables: ["a"] });
  expect(inject("second")).toBe(true);
  expect(inject("missing")).toBeUndefined();
});
"#,
        );
    }
    dir
}

/// Global setup runs once, in order, before any file; every file injects what
/// it provided; teardown runs after the last, in reverse — in each way a run
/// can be made.
#[test]
fn test_global_setup_runs_once_around_the_files_and_provides_to_them() {
    let dir = global_setup_project("t_global_setup");
    let order = || {
        let text = std::fs::read_to_string(dir.join("teardown-order.txt")).unwrap_or_default();
        let _ = std::fs::remove_file(dir.join("teardown-order.txt"));
        text
    };

    let out = esdev_in(&dir)
        .arg("test")
        .output()
        .expect("spawn esdev test");
    let text = stdout(&out);
    assert!(out.status.success(), "{text}{}", stderr(&out));
    assert_eq!(text.matches("first setup").count(), 1, "{text}");
    assert!(text.find("second setup") < text.find("1 passed"), "{text}");
    assert!(text.contains("2 files passed"), "{text}");
    assert_eq!(order(), "second\nfirst\n");

    // What the setup prints stays off a machine reporter's stdout.
    let out = esdev_in(&dir)
        .args(["test", "--reporter=json"])
        .output()
        .expect("spawn esdev test --reporter=json");
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!stdout(&out).contains("first setup"), "{}", stdout(&out));
    assert!(stderr(&out).contains("first setup"), "{}", stderr(&out));
    assert_eq!(order(), "second\nfirst\n");

    let out = esdev_in(&dir)
        .args(["test", "--isolation=none"])
        .output()
        .expect("spawn esdev test --isolation=none");
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    assert_eq!(order(), "second\nfirst\n");

    // A file run on its own gets the setup its suite would.
    let out = esdev_in(&dir)
        .args(["test", "--file=src/a.test.ts"])
        .output()
        .expect("spawn esdev test --file");
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    assert_eq!(order(), "second\nfirst\n");

    // Listing runs no test, so nothing needs setting up.
    let out = esdev_in(&dir)
        .args(["test", "--list"])
        .output()
        .expect("spawn esdev test --list");
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!stdout(&out).contains("first setup"), "{}", stdout(&out));
    assert_eq!(order(), "");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A setup that throws runs no test and still tears down what came before it;
/// a teardown that throws fails a run whose tests passed; a value that is not
/// JSON is refused where it is provided.
#[test]
fn test_global_setup_failures_are_the_runs_failures() {
    let dir = global_setup_project("t_global_setup_fails");
    write_in(
        &dir,
        "test/port.ts",
        "export function setup() { throw new Error(\"port in use\"); }\n",
    );
    write_in(
        &dir,
        "test/stop.ts",
        "export function teardown() { throw new Error(\"could not stop\"); }\n",
    );
    write_in(
        &dir,
        "test/fn.ts",
        "export function setup({ provide }) { provide(\"f\", () => 1); }\n",
    );

    let out = esdev_in(&dir)
        .args([
            "test",
            "--global-setup=test/first.ts",
            "--global-setup=test/port.ts",
        ])
        .output()
        .expect("spawn esdev test");
    let (text, err) = (stdout(&out), stderr(&out));
    assert!(!out.status.success());
    assert!(err.contains("Error: port in use"), "{err}");
    assert!(err.contains("global setup failed"), "{err}");
    assert!(err.contains("so no test ran"), "{err}");
    assert!(!text.contains("passed"), "{text}");
    assert_eq!(
        std::fs::read_to_string(dir.join("teardown-order.txt")).unwrap_or_default(),
        "first\n"
    );
    let _ = std::fs::remove_file(dir.join("teardown-order.txt"));

    let out = esdev_in(&dir)
        .args([
            "test",
            "--global-setup=test/first.ts",
            "--global-setup=test/second.ts",
            "--global-setup=test/stop.ts",
        ])
        .output()
        .expect("spawn esdev test");
    assert!(
        !out.status.success(),
        "a teardown that threw passed the run"
    );
    assert!(stdout(&out).contains("2 files passed"), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("Error: could not stop"),
        "{}",
        stderr(&out)
    );
    assert!(
        stderr(&out).contains("global teardown failed"),
        "{}",
        stderr(&out)
    );
    // The other teardowns still ran.
    assert_eq!(
        std::fs::read_to_string(dir.join("teardown-order.txt")).unwrap_or_default(),
        "second\nfirst\n"
    );

    let out = esdev_in(&dir)
        .args(["test", "--global-setup=test/fn.ts"])
        .output()
        .expect("spawn esdev test");
    assert!(!out.status.success());
    assert!(
        stderr(&out)
            .contains("TypeError: provide(\"f\"): a test file receives JSON, and function is not"),
        "{}",
        stderr(&out)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A watched run sets up once, and tears down when ^C ends the session — the
/// interrupt reaches esdev, which ends the setup's process itself.
#[cfg(unix)]
#[test]
fn test_global_setup_tears_down_when_a_watch_is_interrupted() {
    use std::os::unix::process::CommandExt;
    let dir = global_setup_project("t_global_setup_watch");
    let log = dir.join("watch.log");
    let mut command = esdev_in(&dir);
    command
        .args(["test", "--watch"])
        .stdout(std::fs::File::create(&log).unwrap())
        .stderr(std::fs::File::create(dir.join("watch.err")).unwrap())
        .process_group(0);
    let mut child = command.spawn().expect("spawn esdev test --watch");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !std::fs::read_to_string(dir.join("watch.err"))
        .unwrap_or_default()
        .contains("watching for changes")
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the watch never finished its first run"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // As a terminal delivers ^C: to the whole foreground group. Sent here
    // rather than through a `kill` binary, whose spelling of a negative group
    // varies between implementations: a ^C that never arrives leaves the
    // watch waiting, and the wait below is what keeps that from hanging CI.
    let group =
        rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap()).expect("a child pid");
    rustix::process::kill_process_group(group, rustix::process::Signal::INT)
        .expect("send ^C to the watch's group");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait for the watch") {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "the watch did not end within 5s of ^C.\nstderr:\n{}\nstdout:\n{}",
                std::fs::read_to_string(dir.join("watch.err")).unwrap_or_default(),
                std::fs::read_to_string(&log).unwrap_or_default()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status}");
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    assert_eq!(text.matches("first setup").count(), 1, "{text}");
    assert_eq!(
        std::fs::read_to_string(dir.join("teardown-order.txt")).unwrap_or_default(),
        "second\nfirst\n",
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
