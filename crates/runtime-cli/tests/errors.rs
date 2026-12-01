//! End-to-end tests for failures that reach the global scope: an exception out
//! of a timer callback and a promise rejection nobody handled.
//!
//! These run the real `esrun` binary, because the behaviour under test is a
//! collaboration between three layers — the engine dispatches the event, the
//! runtime reports what the guest did not claim, and the CLI turns that into an
//! error block and an exit code. Only the binary exercises all three.

use std::process::{Command, Output};

mod common;

fn esrun(code: &str) -> Output {
    esrun_granted(&[], code)
}

/// esrun under `flags`. Nothing is granted by default (D65), so a test whose
/// subject reaches past the isolate names what it needs.
fn esrun_granted(flags: &[&str], code: &str) -> Output {
    Command::new(common::esrun_bin())
        .args(flags)
        .arg(format!("-e={code}"))
        .output()
        .expect("failed to spawn esrun")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn an_exception_out_of_a_timer_fails_the_run() {
    // Regression: this used to be swallowed in silence — the callback throw was
    // caught to keep it from unwinding into V8 and then simply dropped, so the
    // process exited 0 with no output at all.
    let out = esrun("setTimeout(() => { throw new TypeError('boom'); }, 0);");
    assert!(!out.status.success(), "expected a non-zero exit");
    let err = stderr(&out);
    assert!(err.contains("uncaught exception"), "stderr: {err}");
    assert!(err.contains("TypeError: boom"), "stderr: {err}");
}

#[test]
fn an_error_listener_claims_a_timer_exception() {
    let out = esrun(
        "globalThis.addEventListener('error', (e) => { \
           console.log('claimed:' + e.message + ':' + (e.error instanceof TypeError)); \
           e.preventDefault(); \
         }); \
         setTimeout(() => { throw new TypeError('boom'); }, 0);",
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "claimed:boom:true");
}

#[test]
fn an_unhandled_rejection_fails_the_run() {
    let out =
        esrun("Promise.reject(new Error('nobody')); await new Promise((r) => setTimeout(r, 5));");
    assert!(!out.status.success(), "expected a non-zero exit");
    let err = stderr(&out);
    assert!(err.contains("unhandled promise rejection"), "stderr: {err}");
    assert!(err.contains("Error: nobody"), "stderr: {err}");
}

// D239: failures were held back until the entry module's evaluation settled,
// so a program parked on a top-level `await` reported nothing while it ran —
// and nothing ever, if the await never settled. Each test below parks on one —
// a timer that outlives the run, so the await is waiting on real work rather
// than on nothing (D248) — and is ended by `--timeout`; what matters is what
// was printed before that.

#[test]
fn a_timer_exception_is_reported_while_a_top_level_await_is_pending() {
    let out = esrun_with(
        &["--timeout=600"],
        "setTimeout(() => { throw new Error('while parked'); }, 0); \
         await new Promise((r) => setTimeout(r, 60000));",
    );
    let err = stderr(&out);
    assert!(err.contains("error: uncaught exception\n"), "stderr: {err}");
    assert!(err.contains("Error: while parked"), "stderr: {err}");
    assert_eq!(out.status.code(), Some(124), "stderr: {err}");
}

#[test]
fn an_unhandled_rejection_is_reported_while_a_top_level_await_is_pending() {
    let out = esrun_with(
        &["--timeout=600"],
        "setTimeout(() => { Promise.reject(new Error('parked rejection')); }, 0); \
         await new Promise((r) => setTimeout(r, 60000));",
    );
    let err = stderr(&out);
    assert!(err.contains("unhandled promise rejection"), "stderr: {err}");
    assert!(err.contains("Error: parked rejection"), "stderr: {err}");
}

/// Reported when it happened, not after the await it happened during: the
/// failure comes before the line the program prints once the await settles.
/// Both go to stderr, so one stream holds the order.
#[test]
fn a_failure_is_reported_before_the_top_level_await_it_happened_during_settles() {
    let out = esrun(
        "setTimeout(() => { throw new Error('early'); }, 0); \
         await new Promise((r) => setTimeout(r, 300)); \
         console.error('settled');",
    );
    let err = stderr(&out);
    let failure = err.find("Error: early").expect("the failure is reported");
    let settled = err.find("settled").expect("the await settles");
    assert!(failure < settled, "reported late:\n{err}");
    assert!(!out.status.success(), "stderr: {err}");
}

/// What the buffering existed for still holds: the entry module's own throw
/// after an await is reported once, as an uncaught exception naming the
/// module, and not a second time as an unhandled rejection.
#[test]
fn the_entry_modules_own_throw_after_an_await_is_reported_once() {
    let out = esrun("await new Promise((r) => setTimeout(r, 20)); throw new Error('own');");
    let err = stderr(&out);
    assert_eq!(err.matches("Error: own").count(), 1, "stderr: {err}");
    assert!(
        err.contains("uncaught exception in <eval>"),
        "stderr: {err}"
    );
    assert!(
        !err.contains("unhandled promise rejection"),
        "stderr: {err}"
    );
}

// D240: an unclaimed `reportError` is an uncaught exception, as in Deno and
// Bun — and so is everything routed through it. It used to be a bare stack on
// the console that left the exit status at 0.

#[test]
fn an_unclaimed_report_error_fails_the_run_and_the_program_keeps_running() {
    let out = esrun(
        "reportError(new TypeError('reported')); \
         await new Promise((r) => setTimeout(r, 20)); console.log('still running');",
    );
    let err = stderr(&out);
    assert!(
        err.contains("error: uncaught exception\nTypeError: reported"),
        "stderr: {err}"
    );
    assert_eq!(stdout(&out).trim(), "still running");
    assert_eq!(out.status.code(), Some(1), "stderr: {err}");
}

#[test]
fn a_claimed_report_error_is_not_a_failure() {
    let out = esrun(
        "addEventListener('error', (e) => { console.log('claimed ' + e.error.message); e.preventDefault(); }); \
         reportError(new Error('mine'));",
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "claimed mine");
}

#[test]
fn a_throwing_event_listener_fails_the_run() {
    let out = esrun(
        "const t = new EventTarget(); \
         t.addEventListener('ping', () => { throw new RangeError('listener'); }); \
         t.addEventListener('ping', () => console.log('next listener ran')); \
         t.dispatchEvent(new Event('ping'));",
    );
    let err = stderr(&out);
    assert!(err.contains("RangeError: listener"), "stderr: {err}");
    assert_eq!(stdout(&out).trim(), "next listener ran");
    assert_eq!(out.status.code(), Some(1), "stderr: {err}");
}

#[test]
fn an_unhandledrejection_listener_claims_the_rejection() {
    let out = esrun(
        "globalThis.onunhandledrejection = (e) => { \
           console.log('claimed:' + e.reason.message + ':' + (e.promise instanceof Promise)); \
           e.preventDefault(); \
         }; \
         Promise.reject(new Error('mine')); \
         await new Promise((r) => setTimeout(r, 5));",
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "claimed:mine:true");
}

#[test]
fn a_late_handler_fires_rejectionhandled() {
    // The report has already gone out by the time the handler attaches, so the
    // run still fails — `rejectionhandled` tells the guest that a report it saw
    // has been retracted, it does not un-report it.
    // Two turns before attaching the handler, deliberately: the host drains
    // rejections at the *end* of a tick, so a handler attached on the same turn
    // the body resumes would cancel the entry before it was ever reported — and
    // then there would be nothing to retract.
    let out = esrun(
        "const tick = () => new Promise((r) => setTimeout(r, 0)); \
         globalThis.onrejectionhandled = (e) => console.log('retracted:' + (e.promise === p)); \
         const p = Promise.reject(new Error('late')); \
         await tick(); \
         await tick(); \
         p.catch(() => {}); \
         await tick(); \
         await tick();",
    );
    assert_eq!(stdout(&out).trim(), "retracted:true");
    assert!(!out.status.success(), "the report had already gone out");
}

// ---- a failed socket must not report twice -----------------------------------
//
// One connect (or bind) failure rejects several promises, because `opened`,
// `addr`, the streams, close() and startTls() all derive from the same pending
// op. A program can only handle one of them, so the leftovers used to reach the
// global scope and fail a run that had already dealt with the error — an
// unreachable host taking down a server that handled it. `--deny-all
// --allow-net=<other>` is the deterministic way to fail a connect: the
// allowlist refuses it before DNS, so these do not touch the network.

/// Runs `code` under `flags` — the socket cases need a permission flag to fail
/// a connection without depending on name resolution.
fn esrun_with(flags: &[&str], code: &str) -> Output {
    Command::new(common::esrun_bin())
        .args(flags)
        .arg(format!("-e={code}"))
        .output()
        .expect("failed to spawn esrun")
}

#[test]
fn a_connect_failure_handled_through_the_streams_does_not_also_fail_the_run() {
    // The regression: the program reads `readable`, catches the error there,
    // and the eagerly-built `opened` was left over as an unhandled rejection.
    let out = esrun_with(
        &["--deny-all", "--allow-net=allowed.invalid"],
        "import { connect } from 'runtime:net'; \
         const sock = connect({ hostname: 'denied.invalid', port: 443 }); \
         try { await sock.readable.getReader().read(); } \
         catch (e) { console.log('caught:' + e.code); } \
         console.log('continued');",
    );
    assert!(
        out.status.success(),
        "a handled connect failure must not fail the run; stderr: {}",
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("caught:ERR_PERMISSION_DENIED"),
        "{}",
        stdout(&out)
    );
    assert!(stdout(&out).contains("continued"), "{}", stdout(&out));
    assert!(
        !stderr(&out).contains("unhandled"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn awaiting_opened_still_rejects() {
    // The other half of the fix: marking the duplicate handled must not consume
    // the error for the surface that documents it.
    let out = esrun_with(
        &["--deny-all", "--allow-net=allowed.invalid"],
        "import { connect } from 'runtime:net'; \
         const sock = connect({ hostname: 'denied.invalid', port: 443 }); \
         try { await sock.opened; console.log('NO THROW'); } \
         catch (e) { console.log('caught:' + e.code); }",
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "caught:ERR_PERMISSION_DENIED");
}

#[test]
fn an_ignored_failed_socket_does_not_take_the_process_down() {
    // A socket nobody ever consumes. The failure goes unreported — the tradeoff
    // for not killing a server over a connection it never looked at — but the
    // run itself must survive it.
    let out = esrun_with(
        &["--deny-all", "--allow-net=allowed.invalid"],
        "import { connect } from 'runtime:net'; \
         connect({ hostname: 'denied.invalid', port: 443 }); \
         await new Promise((r) => setTimeout(r, 50)); \
         console.log('survived');",
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "survived");
}

#[test]
fn a_bind_failure_handled_through_accept_does_not_also_fail_the_run() {
    // Listener.addr is the same shape as Socket.opened.
    let out = esrun_with(
        &["--deny-all", "--allow-listen=127.0.0.1:9"],
        "import { listen } from 'runtime:net'; \
         const l = listen({ port: 8123 }); \
         try { await l.accept(); } catch (e) { console.log('caught:' + e.code); } \
         console.log('continued');",
    );
    assert!(
        out.status.success(),
        "a handled bind failure must not fail the run; stderr: {}",
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("caught:ERR_PERMISSION_DENIED"),
        "{}",
        stdout(&out)
    );
    assert!(
        !stderr(&out).contains("unhandled"),
        "stderr: {}",
        stderr(&out)
    );
}

/// A response body stream that yields something other than bytes.
///
/// Aborting the connection is the honest outcome — the status line is already on
/// the wire, so there is no status left to change and a clean close would claim
/// a truncated body was complete. Deno hangs on this and Bun closes cleanly with
/// a 200 and a silently truncated body, so the abort is the right half.
///
/// What was missing is the other half: `serve` has no error hook, so the abort
/// reached the client and left the server's own author a connection reset with
/// no reason attached. The cause is now reported where uncaught errors go.
#[test]
fn a_bad_response_body_chunk_aborts_the_connection_and_reports_why() {
    let out = esrun_granted(
        &["--allow-listen", "--allow-net"],
        r#"
import { serve } from "runtime:http";
const server = serve({ port: 0, hostname: "127.0.0.1" }, () =>
  new Response(new ReadableStream({
    start(c) { c.enqueue(new TextEncoder().encode("a")); c.enqueue(42); c.close(); },
  })));
const { port } = await server.addr;
try {
  const r = await fetch(`http://127.0.0.1:${port}/`);
  await r.text();
  console.log("client=no error");
} catch (e) {
  console.log("client=" + e.name);
}
await server.stop();
"#,
    );
    let err = stderr(&out);
    let s = stdout(&out);
    assert!(
        s.contains("client=TypeError"),
        "the client must see the stream fail rather than a truncated success:\n{s}"
    );
    assert!(
        err.contains("ReadableStream body must yield Uint8Array chunks"),
        "the server's author must be told why the connection was aborted:\n{err}"
    );
}

/// A server that breaks HTTP — here, by answering HTTP/1.0, which this client
/// refuses (D217) — fails the fetch with a code a program can branch on
/// (D260), not an unclassified message.
#[test]
fn a_response_that_breaks_the_protocol_is_err_protocol() {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nhi");
        }
    });
    let out = esrun_with(
        &[&format!("--allow-net=127.0.0.1:{port}")],
        &format!(
            "try {{ await fetch('http://127.0.0.1:{port}/'); console.log('fetched'); }} \
             catch (e) {{ console.log(e.name, e.code); }}"
        ),
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "TypeError ERR_PROTOCOL");
}

/// A frame inside the runtime's own JavaScript names the file it is in, as a
/// `runtime:` module's frame does — not a line of one anonymous script that
/// no reader can find.
#[test]
fn a_frame_in_the_prelude_names_its_file() {
    let out = esrun_with(
        &[],
        "try { new URL('::'); } catch (e) { console.log(e.stack); }",
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let stack = stdout(&out);
    assert!(
        stack.contains("at new URL (runtime:prelude/url.js:"),
        "{stack}"
    );
    assert!(!stack.contains("<anonymous>"), "{stack}");
}

/// `--allow-listen` bounds every listener, a WebSocket server's included: it
/// bound wherever it was asked, so `--allow-listen=127.0.0.1:<port>` did not
/// stop `runtime:websocket`'s `serve` from opening any other address.
#[test]
fn allow_listen_bounds_a_websocket_server_too() {
    let out = esrun_with(
        &["--deny-all", "--allow-listen=127.0.0.1:9"],
        "import { serve } from 'runtime:websocket'; \
         for (const port of [8124, 0]) { \
           try { const s = serve({ hostname: '127.0.0.1', port }); await s.addr; \
                 console.log(port + ':bound'); await s.close?.(); } \
           catch (e) { console.log(port + ':' + e.code); } }",
    );
    let s = stdout(&out);
    assert!(
        s.contains("8124:ERR_PERMISSION_DENIED"),
        "{s}\n{}",
        stderr(&out)
    );
    assert!(
        s.contains("0:ERR_PERMISSION_DENIED"),
        "{s}\n{}",
        stderr(&out)
    );

    // The address the list names binds as before.
    let out = esrun_with(
        &["--deny-all", "--allow-listen=127.0.0.1"],
        "import { serve } from 'runtime:websocket'; \
         const s = serve({ hostname: '127.0.0.1', port: 0 }); await s.addr; \
         console.log('bound'); s.close?.();",
    );
    assert!(
        stdout(&out).contains("bound"),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
}
