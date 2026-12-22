//! The argument grammar every ES-Runtime binary shares, and the run options
//! those shared flags accumulate into.
//!
//! **The single grammar rule: a value attaches with `=`, never as the next
//! argument.** Each binary owns its own subcommands and its own usage text, but
//! routes the flags below through here so that `--allow-net=…` or `--max-heap=…`
//! means exactly one thing whichever binary reads it.

use std::time::Duration;

use es_runtime_default_providers::TrustSource;

use crate::permissions::Permissions;

/// How long a graceful shutdown waits for in-flight HTTP requests before giving
/// up and exiting anyway. Long enough for an ordinary request to finish, short
/// enough that an orchestrator's own kill deadline (commonly 30s) is not the
/// thing that ends the process.
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(10);

/// The flags that shape a run rather than choose what to run — shared by every
/// binary.
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// Stop execution after this long (watchdog, SPEC §4), via `--timeout`.
    pub timeout: Option<Duration>,
    /// `.env` file to load, via `--env-file` (last one wins if repeated).
    pub env_file: Option<String>,
    /// Whether `--env-file` values override the OS environment (`--env-override`).
    pub env_override: bool,
    /// Environment variables given to the program when neither the OS nor an
    /// `--env-file` sets them: esdev's `RUNTIME_ENV` for the command it runs
    /// (D192). Never set by esrun, whose programs see their deployment's
    /// environment and nothing else.
    pub env_defaults: Vec<(String, String)>,
    /// How long in-flight HTTP requests get to finish after an interrupt, via
    /// `--shutdown-grace` (see [`DEFAULT_SHUTDOWN_GRACE`]).
    pub shutdown_grace: Duration,
    /// The heap ceiling in bytes, via `--max-heap=<mb>`; `None` sizes it from
    /// the host.
    pub max_heap_bytes: Option<usize>,
    /// OTLP collector base URL, via `--otel[=<url>]` (DECISIONS.md D89).
    ///
    /// `None` exports nothing, which is the default. Set, the runtime exports
    /// spans itself — the program neither opts in nor needs a capability, which
    /// is the point: a deployment that wants traces should not have to grant its
    /// own code the power to read them or to reach the collector.
    pub otel_endpoint: Option<String>,
    /// `service.name` on exported telemetry, via `--otel-service=<name>`.
    pub otel_service: Option<String>,
    /// Drop spans shorter than this many milliseconds before export, via
    /// `--otel-min-duration=<ms>`.
    ///
    /// A trivial HTTP request produces around twenty spans, most of them
    /// microsecond-long pure computation, so a production exporter usually wants
    /// this or `--otel-sample` rather than all of it.
    pub otel_min_duration_ms: Option<f64>,
    /// Fraction of **traces** to export, via `--otel-sample=<0..1>`. Per trace,
    /// so a trace is kept whole or dropped whole.
    pub otel_sample: Option<f64>,
    /// Record where timers and async ops start, for [`EndHook`] to be told
    /// (`esdev test --detect-async-leaks`). Never set by esrun.
    pub track_pending_work: bool,
    /// The process trust store's sources, via `--tls-ca=<file|bundled>`
    /// (repeatable, DECISIONS D197). Empty trusts the bundled Mozilla roots;
    /// otherwise exactly what is listed.
    pub tls_ca: Vec<TrustSource>,
    /// The algorithms every TLS client and server offers, via
    /// `--tls-profile=<default|cnsa2>` (DECISIONS D271).
    pub tls_profile: es_runtime_default_providers::TlsProfile,
    /// PEM CRL files every TLS client checks servers against, via
    /// `--tls-crl=<file>` (repeatable, DECISIONS D202).
    pub tls_crl: Vec<std::path::PathBuf>,
    /// The outbound proxy's URL, via `--proxy=<url>` (DECISIONS D205).
    pub proxy: Option<String>,
    /// Targets that go direct, via `--no-proxy=<list>` (repeatable). `None`
    /// when the flag was not given, so esdev can tell "not given" (use
    /// `NO_PROXY`) from "given empty".
    pub no_proxy: Option<Vec<String>>,
    /// Read `HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY` when the flags do not say
    /// (D205). Set by esdev; never by esrun.
    pub proxy_from_env: bool,
    /// Called when the program ends its own process with `exit(code)`, and
    /// answers the code to leave with: how `esdev test` reports a test file
    /// that did. Never set by esrun, where `exit` is the program's last word.
    pub on_exit: Option<ExitHook>,
    /// Ends the run once its purpose is served, though work is still pending:
    /// how a test file ends when its tests have. Never set by esrun, where a
    /// program runs until nothing is left.
    pub on_end: Option<EndHook>,
}

/// See [`RunOptions::on_end`].
#[derive(Clone)]
pub struct EndHook {
    pub(crate) finished: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
    pub(crate) grace: std::time::Duration,
    pub(crate) left: std::sync::Arc<dyn Fn(Vec<es_runtime::PendingWork>, bool) + Send + Sync>,
}

impl EndHook {
    /// Ends the run once its entry module has evaluated and `finished` answers
    /// yes, asked after every turn of the event loop.
    ///
    /// What is still pending then has `grace` to finish, or to fail and be
    /// reported; the run ends sooner when none of it could happen by then.
    /// `left` is told what was still pending, and whether the whole of `grace`
    /// went by.
    pub fn new(
        finished: impl Fn() -> bool + Send + Sync + 'static,
        grace: std::time::Duration,
        left: impl Fn(Vec<es_runtime::PendingWork>, bool) + Send + Sync + 'static,
    ) -> Self {
        Self {
            finished: std::sync::Arc::new(finished),
            grace,
            left: std::sync::Arc::new(left),
        }
    }
}

impl std::fmt::Debug for EndHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EndHook")
    }
}

/// See [`RunOptions::on_exit`].
#[derive(Clone)]
pub struct ExitHook(std::sync::Arc<dyn Fn(i32) -> i32 + Send + Sync>);

impl ExitHook {
    /// Wraps the function to call.
    pub fn new(hook: impl Fn(i32) -> i32 + Send + Sync + 'static) -> Self {
        Self(std::sync::Arc::new(hook))
    }

    pub(crate) fn call(&self, code: i32) -> i32 {
        (self.0)(code)
    }
}

impl std::fmt::Debug for ExitHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExitHook")
    }
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            track_pending_work: false,
            on_end: None,
            timeout: None,
            env_file: None,
            env_override: false,
            env_defaults: Vec::new(),
            shutdown_grace: DEFAULT_SHUTDOWN_GRACE,
            max_heap_bytes: None,
            otel_endpoint: None,
            otel_service: None,
            otel_min_duration_ms: None,
            otel_sample: None,
            tls_ca: Vec::new(),
            tls_profile: es_runtime_default_providers::TlsProfile::Default,
            tls_crl: Vec::new(),
            proxy: None,
            no_proxy: None,
            proxy_from_env: false,
            on_exit: None,
        }
    }
}

impl RunOptions {
    /// Handles one shared flag, reporting whether it was consumed.
    ///
    /// A caller's parse loop offers each argument here first and falls through
    /// to its own flags when this returns `false` — so a binary can add options
    /// without re-implementing (or drifting from) the common ones.
    pub fn try_flag(&mut self, flag: &str, value: Option<&str>) -> Result<bool, String> {
        match flag {
            // The collector's base URL; the OTLP signal path is appended. The
            // default matches the OpenTelemetry convention, so `--otel` alone
            // works against a locally running collector.
            "--otel" => {
                self.otel_endpoint = Some(
                    value
                        .unwrap_or("http://localhost:4318")
                        .trim_end_matches('/')
                        .to_string(),
                );
            }
            "--otel-service" => {
                self.otel_service = Some(require_value(flag, value)?.to_string());
            }
            "--otel-min-duration" => {
                let ms: f64 = require_value(flag, value)?
                    .parse()
                    .map_err(|_| format!("{flag} takes milliseconds, e.g. {flag}=5"))?;
                if !ms.is_finite() || ms < 0.0 {
                    return Err(format!("{flag} must be zero or more milliseconds"));
                }
                self.otel_min_duration_ms = Some(ms);
            }
            "--otel-sample" => {
                let fraction: f64 = require_value(flag, value)?
                    .parse()
                    .map_err(|_| format!("{flag} takes a fraction, e.g. {flag}=0.1"))?;
                if !(0.0..=1.0).contains(&fraction) {
                    return Err(format!("{flag} must be between 0 and 1"));
                }
                self.otel_sample = Some(fraction);
            }
            "-t" | "--timeout" => {
                let ms = require_value(flag, value)?;
                let ms: u64 = ms
                    .parse()
                    .map_err(|_| format!("invalid {flag} value: {ms} (expected milliseconds)"))?;
                self.timeout = Some(Duration::from_millis(ms));
            }
            "--env-file" => {
                self.env_file = Some(require_value(flag, value)?.to_string());
            }
            "--tls-ca" => {
                self.tls_ca
                    .push(TrustSource::parse(require_value(flag, value)?)?);
            }
            "--tls-profile" => {
                self.tls_profile =
                    es_runtime_default_providers::TlsProfile::parse(require_value(flag, value)?)?;
            }
            "--tls-crl" => {
                self.tls_crl.push(require_value(flag, value)?.into());
            }
            "--proxy" => {
                self.proxy = Some(require_value(flag, value)?.to_string());
            }
            "--no-proxy" => {
                self.no_proxy
                    .get_or_insert_with(Vec::new)
                    .push(require_value(flag, value)?.to_string());
            }
            "--env-override" => {
                reject_value(flag, value)?;
                self.env_override = true;
            }
            "--max-heap" => {
                let mb = require_value(flag, value)?;
                let mb: usize = mb.parse().map_err(|_| {
                    format!("invalid {flag} value: {mb} (expected whole megabytes)")
                })?;
                if mb == 0 {
                    return Err(format!("{flag}=0 would leave no heap at all"));
                }
                self.max_heap_bytes = Some(mb * 1024 * 1024);
            }
            "--shutdown-grace" => {
                let ms = require_value(flag, value)?;
                let ms: u64 = ms
                    .parse()
                    .map_err(|_| format!("invalid {flag} value: {ms} (expected milliseconds)"))?;
                self.shutdown_grace = Duration::from_millis(ms);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Whether `flag` is one [`RunOptions::try_flag`] would consume. Used to
    /// reject a shared flag written *after* the script, where it would silently
    /// be the script's own argument.
    ///
    /// Asked of `try_flag` itself rather than kept as a second list: the list
    /// this replaced had fallen behind it, so `esrun app.js --otel=<url>` handed
    /// the collector URL to the program and ran with telemetry off (D244). A
    /// flag `try_flag` owns answers `Ok(true)` or a value error, never
    /// `Ok(false)`, whatever the value; it parses and stores, touching nothing
    /// outside the throwaway options.
    pub fn is_shared_flag(flag: &str) -> bool {
        !matches!(RunOptions::default().try_flag(flag, Some("0")), Ok(false))
    }

    /// Whether the shared flag `flag` takes a value — everything but
    /// `--env-override`, asked of the parser for the reason above: a flag that
    /// refuses a value refuses this one, and every other accepts a `1`.
    pub fn accepts_value(flag: &str) -> bool {
        matches!(RunOptions::default().try_flag(flag, Some("1")), Ok(true))
    }
}

/// Handles the permission flags — `--allow-all`, `--deny-all`,
/// `--allow-<name>`, `--deny-<name>` — reporting whether `flag` was one of them.
///
/// Both `--all` flags are accepted by every binary, whichever way that binary's
/// baseline points (D65). One of the two always restates the default and does
/// nothing, and that is the point: a deploy line that says `--deny-all` outright,
/// or a dev line that says `--allow-all`, is stating the grant it expects rather
/// than trusting the reader to know which binary defaults which way.
pub fn try_permission_flag(
    permissions: &mut Permissions,
    flag: &str,
    value: Option<&str>,
) -> Result<bool, String> {
    match flag {
        "--deny-all" => {
            reject_value(flag, value)?;
            permissions.deny_all();
            Ok(true)
        }
        "--allow-all" | "-A" => {
            reject_value(flag, value)?;
            permissions.allow_all();
            Ok(true)
        }
        flag if flag.starts_with("--deny-") || flag.starts_with("--allow-") => {
            let allow = flag.starts_with("--allow-");
            let prefix = if allow { "--allow-" } else { "--deny-" };
            let name = flag[prefix.len()..].to_string();
            permissions.record(flag, &name, allow, value)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Splits `--flag=value` into its parts. A flag with no `=` yields `None`, which
/// is distinct from `--flag=` (an empty value) — the latter is a mistake worth
/// naming rather than treating as absent.
pub fn split_flag_value(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((flag, value)) => (flag, Some(value)),
        None => (arg, None),
    }
}

/// The value of a flag that requires one.
///
/// **The single grammar rule of this parser: a value attaches with `=`, never as
/// the next argument.** `--timeout 500` is rejected, not read.
///
/// One rule for every flag is the whole point. Two — a space form here, an `=`
/// form there — is how `--allow-net example.com app.js` silently runs
/// `example.com` as the script and hands `app.js` to it as an argument. With one
/// rule the parser never has to guess whether the next word belongs to the flag
/// or is the script, so there is nothing to guess wrong.
pub fn require_value<'a>(flag: &str, value: Option<&'a str>) -> Result<&'a str, String> {
    match value {
        Some(value) if !value.is_empty() => Ok(value),
        Some(_) => Err(format!("{flag}= has an empty value — use `{flag}=<value>`")),
        None => Err(format!(
            "{flag} requires a value, attached with '=': use `{flag}=<value>`.\n\n\
             A value is never a separate word: `{flag} <value>` would leave <value> \
             to be mistaken for the script to run."
        )),
    }
}

/// Rejects a value on a flag that takes none.
pub fn reject_value(flag: &str, value: Option<&str>) -> Result<(), String> {
    let Some(value) = value else {
        return Ok(());
    };
    // Permission flags never reach here: `Permissions::record` owns their
    // values, since for them a value is sometimes a scope list and otherwise an
    // error that has to explain itself. `--deny-all` does — it is a mode switch
    // rather than a capability, so scoping could never apply to it.
    Err(format!("{flag} takes no value (got {flag}={value})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tls_ca_accumulates_in_order() {
        let mut options = RunOptions::default();
        assert!(
            options.tls_ca.is_empty(),
            "the default is the bundled roots"
        );
        assert!(options.try_flag("--tls-ca", Some("corp.pem")).unwrap());
        assert!(options.try_flag("--tls-ca", Some("bundled")).unwrap());
        assert_eq!(
            options.tls_ca,
            [TrustSource::File("corp.pem".into()), TrustSource::Bundled]
        );
    }

    #[test]
    fn tls_profile_takes_default_or_cnsa2() {
        let mut options = RunOptions::default();
        assert!(options.try_flag("--tls-profile", Some("cnsa2")).unwrap());
        assert_eq!(
            options.tls_profile,
            es_runtime_default_providers::TlsProfile::Cnsa2
        );
        assert!(options.try_flag("--tls-profile", Some("fips")).is_err());
        assert!(options.try_flag("--tls-profile", None).is_err());
    }

    #[test]
    fn tls_ca_needs_a_value() {
        let mut options = RunOptions::default();
        assert!(options.try_flag("--tls-ca", None).is_err());
        assert!(options.try_flag("--tls-ca", Some("")).is_err());
        assert!(options.tls_ca.is_empty());
    }

    // A shared flag, so a binary refuses it after the script rather than
    // passing it to the program and trusting the defaults.
    #[test]
    fn tls_ca_is_a_shared_flag() {
        assert!(RunOptions::is_shared_flag("--tls-ca"));
    }

    /// D244: the check is the parser, so no shared flag can be missing from it.
    /// The four `--otel*` flags were — written after the script, they became
    /// the program's arguments and telemetry stayed off.
    #[test]
    fn every_flag_try_flag_takes_is_a_shared_flag() {
        for flag in [
            "-t",
            "--timeout",
            "--env-file",
            "--env-override",
            "--max-heap",
            "--shutdown-grace",
            "--tls-ca",
            "--tls-crl",
            "--proxy",
            "--no-proxy",
            "--otel",
            "--otel-service",
            "--otel-min-duration",
            "--otel-sample",
        ] {
            assert!(RunOptions::is_shared_flag(flag), "{flag}");
        }
        for not_shared in ["--allow-net", "--inspect", "-e", "--otels", "--", "app.js"] {
            assert!(!RunOptions::is_shared_flag(not_shared), "{not_shared}");
        }
    }
}
