//! Host ops backing `runtime:process` (DECISIONS D24): environment, arguments,
//! working directory, platform, exit, and permission introspection. The ones
//! reading process *state* — env, cwd — are gated on
//! [`Capability::Env`](es_runtime_common::Capability::Env); the security
//! boundary is the op, not the JS module (D7, D38) — and dispatch to the
//! injected [`Process`] provider. `process_exit` records the code and halts
//! execution via the engine's interrupt handle; the embedder reads the recorded
//! code to learn that exit (not an error) stopped the run.
//!
//! The signal ops alongside them are gated on
//! [`Capability::Signals`](es_runtime_common::Capability::Signals) instead: a
//! watch suppresses the signal's default action, so it is the privilege to
//! decline to die on request rather than a read of process state.
//!
//! **Ungated here** (D38, D65): `process_platform`/`process_arch` return
//! `std::env::consts` values — compile-time constants of the binary the guest is
//! already running, not host state; `process_args` is the command line that
//! started this program, which is the same line the permission flags are on; and
//! `process_permissions_denied` reports only what the guest could discover
//! anyway by calling ops and catching the denials. Gating those would make
//! `runtime:process` unimportable under `--deny-env`, which D26 forbids.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use es_runtime_common::{Capability, CapabilitySet, ErrorCode, ExceptionClass, IntoException};
use es_runtime_engine::{Engine, InterruptHandle, OpDecl, OpError, Value};
use es_runtime_providers::{Process, Signal, Signals, StdStream};

use crate::Result;

/// Registers the `runtime:process` ops, capturing the (optional) [`Process`]
/// provider, the engine's interrupt handle (for `exit`), and the runtime's live
/// view of its own capability set (for `permissions`).
/// Which agent these ops serve: the process's own, a `Worker`, or an
/// `Isolate` (which is a worker too, on the shared pool). One value rather than
/// two flags, so "an isolate that is not a worker" cannot be said.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Agent {
    Main,
    Worker,
    Isolate,
}

impl Agent {
    fn is_worker(self) -> bool {
        self != Agent::Main
    }
}

pub(crate) fn install(
    engine: &mut dyn Engine,
    process: Option<Arc<dyn Process>>,
    signals: Option<Arc<dyn Signals>>,
    interrupt: InterruptHandle,
    capabilities: Rc<Cell<CapabilitySet>>,
    agent: Agent,
    clock: Arc<dyn es_runtime_providers::Clock>,
) -> Result<()> {
    // How long *this agent* has been running.
    //
    // Not derivable from `performance.now()`, despite appearances: a worker is
    // handed its parent's `Clock`, so `performance.now()` counts from when the
    // process's runtime was built and reads the same in every agent. This
    // counts from when this one did.
    //
    // Ungated, by the rule above: it says only how long the caller itself has
    // been running. Process uptime, which is about the agents around it, is not
    // here — that is `metrics().process` in `runtime:diagnostics`.
    // CPU this agent's **thread** has used. Ungated by the same rule: a program
    // can already time itself, and this only sharpens what it would measure. The
    // process's total is about the agents around it and is not here.
    engine.register_op(OpDecl::sync("process_cpu_time", move |_args| {
        Ok(Value::Number(es_runtime_engine::sysinfo::thread_cpu_ms()))
    }))?;

    let started_micros = clock.monotonic_micros();
    let uptime_clock = clock.clone();
    engine.register_op(OpDecl::sync("process_uptime", move |_args| {
        let now = uptime_clock.monotonic_micros();
        Ok(Value::Number(
            now.saturating_sub(started_micros) as f64 / 1_000.0,
        ))
    }))?;

    // Ungated, unlike `process_env` beside it, and safe for one reason: it can
    // only report what a *parent handed this worker* — values that parent could
    // already read and chose to pass on. On the agent driving the process it is
    // always null. Reading data someone handed you is not an authority, which
    // is why `new Worker(url, { env })` works without granting `env`.
    let p = process.clone();
    engine.register_op(OpDecl::sync("process_env_provided", move |_args| {
        let proc = require(&p)?;
        Ok(match proc.provided_env() {
            Some(pairs) => Value::Array(
                pairs
                    .into_iter()
                    .map(|(k, v)| Value::Array(vec![Value::String(k), Value::String(v)]))
                    .collect(),
            ),
            None => Value::Null,
        })
    }))?;

    let p = process.clone();
    engine.register_op(
        OpDecl::sync("process_env", move |_args| {
            let proc = require(&p)?;
            let pairs = proc
                .env()
                .into_iter()
                .map(|(k, v)| Value::Array(vec![Value::String(k), Value::String(v)]))
                .collect();
            Ok(Value::Array(pairs))
        })
        .requires(Capability::Env),
    )?;

    // A read of a name `process_env` did not include. It answers nothing: the
    // host may tell its operator the variable is withheld, never the guest
    // (D308).
    let p = process.clone();
    engine.register_op(
        OpDecl::sync("process_env_missed", move |args| {
            if let (Ok(proc), Some(Value::String(name))) = (require(&p), args.first()) {
                proc.env_missed(name);
            }
            Ok(Value::Undefined)
        })
        .requires(Capability::Env),
    )?;

    // Ungated (D65), where it used to require `Env`. The arguments are the
    // command line the user typed to start *this* program — the same line the
    // permission flags are on — not a read of host state the flags exist to
    // withhold. Under D38's permissive default the gate cost nothing; under
    // D65's it would mean any script reading its own argv had to be handed
    // `--allow-env`, and with it the entire environment. Node and Deno both
    // leave argv ungated for this reason.
    let p = process.clone();
    engine.register_op(OpDecl::sync("process_args", move |_args| {
        let proc = require(&p)?;
        Ok(Value::Array(
            proc.args().into_iter().map(Value::String).collect(),
        ))
    }))?;

    let p = process.clone();
    engine.register_op(
        OpDecl::sync("process_cwd", move |_args| {
            let proc = require(&p)?;
            proc.cwd()
                .map(Value::String)
                .map_err(|e| OpError::new(ExceptionClass::Error, e.to_string()))
        })
        .requires(Capability::Env),
    )?;

    // Ungated (D38): the host OS and CPU architecture are properties of the
    // binary the guest is already executing, not of the host's state. They are
    // also read at module-evaluation time by `runtime:process`, so gating them
    // would make the module unimportable under `--deny-env` (D26).
    let p = process.clone();
    engine.register_op(OpDecl::sync("process_platform", move |_args| {
        let proc = require(&p)?;
        Ok(Value::String(proc.platform()))
    }))?;

    let p = process.clone();
    engine.register_op(OpDecl::sync("process_concurrency", move |_args| {
        // Ungated, like platform/arch above, and with a working default when no
        // Process provider is installed: `navigator.hardwareConcurrency` is
        // defined to be a number, so reporting 1 is better than throwing.
        Ok(Value::Number(
            p.as_ref().map_or(1, |proc| proc.hardware_concurrency()) as f64,
        ))
    }))?;

    let p = process.clone();
    engine.register_op(OpDecl::sync("process_arch", move |_args| {
        let proc = require(&p)?;
        Ok(Value::String(proc.arch()))
    }))?;

    // The process's own standard output and error, as bytes, and whether either
    // is a terminal.
    //
    // **Ungated**, like `console.log`, and for the same reason: writing to the
    // stream this program was started with reaches nothing the program was not
    // already handed. There is no path here to *another* process's output, no
    // file is opened, and nothing is read — `--deny-all` still leaves a program
    // able to say what it is doing, which is what makes a denied run debuggable
    // at all.
    //
    // Bytes rather than a string, because a progress display is a `\r` and a
    // partial line: the caller decides where a newline goes, and encoding
    // happens once, in JS, where the text is.
    let p = process.clone();
    engine.register_op(OpDecl::sync("process_write", move |args| {
        let proc = require(&p)?;
        let bytes = args
            .get(1)
            .and_then(Value::as_bytes)
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        let result = match args.first().and_then(Value::as_str) {
            Some("stderr") => proc.write_stderr(&bytes),
            _ => proc.write_stdout(&bytes),
        };
        result
            .map(|()| Value::Undefined)
            .map_err(|e| OpError::new(ExceptionClass::Error, e.to_string()))
    }))?;

    let p = process.clone();
    engine.register_op(OpDecl::sync("process_is_terminal", move |args| {
        let stream = match args.first().and_then(Value::as_str) {
            Some("stdin") => StdStream::In,
            Some("stderr") => StdStream::Err,
            _ => StdStream::Out,
        };
        // A missing provider is "not a terminal" rather than an error: this is
        // a question a program asks *before* deciding how to print, and one
        // that throws would make drawing plainly the harder path.
        Ok(Value::Bool(
            p.as_ref().is_some_and(|proc| proc.is_terminal(stream)),
        ))
    }))?;

    // The process's own standard input (D143). **Ungated**, like the writes
    // above: reading the stream this program was started with reaches nothing
    // it was not handed. A worker's provider refuses, so a worker gets an
    // error rather than half of somebody else's lines.
    //
    // `process_stdin_read(line)` resolves with bytes — everything available,
    // or one line with its terminator — and `null` at the end of input.
    let p = process.clone();
    engine.register_op(OpDecl::r#async("process_stdin_read", move |args| {
        let p = p.clone();
        let line = matches!(args.first(), Some(Value::Bool(true)));
        Box::pin(async move {
            let proc = require(&p)?;
            match proc.read_stdin(line).await {
                Ok(Some(bytes)) => Ok(Value::Bytes(bytes)),
                Ok(None) => Ok(Value::Null),
                Err(e) => Err(OpError::new(ExceptionClass::Error, e.to_string())),
            }
        })
    }))?;

    // One line, blocking the agent: `prompt()` is synchronous by definition.
    let p = process.clone();
    engine.register_op(OpDecl::sync("process_stdin_read_line_sync", move |_args| {
        let proc = require(&p)?;
        match proc.read_stdin_line_blocking() {
            Ok(Some(bytes)) => Ok(Value::Bytes(bytes)),
            Ok(None) => Ok(Value::Null),
            Err(e) => Err(OpError::new(ExceptionClass::Error, e.to_string())),
        }
    }))?;

    let p = process.clone();
    engine.register_op(OpDecl::sync("process_stdin_set_raw", move |args| {
        let proc = require(&p)?;
        let raw = matches!(args.first(), Some(Value::Bool(true)));
        proc.set_stdin_raw(raw)
            .map(|()| Value::Undefined)
            .map_err(|e| OpError::new(ExceptionClass::Error, e.to_string()))
    }))?;

    let p = process.clone();
    engine.register_op(OpDecl::sync("process_terminal_size", move |_args| {
        Ok(match p.as_ref().and_then(|proc| proc.terminal_size()) {
            Some((columns, rows)) => Value::Array(vec![
                Value::Number(f64::from(columns)),
                Value::Number(f64::from(rows)),
            ]),
            None => Value::Null,
        })
    }))?;

    // Permission introspection (D38). Ungated, and deliberately so: it reveals
    // only what the guest could learn by calling each op and catching the
    // denial, and code that must ask "may I?" before trying is exactly the code
    // running under the tightest policy.
    engine.register_op(OpDecl::sync("process_permissions_denied", move |_args| {
        Ok(Value::Array(
            capabilities
                .get()
                .denied_names()
                .into_iter()
                .map(|name| Value::String(name.to_string()))
                .collect(),
        ))
    }))?;

    // The denial vocabulary itself, so the JS side can reject a typo'd name
    // against the *authoritative* list rather than a copy of it. Two places need
    // it — `permissions.has()` and `new Worker(url, { permissions })` — and a
    // third transcription of nine strings is a drift waiting to happen.
    //
    // Ungated for the same reason as the denial list above: it reveals only the
    // shape of the vocabulary, which is in `--help`.
    engine.register_op(OpDecl::sync("permission_names", move |_args| {
        Ok(Value::Array(
            Capability::HOST_FACING
                .iter()
                .filter_map(|capability| capability.flag_name())
                .map(|name| Value::String(name.to_string()))
                .collect(),
        ))
    }))?;

    // Ungated (D38): stopping is the guest's own control flow, not authority over
    // the host — code that can run can always stop running, and the exit code is
    // the one thing it may already say on the way out. Node and Deno gate it no
    // further either. Gating it on `Env` (as this once did) meant `--deny-env`
    // denied the unrelated ability to exit cleanly.
    engine.register_op(OpDecl::sync("process_exit", move |args| {
        // Process control is not an isolate's (D227, D245). It used to end the
        // isolate silently — the code dropped, the parent told only that the
        // isolate "has ended" — so a plugin finishing with `exit(0)` read as a
        // crash. Refused like everything else an isolate cannot do: the
        // exported function returns, or throws.
        if agent == Agent::Isolate {
            return Err(OpError::type_error(
                "exit() is process control, and an isolate is computation only: \
                 return from the exported function, or throw",
            ));
        }
        let proc = require(&process)?;
        let code = args.first().and_then(Value::as_number).unwrap_or(0.0) as i32;
        proc.exit(code);
        // Halt execution immediately (like Node's process.exit). The embedder
        // reads the recorded code and treats the resulting termination as a
        // clean exit rather than an error.
        interrupt.terminate();
        Ok(Value::Undefined)
    }))?;

    install_signals(engine, signals, agent.is_worker())?;
    Ok(())
}

/// Registers the signal ops, gated on [`Capability::Signals`] — a separate grant
/// from `Env` because watching a signal suppresses its default action, which is
/// the privilege to decline to die on request, not a read of process state.
fn install_signals(
    engine: &mut dyn Engine,
    signals: Option<Arc<dyn Signals>>,
    is_worker: bool,
) -> Result<()> {
    // A worker agent does not watch signals. A signal is delivered to the
    // *process*, and watching one suppresses the default action — so a worker
    // that took `SIGTERM` would be deciding, from a thread the program may not
    // even know is running, whether the whole process declines to die. Process
    // control belongs to the agent that owns the process. Node reaches the same
    // conclusion: `process.on('SIGTERM')` in a worker thread does nothing.
    let signals = if is_worker { None } else { signals };
    let s = signals.clone();
    engine.register_op(
        OpDecl::sync("signal_available", move |_args| {
            let signals = require_signals(&s, is_worker)?;
            Ok(Value::Array(
                signals
                    .available()
                    .into_iter()
                    .map(|sig| Value::String(sig.name().to_string()))
                    .collect(),
            ))
        })
        .requires(Capability::Signals),
    )?;

    let s = signals.clone();
    engine.register_op(
        OpDecl::sync("signal_watch", move |args| {
            let signals = require_signals(&s, is_worker)?;
            signals.watch(parse_signal(&args)?).map_err(|e| {
                OpError::new(e.exception_class(), e.exception_message()).with_code_opt(e.code())
            })?;
            Ok(Value::Undefined)
        })
        .requires(Capability::Signals),
    )?;

    let s = signals.clone();
    engine.register_op(
        OpDecl::sync("signal_unwatch", move |args| {
            require_signals(&s, is_worker)?.unwatch(parse_signal(&args)?);
            Ok(Value::Undefined)
        })
        .requires(Capability::Signals),
    )?;

    // Resolves with the name of the next watched signal to arrive, or `null`
    // once nothing is watched — so the guest's pump is released rather than
    // holding the driven loop open forever.
    engine.register_op(
        OpDecl::r#async("signal_next", move |_args| {
            let signals = signals.clone();
            Box::pin(async move {
                let signals = require_signals(&signals, is_worker)?;
                Ok(match signals.next().await {
                    Some(sig) => Value::String(sig.name().to_string()),
                    None => Value::Null,
                })
            })
        })
        .requires(Capability::Signals),
    )?;
    Ok(())
}

/// Reads a signal name from the op's first argument. An unknown name is a
/// `TypeError` naming it, never a silently ignored registration.
fn parse_signal(args: &[Value]) -> std::result::Result<Signal, OpError> {
    let name = args.first().and_then(Value::as_str).unwrap_or("");
    Signal::from_name(name).ok_or_else(|| {
        OpError::new(
            ExceptionClass::TypeError,
            format!("'{name}' is not a signal name this runtime knows"),
        )
    })
}

fn require_signals(
    signals: &Option<Arc<dyn Signals>>,
    is_worker: bool,
) -> std::result::Result<Arc<dyn Signals>, OpError> {
    signals.clone().ok_or_else(|| {
        OpError::new(
            ExceptionClass::Error,
            if is_worker {
                "signals cannot be watched from a worker: a signal is delivered \
                 to the process, and watching one suppresses the default action, \
                 so that belongs to the agent that owns the process"
            } else {
                "signals are unavailable (no Signals provider configured)"
            },
        )
        .with_code(ErrorCode::ProviderUnavailable)
    })
}

fn require(process: &Option<Arc<dyn Process>>) -> std::result::Result<Arc<dyn Process>, OpError> {
    process.clone().ok_or_else(|| {
        OpError::new(
            ExceptionClass::Error,
            "process info is unavailable (no Process provider configured)",
        )
        .with_code(ErrorCode::ProviderUnavailable)
    })
}
