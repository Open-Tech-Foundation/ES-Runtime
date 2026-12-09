//! End-to-end tests for `runtime:system` — child processes (DECISIONS D37).
//!
//! These spawn the real `esrun` binary, which then spawns real programs, so the
//! whole path is exercised: the `Run`-gated ops, the `SystemCommands` provider's
//! program resolution and pipes, and the web-stream plumbing in the module.
//! Unix-only: the assertions are written against `sh`, `cat`, and `sleep`.

#![cfg(unix)]

use std::path::PathBuf;
use std::process::{Command, Output};

mod common;

fn temp(name: &str) -> PathBuf {
    common::tmpdir().join(name)
}

fn write(name: &str, contents: &str) -> PathBuf {
    let path = temp(name);
    std::fs::write(&path, contents).expect("write temp file");
    path
}

/// esrun, granted everything.
///
/// The grant is fixture, not subject: esrun grants nothing on its own (D65)
/// and these tests are about what the runtime *does*, not about what it may.
/// The capability model has its own suite in `permissions.rs`.
fn esrun() -> Command {
    let mut command = Command::new(common::esrun_bin());
    command.arg("--allow-all");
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

/// Runs `source` as a script and returns its stdout, failing the test with the
/// child's stderr if it did not exit cleanly.
fn run(name: &str, source: &str) -> String {
    let app = write(name, source);
    let out = esrun().arg(&app).output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    stdout(&out)
}

#[test]
fn output_runs_a_program_and_collects_it() {
    let s = run(
        "sys_output.mjs",
        r#"
import { Command } from "runtime:system";
const out = await new Command("echo", { args: ["hello", "world"] }).output();
console.log(out.success, out.code, out.signal);
console.log(new TextDecoder().decode(out.stdout).trim());
"#,
    );
    assert!(s.contains("true 0 null"), "{s}");
    assert!(s.contains("hello world"), "{s}");
}

#[test]
fn every_argument_reaches_the_child_byte_for_byte() {
    // Exact bytes, not a substring: a child that ran bare prints nothing (or a
    // lone newline), and an argument that arrived split or quoted shows here.
    let s = run(
        "sys_argv.mjs",
        r#"
import { Command } from "runtime:system";
const out = await new Command("printf", { args: ["%s|", "A", "B c", "", 7, true] }).output();
console.log(JSON.stringify(new TextDecoder().decode(out.stdout)));
const ls = await new Command("ls", { args: ["/nonexistent-esrun-xyz"] }).output();
console.log(ls.success, ls.code !== 0, ls.stdout.length);
"#,
    );
    assert_eq!(
        s.lines().collect::<Vec<_>>(),
        [r#""A|B c||7|true|""#, "false true 0"],
        "{s}"
    );
}

#[test]
fn arguments_outside_the_options_object_are_refused_not_dropped() {
    // `new Command(cmd, [args])` is Node's spawn shape. It used to read the
    // array as an options object without `args` and run the program bare.
    let s = run(
        "sys_argv_shape.mjs",
        r#"
import { Command } from "runtime:system";
for (const make of [
  () => new Command("echo", ["hello", "world"]),
  () => new Command("echo", { argv: ["hello"] }),
]) {
  try { make(); console.log("NO THROW"); }
  catch (e) { console.log(e.name, e.message); }
}
"#,
    );
    let lines: Vec<_> = s.lines().collect();
    assert_eq!(
        lines,
        [
            "TypeError Command arguments go in the options object: new Command(program, { args: [...] })",
            r#"TypeError unknown command option "argv""#,
        ],
        "{s}"
    );
}

#[test]
fn a_failing_program_reports_its_code_and_stderr() {
    let s = run(
        "sys_failure.mjs",
        r#"
import { Command } from "runtime:system";
const out = await new Command("sh", { args: ["-c", "echo boom >&2; exit 3"] }).output();
console.log(out.success, out.code, new TextDecoder().decode(out.stderr).trim());
"#,
    );
    assert!(s.contains("false 3 boom"), "{s}");
}

#[test]
fn stdin_and_stdout_are_web_streams() {
    let s = run(
        "sys_streams.mjs",
        r#"
import { Command } from "runtime:system";
const child = await new Command("cat", { stdin: "piped", stdout: "piped" }).spawn();
const writer = child.stdin.getWriter();
await writer.write(new TextEncoder().encode("through the pipe"));
await writer.close();
let text = "";
for await (const chunk of child.stdout.pipeThrough(new TextDecoderStream())) text += chunk;
console.log(text, (await child.status).code);
"#,
    );
    assert!(s.contains("through the pipe 0"), "{s}");
}

#[test]
fn stdin_accepts_a_body_and_stdout_feeds_a_response() {
    // The two ergonomics a server actually wants: pipe a body in, hand the
    // output straight to a Response.
    let s = run(
        "sys_bodies.mjs",
        r#"
import { Command } from "runtime:system";
const out = await new Command("cat", { stdin: "a plain string body" }).output();
console.log(new TextDecoder().decode(out.stdout));
const child = await new Command("echo", { args: ["as a response"] }).spawn();
console.log((await new Response(child.stdout).text()).trim());
"#,
    );
    assert!(s.contains("a plain string body"), "{s}");
    assert!(s.contains("as a response"), "{s}");
}

#[test]
fn the_child_environment_is_empty_unless_it_is_asked_for() {
    let app = write(
        "sys_env.mjs",
        r#"
import { Command } from "runtime:system";
const bare = await new Command("env").output();
console.log("bare:" + JSON.stringify(new TextDecoder().decode(bare.stdout)));
const given = await new Command("sh", { args: ["-c", "echo $ONLY"], env: { ONLY: "mine" } }).output();
console.log("given:" + new TextDecoder().decode(given.stdout).trim());
const inherited = await new Command("sh", { args: ["-c", "echo $HOST_VAR"], inheritEnv: true }).output();
console.log("inherited:" + new TextDecoder().decode(inherited.stdout).trim());
"#,
    );
    let out = esrun()
        .env("HOST_VAR", "from-the-host")
        .arg(&app)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let s = stdout(&out);
    assert!(
        s.contains(r#"bare:"""#),
        "the host env leaked into the child: {s}"
    );
    assert!(s.contains("given:mine"), "{s}");
    assert!(s.contains("inherited:from-the-host"), "{s}");
}

#[test]
fn a_secret_env_value_is_unmasked_for_the_child() {
    let app = write(
        "sys_secret.mjs",
        r#"
import { Command } from "runtime:system";
import { env } from "runtime:process";
console.log("logged:" + String(env.API_TOKEN));
const out = await new Command("sh", {
  args: ["-c", "echo $API_TOKEN"],
  env: { API_TOKEN: env.API_TOKEN },
}).output();
console.log("child:" + new TextDecoder().decode(out.stdout).trim());
"#,
    );
    let out = esrun()
        .env("API_TOKEN", "s3cret")
        .arg(&app)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let s = stdout(&out);
    assert!(s.contains("logged:[redacted]"), "{s}");
    assert!(s.contains("child:s3cret"), "{s}");
}

#[test]
fn arguments_are_never_interpreted_by_a_shell() {
    let marker = temp("sys_pwned");
    let _ = std::fs::remove_file(&marker);
    let s = run(
        "sys_injection.mjs",
        &format!(
            r#"
import {{ Command }} from "runtime:system";
const out = await new Command("echo", {{ args: ["hi; touch {}", "$(whoami)"] }}).output();
console.log(new TextDecoder().decode(out.stdout).trim());
"#,
            marker.to_string_lossy(),
        ),
    );
    assert!(s.contains("hi; touch "), "{s}");
    assert!(
        s.contains("$(whoami)"),
        "the substitution was expanded: {s}"
    );
    assert!(!marker.exists(), "the argument was executed as a command");
}

#[test]
fn a_missing_program_fails_before_anything_runs() {
    let s = run(
        "sys_missing.mjs",
        r#"
import { Command } from "runtime:system";
try {
  await new Command("definitely-not-a-real-program").output();
  console.log("no throw");
} catch (e) {
  console.log(e.code);
}
"#,
    );
    assert!(s.contains("ERR_NOT_FOUND"), "{s}");
}

#[test]
fn kill_terminates_the_child_and_the_status_names_the_signal() {
    let s = run(
        "sys_kill.mjs",
        r#"
import { Command } from "runtime:system";
const child = await new Command("sleep", { args: ["30"] }).spawn();
await child.kill("SIGTERM");
const status = await child.status;
console.log(status.success, status.code, status.signal);
"#,
    );
    assert!(s.contains("false null SIGTERM"), "{s}");
}

#[test]
fn a_timeout_kills_the_child_and_rejects() {
    let s = run(
        "sys_timeout.mjs",
        r#"
import { Command } from "runtime:system";
const started = Date.now();
try {
  await new Command("sleep", { args: ["30"], timeout: 150 }).output();
  console.log("no throw");
} catch (e) {
  console.log(e.name, Date.now() - started < 10_000);
}
"#,
    );
    assert!(s.contains("TimeoutError true"), "{s}");
}

/// A timeout ends with its child: a child that finished first leaves no timer
/// holding the program open.
#[test]
fn a_timeout_is_given_up_when_the_child_exits() {
    let started = std::time::Instant::now();
    let s = run(
        "sys_timeout_done.mjs",
        r#"
import { Command } from "runtime:system";
const out = await new Command("true", { timeout: 20_000 }).output();
console.log("exited", out.success);
"#,
    );
    assert!(s.contains("exited true"), "{s}");
    let lived = started.elapsed();
    assert!(lived < std::time::Duration::from_secs(10), "{lived:?}");
}

/// Each run counts its timeout from its own start, so a command built early, or
/// run more than once, still gives every child the whole budget.
#[test]
fn a_timeout_counts_from_each_spawn() {
    let s = run(
        "sys_timeout_each.mjs",
        r#"
import { Command } from "runtime:system";
const cmd = new Command("sleep", { args: ["0.1"], timeout: 400 });
await new Promise((r) => setTimeout(r, 600));
console.log("first", (await cmd.output()).success);
console.log("second", (await cmd.output()).success);
try {
  await new Command("sleep", { args: ["30"], timeout: 100 }).output();
} catch (e) {
  console.log(e.name, e.message);
}
"#,
    );
    assert!(s.contains("first true"), "{s}");
    assert!(s.contains("second true"), "{s}");
    assert!(
        s.contains("TimeoutError the command timed out after 100ms"),
        "{s}"
    );
}

#[test]
fn an_abort_signal_kills_the_child() {
    let s = run(
        "sys_abort.mjs",
        r#"
import { Command } from "runtime:system";
const controller = new AbortController();
const running = new Command("sleep", { args: ["30"], signal: controller.signal }).output();
controller.abort(new Error("changed my mind"));
try {
  await running;
  console.log("no throw");
} catch (e) {
  console.log(e.message);
}
"#,
    );
    assert!(s.contains("changed my mind"), "{s}");
}

#[test]
fn output_past_max_buffer_is_bounded_rather_than_unbounded() {
    let s = run(
        "sys_maxbuffer.mjs",
        r#"
import { Command } from "runtime:system";
try {
  await new Command("sh", { args: ["-c", "yes | head -c 200000"], maxBuffer: 1024 }).output();
  console.log("no throw");
} catch (e) {
  console.log(e.code);
}
"#,
    );
    assert!(s.contains("ERR_MAX_BUFFER"), "{s}");
}

#[test]
fn signalling_a_reaped_child_is_the_no_op_it_promises() {
    // `kill()` documents that signalling an exited child is a no-op, because
    // the race is unavoidable for the caller. Draining both pipes *and*
    // awaiting the status releases the host handle, and after that the signal
    // was answered with ERR_FOREIGN_HANDLE — the right answer to naming another
    // agent's child, the wrong one to naming your own after it finished.
    let printed = run(
        "reaped-kill.mjs",
        "import { Command } from 'runtime:system'; \
         const p = await new Command('echo', { args: ['hi'], stdout: 'piped', stderr: 'piped' }) \
           .spawn(); \
         for (const s of [p.stdout, p.stderr]) { \
           const r = s.getReader(); \
           for (;;) { const { done } = await r.read(); if (done) break; } \
         } \
         await p.status; \
         try { await p.kill(); console.log('no-op'); } \
         catch (e) { console.log('threw', e.code); } \
         try { await p.stdin?.getWriter().close(); } catch (e) { console.log('stdin', e.code); } \
         console.log('done');",
    );
    assert_eq!(printed, "no-op\ndone\n");
}

#[test]
fn a_child_nobody_waits_on_does_not_hold_the_program_open() {
    // The liveness rule: awaiting `status` is what keeps the runtime ticking.
    // Spawn and ignore, and the program still exits — and the child does not
    // outlive it.
    let app = write(
        "sys_detached.mjs",
        r#"
import { Command } from "runtime:system";
await new Command("sleep", { args: ["45"] }).spawn();
console.log("exiting");
"#,
    );
    let started = std::time::Instant::now();
    let out = esrun().arg(&app).output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("exiting"));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "the runtime waited for a child nobody awaited"
    );
}

#[test]
fn a_reader_that_stopped_reading_does_not_hold_the_program_open() {
    // A program takes the one chunk it wanted from a child's stdout, prints its
    // summary and returns. It used to hang for ever: the stream read a chunk
    // *ahead*, so a `system_read` was left outstanding on a child that had
    // nothing more to say, and pending host work is what keeps the runtime
    // ticking. The child's streams are demand-driven now — a read is only in
    // flight because somebody is waiting for it.
    let app = write(
        "sys_held_reader.mjs",
        r#"
import { Command } from "runtime:system";
const child = await new Command("sh", { args: ["-c", "echo one; sleep 45"] }).spawn();
const reader = child.stdout.getReader();
const { value } = await reader.read();
console.log("read", new TextDecoder().decode(value).trim());
await child.kill();
console.log("exiting");
"#,
    );
    let started = std::time::Instant::now();
    let out = esrun().arg(&app).output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("read one"), "{}", stdout(&out));
    assert!(stdout(&out).contains("exiting"), "{}", stdout(&out));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "a held reader kept the program alive"
    );
}

#[test]
fn a_child_can_run_esrun_itself() {
    // The composition test: a server runtime spawning an isolated job is the
    // point of the module.
    let worker = write("sys_worker.mjs", r#"console.log("from the worker");"#);
    let app = write(
        "sys_parent.mjs",
        &format!(
            r#"
import * as system from "runtime:system";
const out = await new system.Command({:?}, {{ args: [{:?}] }}).output();
console.log(new TextDecoder().decode(out.stdout).trim());
"#,
            common::esrun_bin(),
            worker.to_string_lossy(),
        ),
    );
    let out = esrun().arg(&app).output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("from the worker"), "{}", stdout(&out));
}

/// A child still running when the program calls `exit()` ends with it.
/// `exit()` leaves without running destructors or tasks, which is how every
/// other way out ends a child, so it ended the program and left `sleep`
/// running behind it.
#[cfg(target_os = "linux")]
#[test]
fn a_child_running_at_exit_does_not_outlive_the_program() {
    let out = run(
        "child-at-exit.mjs",
        r#"import { Command } from "runtime:system";
           import { exit } from "runtime:process";
           const child = await new Command("sleep", { args: ["300"] }).spawn();
           console.log(child.pid);
           exit(0);"#,
    );
    let pid: u32 = out.trim().parse().expect("the child's pid");
    // Reparented to init and reaped once killed; give that a moment.
    let gone = (0..50).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(20));
        !std::path::Path::new(&format!("/proc/{pid}")).exists()
    });
    if !gone {
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }
    assert!(
        gone,
        "the child {pid} outlived the program that called exit()"
    );
}

/// A child that ignores the grace signal is sent SIGKILL `KILL_GRACE_MS` (2 s)
/// later, so a timeout or an abort still settles (F27). `exec` keeps the
/// ignored SIGTERM on the program itself, not on a shell in front of it.
#[test]
fn a_child_that_ignores_sigterm_is_killed_after_the_grace_period() {
    let s = run(
        "sys_timeout_ignored.mjs",
        r#"
import { Command } from "runtime:system";
const stubborn = { args: ["-c", "trap '' TERM; exec sleep 30"] };
for (const how of ["timeout", "abort"]) {
  const started = Date.now();
  const controller = new AbortController();
  const options = how === "timeout"
    ? { ...stubborn, timeout: 200 }
    : { ...stubborn, signal: controller.signal };
  const running = new Command("sh", options).output();
  if (how === "abort") setTimeout(() => controller.abort(new Error("stop")), 200);
  try {
    await running;
    console.log(how, "no throw");
  } catch (e) {
    const ms = Date.now() - started;
    console.log(how, e.name, ms >= 2000 && ms < 10_000);
  }
}
"#,
    );
    assert!(s.contains("timeout TimeoutError true"), "{s}");
    assert!(s.contains("abort Error true"), "{s}");
}

/// `killSignal`, `maxBuffer` and `timeout` are checked when the command is
/// built (F28, F31): a misspelt signal used to mean no kill at all, a
/// non-number `maxBuffer` no bound, and a timeout past the timer's range fired
/// at once.
#[test]
fn command_options_that_would_disable_a_bound_are_refused() {
    let s = run(
        "sys_option_checks.mjs",
        r#"
import { Command } from "runtime:system";
const tries = [
  { killSignal: "NOTASIGNAL" },
  { killSignal: 9 },
  { maxBuffer: "lots" },
  { maxBuffer: NaN },
  { maxBuffer: Infinity },
  { maxBuffer: 0 },
  { maxBuffer: 1.5 },
  { timeout: Infinity },
  { timeout: NaN },
  { timeout: 2 ** 31 },
];
console.log(tries.map((options) => {
  try { new Command("true", options); return "built"; }
  catch (e) { return e.name; }
}).join(","));
new Command("true", { killSignal: "SIGKILL", maxBuffer: 1, timeout: 2 ** 31 - 1 });
const out = await new Command("true", { timeout: 2 ** 31 - 1 }).output();
console.log("longest", out.success);
"#,
    );
    assert!(
        s.contains(
            "TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,RangeError"
        ),
        "{s}"
    );
    assert!(s.contains("longest true"), "{s}");
}

/// `maxBuffer` stops a child that ignores SIGTERM too: the call rejects at
/// once and the child is sent SIGKILL after the grace period.
#[test]
fn max_buffer_stops_a_child_that_ignores_sigterm() {
    let s = run(
        "sys_maxbuffer_ignored.mjs",
        r#"
import { Command } from "runtime:system";
const started = Date.now();
try {
  await new Command("sh", { args: ["-c", "trap '' TERM; exec yes"], maxBuffer: 1024 }).output();
  console.log("no throw");
} catch (e) {
  console.log(e.code, Date.now() - started < 2000);
}
"#,
    );
    assert!(s.contains("ERR_MAX_BUFFER true"), "{s}");
}

/// An allowed program the program could change is refused (D277, F3): with
/// `--allow-write` reaching the program's directory, `esrun` stops before
/// running anything, naming both flags; with writes narrowed elsewhere, the
/// program runs.
#[test]
fn an_allowed_program_inside_the_write_scope_is_refused_at_startup() {
    use std::os::unix::fs::PermissionsExt;

    let base = temp("sys_run_writable");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("bin")).unwrap();
    std::fs::create_dir_all(base.join("data")).unwrap();
    let tool = base.join("bin").join("tool");
    std::fs::write(&tool, "#!/bin/sh\necho ran\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        base.join("app.mjs"),
        r#"import { Command } from "runtime:system";
           const out = await new Command("./bin/tool").output();
           console.log(new TextDecoder().decode(out.stdout).trim());"#,
    )
    .unwrap();
    let run = |write: &str| {
        Command::new(common::esrun_bin())
            .current_dir(&base)
            .args(["--allow-run=./bin/tool", write, "app.mjs"])
            .output()
            .unwrap()
    };

    let refused = run("--allow-write");
    assert!(!refused.status.success(), "stdout: {}", stdout(&refused));
    let message = stderr(&refused);
    assert!(
        message.contains("--allow-run admits") && message.contains("--allow-write reaches"),
        "{message}"
    );
    assert!(!stdout(&refused).contains("ran"), "nothing runs");

    let narrowed = run("--allow-write=./data");
    assert!(narrowed.status.success(), "stderr: {}", stderr(&narrowed));
    assert_eq!(stdout(&narrowed).trim(), "ran");
}
