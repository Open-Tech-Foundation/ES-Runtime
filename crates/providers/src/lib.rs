//! I/O provider traits — the integration seam (ARCHITECTURE.md §6, DECISIONS.md
//! D5).
//!
//! The runtime owns no I/O and carries no ambient authority: time, entropy,
//! timers, and offloaded work all arrive through the traits defined here. This
//! crate holds **only the trait definitions** — concrete implementations live in
//! `default-providers` (tokio-backed), which is what the binaries wire up.
//!
//! Because clock and entropy are providers, a run is **fully reproducible** under
//! a deterministic provider set (DECISIONS.md D5): the same inputs and the same
//! providers yield the same outputs.
//!
//! Phase 3 defines [`Clock`], [`Entropy`], [`Timers`], and [`TaskSpawner`].
//! `NetTransport` and `FileSystem` arrive with their consuming APIs (fetch, FS).

// Providers are pure trait definitions; no `unsafe` (ARCHITECTURE.md §7).
#![forbid(unsafe_code)]

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use es_runtime_common::{ErrorCode, ExceptionClass, IntoException, UncaughtError};

/// A heap-allocated, `Send` future returned by async provider methods.
///
/// Providers must be usable from a driver that may move work across threads, so
/// the future is `Send`. `'static` because provider futures outlive the call.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// An error raised by a provider.
///
/// Provider calls return typed errors (ARCHITECTURE.md §6); this is the shared
/// shape. It maps to a JS exception via [`IntoException`] so the runtime can
/// surface it uniformly (DECISIONS.md D12).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ProviderError {
    /// The entropy source failed to produce randomness.
    #[error("entropy source failed: {0}")]
    Entropy(String),

    /// The operation was cancelled before completing.
    #[error("provider operation cancelled")]
    Cancelled,

    /// Any other provider failure. It prints as its message alone: the guest
    /// reads it as an exception's `message`, where the layer it crossed is
    /// nothing a program can act on.
    #[error("{0}")]
    Other(String),

    /// A failure carrying a stable guest-facing [`ErrorCode`] (SPEC §6 Phase
    /// 13): the message stays human prose, the code is what guest JS branches
    /// on (`e.code === "ERR_NOT_FOUND"`). Providers should prefer this (or
    /// [`ProviderError::from_io`]) over [`Other`](ProviderError::Other) when a
    /// stable classification exists.
    #[error("{message}")]
    Coded {
        /// The stable classification surfaced to JS as the exception's `code`.
        code: ErrorCode,
        /// The human-readable message (free to change between releases).
        message: String,
    },
}

impl ProviderError {
    /// A [`Coded`](ProviderError::Coded) error classified from an
    /// [`std::io::Error`]'s kind, with `context` (typically the path or
    /// address) prefixed to the message.
    pub fn from_io(context: impl std::fmt::Display, e: &std::io::Error) -> ProviderError {
        ProviderError::Coded {
            code: ErrorCode::from_io_kind(e.kind()),
            message: format!("{context}: {e}"),
        }
    }

    /// The stable guest-facing code, if this error carries one.
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            ProviderError::Entropy(_) => Some(ErrorCode::Entropy),
            ProviderError::Cancelled => Some(ErrorCode::Cancelled),
            ProviderError::Other(_) => None,
            ProviderError::Coded { code, .. } => Some(*code),
        }
    }
}

impl IntoException for ProviderError {
    fn exception_class(&self) -> ExceptionClass {
        match self {
            // A failed CSPRNG is an environment/operation failure, not a type
            // error; surface as a generic Error (Web crypto would use
            // OperationError, a DOMException — added with the prelude).
            ProviderError::Entropy(_) => ExceptionClass::Error,
            ProviderError::Cancelled => ExceptionClass::NOT_ALLOWED,
            ProviderError::Other(_) | ProviderError::Coded { .. } => ExceptionClass::Error,
        }
    }

    fn exception_code(&self) -> Option<ErrorCode> {
        self.code()
    }
}

/// A source of time (ARCHITECTURE.md §6).
///
/// Backs `performance.now`, timers, and wall-clock reads. Splitting monotonic
/// from wall time keeps timer math immune to wall-clock jumps. A deterministic
/// `Clock` makes timer-driven runs reproducible.
pub trait Clock: Send + Sync {
    /// Milliseconds from an arbitrary fixed epoch, never decreasing. Used for
    /// timer deadlines and elapsed-time measurement.
    fn monotonic_ms(&self) -> u64;

    /// Microseconds from the same epoch as [`monotonic_ms`](Self::monotonic_ms),
    /// never decreasing. Backs `performance.now()`'s sub-millisecond precision.
    /// The default derives from `monotonic_ms` (whole-ms resolution), so
    /// deterministic/test clocks stay correct without overriding.
    fn monotonic_micros(&self) -> u64 {
        self.monotonic_ms() * 1_000
    }

    /// Milliseconds since the Unix epoch (UTC) — the basis for `Date.now`.
    fn wall_ms(&self) -> u64;
}

/// A cryptographically secure source of randomness (ARCHITECTURE.md §6).
///
/// Backs `crypto.getRandomValues` and `crypto.randomUUID`. A deterministic
/// (seeded, non-secure) implementation is permitted **only** for reproducible
/// tests, never for production.
pub trait Entropy: Send + Sync {
    /// Fills `dest` entirely with random bytes, or returns
    /// [`ProviderError::Entropy`] if the source failed.
    fn fill(&self, dest: &mut [u8]) -> Result<(), ProviderError>;
}

/// A scheduler of delayed wakeups (ARCHITECTURE.md §6).
///
/// Backs the `setTimeout`/`setInterval` family and lets the driver park until
/// the next timer is due instead of busy-polling.
pub trait Timers: Send + Sync {
    /// A future that completes no sooner than `delay_ms` from now.
    fn sleep(&self, delay_ms: u64) -> BoxFuture<()>;
}

/// An offloader of blocking work (ARCHITECTURE.md §6).
///
/// Lets an op run a blocking closure off the driving thread at the provider's
/// discretion. Results flow through state the closure captures (e.g. a channel);
/// the returned future completes when the work has run.
pub trait TaskSpawner: Send + Sync {
    /// Runs `work` off the calling thread; the future resolves once it finishes.
    fn spawn_blocking(&self, work: Box<dyn FnOnce() + Send + 'static>) -> BoxFuture<()>;
}

/// A destination for OpenTelemetry payloads (DECISIONS.md D89).
///
/// Transport only: the runtime encodes the OTLP itself, because what a span
/// *means* is runtime knowledge and where the bytes go is deployment knowledge.
/// That split is why this is one method and not a telemetry SDK.
///
/// Deliberately a **provider**, so exporting telemetry is something the *host*
/// does and not something the program is permitted to do. A guest that never
/// holds `Net` still produces exported traces, and holding `diagnostics` does
/// not let it read them or reach the collector.
pub trait TelemetrySink: Send + Sync {
    /// Ships one OTLP payload. `signal` is the OTLP path segment — `"traces"`,
    /// `"metrics"`, `"logs"` — so a sink can route without parsing the body.
    ///
    /// Failure is the sink's to handle: telemetry that cannot be delivered must
    /// never fail the program that produced it, so this returns nothing and a
    /// sink is expected to log and drop.
    fn export(&self, signal: &'static str, payload: String) -> BoxFuture<()>;

    /// Waits for everything already handed to [`export`](Self::export) to have
    /// been delivered, or given up on.
    ///
    /// Called once, as the process winds down. Without it a short program loses
    /// its telemetry: `export` hands the payload over and returns so the loop is
    /// never blocked on a collector, which means at exit there is normally
    /// something still in flight — and the traces most worth having are often
    /// from exactly the runs that finish quickly.
    ///
    /// Implementations must bound their own wait: a collector that has stopped
    /// answering must not stop the process from exiting.
    fn flush(&self) -> BoxFuture<()> {
        Box::pin(std::future::ready(()))
    }
}

/// The severity of a `console` message, mirroring the method that produced it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConsoleLevel {
    /// `console.debug`.
    Debug,
    /// `console.info`.
    Info,
    /// `console.log`.
    Log,
    /// `console.warn`.
    Warn,
    /// `console.error`.
    Error,
}

/// A stream of body byte-chunks, as produced/consumed by [`NetTransport`].
///
/// Modeled as a `futures` [`Stream`](futures_core::Stream) so the response body
/// can be delivered incrementally and fed to a JS `ReadableStream` (streaming
/// downloads). Each item is a chunk or a [`ProviderError`]; the stream ends at
/// `None`.
pub type ByteStream =
    Pin<Box<dyn futures_core::Stream<Item = Result<Vec<u8>, ProviderError>> + Send>>;

/// A connection an HTTP request was upgraded off, handed from an
/// [`HttpServerProvider`] to a [`WebSocketProvider`] (D55).
///
/// Spelled in `futures_io` rather than any runtime's own traits, so the two
/// providers do not have to be built on the same one — and so this crate stays
/// what it is, a description of seams. An implementation over tokio bridges with
/// `tokio_util::compat`.
pub trait UpgradedStream: futures_io::AsyncRead + futures_io::AsyncWrite + Send + Unpin {}

impl<T> UpgradedStream for T where T: futures_io::AsyncRead + futures_io::AsyncWrite + Send + Unpin {}

/// An upgraded connection, owned.
pub type UpgradedIo = Box<dyn UpgradedStream>;

/// An outbound HTTP request handed to a [`NetTransport`].
pub struct HttpRequest {
    /// The HTTP method (`GET`, `POST`, …).
    pub method: String,
    /// The absolute request URL.
    pub url: String,
    /// Header name/value pairs, in order.
    pub headers: Vec<(String, String)>,
    /// The request body — absent, fully buffered, or streamed incrementally.
    pub body: RequestBody,
    /// What to do with a redirect response.
    pub redirect: RedirectMode,
    /// TLS material for this request only (D201): a CA trusted in addition to
    /// the process store, and a client certificate. Empty ⇒ the defaults.
    pub tls: RequestTls,
    /// Whether a content-coded response body is decoded (`fetch`'s
    /// `decompress`, D210). `false` hands back the bytes as the server sent
    /// them, with `Content-Encoding` and `Content-Length` intact.
    pub decompress: bool,
}

/// A request's own TLS material (D201) — `fetch`'s `tls` member.
#[derive(Clone, Debug, Default)]
pub struct RequestTls {
    /// PEM CA certificates trusted in addition to the process store.
    pub ca: Vec<u8>,
    /// A client certificate to present.
    pub identity: ClientIdentity,
}

impl RequestTls {
    /// Whether the request asks for nothing beyond the defaults.
    pub fn is_empty(&self) -> bool {
        self.ca.is_empty() && self.identity.is_empty()
    }
}

/// What a [`NetTransport`] does when the server answers with a redirect.
///
/// These are the two behaviours a *transport* can implement; Fetch's third mode,
/// `"error"`, is a rule about the resulting response rather than about the wire,
/// so the runtime asks for [`Manual`](RedirectMode::Manual) and rejects the
/// `fetch` promise itself. That keeps redirect *policy* in one place instead of
/// obliging every embedder transport to reimplement it identically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RedirectMode {
    /// Follow redirects transparently, up to the Fetch specification's cap of
    /// 20; exceeding it is a [`ProviderError`]. The default.
    #[default]
    Follow,
    /// Return the redirect response itself, unfollowed.
    Manual,
}

/// The body of an outbound [`HttpRequest`].
///
/// A buffered body ([`Bytes`](RequestBody::Bytes)) is the common case and lets
/// the transport set `Content-Length`. A [`Stream`](RequestBody::Stream) is sent
/// with chunked transfer-encoding without ever materializing the whole payload —
/// the runtime feeds it incrementally from a guest `ReadableStream`, so a large
/// upload streams with bounded memory.
pub enum RequestBody {
    /// No request body.
    Empty,
    /// A fully-buffered body.
    Bytes(Vec<u8>),
    /// A body streamed as byte-chunks (chunked transfer-encoding). Ends at the
    /// stream's `None`; an item `Err` aborts the in-flight request.
    Stream(ByteStream),
}

impl RequestBody {
    /// Whether there is no body (`Empty`).
    pub fn is_empty(&self) -> bool {
        matches!(self, RequestBody::Empty)
    }
}

/// The response a [`NetTransport`] returns: metadata available immediately, body
/// streamed.
pub struct HttpResponse {
    /// The HTTP status code.
    pub status: u16,
    /// The status reason phrase (e.g. `"OK"`).
    pub status_text: String,
    /// The final URL after any redirects.
    pub url: String,
    /// Whether at least one redirect was followed to arrive here. Always `false`
    /// under [`RedirectMode::Manual`], which follows nothing.
    pub redirected: bool,
    /// Response header name/value pairs, in order.
    pub headers: Vec<(String, String)>,
    /// The response body, streamed as byte-chunks.
    pub body: ByteStream,
    /// Header fields that arrived **after** the body, or `None` if the
    /// transport does not surface them.
    ///
    /// Trailers are on the wire only once the body is over, so this resolves
    /// when [`body`](Self::body) has been read to its end — or when it is
    /// dropped, which yields none rather than waiting for a body nobody is
    /// reading. A response with no trailers resolves to an empty list.
    pub trailers: Option<BoxFuture<Vec<(String, String)>>>,
    /// What the TLS handshake of the connection that carried the final
    /// request agreed (D281); `None` over cleartext or when the transport
    /// does not say.
    pub tls: Option<Arc<TlsFacts>>,
}

/// Outbound HTTP for `fetch` (ARCHITECTURE.md §6, SPEC §2.9).
///
/// The runtime routes all networking through this trait; it never opens a socket
/// itself (no ambient authority). A `fetch` op is **capability-checked**
/// (`Capability::Net`) before this is ever called.
pub trait NetTransport: Send + Sync {
    /// Sends `request` and resolves to the response once its headers arrive; the
    /// body then streams via [`HttpResponse::body`].
    fn fetch(&self, request: HttpRequest) -> BoxFuture<Result<HttpResponse, ProviderError>>;
}

/// Resolves and loads ES module sources (ARCHITECTURE.md §6, SPEC §2.1).
///
/// `runtime` walks the import graph through this: for each module it
/// [`resolve`](Self::resolve)s a specifier to a canonical id, then
/// [`load`](Self::load)s that id's source. Because V8 resolves the graph
/// synchronously, the whole graph is loaded *before* instantiation — so loading
/// is async here but resolution is pure.
///
/// Loading is **capability-checked** by `runtime` before this is ever called: a
/// file-backed loader requires `Capability::FileSystem`. An embedder that grants
/// no module capability supplies no loader, and any `import` then fails cleanly.
pub trait ModuleLoader: Send + Sync {
    /// Resolves `specifier` relative to `referrer` into a canonical module id
    /// (the string later passed to [`load`](Self::load) and exposed as
    /// `import.meta.url`).
    ///
    /// Async because resolution may touch the host — e.g. a `node_modules`
    /// walk that stats files and reads `package.json`. A pure path/URL loader
    /// just returns a ready future. `referrer` is the canonical id of the
    /// importing module, or `""` for an entry point (resolve against the
    /// loader's base, e.g. the working dir).
    fn resolve(&self, specifier: &str, referrer: &str) -> BoxFuture<Result<String, ProviderError>>;

    /// Resolves **synchronously**, or reports that this loader cannot.
    ///
    /// This exists for `import.meta.resolve`, which the language defines as
    /// returning a string rather than a promise, so there is nowhere to await.
    /// A loader whose resolution is blocking-capable (a filesystem walk) answers
    /// `Some`; one whose modules come from the network or a database — where
    /// synchronous resolution is impossible, not merely slow — keeps the default
    /// `None`, and the guest gets a `TypeError` naming the specifier instead of
    /// a URL that was never resolved.
    ///
    /// An implementation **must** agree with [`resolve`](Self::resolve): the same
    /// specifier and referrer must yield the same id, through the same
    /// confinement checks. Returning an id here that `resolve` would refuse hands
    /// the guest a URL that imports differently, which is worse than refusing.
    fn resolve_sync(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> Option<Result<String, ProviderError>> {
        let _ = (specifier, referrer);
        None
    }

    /// Loads the module at a canonical id (as returned by
    /// [`resolve`](Self::resolve)) as either source text or WebAssembly bytes.
    fn load(&self, specifier: &str) -> BoxFuture<Result<ModuleSource, ProviderError>>;
}

/// What a [`ModuleLoader`] returned for a module id.
///
/// Text and WebAssembly are separate variants because a `.wasm` file is binary
/// and has no UTF-8 reading: the runtime compiles it and joins it to the graph
/// through the WebAssembly ES-module integration, rather than parsing it as
/// source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleSource {
    /// UTF-8 source text — JavaScript, or JSON when the import carries
    /// `with { type: "json" }`.
    Text(String),
    /// A WebAssembly binary (`.wasm`).
    Wasm(Vec<u8>),
}

impl ModuleSource {
    /// The source text, or `None` for a WebAssembly module.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            ModuleSource::Text(s) => Some(s),
            ModuleSource::Wasm(_) => None,
        }
    }
}

impl From<String> for ModuleSource {
    fn from(text: String) -> Self {
        ModuleSource::Text(text)
    }
}

/// An OS signal the runtime can observe — or send to a child process.
///
/// A closed set rather than a raw number: the runtime never delivers a signal
/// whose default action it cannot sensibly suppress, and a fixed set is what
/// lets the same names mean the same thing on every platform the CLI ships for.
///
/// Two of the variants are **send-only**: `SIGKILL` cannot be caught at all and
/// `SIGQUIT` is not something this runtime offers to intercept, so neither
/// appears in [`Signals::available`] and [`Signals::watch`] rejects them. They
/// exist because [`CommandProvider::kill`] must be able to escalate past a
/// `SIGTERM` a child chose to ignore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Signal {
    /// Interactive interrupt — Ctrl+C (`SIGINT`; Windows Ctrl+C).
    Int,
    /// Polite termination request — what an orchestrator sends first
    /// (`SIGTERM`). Not available on Windows.
    Term,
    /// Controlling terminal hung up; conventionally "reload your config"
    /// (`SIGHUP`). Not available on Windows.
    Hup,
    /// User-defined (`SIGUSR1`). Not available on Windows.
    Usr1,
    /// User-defined (`SIGUSR2`). Not available on Windows.
    Usr2,
    /// Windows Ctrl+Break (`SIGBREAK`). Windows only.
    Break,
    /// Unconditional termination (`SIGKILL`). Send-only: it cannot be caught,
    /// blocked, or watched — it is the escalation after `SIGTERM`.
    Kill,
    /// Quit from keyboard, conventionally with a core dump (`SIGQUIT`).
    /// Send-only here.
    Quit,
}

impl Signal {
    /// The conventional name, as guest code spells it (`"SIGTERM"`).
    pub const fn name(self) -> &'static str {
        match self {
            Signal::Int => "SIGINT",
            Signal::Term => "SIGTERM",
            Signal::Hup => "SIGHUP",
            Signal::Usr1 => "SIGUSR1",
            Signal::Usr2 => "SIGUSR2",
            Signal::Break => "SIGBREAK",
            Signal::Kill => "SIGKILL",
            Signal::Quit => "SIGQUIT",
        }
    }

    /// Parses a conventional name, or `None` if it is not one this runtime
    /// knows. Whether a known signal is *available* is the provider's answer,
    /// not this one's — that varies by platform.
    pub fn from_name(name: &str) -> Option<Signal> {
        match name {
            "SIGINT" => Some(Signal::Int),
            "SIGTERM" => Some(Signal::Term),
            "SIGHUP" => Some(Signal::Hup),
            "SIGUSR1" => Some(Signal::Usr1),
            "SIGUSR2" => Some(Signal::Usr2),
            "SIGBREAK" => Some(Signal::Break),
            "SIGKILL" => Some(Signal::Kill),
            "SIGQUIT" => Some(Signal::Quit),
            _ => None,
        }
    }

    /// The exit status a process conventionally reports when this signal kills
    /// it: 128 + the signal number. Used for the CLI's exit code, so `^C` still
    /// looks like `^C` to a shell or an orchestrator.
    pub const fn exit_code(self) -> i32 {
        match self {
            Signal::Int => 130,   // 128 + 2
            Signal::Term => 143,  // 128 + 15
            Signal::Hup => 129,   // 128 + 1
            Signal::Usr1 => 138,  // 128 + 10
            Signal::Usr2 => 140,  // 128 + 12
            Signal::Break => 149, // 128 + 21 (SIGBREAK)
            Signal::Kill => 137,  // 128 + 9
            Signal::Quit => 131,  // 128 + 3
        }
    }
}

/// Delivery of OS signals to the guest, backing `runtime:process` `onSignal`.
/// Capability-checked (`Capability::Signals`).
///
/// Pull-based, like [`HttpServerProvider::next_requests`]: the runtime owns no
/// loop and no thread, so it *asks* for the next signal and the provider's
/// future resolves when one arrives. Installing a watch is what suppresses the
/// signal's default action — which is the whole point, and the reason this needs
/// a capability of its own.
pub trait Signals: Send + Sync {
    /// Which signals this host can deliver. Guest code asking for one outside
    /// this set gets a clear error naming what is available, rather than a
    /// handler that silently never fires.
    fn available(&self) -> Vec<Signal>;

    /// Starts watching `signal`, suppressing its default action. Idempotent.
    /// Errors if the signal is not in [`available`](Self::available) or the host
    /// refuses the registration.
    fn watch(&self, signal: Signal) -> Result<(), ProviderError>;

    /// Stops watching `signal`, restoring the default action where the platform
    /// allows it. Idempotent; unwatching one never watched is not an error.
    fn unwatch(&self, signal: Signal);

    /// Resolves with the next delivery of any currently watched signal, or
    /// `None` once nothing is watched — so a caller that unwatches everything
    /// is released rather than parked forever.
    fn next(&self) -> BoxFuture<Option<Signal>>;
}

/// Host process information — environment, arguments, working directory,
/// platform — and the exit hook, backing the `runtime:process` module
/// (DECISIONS D24). Capability-checked (`Capability::Env`) before any op
/// consults it; an embedder supplies a controlled view rather than the runtime
/// reaching for the real process (no ambient authority, D5).
pub trait Process: Send + Sync {
    /// Environment as `(name, value)` pairs — a snapshot taken at first read.
    fn env(&self) -> Vec<(String, String)>;

    /// The program read `name`, and [`env`](Self::env) does not hold it.
    ///
    /// For a host that withholds variables to tell its **operator** so (D308).
    /// It returns nothing on purpose: whether the host has the variable is what
    /// the program was not granted.
    fn env_missed(&self, name: &str) {
        let _ = name;
    }

    /// Program arguments (the user args, excluding the runtime binary and the
    /// entry script / `-e` code), in order.
    fn args(&self) -> Vec<String>;

    /// The current working directory as a path string.
    fn cwd(&self) -> Result<String, ProviderError>;

    /// The host platform — Rust's `std::env::consts::OS` values (`"linux"`,
    /// `"macos"`, `"windows"`, …).
    fn platform(&self) -> String;

    /// The host CPU architecture — Rust's `std::env::consts::ARCH` values
    /// (`"x86_64"`, `"aarch64"`, `"arm"`, …).
    fn arch(&self) -> String;

    /// How many workers can usefully run at once — `navigator.hardwareConcurrency`.
    ///
    /// Defaults to 1, which is honest for a host that does not know or does not
    /// wish to say. Ungated for the same reason as [`platform`](Self::platform):
    /// it describes the machine the guest is already running on, and a program
    /// that cannot ask simply guesses its pool size worse.
    fn hardware_concurrency(&self) -> u32 {
        1
    }

    /// The environment this agent was **handed**, if it was handed one.
    ///
    /// `None` — the default, and what the agent driving the process always
    /// reports — means "read the host environment", which is
    /// [`Capability::Env`](es_runtime_common::Capability::Env)'s business.
    /// `Some` is a worker whose parent passed `new Worker(url, { env })`: the
    /// parent narrowed what it already held and handed the result over, so it
    /// is *data*, not authority, and reading it needs no capability. An empty
    /// vector is a real answer — a worker given no environment at all.
    fn provided_env(&self) -> Option<Vec<(String, String)>> {
        None
    }

    /// Records a guest `process.exit(code)` request. The runtime also halts
    /// execution (via its interrupt handle); the embedder reads
    /// [`requested_exit_code`](Self::requested_exit_code) after the run to learn
    /// the code and that exit (not an error) caused the stop.
    fn exit(&self, code: i32);

    /// The exit code requested via [`exit`](Self::exit), if any.
    fn requested_exit_code(&self) -> Option<i32>;

    /// Writes bytes to the process's own standard output, exactly as given.
    ///
    /// **Not `console.log`.** The console formats a value, appends a newline
    /// and goes wherever the embedder pointed it; this is the byte stream a
    /// terminal is attached to. The difference is the whole of a progress
    /// display: a spinner is a carriage return and no newline, and there was no
    /// way to write one.
    ///
    /// Default: refused, for a host that has no standard output to write to —
    /// which is the honest answer for an embedding whose "console" is a log
    /// collector. Refusing beats discarding: output that vanished is a bug
    /// nobody can see.
    fn write_stdout(&self, bytes: &[u8]) -> Result<(), ProviderError> {
        let _ = bytes;
        Err(ProviderError::Other(
            "this host has no standard output".to_string(),
        ))
    }

    /// The same, for standard error.
    fn write_stderr(&self, bytes: &[u8]) -> Result<(), ProviderError> {
        let _ = bytes;
        Err(ProviderError::Other(
            "this host has no standard error".to_string(),
        ))
    }

    /// Whether the named stream is a terminal.
    ///
    /// What a program has to know before it draws anything: a spinner redrawn
    /// with `\r` into a log file is a file of spinner frames, and colour
    /// escapes in a pipe are noise in somebody's `grep`. Defaults to `false`,
    /// which is the safe answer — plain output down a pipe is readable, and a
    /// terminal drawn into a file is not.
    fn is_terminal(&self, stream: StdStream) -> bool {
        let _ = stream;
        false
    }

    /// The terminal's size as `(columns, rows)`, when there is one and the host
    /// can say. `None` is "no terminal, or no answer" — a caller wraps at
    /// whatever it likes rather than being told a width that is not true.
    fn terminal_size(&self) -> Option<(u16, u16)> {
        None
    }

    /// The next bytes from the process's own standard input (D143): whatever
    /// is available, or — with `line` — one line, up to and including its
    /// terminator. `None` at the end of input.
    ///
    /// Every reader takes from one buffer, so bytes read past a line end by
    /// one call are the next call's, whichever kind it is.
    ///
    /// Default: refused, for a host with no standard input — which is every
    /// worker agent, since a process has one standard input and two agents
    /// racing for its lines would each get an unpredictable half.
    fn read_stdin(&self, line: bool) -> BoxFuture<Result<Option<Vec<u8>>, ProviderError>> {
        let _ = line;
        Box::pin(std::future::ready(Err(no_stdin())))
    }

    /// One line, **blocking the calling thread** until it arrives: what the
    /// web's `prompt()` needs, which is synchronous by definition.
    fn read_stdin_line_blocking(&self) -> Result<Option<Vec<u8>>, ProviderError> {
        Err(no_stdin())
    }

    /// Puts the terminal on standard input into raw mode, or back (D143).
    /// Default: refused.
    fn set_stdin_raw(&self, raw: bool) -> Result<(), ProviderError> {
        let _ = raw;
        Err(no_stdin())
    }
}

fn no_stdin() -> ProviderError {
    ProviderError::Other("this host has no standard input".to_string())
}

/// One of the process's own standard streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdStream {
    /// Standard input.
    In,
    /// Standard output.
    Out,
    /// Standard error.
    Err,
}

/// How one of a child process's standard streams is connected
/// ([`CommandSpec`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stdio {
    /// A pipe the guest reads from / writes to.
    Piped,
    /// The parent's own stream — the child shares this process's console.
    Inherit,
    /// The null device: reads see EOF, writes are discarded.
    #[default]
    Null,
}

/// Which of a child's output streams a [`CommandProvider::read`] targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildStream {
    /// The child's standard output.
    Stdout,
    /// The child's standard error.
    Stderr,
}

/// What to launch, for [`CommandProvider::spawn`].
///
/// The environment is **always complete and explicit**: the provider does not
/// merge the host's environment into it. A guest that wants inheritance reads
/// the environment through the `Env`-gated `runtime:process` ops and passes the
/// pairs here, so a `Run` grant alone never leaks the host environment into a
/// child (DECISIONS D37). `program` resolution is still the provider's job —
/// it may consult the host `PATH`, which is host authority, not the guest's.
#[derive(Default)]
pub struct CommandSpec {
    /// The executable: a path (absolute, or relative to `cwd`), or a bare name
    /// to look up on the host `PATH`. Never a shell command line — there is no
    /// shell, so nothing here is word-split, glob-expanded, or interpolated.
    pub program: String,
    /// Arguments, passed to the child verbatim (no quoting or escaping needed).
    pub args: Vec<String>,
    /// Working directory. `None` ⇒ inherit the parent's.
    pub cwd: Option<String>,
    /// The child's complete environment as `(name, value)` pairs.
    pub env: Vec<(String, String)>,
    /// How to connect the child's standard input.
    pub stdin: Stdio,
    /// How to connect the child's standard output.
    pub stdout: Stdio,
    /// How to connect the child's standard error.
    pub stderr: Stdio,
}

/// How a child process ended, from [`CommandProvider::wait`].
#[derive(Debug, Clone, Default)]
pub struct ChildStatus {
    /// Whether the child exited with status 0.
    pub success: bool,
    /// The exit status, or `None` when a signal ended the process.
    pub code: Option<i32>,
    /// The name of the signal that ended the process (`"SIGKILL"`), if one did.
    /// A free string rather than a [`Signal`]: a child can die from any signal
    /// the OS has, far beyond the set this runtime watches or sends.
    pub signal: Option<String>,
}

/// Child processes, backing the `runtime:system` module (DECISIONS D37).
///
/// [`spawn`](Self::spawn) is capability-checked on `Capability::Run` before it
/// is ever called; the rest operate on the id it returns, which is already
/// proof of an authorized spawn (D7), exactly like [`NetProvider`]'s read/write.
///
/// The implementation owns every child and its pipes, keyed by that opaque id.
/// Two properties an implementation is expected to hold:
///
/// - **No shell.** `program` and `args` reach the OS as an argv, never a command
///   line a shell re-parses. This is what makes guest-supplied arguments
///   inert rather than an injection vector.
/// - **No orphans.** Children still running when the provider is dropped are
///   killed. A server that restarts must not accumulate abandoned processes.
///
/// An embedder that installs no `CommandProvider` has no `runtime:system`
/// access at all, whatever the capability set says.
pub trait CommandProvider: Send + Sync {
    /// Launches `spec`; resolves to (child id, OS process id).
    ///
    /// Failure to *find or start* the program is an error here. A program that
    /// starts and then fails is not: that is an exit status from
    /// [`wait`](Self::wait).
    fn spawn(&self, spec: CommandSpec) -> BoxFuture<Result<(u64, u32), ProviderError>>;

    /// Reads the next chunk from child `id`'s `stream`; `None` signals EOF.
    /// Errors if that stream was not [`Stdio::Piped`].
    fn read(
        &self,
        id: u64,
        stream: ChildStream,
    ) -> BoxFuture<Result<Option<Vec<u8>>, ProviderError>>;

    /// Writes `data` to child `id`'s standard input.
    fn write(&self, id: u64, data: Vec<u8>) -> BoxFuture<Result<(), ProviderError>>;

    /// Closes child `id`'s standard input (sends EOF). Idempotent.
    fn close_stdin(&self, id: u64) -> BoxFuture<Result<(), ProviderError>>;

    /// Resolves once child `id` has exited, with how it ended. Callable more
    /// than once: after the child is reaped, later calls return the same
    /// recorded status rather than an error.
    fn wait(&self, id: u64) -> BoxFuture<Result<ChildStatus, ProviderError>>;

    /// Sends `signal` to child `id`. Sending to an already-exited child is not
    /// an error (it is a race the caller cannot avoid), it is a no-op.
    ///
    /// Only the direct child is signalled — descendants it spawned are not, so
    /// a child that forks can leave the grandchildren running. Platforms
    /// without POSIX signals may terminate the child whatever the signal.
    fn kill(&self, id: u64, signal: Signal) -> BoxFuture<Result<(), ProviderError>>;

    /// Releases child `id` and everything held for it (idempotent). A child
    /// still running is killed first. The runtime calls this once the guest can
    /// no longer observe the child — its status is settled and its piped
    /// streams are finished — so a long-lived server does not accumulate the
    /// pipes and buffers of every process it has ever spawned.
    fn close(&self, id: u64) -> BoxFuture<Result<(), ProviderError>>;
}

/// Metadata about a filesystem entry, from [`FileSystem::stat`].
pub struct FileStat {
    /// Size in bytes.
    pub size: u64,
    /// Whether the entry is a regular file.
    pub is_file: bool,
    /// Whether the entry is a directory.
    pub is_dir: bool,
    /// Whether the entry is a symbolic link.
    pub is_symlink: bool,
    /// Modification time in milliseconds since the Unix epoch, if the host
    /// exposes it.
    pub mtime_ms: Option<f64>,
}

/// One entry in a directory listing, from [`FileSystem::read_dir`].
pub struct DirEntry {
    /// The entry's file name (no directory components).
    pub name: String,
    /// Whether the entry is a regular file.
    pub is_file: bool,
    /// Whether the entry is a directory.
    pub is_dir: bool,
    /// Whether the entry is a symbolic link.
    pub is_symlink: bool,
}

/// What a symbolic link points at, for the platform that has to be told.
///
/// Windows makes a link to a directory a different object from a link to a
/// file, and picks at creation time; Unix has one kind and does not care. It is
/// an enum rather than a bool so that "which kind" reads as which kind at every
/// call site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymlinkKind {
    /// A link to a regular file.
    File,
    /// A link to a directory.
    Dir,
}

/// Options for [`FileSystem::glob_scan`].
pub struct GlobScanOptions {
    /// Match dotfiles and dot-directories (default: skipped).
    pub dot: bool,
    /// Return absolute paths instead of paths relative to the scan base.
    pub absolute: bool,
    /// Yield only files, skipping directories.
    pub only_files: bool,
    /// Traverse into symlinked directories. The implementation still rejects any
    /// followed entry whose real path leaves the root jail.
    pub follow_symlinks: bool,
}

/// Filesystem access backing `runtime:fs` (DECISIONS D25, SPEC §11).
///
/// The implementation confines every path to a **root jail** (canonicalize then
/// containment-check); a path that escapes is rejected. Reads are
/// capability-checked on `Capability::FileRead` and mutations on
/// `Capability::FileWrite` by `runtime` before any method here runs. Methods are
/// async because file I/O is blocking work the driver offloads; an embedder that
/// installs no `FileSystem` provider has no `runtime:fs` access at all.
pub trait FileSystem: Send + Sync {
    /// Reads the whole file at `path` as bytes.
    fn read(&self, path: String) -> BoxFuture<Result<Vec<u8>, ProviderError>>;

    /// Writes `data` to `path`, resolving to the number of bytes written. With
    /// `append`, bytes are added at the end (creating the file if needed);
    /// otherwise the file is created or truncated.
    ///
    /// It must resolve only once the bytes are **visible to a subsequent read**.
    /// An implementation that buffers has to flush before it resolves: a guest's
    /// `await write(p, data)` followed by `read(p)` is ordinary code, and
    /// resolving early makes it return a truncated file.
    fn write(
        &self,
        path: String,
        data: Vec<u8>,
        append: bool,
    ) -> BoxFuture<Result<u64, ProviderError>>;

    /// Metadata for `path` (follows symlinks).
    fn stat(&self, path: String) -> BoxFuture<Result<FileStat, ProviderError>>;

    /// Whether `path` exists (a missing path is `false`, not an error).
    fn exists(&self, path: String) -> BoxFuture<Result<bool, ProviderError>>;

    /// Lists the entries of the directory at `path` (no `.`/`..`).
    fn read_dir(&self, path: String) -> BoxFuture<Result<Vec<DirEntry>, ProviderError>>;

    /// Creates the directory at `path`; with `recursive`, creates missing
    /// parents and succeeds if it already exists.
    fn mkdir(&self, path: String, recursive: bool) -> BoxFuture<Result<(), ProviderError>>;

    /// Removes the file or (with `recursive`) directory tree at `path`.
    fn remove(&self, path: String, recursive: bool) -> BoxFuture<Result<(), ProviderError>>;

    /// Renames/moves `from` to `to` (both jailed).
    fn rename(&self, from: String, to: String) -> BoxFuture<Result<(), ProviderError>>;

    /// Copies the file `from` to `to` (both jailed), overwriting `to`. Resolves
    /// to the number of bytes copied.
    fn copy(&self, from: String, to: String) -> BoxFuture<Result<u64, ProviderError>>;

    /// Resolves `path` to its canonical location — symlinks followed, `.`/`..`
    /// removed. Errors if the target does not exist, or if it lands outside the
    /// jail: this is precisely the operation a caller uses to ask "where does
    /// this really point?", so it must not answer with somewhere unreachable.
    fn real_path(&self, path: String) -> BoxFuture<Result<String, ProviderError>>;

    /// The directory the program was started in — the root of the jail —
    /// relative to the base relative paths resolve against: `.` or `..`, `../..`.
    /// What state a program keeps "in its working directory" is placed by
    /// (D129). `None` when the provider has no such directory.
    fn working_dir_from_base(&self) -> Option<String> {
        None
    }

    /// Reads the target of the symbolic link at `path`, verbatim — the stored
    /// value, which may be relative and may not exist. Use
    /// [`real_path`](Self::real_path) to resolve it.
    fn read_link(&self, path: String) -> BoxFuture<Result<String, ProviderError>>;

    /// Creates a symbolic link at `path` holding `target`, and fails if `path`
    /// already exists.
    ///
    /// **`path` is jailed; `target` is not.** The link's own location is a path
    /// being written and is confined like every other, but the target is the
    /// *data stored in it* — the same value [`read_link`](Self::read_link)
    /// hands back unresolved — and it may be relative, may not exist, and may
    /// name somewhere outside the jail. That is not a hole: following the link
    /// afterwards goes through the same canonicalize-then-confine as any other
    /// path, so a link out of the jail is a link the guest that made it cannot
    /// read through.
    ///
    /// `kind` decides which kind of link Windows creates, where a link to a
    /// directory is a different object from a link to a file; `None` means a
    /// file link, as Node defaults to. It is **not** inferred from the target:
    /// the target is unjailed data, so looking at it would be a metadata read
    /// at an arbitrary path on behalf of a caller who may hold only
    /// `FileWrite`. Unix has one kind of symlink and ignores this.
    fn symlink(
        &self,
        target: String,
        path: String,
        kind: Option<SymlinkKind>,
    ) -> BoxFuture<Result<(), ProviderError>>;

    /// Truncates or extends the file at `path` to exactly `len` bytes. Extending
    /// zero-fills.
    fn truncate(&self, path: String, len: u64) -> BoxFuture<Result<(), ProviderError>>;

    /// Sets the permission bits of `path` to `mode` (a Unix mode such as
    /// `0o600`).
    ///
    /// Unix applies it as given. Windows has no such bits, so an implementation
    /// there can honour only the owner-write bit as the read-only flag — a
    /// partial mapping that must be documented rather than silently pretended.
    fn chmod(&self, path: String, mode: u32) -> BoxFuture<Result<(), ProviderError>>;

    /// Creates a new directory with an unpredictable name under `dir` (jailed;
    /// the base directory when empty), named `<prefix>XXXXXX`, and resolves to
    /// its path.
    ///
    /// The name comes from the host's temp-file machinery rather than being
    /// composed by the caller: a guessable temp name in a shared directory is a
    /// symlink-attack invitation, and getting that right is not something each
    /// caller should re-derive.
    fn make_temp_dir(
        &self,
        dir: String,
        prefix: String,
    ) -> BoxFuture<Result<String, ProviderError>>;

    /// Creates a new empty file with an unpredictable name under `dir`, on the
    /// same terms as [`make_temp_dir`](Self::make_temp_dir), and resolves to its
    /// path.
    fn make_temp_file(
        &self,
        dir: String,
        prefix: String,
    ) -> BoxFuture<Result<String, ProviderError>>;

    /// Tests whether `path` matches the glob `pattern` (pure; no I/O). Supports
    /// `*`, `**`, `?`, character classes, and `{a,b}` alternation.
    fn glob_match(&self, pattern: &str, path: &str) -> Result<bool, ProviderError>;

    /// Walks `base` (jailed) and returns the paths matching the glob `pattern`,
    /// relative to `base` unless `opts.absolute`.
    fn glob_scan(
        &self,
        base: String,
        pattern: String,
        opts: GlobScanOptions,
    ) -> BoxFuture<Result<Vec<String>, ProviderError>>;

    /// Admits `path` for writing, creates it (and its parents) if needed, and
    /// pins it: the [`Tree`] acts beneath that directory and nowhere else
    /// (DECISIONS D180). The way to write many files under one directory —
    /// extraction, unpacking, generation — without each caller re-deriving
    /// what a symlink under it may do.
    fn open_tree(&self, path: String) -> BoxFuture<Result<Arc<dyn Tree>, ProviderError>>;
}

/// A directory pinned by [`FileSystem::open_tree`], written to by relative
/// path (DECISIONS D180).
///
/// Every path is relative to the pinned directory, `/`-separated, with no
/// empty, `.` or `..` component; anything else is `ERR_INVALID_PATH`. No
/// component beneath the directory is followed if it is a symbolic link —
/// whether it was there before or swapped in during — so nothing a `Tree`
/// does can land outside the directory or anywhere a link inside it points;
/// such a path is refused with `ERR_JAIL_ESCAPE`. Directories a path needs are
/// created.
pub trait Tree: Send + Sync {
    /// Refuses `path` if any part of it that exists beneath the directory is a
    /// link; parts that do not exist yet are fine. A check before acting, so a
    /// caller can refuse a whole batch before writing any of it — not a
    /// guarantee, which the operations below give themselves.
    fn check(&self, path: String) -> BoxFuture<Result<(), ProviderError>>;

    /// Creates the directory `path` and any missing parents. An existing
    /// directory is not an error.
    fn mkdir(&self, path: String) -> BoxFuture<Result<(), ProviderError>>;

    /// Writes `data` to the file `path`, replacing it, or adding to its end with
    /// `append`. Creates the file if needed.
    fn write(
        &self,
        path: String,
        data: Vec<u8>,
        append: bool,
    ) -> BoxFuture<Result<(), ProviderError>>;

    /// Moves `from` to `to`, both beneath the directory. Replaces a file at
    /// `to` atomically; a link at `to` is replaced, never followed.
    fn rename(&self, from: String, to: String) -> BoxFuture<Result<(), ProviderError>>;

    /// Removes `path` and everything beneath it. Links are removed, not
    /// followed.
    fn remove(&self, path: String) -> BoxFuture<Result<(), ProviderError>>;

    /// Creates a new, empty directory with an unpredictable name starting with
    /// `prefix`, directly beneath the pinned directory, and resolves to its
    /// name.
    fn make_temp_dir(&self, prefix: String) -> BoxFuture<Result<String, ProviderError>>;
}

/// An open handle held by a [`SyncFileSystem`]. Opaque to the guest: it indexes
/// a table the provider owns, so a forged number can only miss.
pub type SyncFd = u32;

/// Where a [`SyncFileSystem::seek`] offset is measured from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncWhence {
    /// From the start of the file.
    Start,
    /// From the current position.
    Current,
    /// From the end of the file.
    End,
}

/// How a [`SyncFileSystem::open`] should open its target.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SyncOpenOptions {
    /// Open for reading.
    pub read: bool,
    /// Open for writing.
    pub write: bool,
    /// Create the file if it does not exist.
    pub create: bool,
    /// Fail if the file already exists (implies `create`).
    pub create_new: bool,
    /// Truncate an existing file to zero length.
    pub truncate: bool,
    /// Append rather than overwrite.
    pub append: bool,
    /// Open a *directory* handle: a boundary the `*_at` methods resolve
    /// beneath (DECISIONS D272). Paths under it may not leave it — through
    /// `..` or through a link — and the directory is held open, so replacing
    /// it afterwards does not move it.
    pub directory: bool,
}

/// Blocking filesystem access, for callers that cannot await.
///
/// WASI is why this exists. Its syscalls are **synchronous** — a guest calls
/// `fd_read` and expects bytes back with no opportunity to yield — so the async
/// [`FileSystem`] cannot serve them however the ops are arranged. Rather than
/// bend WASI, this is a separate, deliberately small seam.
///
/// Every method blocks the calling thread, which is the runtime's own thread. An
/// embedder that cannot afford that simply installs no implementation, and WASI
/// then reports `ENOTCAPABLE` for every file call — the same as today.
///
/// Implementations are expected to confine paths to a root jail (DECISIONS D25),
/// exactly as [`FileSystem`] does; `runtime` gates reads on
/// [`Capability::FileRead`](es_runtime_common::Capability::FileRead) and
/// mutations on [`FileWrite`](es_runtime_common::Capability::FileWrite) before
/// any method here runs.
pub trait SyncFileSystem: Send + Sync {
    /// Whether a write at `path`, relative to the **working directory** (the
    /// jail's root), would be admitted: the jail and the write scope, judged
    /// now. Nothing is created. For a setting that names a directory to write
    /// later, so a bad one is refused where it was given (F19). Default: every
    /// path, for a provider with no jail.
    fn admits_write(&self, path: &str) -> Result<(), ProviderError> {
        let _ = path;
        Ok(())
    }

    /// Opens `path`, returning a handle for the fd-based methods below.
    fn open(&self, path: &str, options: SyncOpenOptions) -> Result<SyncFd, ProviderError>;

    /// Reads into `buf`, returning the number of bytes read (0 at end of file).
    fn read(&self, fd: SyncFd, buf: &mut [u8]) -> Result<usize, ProviderError>;

    /// Writes `data`, returning the number of bytes written.
    fn write(&self, fd: SyncFd, data: &[u8]) -> Result<usize, ProviderError>;

    /// Moves the file cursor, returning the new absolute position.
    fn seek(&self, fd: SyncFd, offset: i64, whence: SyncWhence) -> Result<u64, ProviderError>;

    /// Releases `fd`. A handle that is not open is an error, not a panic.
    fn close(&self, fd: SyncFd) -> Result<(), ProviderError>;

    /// Metadata for an open handle.
    fn fstat(&self, fd: SyncFd) -> Result<FileStat, ProviderError>;

    /// Opens `path` beneath the directory handle `dir`, which it may not
    /// leave (D272). A link at any component is followed only while it stays
    /// beneath `dir`. With `options.directory`, the result is a directory
    /// handle of its own, rooted at that directory.
    fn open_at(
        &self,
        dir: SyncFd,
        path: &str,
        options: SyncOpenOptions,
    ) -> Result<SyncFd, ProviderError>;

    /// Metadata for `path` beneath `dir`. With `follow`, a link at the final
    /// component is resolved (beneath `dir`); without it, the link itself is
    /// described, with `is_symlink` set.
    fn stat_at(&self, dir: SyncFd, path: &str, follow: bool) -> Result<FileStat, ProviderError>;

    /// Lists the entries of the directory at `path` beneath `dir` (`.` for
    /// `dir` itself), without `.`/`..`, each with its own type — a link is
    /// reported as a link.
    fn read_dir_at(&self, dir: SyncFd, path: &str) -> Result<Vec<DirEntry>, ProviderError>;

    /// The target the link at `path` beneath `dir` holds, as stored.
    fn read_link_at(&self, dir: SyncFd, path: &str) -> Result<String, ProviderError>;

    /// Creates the directory at `path` beneath `dir` (parents must exist).
    fn mkdir_at(&self, dir: SyncFd, path: &str) -> Result<(), ProviderError>;

    /// Removes the file (or link) at `path` beneath `dir`.
    fn remove_file_at(&self, dir: SyncFd, path: &str) -> Result<(), ProviderError>;

    /// Removes the (empty) directory at `path` beneath `dir`.
    fn remove_dir_at(&self, dir: SyncFd, path: &str) -> Result<(), ProviderError>;

    /// Renames `from` beneath `from_dir` to `to` beneath `to_dir`. A link is
    /// moved as the link it is.
    fn rename_at(
        &self,
        from_dir: SyncFd,
        from: &str,
        to_dir: SyncFd,
        to: &str,
    ) -> Result<(), ProviderError>;
}

/// What a TLS handshake agreed (D281), read once per connection and shared by
/// everything that rides on it. The names are IANA's, as OpenTelemetry's
/// `tls.*` attributes want them: `TLS_AES_256_GCM_SHA384`, not rustls's
/// `TLS13_AES_256_GCM_SHA384`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsFacts {
    /// `1.3` or `1.2`: `tls.protocol.version`.
    pub version: &'static str,
    /// The cipher suite's IANA name: `tls.cipher`. `None` for one the table
    /// does not know, rather than a guessed name.
    pub cipher: Option<&'static str>,
    /// The key exchange's IANA "TLS Supported Groups" name
    /// (`X25519MLKEM768`, `MLKEM1024`, `x25519`, `secp256r1`): `tls.curve`.
    pub group: Option<&'static str>,
    /// The ALPN protocol agreed, if any: `tls.next_protocol`.
    pub alpn: Option<String>,
}

impl TlsFacts {
    /// The OpenTelemetry attributes these facts become, in a fixed order.
    pub fn span_attributes(&self) -> Vec<(&'static str, String)> {
        let mut out = vec![
            ("tls.protocol.name", "tls".to_string()),
            ("tls.protocol.version", self.version.to_string()),
        ];
        if let Some(cipher) = self.cipher {
            out.push(("tls.cipher", cipher.to_string()));
        }
        if let Some(group) = self.group {
            out.push(("tls.curve", group.to_string()));
        }
        if let Some(alpn) = &self.alpn {
            out.push(("tls.next_protocol", alpn.clone()));
        }
        out
    }
}

/// Metadata about a socket, from [`NetProvider::connect`]/`accept`/`listen`.
#[derive(Default)]
pub struct SocketInfo {
    /// Remote peer address (empty for a listener).
    pub remote_address: String,
    /// Remote peer port (0 for a listener).
    pub remote_port: u16,
    /// Local address.
    pub local_address: String,
    /// Local (or bound) port.
    pub local_port: u16,
    /// Negotiated ALPN protocol for a TLS connection (`None` for plaintext, a
    /// failed negotiation, or a listener). Surfaces as WinterTC `SocketInfo.alpn`.
    pub alpn: Option<String>,
    /// The certificate the peer presented and the server verified — set only
    /// on a connection accepted by a listener that requires client
    /// certificates (D201).
    pub peer_certificate: Option<Arc<PeerCertificate>>,
    /// What the TLS handshake agreed (D281); `None` for plaintext and for a
    /// listener.
    pub tls: Option<Arc<TlsFacts>>,
}

/// A verified peer certificate, as a program reads it (D201). Node's field
/// names where it has one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PeerCertificate {
    /// The certificate, DER-encoded.
    pub raw: Vec<u8>,
    /// SHA-256 of `raw` as colon-separated upper-case hex.
    pub fingerprint256: String,
    /// The subject's attributes by short name (`CN`, `O`, `OU`, `C`, `ST`,
    /// `L`), in the order the certificate lists them.
    pub subject: Vec<(String, String)>,
    /// The subject alternative names, `"DNS:a, URI:b, IP Address:c, email:d"`.
    pub subjectaltname: String,
    /// `notBefore`, epoch milliseconds.
    pub valid_from: f64,
    /// `notAfter`, epoch milliseconds.
    pub valid_to: f64,
}

/// A certificate a TLS client presents (D201): a PEM chain, leaf first, and
/// its PEM private key. Both empty ⇒ none.
#[derive(Clone, Debug, Default)]
pub struct ClientIdentity {
    /// PEM certificate chain, leaf first.
    pub cert: Vec<u8>,
    /// PEM private key belonging to the leaf.
    pub key: Vec<u8>,
}

impl ClientIdentity {
    /// Whether no certificate is presented.
    pub fn is_empty(&self) -> bool {
        self.cert.is_empty() && self.key.is_empty()
    }
}

/// A replacement for a running TLS server's credentials (D200). A field left
/// `None` keeps its current value.
#[derive(Clone, Debug, Default)]
pub struct SecureContext {
    /// PEM certificate chain, leaf first.
    pub cert: Option<Vec<u8>>,
    /// PEM private key.
    pub key: Option<Vec<u8>>,
    /// PEM CA client certificates must chain to (a server with
    /// `requestCert`).
    pub ca: Option<Vec<u8>>,
    /// PEM CRLs client certificates are checked against.
    pub crl: Option<Vec<u8>>,
}

/// Options for [`NetProvider::connect`], mirroring the TLS-relevant members of
/// the WinterTC `SocketOptions` (DECISIONS D28).
#[derive(Default)]
pub struct ConnectOptions {
    /// Negotiate TLS (`secureTransport: "on"`). When false, plain TCP.
    pub secure: bool,
    /// Additional trust anchors, as PEM certificates. Empty ⇒ the provider's
    /// default roots.
    ///
    /// Not a way to trust *less*: these are added to the verification the
    /// provider already does, so a private certificate authority becomes
    /// usable without the hostname check or the chain check being skipped. A
    /// server whose certificate matches neither these nor the defaults is still
    /// refused.
    pub ca: Vec<u8>,
    /// TLS Server Name Indication. `None` ⇒ use the connect host.
    pub sni: Option<String>,
    /// ALPN protocols to offer, in preference order (empty ⇒ none).
    pub alpn: Vec<String>,
    /// A client certificate to present (D201). Empty ⇒ none.
    pub identity: ClientIdentity,
}

/// A DNS question for [`NetProvider::resolve_dns`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DnsQuery {
    /// The name asked about, as written.
    pub name: String,
    /// The record type, upper-case: `A`, `AAAA`, `CAA`, `CNAME`, `MX`, `NAPTR`,
    /// `NS`, `PTR`, `SOA`, `SRV` or `TXT`.
    pub record_type: String,
    /// A server to ask instead of the system's: an IP address and port.
    pub name_server: Option<(String, u16)>,
}

/// One DNS record's data, as `resolveDns` returns it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum DnsRecord {
    /// An address, or a name (A, AAAA, CNAME, NS, PTR).
    Text(String),
    Caa {
        critical: bool,
        tag: String,
        value: String,
    },
    Mx {
        preference: u16,
        exchange: String,
    },
    Naptr {
        order: u16,
        preference: u16,
        flags: String,
        services: String,
        regexp: String,
        replacement: String,
    },
    Soa {
        mname: String,
        rname: String,
        serial: u32,
        refresh: i32,
        retry: i32,
        expire: i32,
        minimum: u32,
    },
    Srv {
        priority: u16,
        weight: u16,
        port: u16,
        target: String,
    },
    /// One TXT record: its character strings, in order.
    Txt(Vec<String>),
}

/// Options for [`NetProvider::listen`] (DECISIONS D28). With a non-empty
/// `cert`+`key` the listener **terminates TLS**: every accepted connection
/// completes a server-side handshake before it surfaces, and the negotiated
/// protocol comes back as [`SocketInfo::alpn`]. The certificate and key are
/// supplied inline (PEM) by the guest, so server-side TLS needs no new
/// capability beyond the `Capability::NetListen` the bind already requires — the
/// guest loads the material itself (e.g. via `runtime:fs`, capability-checked)
/// rather than the provider reaching for ambient files (no ambient authority, D5).
#[derive(Default)]
pub struct ListenOptions {
    /// PEM-encoded certificate chain (leaf first). Empty ⇒ plaintext TCP.
    pub cert: Vec<u8>,
    /// PEM-encoded private key (PKCS#8, PKCS#1, or SEC1). Empty ⇒ plaintext TCP.
    pub key: Vec<u8>,
    /// ALPN protocols to advertise, in preference order (empty ⇒ none).
    pub alpn: Vec<String>,
    /// Require a client certificate on every connection (`requestCert`, D201).
    pub request_cert: bool,
    /// PEM CA client certificates must chain to. Required with `request_cert`.
    pub client_ca: Vec<u8>,
    /// PEM CRLs client certificates are checked against (D202).
    pub crl: Vec<u8>,
    /// Allow several processes to bind this same address, letting the kernel
    /// balance new connections across them (`SO_REUSEPORT`).
    ///
    /// How a server is run across cores without a front proxy, and how one is
    /// replaced without dropping connections: the replacement binds alongside
    /// the old process before it exits. Unix-only — Windows has no equivalent
    /// (its `SO_REUSEADDR` lets an *unrelated* process take a bound port, which
    /// is a different and unsafe thing), so an implementation should refuse
    /// rather than bind exclusively and leave the caller to discover it.
    pub reuse_port: bool,
}

/// Options for [`NetProvider::bind_datagram`] (DECISIONS D58).
///
/// Everything here is a property of the socket rather than of a send, so it is
/// set once at bind time: several of these options (`SO_REUSEPORT`,
/// `SO_REUSEADDR`) *must* be set before the bind to mean anything at all, and
/// the rest are configuration a program decides once. Group membership is the
/// exception and has its own method — a responder joins and leaves groups while
/// it runs.
#[derive(Default)]
pub struct DatagramOptions {
    /// Allow several **processes** to bind this same address, letting the kernel
    /// distribute datagrams across them (`SO_REUSEPORT`). Unix-only, exactly as
    /// in [`ListenOptions::reuse_port`].
    pub reuse_port: bool,
    /// Allow binding an address another socket already holds (`SO_REUSEADDR`).
    ///
    /// Unlike the TCP case, this is not about `TIME_WAIT`: it is what lets two
    /// processes on one machine both receive a multicast group, which is the
    /// ordinary shape for mDNS and SSDP. Off by default, because a silently
    /// shared unicast port is a way to lose datagrams to another program.
    pub reuse_address: bool,
    /// Permit sending to the broadcast address (`SO_BROADCAST`). Off by default:
    /// the OS refuses a broadcast send without it, and a program that means to
    /// address every host on the segment should say so.
    pub broadcast: bool,
    /// Hop limit for unicast datagrams (`IP_TTL`). `None` ⇒ the OS default.
    pub ttl: Option<u32>,
    /// Hop limit for multicast datagrams (`IP_MULTICAST_TTL`). `None` ⇒ the OS
    /// default, which is `1` — a datagram that does not leave the local segment.
    pub multicast_ttl: Option<u32>,
    /// Whether multicast sends are also delivered back to this host
    /// (`IP_MULTICAST_LOOP`). `None` ⇒ the OS default (on). Turning it off is
    /// how a sender avoids receiving its own announcements.
    pub multicast_loopback: Option<bool>,
    /// For an IPv6 socket: whether it accepts IPv6 only (`IPV6_V6ONLY`), or also
    /// IPv4 traffic through v4-mapped addresses. `None` ⇒ the OS default, which
    /// differs between platforms — Linux usually allows both, the BSDs usually
    /// do not — so a program that needs one answer has to say which.
    ///
    /// Ignored for an IPv4 socket, where the option does not exist.
    pub ipv6_only: Option<bool>,
}

/// One socket option settable **after** the bind, from
/// [`NetProvider::set_datagram_option`].
///
/// The bind-time options in [`DatagramOptions`] that cannot meaningfully change
/// later (`SO_REUSEPORT`, `SO_REUSEADDR`, `IPV6_V6ONLY`) are deliberately absent:
/// they have to be set between `socket()` and `bind()`, so an API that accepted
/// them here would be one that quietly did nothing.
pub enum DatagramOption {
    /// Hop limit for unicast datagrams.
    Ttl(u32),
    /// Permit sending to the broadcast address.
    Broadcast(bool),
    /// Hop limit for multicast datagrams.
    MulticastTtl(u32),
    /// Whether multicast sends come back to this host.
    MulticastLoopback(bool),
    /// Which local interface carries **outgoing** multicast: an IPv4 address for
    /// a v4 socket, an interface index for a v6 one, or empty for the OS's
    /// choice (`IP_MULTICAST_IF` / `IPV6_MULTICAST_IF`).
    ///
    /// The one option with no bind-time equivalent, because it is the one a
    /// program on a multi-homed host may need to change per announcement.
    MulticastInterface(String),
}

/// One outgoing datagram in a [`NetProvider::send_many`] batch: the payload, and
/// where it goes — or `None` for the connected peer, exactly as
/// [`NetProvider::send_to`] reads it.
pub type OutgoingDatagram = (Vec<u8>, Option<(String, u16)>);

/// A multicast group to join or leave, from
/// [`NetProvider::set_multicast_membership`].
pub struct MulticastMembership {
    /// The group address.
    pub group: String,
    /// Which local interface carries the membership: an IPv4 address for a v4
    /// group, an interface index for a v6 one, or empty for the OS's choice.
    pub interface: String,
    /// Accept traffic **only** from this source (source-specific multicast,
    /// RFC 4607). `None` ⇒ any sender.
    ///
    /// SSM is what makes a shared group usable without trusting everyone who can
    /// reach it: the filter is applied by the network rather than by the
    /// receiver, so an unwanted sender's traffic never arrives at all. IPv4 only
    /// here, which is where the deployed protocols that use it live.
    pub source: Option<String>,
}

/// One received datagram, from [`NetProvider::receive`].
///
/// The sender's address travels **with the payload** rather than being a
/// property of the socket, because on an unconnected UDP socket it is different
/// for every datagram — which is the whole reason a datagram API cannot be a
/// byte stream.
pub struct Datagram {
    /// The payload, exactly as one datagram carried it. Never split, never
    /// coalesced with another.
    pub data: Vec<u8>,
    /// The sender's address (an IP literal).
    pub address: String,
    /// The sender's port.
    pub port: u16,
    /// Whether the datagram was **cut off** because it did not fit the receive
    /// buffer. `data` is then a prefix, and the rest is gone — the OS discards
    /// it rather than holding it for a second read.
    ///
    /// Reported because the alternative is a program that silently parses a
    /// truncated message as a whole one. It cannot happen over IPv4, whose
    /// largest possible payload fits; an IPv6 jumbogram is what reaches it.
    pub truncated: bool,
}

/// Raw TCP sockets and UDP datagram sockets backing `runtime:net` (SPEC §12 —
/// the WinterTC `connect()` shape for TCP, `bind()` for datagrams). The
/// implementation owns every connection, listener and datagram socket, keyed by
/// an opaque id it hands back; the runtime drives reads, writes, accepts, sends,
/// receives and closes by id. `connect` is capability-checked on
/// `Capability::Net` and `listen` on `Capability::NetListen` before these are
/// ever called; an embedder that installs no `NetProvider` has no `runtime:net`
/// access at all.
///
/// The datagram half is gated on **both**: `bind_datagram` on `NetListen`
/// (taking a port makes this process reachable) and `send_to` on `Net` (a send
/// reaches out). A UDP socket genuinely is both things at once, and one grant
/// standing for the other would be a hole in whichever direction it was chosen.
pub trait NetProvider: Send + Sync {
    /// Opens an outbound TCP connection; resolves to (socket id, info). When
    /// `opts.secure`, negotiates TLS using `opts.sni` (or `host`) as the server
    /// name and offering `opts.alpn`; the negotiated protocol is returned in
    /// [`SocketInfo::alpn`].
    fn connect(
        &self,
        host: String,
        port: u16,
        opts: ConnectOptions,
    ) -> BoxFuture<Result<(u64, SocketInfo), ProviderError>>;

    /// Reads the next chunk from socket `id`; `None` signals end of stream.
    fn read(&self, id: u64) -> BoxFuture<Result<Option<Vec<u8>>, ProviderError>>;

    /// Writes `data` to socket `id`.
    fn write(&self, id: u64, data: Vec<u8>) -> BoxFuture<Result<(), ProviderError>>;

    /// Half-closes the write side of socket `id` (sends FIN); reads still work.
    fn shutdown(&self, id: u64) -> BoxFuture<Result<(), ProviderError>>;

    /// Closes socket `id` (idempotent).
    fn close(&self, id: u64) -> BoxFuture<Result<(), ProviderError>>;

    /// Binds a listening socket; resolves to (listener id, bound-address info).
    /// When `opts.cert`/`opts.key` are present the listener terminates TLS: each
    /// accepted connection completes a server-side handshake (advertising
    /// `opts.alpn`) before [`accept`](Self::accept) yields it, with the
    /// negotiated protocol in [`SocketInfo::alpn`].
    fn listen(
        &self,
        host: String,
        port: u16,
        opts: ListenOptions,
    ) -> BoxFuture<Result<(u64, SocketInfo), ProviderError>>;

    /// Accepts the next inbound connection on listener `id`; resolves to a new
    /// (socket id, info), or `None` once the listener is closed.
    fn accept(&self, id: u64) -> BoxFuture<Result<Option<(u64, SocketInfo)>, ProviderError>>;

    /// Closes listener `id` (idempotent).
    fn close_listener(&self, id: u64) -> BoxFuture<Result<(), ProviderError>>;

    /// Upgrades plaintext socket `id` to TLS in place (the WinterTC
    /// `startTls()`), using `server_name` for SNI + certificate verification,
    /// offering `alpn`, and trusting `ca` in addition to the default roots. Resolves to a **new** (socket id, info) for the encrypted
    /// stream; the old id is consumed. Only valid for a socket opened with
    /// `secureTransport: "starttls"`. The default errors — a provider can support
    /// it only if it keeps the raw stream reclaimable until the upgrade.
    fn start_tls(
        &self,
        id: u64,
        server_name: String,
        alpn: Vec<String>,
        ca: Vec<u8>,
        identity: ClientIdentity,
    ) -> BoxFuture<Result<(u64, SocketInfo), ProviderError>> {
        let _ = (id, server_name, alpn, ca, identity);
        Box::pin(async { Err(ProviderError::Other("startTls is not supported".into())) })
    }

    /// Replaces TLS listener `id`'s credentials for the connections it
    /// accepts from now on (D200). The default errors.
    fn set_secure_context(&self, id: u64, context: SecureContext) -> Result<(), ProviderError> {
        let _ = (id, context);
        Err(ProviderError::Other(
            "setSecureContext is not supported".into(),
        ))
    }

    /// Opens a Unix domain stream socket to `path` (D140); resolves to (socket
    /// id, info), with the path as [`SocketInfo::remote_address`] and port `0`.
    /// The socket is then read, written and closed by id like a TCP one.
    ///
    /// Plaintext only, and `path` is absolute — the runtime has checked both.
    /// The default errors: a provider reaches socket paths only if it says so.
    fn connect_unix(&self, path: String) -> BoxFuture<Result<(u64, SocketInfo), ProviderError>> {
        let _ = path;
        Box::pin(async { Err(ProviderError::Other(UNSUPPORTED_UNIX.into())) })
    }

    /// Binds a Unix domain stream socket at `path` (D140); resolves to
    /// (listener id, info), with the path as [`SocketInfo::local_address`].
    /// Connections are taken with [`accept`](Self::accept), and
    /// [`close_listener`](Self::close_listener) removes the socket file this
    /// call created — only that file, never one it finds already there.
    fn listen_unix(&self, path: String) -> BoxFuture<Result<(u64, SocketInfo), ProviderError>> {
        let _ = path;
        Box::pin(async { Err(ProviderError::Other(UNSUPPORTED_UNIX.into())) })
    }

    /// Looks up DNS records (DECISIONS D188). `query.name` is asked as written,
    /// never through search domains. A name that does not exist is an error
    /// coded [`ErrorCode::NotFound`]; a name with no records of the type is an
    /// empty list. The provider decides whether the name, and any
    /// `query.name_server`, may be asked.
    ///
    /// The default errors: a provider resolves only if it says so.
    fn resolve_dns(&self, query: DnsQuery) -> BoxFuture<Result<Vec<DnsRecord>, ProviderError>> {
        let _ = query;
        Box::pin(async {
            Err(ProviderError::Other(
                "this provider does not resolve DNS records".into(),
            ))
        })
    }

    /// Binds a UDP socket; resolves to (socket id, bound-address info). `port`
    /// `0` picks an ephemeral one, read back from the returned [`SocketInfo`]
    /// — and an ephemeral port is still a port this process can be reached on.
    ///
    /// The default errors, like [`start_tls`](Self::start_tls): a provider
    /// speaks UDP only if it says so.
    fn bind_datagram(
        &self,
        host: String,
        port: u16,
        opts: DatagramOptions,
    ) -> BoxFuture<Result<(u64, SocketInfo), ProviderError>> {
        let _ = (host, port, opts);
        Box::pin(async { Err(ProviderError::Other(UNSUPPORTED.into())) })
    }

    /// Waits for the next datagram on socket `id`; `None` once the socket is
    /// closed.
    ///
    /// One call yields exactly one datagram, whatever its length — including a
    /// zero-length one, which is a real message rather than an end-of-stream.
    /// A datagram larger than the implementation's receive buffer is
    /// **truncated**, as the OS does, rather than split across two calls: a
    /// datagram boundary is the unit UDP delivers and nothing may forge one.
    fn receive(&self, id: u64) -> BoxFuture<Result<Option<Datagram>, ProviderError>> {
        let _ = id;
        Box::pin(async { Err(ProviderError::Other(UNSUPPORTED.into())) })
    }

    /// Sends `data` from socket `id` to `to`, or to the connected peer when
    /// `to` is `None`; resolves to the number of bytes sent.
    ///
    /// A send is one datagram. An implementation must not fragment `data`
    /// across two of them, and must fail rather than send a prefix.
    fn send_to(
        &self,
        id: u64,
        data: Vec<u8>,
        to: Option<(String, u16)>,
    ) -> BoxFuture<Result<usize, ProviderError>> {
        let _ = (id, data, to);
        Box::pin(async { Err(ProviderError::Other(UNSUPPORTED.into())) })
    }

    /// Fixes socket `id`'s peer: later sends need no address, and datagrams from
    /// anyone else are discarded by the OS. Resolves to the socket's info, whose
    /// remote half is now the connected peer.
    ///
    /// No packet is sent — UDP has no handshake — so this can succeed against a
    /// host that is not listening, and the resulting `ICMP port unreachable`
    /// surfaces on a later send or receive instead.
    fn connect_datagram(
        &self,
        id: u64,
        host: String,
        port: u16,
    ) -> BoxFuture<Result<SocketInfo, ProviderError>> {
        let _ = (id, host, port);
        Box::pin(async { Err(ProviderError::Other(UNSUPPORTED.into())) })
    }

    /// Sends several datagrams from socket `id` in one call; resolves to how
    /// many were sent.
    ///
    /// What this saves is the **crossing**, not the syscalls: one call instead
    /// of one per datagram, for a sender that already has a batch in hand. Each
    /// message is still one datagram, and each destination is still checked
    /// against whatever policy the implementation applies to
    /// [`send_to`](Self::send_to).
    ///
    /// A failure part-way through is reported with the count that did leave, so
    /// a caller can tell "none of it" from "the first three of five" rather than
    /// having to guess.
    fn send_many(
        &self,
        id: u64,
        messages: Vec<OutgoingDatagram>,
    ) -> BoxFuture<Result<usize, ProviderError>> {
        let _ = (id, messages);
        Box::pin(async { Err(ProviderError::Other(UNSUPPORTED.into())) })
    }

    /// Waits for a datagram on socket `id`, then takes up to `max` more that
    /// have **already arrived**, without waiting for any of them; `None` once
    /// the socket is closed.
    ///
    /// The receive-side counterpart to [`send_many`](Self::send_many), and the
    /// answer to a busy socket: a server draining a queue pays one crossing per
    /// batch rather than one per datagram. It never blocks for a full batch —
    /// that would trade throughput for latency, and a datagram already in the
    /// kernel is the only thing worth adding to the first.
    fn receive_many(
        &self,
        id: u64,
        max: usize,
    ) -> BoxFuture<Result<Option<Vec<Datagram>>, ProviderError>> {
        let _ = (id, max);
        Box::pin(async { Err(ProviderError::Other(UNSUPPORTED.into())) })
    }

    /// Sets one socket option on datagram socket `id` after the bind.
    ///
    /// Only the options that *can* change later are here; see
    /// [`DatagramOption`].
    fn set_datagram_option(
        &self,
        id: u64,
        option: DatagramOption,
    ) -> BoxFuture<Result<(), ProviderError>> {
        let _ = (id, option);
        Box::pin(async { Err(ProviderError::Other(UNSUPPORTED.into())) })
    }

    /// Joins (`join`) or leaves a multicast group on socket `id`.
    ///
    /// See [`MulticastMembership`] for what the interface and source mean. A
    /// membership taken with a source must be dropped with the same source —
    /// they are different memberships to the OS, not one with a filter attached.
    fn set_multicast_membership(
        &self,
        id: u64,
        membership: MulticastMembership,
        join: bool,
    ) -> BoxFuture<Result<(), ProviderError>> {
        let _ = (id, membership, join);
        Box::pin(async { Err(ProviderError::Other(UNSUPPORTED.into())) })
    }

    /// Closes datagram socket `id` (idempotent). A parked
    /// [`receive`](Self::receive) resolves to `None` rather than waiting for a
    /// datagram that can no longer arrive.
    fn close_datagram(&self, id: u64) -> BoxFuture<Result<(), ProviderError>> {
        let _ = id;
        Box::pin(async { Err(ProviderError::Other(UNSUPPORTED.into())) })
    }
}

/// What a [`NetProvider`] with no datagram support says. One spelling, so the
/// six default methods cannot drift into six different messages.
const UNSUPPORTED: &str = "datagram sockets are not supported by this NetProvider";
const UNSUPPORTED_UNIX: &str = "Unix domain sockets are not supported by this NetProvider";

/// Metadata about an opened WebSocket, from [`WebSocketProvider::connect`].
#[derive(Default)]
pub struct WebSocketInfo {
    /// The negotiated subprotocol (empty if none was selected).
    pub protocol: String,
    /// The negotiated `extensions` header (empty until permessage-deflate; D29).
    pub extensions: String,
    /// What the TLS handshake agreed, for a `wss:` connection (D281).
    pub tls: Option<Arc<TlsFacts>>,
}

/// How a [`WebSocketProvider`] should bind a server, from
/// [`serve`](WebSocketProvider::serve).
///
/// Deliberately the same shape as [`HttpServeOptions`], down to the field names:
/// a WebSocket server is an HTTP server that stops after one request, its
/// opening handshake *is* an HTTP request head, and the two live in the same
/// process under the same descriptor budget. A second vocabulary for the same
/// two questions would be a thing to learn twice for no gain.
pub struct WsServeOptions {
    /// Address to bind (`"0.0.0.0"`, `"127.0.0.1"`, …).
    pub host: String,
    /// TLS termination (`wss:`): the PEM certificate chain and key, as
    /// [`HttpServeOptions::tls`] takes them. `None` ⇒ plaintext `ws:`.
    pub tls: Option<HttpServerTls>,
    /// Port to bind; `0` picks an ephemeral one, read back from the returned
    /// [`SocketInfo`].
    pub port: u16,
    /// When to give up on a connection that is not making progress.
    pub timeouts: WsTimeouts,
    /// The most connections to hold at once, or `None` for no limit.
    ///
    /// `None` is the default for the same reason as
    /// [`HttpServeOptions::max_connections`]: the right number follows from a
    /// deployment's file-descriptor budget, which this crate cannot read.
    ///
    /// It matters more here than it does there, though, and for the opposite
    /// reason: HTTP connections churn, while a WebSocket connection is
    /// long-lived *by design*. A count that a busy HTTP server keeps flat is one
    /// a WebSocket server accumulates, so this is the option that decides
    /// whether it has an upper bound at all.
    ///
    /// An implementation that honours this should hold connections *back*
    /// rather than accept and discard them — a limit that still costs a
    /// descriptor and a task per refused connection does not bound anything
    /// under the flood it exists for.
    pub max_connections: Option<usize>,
    /// The most connections **one peer address** may hold at once, or `None`
    /// for no limit.
    ///
    /// The same policy as [`HttpServeOptions::max_connections_per_ip`], and it
    /// matters more here for the same reason [`max_connections`](Self::max_connections)
    /// does: a WebSocket connection is long-lived by design, so one peer's share
    /// of the budget is not something churn takes back.
    ///
    /// A connection over this should be **refused**, not held.
    pub max_connections_per_ip: Option<usize>,
    /// The bounds every connection of this server gets.
    pub limits: WsLimits,
}

/// What one WebSocket connection may hold, in each direction — the same for a
/// [`serve`](WebSocketProvider::serve) server's connections and an
/// [`adopt`](WebSocketProvider::adopt)ed one, so the two server paths cannot
/// drift apart.
///
/// [`Default`] is the recommended posture, not "off": both bounds protect the
/// host's memory from a peer, and neither depends on what the deployment
/// knows. `None` is a guest turning one off deliberately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WsLimits {
    /// The most bytes queued to send — what the guest reads as
    /// `bufferedAmount` — at which the next send closes the connection, or
    /// `None` for no bound.
    ///
    /// `send()` is fire-and-forget by design — the WebSocket API has no way to
    /// report a full buffer — so a guest writing faster than a peer reads is
    /// never stalled by it; the messages accumulate on the host side instead.
    /// A peer that stops reading a fan-out is then a memory leak with a network
    /// interface. A send is admitted while what is already queued is under
    /// the bound (at most the bound plus one message); past it the connection
    /// is closed with `1013` (Try Again Later), which is what the situation is.
    pub max_buffered_amount: Option<u64>,
    /// The largest message the peer may send, its fragments together, or
    /// `None` for no bound. One frame is held to it too: a frame cannot be
    /// larger than the message it belongs to. Past it the connection is closed
    /// with `1009` (Message Too Big), as RFC 6455 §7.4.1 names it.
    pub max_message_size: Option<u64>,
}

impl WsLimits {
    /// The send-queue bound a connection gets when nothing names one: 8 MiB.
    ///
    /// Lives here rather than in the runtime or the prelude so there is one copy
    /// of the number to keep true — the same arrangement [`WsTimeouts`]'
    /// [`Default`] makes for the handshake bound.
    pub const DEFAULT_MAX_BUFFERED_AMOUNT: u64 = 8 * 1024 * 1024;
    /// The largest message a connection takes when nothing names one: 64 MiB.
    pub const DEFAULT_MAX_MESSAGE_SIZE: u64 = 64 * 1024 * 1024;
}

impl Default for WsLimits {
    fn default() -> Self {
        WsLimits {
            max_buffered_amount: Some(Self::DEFAULT_MAX_BUFFERED_AMOUNT),
            max_message_size: Some(Self::DEFAULT_MAX_MESSAGE_SIZE),
        }
    }
}

/// When a [`WebSocketProvider`] server should give up on a connection.
///
/// [`Default`] is the recommended posture rather than "off", so a provider gets
/// the protection without asking and a guest opts *out* deliberately — the same
/// choice as [`HttpTimeouts`], for the same reason (D43): a timeout nobody
/// configures protects nobody.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WsTimeouts {
    /// From accept until the opening handshake completes.
    ///
    /// RFC 6455's handshake is an HTTP request head and a `101` answer, so this
    /// is the WebSocket spelling of [`HttpTimeouts::header_read`] — the same
    /// slowloris bound, on the same bytes. It does **not** bound an established
    /// connection: a WebSocket that has said nothing for a week is idle, not
    /// stalled, and closing it is the application's decision.
    ///
    /// Default: 10s.
    pub handshake: Option<Duration>,
}

impl Default for WsTimeouts {
    fn default() -> Self {
        Self {
            handshake: Some(Duration::from_secs(10)),
        }
    }
}

/// A message to send on a WebSocket, from [`WebSocketProvider::send`].
pub enum WsMessage {
    /// A UTF-8 text frame.
    Text(String),
    /// A binary frame.
    Binary(Vec<u8>),
}

/// One inbound WebSocket event surfaced by [`WebSocketProvider::recv`]. Control
/// frames (ping/pong) are answered inside the provider and never appear here;
/// only application messages and the peer's closing handshake reach the guest
/// (DECISIONS D29).
pub enum WsIncoming {
    /// A received text frame.
    Text(String),
    /// A received binary frame.
    Binary(Vec<u8>),
    /// The peer's closing handshake (a clean close) with its code and reason.
    Close {
        /// The close code (`1000`, `1001`, … or an application `3000`–`4999`).
        code: u16,
        /// The close reason (may be empty).
        reason: String,
    },
}

/// The WebSocket client backing the `WebSocket` global (DECISIONS D29). Like
/// [`NetProvider`], the implementation owns each connection keyed by an opaque
/// id it hands back; the runtime drives sends, receives, and closes by id.
/// `connect` is capability-checked on `Capability::Net` before this is ever
/// called (the same gate as `fetch` / `runtime:net` `connect`); an embedder that
/// installs no `WebSocketProvider` has no `WebSocket` access at all. The provider
/// answers ping/pong control frames itself — only `message`/`close` surface.
pub trait WebSocketProvider: Send + Sync {
    /// Opens a WebSocket to `url` (`ws:`/`wss:`), offering `protocols`; resolves
    /// to (socket id, negotiated info) once the opening handshake completes.
    fn connect(
        &self,
        url: String,
        protocols: Vec<String>,
    ) -> BoxFuture<Result<(u64, WebSocketInfo), ProviderError>>;

    /// Sends one message on socket `id`.
    fn send(&self, id: u64, message: WsMessage) -> BoxFuture<Result<(), ProviderError>>;

    /// Sends one message to every socket in `ids` (a fan-out / broadcast). This
    /// is the batched form of [`send`](Self::send): one op crossing instead of
    /// one per connection, so a server publishing to many sockets pays the JS↔
    /// host boundary and payload marshaling once. Implementations should enqueue
    /// to all connections without letting a slow one block the rest. Unknown ids
    /// are skipped.
    fn broadcast(&self, ids: Vec<u64>, message: WsMessage) -> BoxFuture<Result<(), ProviderError>>;

    /// Awaits the next inbound event on socket `id`; `None` signals an abnormal
    /// close (the connection dropped without a closing handshake).
    fn recv(&self, id: u64) -> BoxFuture<Result<Option<WsIncoming>, ProviderError>>;

    /// Begins the closing handshake on socket `id`. `code`/`reason` follow
    /// `WebSocket.close()`; `code` is `None` for a bare close frame. Idempotent.
    fn close(
        &self,
        id: u64,
        code: Option<u16>,
        reason: String,
    ) -> BoxFuture<Result<(), ProviderError>>;

    /// Binds a listening WebSocket server (`ws:` only — a `wss:` server is a
    /// follow-up) and starts accepting; resolves to (server id, bound-address
    /// info). Port 0 picks an ephemeral port. Capability-checked on
    /// `Capability::NetListen` (like `runtime:net` `listen`) before this is ever
    /// called; backs the `runtime:websocket` `serve()` (DECISIONS D29).
    fn serve(&self, options: WsServeOptions)
    -> BoxFuture<Result<(u64, SocketInfo), ProviderError>>;

    /// Accepts the next inbound connection on server `id`, once its opening
    /// handshake completes; resolves to a new (connection id, info), or `None`
    /// when the server is closed. The connection id is driven by the same
    /// [`send`](Self::send) / [`recv`](Self::recv) / [`close`](Self::close) as a
    /// client `connect` id (one shared id space, like [`NetProvider`] sockets).
    fn accept(&self, id: u64) -> BoxFuture<Result<Option<(u64, WebSocketInfo)>, ProviderError>>;

    /// Adopts a connection an HTTP server upgraded, returning the id it is
    /// reachable by (D55) — the same id space `connect` and `accept` mint, so
    /// an upgraded socket is a WebSocket like any other and `broadcast` reaches
    /// it alongside them.
    ///
    /// `io` arrives with the handshake already answered, so this drives frames
    /// from the first byte and must take the **server** role: it is not the
    /// side that masks.
    ///
    /// `limits` are the connection's bounds, as a server's
    /// [`WsServeOptions::limits`] are for its own.
    ///
    /// The default refuses, which is correct for a provider that cannot take a
    /// connection it did not open.
    fn adopt(&self, io: UpgradedIo, limits: WsLimits) -> BoxFuture<Result<u64, ProviderError>> {
        let _ = limits;
        drop(io);
        Box::pin(std::future::ready(Err(ProviderError::Coded {
            code: ErrorCode::ProviderUnavailable,
            message: "this WebSocket provider cannot adopt an upgraded connection".into(),
        })))
    }

    /// Closes server `id` (idempotent); stops accepting new connections. Already
    /// accepted connections keep working until individually closed.
    fn close_server(&self, id: u64) -> BoxFuture<Result<(), ProviderError>>;
}

/// Everything a [`WorkerHost`] needs to start one worker agent.
#[derive(Clone, Debug, Default)]
pub struct WorkerSpec {
    /// Absolute URL of the worker's entry module, already resolved against the
    /// spawning module by the parent — the parent held the authority to resolve
    /// it, so the worker never needs `FileSystem` merely to start.
    pub specifier: String,
    /// The entry module's source, read by the parent — which held the authority
    /// to read it. Passing it in means a spawn that cannot find or read the
    /// file fails where the guest can see it, rather than inside a thread that
    /// has already been created.
    pub source: String,
    /// The worker's `name`, as passed to `new Worker(url, { name })`.
    pub name: String,
    /// The environment the worker is handed, or `None` to read the host's.
    ///
    /// A parent can only pass values it could already read, so this narrows
    /// rather than grants: it is how a worker is given `DATABASE_URL` without
    /// being given the environment.
    pub env: Option<Vec<(String, String)>>,
    /// What the worker agent is allowed to do.
    ///
    /// **Never inherited.** The runtime builds this from the options the guest
    /// passed, intersected with the spawning agent's own set, so a spawn cannot
    /// widen what its parent holds. The default is
    /// [`CapabilitySet::none`](es_runtime_common::CapabilitySet::none).
    pub capabilities: es_runtime_common::CapabilitySet,
    /// The set the worker's **static import graph** is loaded under, before
    /// [`capabilities`](Self::capabilities) takes effect — the spawning agent's
    /// own set, narrowed to what module loading needs.
    ///
    /// Without this a worker granted nothing could not read its own imports, so
    /// deny-by-default would mean single-file workers only. The parent already
    /// held that authority and is the one that named the module, so lending it
    /// for the load grants nothing new.
    ///
    /// It is safe to lend precisely because instantiation runs no guest code:
    /// the host loads and links the graph under this set, narrows to
    /// [`capabilities`](Self::capabilities), and only then evaluates. Nothing
    /// the worker's author wrote executes under the wider set.
    pub load_capabilities: es_runtime_common::CapabilitySet,
    /// Resource ceilings for the worker's isolate.
    ///
    /// [`can_block`](es_runtime_common::Limits::can_block) is `true` here: a
    /// worker owns its thread, so `Atomics.wait` blocking it is exactly what
    /// the call is for, where on the agent driving the loop it is a hang.
    pub limits: es_runtime_common::Limits,
    /// Whether the agent is an `Isolate` (DECISIONS D227) rather than a
    /// `Worker`: computation only, its messages in the isolate envelope, and
    /// its entry module's exports served to the parent once it has evaluated.
    pub isolate: bool,
    /// The most CPU time, in milliseconds, one turn of an `Isolate` may take —
    /// from when it is given its pool thread until it next waits — before it
    /// is terminated (D227). The runtime gives every isolate one, a default
    /// when none was asked for (D237), so a shared pool thread is never held
    /// by an unbounded turn. `None` for a `Worker`, which has its own thread.
    pub cpu_time_ms: Option<u64>,
}

/// A structured-clone payload moving between agents.
///
/// `bytes` are the engine's (opaque here). `keep` holds whatever they refer to
/// outside themselves — the shared memory of a `SharedArrayBuffer` the message
/// carries (D269) — and is released when this message is dropped, delivered or
/// not. A transport moves the whole value and never splits the two.
#[derive(Clone, Default)]
pub struct Message {
    /// The serialized value.
    pub bytes: Vec<u8>,
    /// Keeps the message's shared memory alive; `None` when it has none.
    pub keep: Option<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
}

impl From<Vec<u8>> for Message {
    fn from(bytes: Vec<u8>) -> Message {
        Message { bytes, keep: None }
    }
}

/// Equal when the bytes are, and both or neither carry shared memory.
impl PartialEq for Message {
    fn eq(&self, other: &Message) -> bool {
        self.bytes == other.bytes && self.keep.is_some() == other.keep.is_some()
    }
}

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Message")
            .field("bytes", &self.bytes.len())
            .field("shared", &self.keep.is_some())
            .finish()
    }
}

/// One event from a worker agent, surfaced by [`WorkerHost::recv`].
pub enum WorkerIncoming {
    /// A `postMessage` payload, in the engine's structured-clone format.
    ///
    /// Opaque here: the bytes are produced and consumed by the two isolates,
    /// and this seam only moves them. They are **not** a wire format — see the
    /// engine's `serialize` module.
    Message(Message),
    /// The worker failed: an uncaught exception, or a module that would not
    /// load. Surfaces on the parent's `Worker` as an `error` event.
    Error {
        /// What failed, kept in pieces — class, message, stack, location — so
        /// the parent's `error` event can offer the same to a supervisor.
        error: UncaughtError,
    },
    /// The worker ended — `close()`, or its entry module reaching quiescence.
    Closed,
}

/// Starts and drives worker agents: each its own thread, each its own isolate
/// (backs the `Worker` global).
///
/// The runtime cannot do this itself and does not try to: it owns no thread and
/// no loop (ARCHITECTURE §1/§5), so "start an agent" is an injected capability
/// like every other reach outside the isolate. `spawn` is capability-checked on
/// [`Capability::Worker`](es_runtime_common::Capability::Worker) before this is
/// ever called; an embedder that installs no `WorkerHost` has no `Worker` at
/// all. The remaining methods take an id that a checked `spawn` produced, so
/// they need no capability of their own — the same reasoning as
/// [`NetProvider`] reads and [`WebSocketProvider::send`].
///
/// This is the seam a scheduler-backed host replaces: an implementation is free
/// to run agents as green tasks on one thread, or route them to other
/// processes, so long as the observable contract holds.
pub trait WorkerHost: Send + Sync {
    /// Starts a worker agent; resolves to its id once the agent exists and its
    /// entry module has begun evaluating.
    ///
    /// Deliberately does **not** wait for the module to finish: a worker whose
    /// top level never settles (a server, a `for await` over a queue) is
    /// ordinary, and `new Worker()` is not allowed to block on it.
    fn spawn(&self, spec: WorkerSpec) -> BoxFuture<Result<u64, ProviderError>>;

    /// Delivers one structured-clone payload to worker `id`. Ordered with
    /// respect to other `post` calls on the same id.
    ///
    /// Synchronous, like [`PortHub::post`] and for the same reason: a queue
    /// push has nothing to wait for, and `postMessage` is synchronous in the
    /// specification. Making it a future was not merely redundant — every send
    /// held an async-op slot, so ~1150 posts in one turn exhausted the agent's
    /// `max_pending_ops` and made *every* async op fail, `terminate()`
    /// included. Only [`recv`](Self::recv) waits, because waiting is what it is
    /// for.
    ///
    /// A message to a worker that has already ended is dropped rather than
    /// refused: the specification gives `postMessage` no delivery guarantee,
    /// and racing a `close()` is ordinary rather than a fault in the sender.
    fn post(&self, id: u64, message: Message) -> Result<(), ProviderError>;

    /// How many messages have been handed to [`post`](Self::post) for `id` and
    /// not yet taken by that worker.
    ///
    /// Advisory, and the only backpressure signal there is: nothing here ever
    /// refuses a message — HTML does not permit `postMessage` to fail for queue
    /// depth, and Node, Deno and Bun all queue without limit — so a producer
    /// that outruns its worker grows memory unless it chooses to pace itself.
    /// This is what it paces against, the way a socket's `bufferedAmount` works.
    fn queued(&self, id: u64) -> usize;

    /// Awaits the next event from worker `id`. Resolves to `None` once the
    /// worker is gone and its queue is drained, which ends the parent's pump.
    fn recv(&self, id: u64) -> BoxFuture<Result<Option<WorkerIncoming>, ProviderError>>;

    /// Stops worker `id` immediately, wherever it is — `Worker.terminate()`.
    /// Idempotent, and safe to call on an already-finished worker.
    ///
    /// "Immediately" includes a worker running a synchronous loop or parked in
    /// `Atomics.wait`: an implementation is expected to interrupt the agent,
    /// not merely ask it to stop.
    fn terminate(&self, id: u64) -> BoxFuture<Result<(), ProviderError>>;

    /// Builds `count` agents ahead of time from `template`, so that a later
    /// [`spawn`](Self::spawn) with the same limits starts without building one
    /// (`Isolate.prepare`, D227). Resolves with how many are now waiting. A
    /// host that cannot prepare agents prepares none.
    fn prepare(
        &self,
        template: WorkerSpec,
        count: usize,
    ) -> BoxFuture<Result<usize, ProviderError>> {
        let _ = (template, count);
        Box::pin(async { Ok(0) })
    }

    /// How many agents [`prepare`](Self::prepare) built are waiting now —
    /// what a further `prepare` adds to. A host that cannot prepare has none.
    fn prepared(&self) -> usize {
        0
    }
}

/// The queues behind `MessagePort`, so that a port can be **transferred** to
/// another agent.
///
/// A port is host-owned rather than a pair of JS objects because transferring
/// one has to survive leaving the isolate that made it: what travels in a
/// `postMessage` is the port's id, and whichever agent holds that id is the one
/// its peer's messages reach. Two entangled ports are two ids; moving one
/// between agents moves nothing but a number.
///
/// Ungated. A port conveys no authority — an agent can only be handed one by
/// something that already had it.
pub trait PortHub: Send + Sync {
    /// Creates an entangled pair, returning both ids (`MessageChannel`).
    ///
    /// Synchronous, and so are `post`, `detach_reader` and `close` below:
    /// `new MessageChannel()` and `port.postMessage(x)` are synchronous in the
    /// specification, and a queue push has nothing to wait for. Only
    /// [`recv`](Self::recv) waits, because waiting is what it is for.
    fn create(&self) -> Result<(u64, u64), ProviderError>;

    /// Queues `message` for the **peer** of `id`. Dropped if the peer is gone,
    /// which is what a closed or never-transferred port looks like.
    fn post(&self, id: u64, message: Message) -> Result<(), ProviderError>;

    /// Awaits the next message for `id`; `None` once the port is closed, or as
    /// soon as [`detach_reader`](Self::detach_reader) is called.
    fn recv(&self, id: u64) -> BoxFuture<Result<Option<Message>, ProviderError>>;

    /// Stops this agent reading `id`, **without consuming a queued message** —
    /// the port has been transferred, and the agent receiving it must find
    /// everything that was already in flight.
    ///
    /// This is why the pump cannot simply be abandoned: an outstanding `recv`
    /// holding a message would swallow it on the way out.
    fn detach_reader(&self, id: u64);

    /// Closes `id` and disentangles its peer. Idempotent.
    fn close(&self, id: u64);
}

/// The broker behind `BroadcastChannel`: delivery to every other channel of the
/// same name, across every agent.
///
/// One delivered broadcast: the subscription it is for, and its bytes.
pub type Broadcast = (u64, Message);

/// Delivers `BroadcastChannel` messages across the agent cluster.
///
/// A provider rather than a map in the prelude because the spec's scope is the
/// **agent cluster**, not one agent. With a single agent that distinction did
/// not exist; once workers do, a `BroadcastChannel` that reached only its own
/// isolate would be quietly wrong rather than merely limited. Where the cluster
/// lives is the host's business — one process here, potentially more than one
/// under a scheduler-backed host — which is exactly why it is a seam.
///
/// Ungated. It conveys no authority: a channel reaches only agents this runtime
/// already started, and the payload is one the sender could already construct.
pub trait BroadcastHub: Send + Sync {
    /// Opens a subscription to `name`, returning its id. Two subscriptions to
    /// the same name are peers even within one agent.
    ///
    /// Synchronous, because `new BroadcastChannel(name)` is: a channel is
    /// joined the moment it is constructed, with no window in which it can miss
    /// a message posted by the line after it. Registering a subscriber has
    /// nothing to await anyway — the same reasoning as [`PortHub::create`].
    fn subscribe(&self, name: String) -> Result<u64, ProviderError>;

    /// Delivers `message` to every open subscription to the same name **except**
    /// `id` — a channel never receives its own posts — in the order those
    /// subscriptions were opened, which is the delivery order the spec requires
    /// ("port creation order").
    fn publish(&self, id: u64, message: Message) -> BoxFuture<Result<(), ProviderError>>;

    /// Awaits the next message for **the calling agent**, across every
    /// subscription it holds. `None` once that agent has no open subscription
    /// left.
    ///
    /// One stream per agent rather than per channel, because that is the order
    /// the spec delivers in: its channels share an event loop, so every
    /// destination of one post is delivered before any destination of the next.
    /// A receive per channel would hand back whichever future happened to be
    /// polled first instead. Which agent is asking is identified the way this
    /// host identifies agents everywhere — by the calling thread.
    fn recv_next(&self) -> BoxFuture<Result<Option<Broadcast>, ProviderError>>;

    /// Closes subscription `id`. Idempotent.
    fn close(&self, id: u64) -> BoxFuture<Result<(), ProviderError>>;
}

/// The other end of [`WorkerHost`], installed **only** in a worker agent's own
/// runtime — the `DedicatedWorkerGlobalScope` half.
///
/// Its presence is what tells the prelude it is running inside a worker: on the
/// agent that drives the process there is no `WorkerScope`, so no global
/// `postMessage`, no `onmessage`, no `close()`. That is the spec's own way of
/// distinguishing the two, and it is why there is no `isMainThread` flag —
/// which is a Node-ism, and absent from HTML, Deno and Bun alike.
pub trait WorkerScope: Send + Sync {
    /// This worker's `name`, from `new Worker(url, { name })`.
    fn name(&self) -> String;

    /// The absolute URL of the worker's entry module — what `location` reports
    /// inside it. The same string as [`WorkerSpec::specifier`], handed back to
    /// the agent that is running it.
    fn url(&self) -> String;

    /// Whether this agent is an `Isolate` (DECISIONS D227) — the same answer
    /// as [`WorkerSpec::isolate`] for the spec it was started from.
    fn is_isolate(&self) -> bool {
        false
    }

    /// Sends one structured-clone payload to the parent agent. Synchronous,
    /// for the reason [`WorkerHost::post`] gives.
    fn post(&self, message: Message) -> Result<(), ProviderError>;

    /// How many messages this worker has sent to its parent and the parent has
    /// not yet taken — see [`WorkerHost::queued`], which is the same number
    /// read from the other side of a different queue.
    fn queued(&self) -> usize;

    /// Awaits the next payload from the parent. `None` once the parent is gone.
    fn recv(&self) -> BoxFuture<Result<Option<Message>, ProviderError>>;

    /// `self.close()`: stop this worker after the current task. The agent
    /// finishes what it is doing and its loop then ends — unlike
    /// [`WorkerHost::terminate`], which interrupts from outside.
    fn close(&self);

    /// A failure this worker's own listeners did not claim: report it to the
    /// parent as [`WorkerIncoming::Error`], then end the agent as `close()`
    /// would.
    ///
    /// Both halves are the policy. Reporting has to happen *now* rather than
    /// when the worker finishes, because a worker holding a receive pump open
    /// never finishes on its own — a supervisor asking "did this job fail?"
    /// needs the answer while the job is still the current one. Ending follows
    /// because the failure escaped every handler the worker's author wrote, so
    /// the agent's state is whatever the exception left behind; a pool
    /// restarting on failure wants one clean transition, not an agent that
    /// stays in the rotation with unknown state.
    ///
    /// A worker that *takes* responsibility never reaches here: an `error` or
    /// `unhandledrejection` listener calling `preventDefault()` claims the
    /// failure, and a claimed failure is neither reported nor fatal.
    fn report_error(&self, error: UncaughtError);
}

/// A body crossing the [`HttpServerProvider`] seam, in either direction.
///
/// Mirrors the outbound [`RequestBody`]: [`Bytes`](HttpServerBody::Bytes) is the
/// buffered fast path, [`Stream`](HttpServerBody::Stream) delivers chunks
/// incrementally with bounded memory — an inbound request body the guest reads
/// as it arrives, or an outbound response body sent with chunked
/// transfer-encoding as the guest produces it. The stream ends at `None`; an
/// item `Err` aborts the request/response it belongs to.
pub enum HttpServerBody {
    /// No body.
    Empty,
    /// A fully-buffered body.
    Bytes(Vec<u8>),
    /// A body streamed as byte-chunks.
    Stream(ByteStream),
}

impl HttpServerBody {
    /// Whether there is definitely no body (`Empty`, or `Bytes` with no bytes).
    pub fn is_empty(&self) -> bool {
        match self {
            HttpServerBody::Empty => true,
            HttpServerBody::Bytes(b) => b.is_empty(),
            HttpServerBody::Stream(_) => false,
        }
    }
}

/// A request's header fields, as name/value pairs in arrival order.
///
/// A provider may hand them over already converted
/// ([`from_pairs`](Self::from_pairs)) or as a conversion to run later
/// ([`deferred`](Self::deferred)). The runtime runs it only when the guest
/// first reads the request's headers, so a handler that reads none never pays
/// for copying them (DECISIONS D216).
pub struct HttpRequestHeaders(RequestHeaders);

enum RequestHeaders {
    Pairs(Vec<(String, String)>),
    Deferred(Box<dyn FnOnce() -> Vec<(String, String)> + Send>),
}

impl HttpRequestHeaders {
    /// Headers already converted to pairs.
    pub fn from_pairs(pairs: Vec<(String, String)>) -> Self {
        HttpRequestHeaders(RequestHeaders::Pairs(pairs))
    }

    /// Headers converted by `convert` when they are first asked for.
    pub fn deferred(convert: impl FnOnce() -> Vec<(String, String)> + Send + 'static) -> Self {
        HttpRequestHeaders(RequestHeaders::Deferred(Box::new(convert)))
    }

    /// The pairs, converting them first if that was deferred.
    pub fn into_pairs(self) -> Vec<(String, String)> {
        match self.0 {
            RequestHeaders::Pairs(pairs) => pairs,
            RequestHeaders::Deferred(convert) => convert(),
        }
    }
}

impl Default for HttpRequestHeaders {
    fn default() -> Self {
        HttpRequestHeaders::from_pairs(Vec::new())
    }
}

impl From<Vec<(String, String)>> for HttpRequestHeaders {
    fn from(pairs: Vec<(String, String)>) -> Self {
        HttpRequestHeaders::from_pairs(pairs)
    }
}

impl std::fmt::Debug for HttpRequestHeaders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            RequestHeaders::Pairs(pairs) => {
                f.debug_tuple("HttpRequestHeaders").field(pairs).finish()
            }
            RequestHeaders::Deferred(_) => f.write_str("HttpRequestHeaders(<deferred>)"),
        }
    }
}

/// An inbound HTTP request delivered to an [`HttpServerProvider`] consumer.
///
/// The body arrives as an [`HttpServerBody`] — a provider should hand a
/// [`Stream`](HttpServerBody::Stream) so the guest reads it incrementally
/// (bounded memory for large uploads); a buffered
/// [`Bytes`](HttpServerBody::Bytes) is also accepted. `url` is reconstructed as
/// an absolute URL (scheme + `Host` header, or the bound address when no `Host`
/// is sent) so the guest can build a web `Request` from it.
pub struct HttpServerRequest {
    /// The HTTP method (`GET`, `POST`, …).
    pub method: String,
    /// The absolute request URL.
    pub url: String,
    /// Request header name/value pairs, in order, converted on first read.
    pub headers: HttpRequestHeaders,
    /// The request body.
    pub body: HttpServerBody,
    /// The peer this request arrived from — the address of the other end of the
    /// socket, and nothing else. Empty when the provider has no peer to report
    /// (a mock, a transport with no address), which is what a guest reads as
    /// "unknown" rather than as an address it could compare.
    ///
    /// This is the *socket* peer, so behind a reverse proxy it is the proxy.
    /// Resolving a forwarded header to the original client is a deployment's
    /// decision — it requires knowing which hop to trust, and a header anyone
    /// can send is not an identity until something says which sender to believe.
    ///
    /// On HTTP/2 every stream on a connection reports the same peer, because
    /// they *are* one connection.
    pub remote_address: String,
    /// The peer's port, or `0` when unknown. Mirrors
    /// [`SocketInfo`](SocketInfo::remote_port)'s convention.
    pub remote_port: u16,
    /// The client certificate the connection presented and the server
    /// verified (D201); `None` unless the server requires one. Shared by
    /// every request on the connection.
    pub peer_certificate: Option<Arc<PeerCertificate>>,
    /// What the connection's TLS handshake agreed (D281); `None` on
    /// cleartext. Shared by every request on the connection.
    pub tls: Option<Arc<TlsFacts>>,
}

/// The response a guest hands back for one [`HttpServerRequest`].
pub struct HttpServerResponse {
    /// The HTTP status code.
    pub status: u16,
    /// Response header name/value pairs, in order.
    pub headers: Vec<(String, String)>,
    /// The response body — a [`Stream`](HttpServerBody::Stream) is sent with
    /// chunked transfer-encoding as chunks arrive, never fully materialized.
    pub body: HttpServerBody,
    /// Header fields to send **after** the body, or `None` for none.
    ///
    /// A future rather than a value because that is the only shape that is
    /// useful: trailers exist to carry something that is not known until the
    /// body has been produced — the status of a gRPC call, a checksum, a row
    /// count. It resolves once the guest has them, which for a streamed body is
    /// after the last chunk has already gone out.
    ///
    /// On HTTP/2 these become a trailing `HEADERS` frame. On HTTP/1.1 they
    /// become a trailer section after the terminating chunk, and **only the
    /// fields named in the response's `Trailer` header are sent** — that is the
    /// wire format's rule, not this crate's, and a field not named there is
    /// dropped by the encoder.
    pub trailers: Option<BoxFuture<Vec<(String, String)>>>,
}

/// Where and how an [`HttpServerProvider`] should listen.
///
/// A struct rather than positional arguments so binding options can grow without
/// breaking every implementation each time.
pub struct HttpServeOptions {
    /// Address to bind (`"0.0.0.0"`, `"127.0.0.1"`, …).
    pub host: String,
    /// Port to bind; `0` picks an ephemeral one, read back from the returned
    /// [`SocketInfo`].
    pub port: u16,
    /// TLS to terminate on accept, or `None` for plain HTTP.
    pub tls: Option<HttpServerTls>,
    /// When to give up on a connection that is not making progress.
    pub timeouts: HttpTimeouts,
    /// The most connections to serve at once, or `None` for no limit.
    ///
    /// `None` is the default because the right number is a deployment's to
    /// know: it follows from the file-descriptor budget and the memory a
    /// connection costs, neither of which this crate can read. A cap set too
    /// low throttles legitimate traffic silently, which is worse than the
    /// unbounded case it was meant to improve.
    ///
    /// An implementation that honours this should hold connections *back*
    /// rather than accept and discard them — a limit that still costs a
    /// descriptor and a task per refused connection does not bound anything
    /// under the flood it exists for.
    pub max_connections: Option<usize>,
    /// The most connections **one peer address** may hold at once, or `None`
    /// for no limit.
    ///
    /// [`max_connections`](Self::max_connections) bounds what the deployment
    /// spends and nothing else: one peer taking every slot reaches it exactly as
    /// a thousand peers taking one each do, and the server is then full for
    /// everybody. This is the half that says *whose* connections they are.
    ///
    /// Unlike the whole-server cap, an implementation should **refuse** a
    /// connection over this rather than hold it. Holding is right there because
    /// the excess is legitimate traffic waiting for a slot; here the excess is
    /// by definition one client past its share, and a held connection is
    /// already accepted — it costs a descriptor, and the peer decides when it
    /// ends, which is the hold this exists to prevent.
    ///
    /// `None` by default, and deliberately: the count is per address, so
    /// everything behind one NAT or one load balancer shares a budget. Only the
    /// deployment knows what sits in front of it.
    pub max_connections_per_ip: Option<usize>,
    /// The most bytes one request body may carry, or `None` for no limit
    /// (D262). A body that declares more is refused with `413` before the
    /// program sees it; one that does not declare its size fails the read that
    /// crosses it with `ERR_BODY_TOO_LARGE`. [`DEFAULT_MAX_REQUEST_BODY_SIZE`]
    /// unless the program says otherwise.
    pub max_request_body_size: Option<u64>,
    /// Allow several processes to bind this same address, letting the kernel
    /// balance new connections across them (`SO_REUSEPORT`).
    ///
    /// How a server is run across cores without a front proxy, and how one is
    /// replaced without dropping connections: the replacement binds alongside
    /// the old process before it exits. Unix-only — Windows has no equivalent
    /// (its `SO_REUSEADDR` lets an *unrelated* process take a bound port, which
    /// is a different and unsafe thing), so an implementation should refuse
    /// rather than bind exclusively and leave the caller to discover it.
    pub reuse_port: bool,
}

/// A request body's ceiling when the program names none: Bun's default for
/// the same option, `maxRequestBodySize` (D262). Large enough for any form or
/// JSON body, and an upload past it streams to storage in pieces.
pub const DEFAULT_MAX_REQUEST_BODY_SIZE: u64 = 128 * 1024 * 1024;

/// When an [`HttpServerProvider`] should give up on a connection.
///
/// Every field is `None` to disable that timeout entirely — which is what a
/// server has if nothing sets these, and why they exist: a connection that
/// stalls at any stage before its request head is complete otherwise holds a
/// task and a file descriptor for as long as the peer cares to keep the socket
/// open, at no cost to the peer. These are the cheapest defences there are, and
/// they bound only connections that are *not* making progress: a request that is
/// in flight, a body still arriving, and a response still streaming are all
/// untouched however long they take.
///
/// [`Default`] is the recommended posture rather than "off", so a provider gets
/// the protection without asking and a guest opts *out* deliberately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HttpTimeouts {
    /// From accept until the connection is ready to carry requests: the TLS
    /// handshake, and the wait for the first byte the HTTP version is read from.
    /// A TLS connection passes both stages, so it may take up to twice this
    /// before it counts as established.
    ///
    /// Default: 10s.
    pub handshake: Option<Duration>,
    /// How long a request head may take to arrive in full — the classic
    /// slowloris bound.
    ///
    /// On HTTP/1.1 this is **also the idle keep-alive limit**, because waiting
    /// for the next request on a kept-alive connection is waiting for a request
    /// head: an idle connection is closed after this long, and a client that
    /// wants another request opens a new one. HTTP/2 keeps its connections open
    /// and relies on [`h2_keep_alive`](Self::h2_keep_alive) instead.
    ///
    /// Default: 30s.
    pub header_read: Option<Duration>,
    /// How often an idle HTTP/2 connection is probed with a PING, and how long
    /// the ACK may take before the connection is dropped.
    ///
    /// HTTP/2 connections are meant to be long-lived, so there is no idle
    /// timeout to fall back on: without probing, a peer that vanishes without a
    /// FIN — a NAT that forgot the mapping, a killed VM, an unplugged cable —
    /// keeps its connection *and* its share of the concurrent-stream budget
    /// until the OS TCP keepalive notices, which is two hours by default on
    /// Linux.
    ///
    /// Default: 20s, so a dead peer is reclaimed within 40s.
    pub h2_keep_alive: Option<Duration>,
    /// How long a request **body** may take, before the allowance that
    /// [`body_min_rate`](Self::body_min_rate) earns it.
    ///
    /// [`header_read`](Self::header_read) bounds the head and nothing after it,
    /// so a peer that sends a complete head and then dribbles its body a byte at
    /// a time holds a connection, a task, a descriptor and the handler awaiting
    /// it for as long as it likes. That is the same attack as slowloris, moved
    /// one phase later, and the head timeout cannot answer it: the head arrived.
    ///
    /// A flat cap cannot answer it either — a large upload over a slow link is
    /// indistinguishable from a dribbler by elapsed time alone, and any number
    /// big enough for the upload is big enough for the attack. So the deadline
    /// is **earned**: a body starts with this long and gains more by arriving
    /// (see [`body_min_rate`](Self::body_min_rate)). An upload extends its own
    /// deadline by uploading; a dribbler does not send enough to extend it.
    ///
    /// Default: 30s.
    pub body_read: Option<Duration>,
    /// Bytes per second that extend [`body_read`](Self::body_read) — the floor
    /// a body must beat, not a rate it must sustain.
    ///
    /// The deadline is `start + body_read + received / body_min_rate`, so at the
    /// default a 100 MiB upload has over a day to arrive and a peer sending one
    /// byte a minute is closed at ~30s. `0` disables the allowance, making
    /// `body_read` a flat cap on the whole body.
    ///
    /// Default: 1024 (1 KiB/s).
    pub body_min_rate: u64,
}

impl Default for HttpTimeouts {
    fn default() -> Self {
        Self {
            handshake: Some(Duration::from_secs(10)),
            header_read: Some(Duration::from_secs(30)),
            h2_keep_alive: Some(Duration::from_secs(20)),
            body_read: Some(Duration::from_secs(30)),
            body_min_rate: 1024,
        }
    }
}

/// Server-side TLS material for [`HttpServeOptions`].
///
/// The certificate and key travel **inline** rather than as paths, exactly as
/// `runtime:net` `listen` takes them: reading a file is the filesystem's
/// privilege, so a guest that wants to serve HTTPS from a cert on disk reads it
/// with `runtime:fs` under its own gate. Serving needs no grant beyond
/// `NetListen`.
pub struct HttpServerTls {
    /// PEM certificate chain, leaf first.
    pub cert: Vec<u8>,
    /// PEM private key.
    pub key: Vec<u8>,
    /// ALPN protocols to advertise. A server speaking both versions offers
    /// `["h2", "http/1.1"]` — ALPN order is the server's preference — which is
    /// what `runtime:http` `serve` sends when the guest names no `alpn`.
    pub alpn: Vec<String>,
    /// Require a client certificate on every connection (`requestCert`, D201).
    pub request_cert: bool,
    /// PEM CA client certificates must chain to. Required with `request_cert`.
    pub client_ca: Vec<u8>,
    /// PEM CRLs client certificates are checked against (D202).
    pub crl: Vec<u8>,
}

/// An HTTP server backing `runtime:http` (the `serve((req) => res)` shape).
///
/// The HTTP version is the implementation's business, not this trait's: nothing
/// in the handoff below names one, so a provider is free to serve HTTP/1.1,
/// HTTP/2, or both on one listener (the default provider does the last, choosing
/// per connection). Responses are matched to requests by id rather than by
/// arrival order, which is what lets an HTTP/2 provider answer multiplexed
/// streams out of order without the runtime knowing.
///
/// The implementation owns the listener and every accepted connection, parsing
/// requests and writing responses; the runtime only supplies the response for
/// each request. The flow is a handoff: [`serve`](Self::serve) binds and starts
/// accepting, [`next_requests`](Self::next_requests) drains a batch of parsed
/// requests (each with an opaque id), and [`respond`](Self::respond) completes
/// an id. This lets a multi-threaded HTTP backend feed the single-threaded JS
/// isolate, amortizing the crossing over a batch. `serve` is capability-checked
/// on `Capability::NetListen`
/// (like `runtime:net` `listen`) before this is ever called; an embedder that
/// installs no `HttpServerProvider` has no `runtime:http` access at all.
pub trait HttpServerProvider: Send + Sync {
    /// Binds an HTTP server per `options` and starts accepting; resolves to
    /// (server id, bound-address info). `port` 0 picks an ephemeral port.
    fn serve(
        &self,
        options: HttpServeOptions,
    ) -> BoxFuture<Result<(u64, SocketInfo), ProviderError>>;

    /// Waits for inbound requests on server `id`, then drains any others already
    /// queued (up to `max`) so the single-threaded consumer can amortize the
    /// per-request crossing over a whole batch. Resolves to one-or-more
    /// `(request id, request)` pairs, or an **empty** vec once the server is
    /// closed. `max` bounds the batch (caller picks the cap); at least one
    /// request is awaited before returning.
    fn next_requests(
        &self,
        id: u64,
        max: usize,
    ) -> BoxFuture<Result<Vec<(u64, HttpServerRequest)>, ProviderError>>;

    /// Completes request `request_id` by sending `response` to its client
    /// (idempotent; a stale/unknown id is ignored).
    fn respond(
        &self,
        request_id: u64,
        response: HttpServerResponse,
    ) -> BoxFuture<Result<(), ProviderError>>;

    /// Replaces TLS server `id`'s credentials for the connections it accepts
    /// from now on (D200). The default errors.
    fn set_secure_context(&self, id: u64, context: SecureContext) -> Result<(), ProviderError> {
        let _ = (id, context);
        Err(ProviderError::Other(
            "setSecureContext is not supported".into(),
        ))
    }

    /// Watches request `request_id` for its client going away *before* a
    /// response was handed over — what backs the handler's `request.signal`, so
    /// work nobody will read can be abandoned.
    ///
    /// Resolves `true` if the peer disconnected first, and `false` once the
    /// response was delivered, the id is unknown, or the transport cannot tell.
    /// It **must** settle either way: a future that never resolves would hold a
    /// driven loop open for the life of the process.
    ///
    /// A disconnect *during* a streamed response body is a different event, and
    /// is already reported by [`HttpServerBody::Stream`] consumption ending.
    ///
    /// The default answers `false` immediately — correct for a transport with no
    /// way to observe the peer, and it costs such a transport nothing but a
    /// signal that never fires.
    fn request_disconnected(&self, request_id: u64) -> BoxFuture<bool> {
        let _ = request_id;
        Box::pin(std::future::ready(false))
    }

    /// Whether request `request_id` asked to become a WebSocket in a form
    /// that can be answered (RFC 6455 §4.2.1) — so a caller can refuse before
    /// it builds a `101` that nothing would follow.
    ///
    /// The default is `false`, matching [`upgrade`](Self::upgrade)'s refusal.
    fn can_upgrade(&self, request_id: u64) -> bool {
        let _ = request_id;
        false
    }

    /// Takes over the connection request `request_id` arrived on, once its
    /// response has gone out, and hands back the raw stream (D55).
    ///
    /// This is the WebSocket upgrade seam, and the ordering is the protocol's:
    /// the future resolves only **after** the guest has answered with `101`,
    /// because the bytes before that are still an HTTP response. So a caller
    /// starts this, returns the `101`, and awaits — it cannot await first.
    ///
    /// A provider that honours it should also complete the handshake it is
    /// answering: a `101` for a request carrying `Sec-WebSocket-Key` needs
    /// `Upgrade`, `Connection` and `Sec-WebSocket-Accept` on the way out, and
    /// the guest has no business computing a SHA-1 to get them right.
    ///
    /// The default refuses, which is correct for a transport that cannot hand
    /// its connection over.
    fn upgrade(&self, request_id: u64) -> BoxFuture<Result<UpgradedIo, ProviderError>> {
        let _ = request_id;
        Box::pin(std::future::ready(Err(ProviderError::Coded {
            code: ErrorCode::ProviderUnavailable,
            message: "this HTTP server cannot upgrade a connection".into(),
        })))
    }

    /// Closes server `id`: stops accepting and tears the listener down
    /// (idempotent).
    fn close(&self, id: u64) -> BoxFuture<Result<(), ProviderError>>;
}

/// A sink for guest `console.*` output (SPEC.md §2.2).
///
/// console output is the **guest program's** output, not the runtime's
/// telemetry, so — like every other side effect — it arrives through an
/// injectable sink rather than reaching for an ambient global (no ambient
/// authority, DECISIONS.md D5). Because executed JS may be hostile
/// (ARCHITECTURE.md §7), an implementation may bound, rate-limit, drop, or
/// route output per-tenant; that is the embedder's choice, not the runtime's.
///
/// It is the lightest provider — an output sink needing no capability beyond
/// "may emit" — and is distinct from the heavier I/O providers above.
pub trait Console: Send + Sync {
    /// Records one already-formatted console message at `level`.
    fn write(&self, level: ConsoleLevel, message: &str);

    /// An error nothing handled, as data, after it was written (D207). How a
    /// development host shows it somewhere besides the terminal; the default
    /// does nothing, and `esrun` keeps it.
    fn report(&self, _report: &ErrorReport<'_>) {}
}

/// An unhandled error, as [`Console::report`] receives it.
#[derive(Debug, Clone, Copy)]
pub struct ErrorReport<'a> {
    /// What it belongs to, when the reporter knew: `runtime:http`'s
    /// `GET /path failed (trace …)`.
    pub context: Option<&'a str>,
    /// The error's class name, `Error` when it had none.
    pub name: &'a str,
    /// Its message.
    pub message: &'a str,
    /// Its stack, or the message again when it had none.
    pub stack: &'a str,
}

/// A parameter bound to a statement — the value half of the binding.
///
/// Deliberately **not** [`es_runtime_engine::Value`]: this crate defines the
/// seam and must not learn the engine's value model, and the set a database
/// binds is smaller and differently shaped than the set JS marshals. The
/// conversion happens once, in the runtime's op layer.
#[derive(Clone, Debug, PartialEq)]
pub enum DbValue {
    /// SQL `NULL`.
    Null,
    /// A 64-bit signed integer. Wider than a JS number can hold exactly, which
    /// is why the row encoding below carries integers as 8 bytes rather than as
    /// a double: narrowing is the driver's decision to make, not the seam's.
    Integer(i64),
    /// A double.
    Real(f64),
    /// UTF-8 text.
    Text(String),
    /// An opaque byte string.
    Blob(Vec<u8>),
}

/// The parameters of one statement execution.
///
/// Both forms are carried because both are asked for, and the alternative —
/// translating names to positions above the seam — would mean parsing SQL in
/// JS to find out where the names are. The backend already knows: it prepared
/// the statement.
#[derive(Clone, Debug, Default)]
pub struct DbParams {
    /// Parameters bound by 1-based position, in order.
    pub positional: Vec<DbValue>,
    /// Parameters bound by name, without the leading sigil (`:`, `@`, `$`).
    pub named: Vec<(String, DbValue)>,
}

/// One column of a result set, described once per cursor rather than once per
/// row — which is the whole reason a row batch can be a flat byte run.
#[derive(Clone, Debug)]
pub struct DbColumn {
    /// The column's name as the backend reports it.
    pub name: String,
    /// The declared type from the schema, when the backend has one. SQLite's
    /// types are declared on the *column* but carried by the *value*, so this
    /// is advisory: it tells a driver what to expect, never what it got.
    pub decl_type: Option<String>,
}

/// The answer to a row-returning statement: its shape, its first batch, and a
/// cursor **only if there is more**.
///
/// The first batch rides along with the query because most queries are small:
/// a lookup by primary key would otherwise cost three crossings — ask, fetch,
/// close — for one row. When the statement is exhausted by that first batch
/// there is no cursor to give out, so nothing is left to fetch or to close, and
/// the whole query is one crossing.
pub struct DbResult {
    /// The cursor to read the rest from, or `None` when [`first`](Self::first)
    /// was the whole answer. `None` means there is nothing to close either.
    pub cursor: Option<u64>,
    /// The result columns, in order.
    pub columns: Vec<DbColumn>,
    /// The rows already read, encoded as [`EmbeddedDb`] documents.
    pub first: RowBatch,
}

/// A run of rows, encoded (see [`EmbeddedDb::fetch`]) and sized by bytes.
#[derive(Debug)]
pub struct RowBatch {
    /// The encoded rows.
    pub bytes: Vec<u8>,
    /// How many rows `bytes` holds — so a driver can size its accessor array
    /// without walking the buffer first.
    pub rows: u32,
    /// Whether the cursor is exhausted. A batch may be both non-empty and
    /// final; `done` is not "empty".
    pub done: bool,
}

/// What a non-query statement did.
#[derive(Debug)]
pub struct ExecuteResult {
    /// Rows inserted, updated, or deleted by the statement.
    pub changes: u64,
    /// The rowid of the last successful insert on this connection, or `None`
    /// when the statement inserted nothing.
    pub last_insert_rowid: Option<i64>,
}

/// Options for [`EmbeddedDb::open`].
#[derive(Clone, Debug, Default)]
pub struct EmbeddedDbOptions {
    /// Open without the ability to write. The capability check upstream is the
    /// authority here; this is what the *engine* is told, so that a read-only
    /// open cannot create the database, its journal, or its WAL.
    pub read_only: bool,
    /// The encryption key, hex-encoded. `None` ⇒ an unencrypted database.
    ///
    /// Hex rather than bytes because the engine's own option takes a string,
    /// and a `Vec<u8>` here would only be re-encoded a layer later. The
    /// consequence is that key material lives in ordinary allocations that are
    /// not wiped; it is documented rather than hidden (D56).
    pub hex_key: Option<String>,
    /// The cipher name, when a key is given. `None` ⇒ the backend's default.
    pub cipher: Option<String>,
    /// Open a database that exists only in memory, ignoring `path` entirely.
    ///
    /// A separate flag rather than a magic path, because the two are decided by
    /// different things and confusing them is how a database meant to live in
    /// memory ends up on disk. An implementation **must** take this as the whole
    /// answer: it names no file, touches no filesystem, and needs no
    /// authorization, so a path arriving alongside it is ignored rather than
    /// opened. Each open is its own database — nothing is shared by name.
    pub in_memory: bool,
}

/// An **embedded** database engine: one that runs in this process rather than
/// over a socket (DECISIONS.md D56).
///
/// This is the only database seam below the op boundary, and it exists for the
/// one case JS cannot serve: an engine with no wire protocol. Every networked
/// backend — Postgres, MySQL, anything a third party writes — is built in JS on
/// [`NetProvider`], and adding one must require no change here.
///
/// # The row encoding
///
/// [`fetch`](Self::fetch) returns rows as **one flat byte run**, never as a
/// structured value tree: marshaling a tree is recursive and per-value, which
/// is precisely the cost batching exists to avoid. The layout is Postgres's
/// `DataRow` body, so that one decoder in JS serves this seam and the wire
/// protocols alike:
///
/// ```text
/// row    := i32 length          // of this row, counting these 4 bytes
///           i16 column_count
///           column*
/// column := i32 length          // -1 for NULL, and then no bytes follow
///           u8  tag             // present only for a dynamically typed backend
///           u8[]                // the value, `length` bytes counting the tag
/// ```
///
/// The `tag` is what a dynamically typed engine needs and a statically typed
/// one does not: SQLite declares types on columns but stores them on values, so
/// a column described as `INTEGER` can hand back text in one row and null in
/// the next. Tags are `1` integer (8 bytes, big-endian), `2` real (an
/// IEEE-754 double, big-endian), `3` text (UTF-8), `4` blob. A backend whose
/// columns *do* determine their types omits the tag and says so in its
/// descriptor, and the decoder skips the per-value branch entirely.
///
/// Integers cross as 8 bytes rather than as a double because `i64` does not fit
/// a JS number, and rounding at the seam would lose the value before anyone
/// could choose to keep it as a `BigInt`.
///
/// # Blocking
///
/// An embedded engine's work is CPU and disk, not a socket, so an
/// implementation is expected to run it off the loop (via
/// [`TaskSpawner`](TaskSpawner)) and resolve the returned future when it lands.
/// The methods are async so that this is possible, not because the engine is.
///
/// # Authority
///
/// The trait takes paths as strings and does **no** checking of its own: the
/// capability gate is the op, and path confinement belongs to the filesystem
/// jail an implementation resolves through. An implementation that opens the
/// path it was handed is a jail escape, since the engine also opens files
/// nobody named — a WAL, a shared-memory index, a journal — alongside it.
pub trait EmbeddedDb: Send + Sync {
    /// Opens the database at `path`, resolving to a connection id.
    fn open(&self, path: String, opts: EmbeddedDbOptions) -> BoxFuture<Result<u64, ProviderError>>;

    /// Runs a row-returning statement, reading up to `max_bytes` of rows before
    /// resolving.
    ///
    /// Never the whole result: a large one leaves a cursor behind and costs a
    /// batch of memory rather than all of it. A small one is finished here, and
    /// [`DbResult::cursor`] is `None` so that the caller has nothing left to
    /// ask for.
    fn query(
        &self,
        db: u64,
        sql: String,
        params: DbParams,
        max_bytes: usize,
    ) -> BoxFuture<Result<DbResult, ProviderError>>;

    /// Reads the next rows from `cursor`, stopping once the encoded batch
    /// reaches `max_bytes`.
    ///
    /// Bounded by **bytes and not by row count**, so that a result set of wide
    /// rows does not turn one fetch into a latency spike or an allocation the
    /// caller never asked for. A row wider than `max_bytes` is still returned
    /// whole — the bound shapes batches, it does not truncate values.
    fn fetch(&self, cursor: u64, max_bytes: usize) -> BoxFuture<Result<RowBatch, ProviderError>>;

    /// Closes `cursor` (idempotent). A cursor abandoned before exhaustion is
    /// the normal case, not an error: a caller that stops reading is entitled
    /// to stop reading.
    fn close_cursor(&self, cursor: u64) -> BoxFuture<Result<(), ProviderError>>;

    /// Runs a statement for its effect rather than its rows.
    fn execute(
        &self,
        db: u64,
        sql: String,
        params: DbParams,
    ) -> BoxFuture<Result<ExecuteResult, ProviderError>>;

    /// Runs one statement against many parameter sets, preparing it once.
    ///
    /// The reason this exists is arithmetic. A crossing costs about the same
    /// whatever it carries, so a loop that crosses once per row spends all of
    /// its time on the boundary and none in the engine — the same reason rows
    /// come back in batches rather than one at a time. Fifty thousand inserts
    /// are fifty thousand crossings this way, or one.
    ///
    /// Not implicitly transactional: what the batch means when a row in the
    /// middle fails is the caller's to decide, and the caller is the one that
    /// knows whether a transaction is already open.
    fn execute_many(
        &self,
        db: u64,
        sql: String,
        params: Vec<DbParams>,
    ) -> BoxFuture<Result<ExecuteResult, ProviderError>>;

    /// Runs every statement in `sql`, in order, and reports what each did.
    ///
    /// The other three take exactly one statement and refuse more, because
    /// they have one set of parameters and one answer. A script has no
    /// parameters, and stops at the first statement that fails; what ran
    /// before it stays, unless a transaction the caller opened undoes it.
    fn execute_script(
        &self,
        db: u64,
        sql: String,
    ) -> BoxFuture<Result<Vec<ExecuteResult>, ProviderError>>;

    /// Asks the engine to abandon whatever `db` is running.
    ///
    /// Returns as soon as the request is made, not once anything has stopped:
    /// the statement notices at its next opportunity and fails with
    /// [`ErrorCode::Cancelled`]. A connection running nothing is unaffected, so
    /// this is safe to call without knowing whether it will land.
    ///
    /// It is deliberately *not* an ownership question of the running work —
    /// cancellation has to be callable from outside whatever is awaiting the
    /// query, or the only code able to cancel would be the code already
    /// blocked.
    fn cancel(&self, db: u64) -> BoxFuture<Result<(), ProviderError>>;

    /// Closes connection `db` and everything open on it (idempotent).
    fn close(&self, db: u64) -> BoxFuture<Result<(), ProviderError>>;
}

/// What serves in place of an npm package that cannot run here, for the errors
/// that refuse one: the packages people reach for first, each built on Node's
/// own modules, and the module or package that does the same work.
#[must_use]
pub fn alternative_to(package: &str) -> Option<&'static str> {
    Some(match package {
        // `pg-pool` is the part of `pg` that reaches for Node first.
        "pg" | "pg-pool" | "postgres" | "mysql" | "mysql2" | "sqlite3" | "better-sqlite3"
        | "mongodb" => "runtime:db",
        "redis" | "ioredis" => "@opentf/esrun-redis",
        "nodemailer" => "@opentf/esrun-smtp",
        _ => return None,
    })
}

/// The npm package a path or `file:` URL is in, or `None` for one outside
/// `node_modules`: `…/node_modules/@scope/pkg/lib/a.js` is `@scope/pkg`.
#[must_use]
pub fn package_of(path: &str) -> Option<&str> {
    let at = path.rfind("node_modules/")? + "node_modules/".len();
    let inside = &path[at..];
    let mut ends = inside.match_indices('/').map(|(i, _)| i);
    let end = if inside.starts_with('@') {
        ends.nth(1)
    } else {
        ends.next()
    }?;
    Some(&inside[..end])
}

#[cfg(test)]
mod tests {
    /// What the guest reads as `message`: the failure, not the layer.
    #[test]
    fn an_unclassified_error_prints_as_its_message() {
        let e = super::ProviderError::Other("no such table: users".into());
        assert_eq!(e.to_string(), "no such table: users");
        assert_eq!(e.code(), None);
    }

    #[test]
    fn request_headers_convert_only_when_asked() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let ran = Arc::new(AtomicBool::new(false));
        let flag = ran.clone();
        let headers = super::HttpRequestHeaders::deferred(move || {
            flag.store(true, Ordering::SeqCst);
            vec![("host".into(), "a.test".into())]
        });
        assert!(!ran.load(Ordering::SeqCst), "converted before it was read");
        assert_eq!(
            headers.into_pairs(),
            [("host".to_string(), "a.test".to_string())]
        );
        assert!(ran.load(Ordering::SeqCst));
    }

    #[test]
    fn request_headers_from_pairs_keep_their_order() {
        let pairs = vec![
            ("b".to_string(), "1".to_string()),
            ("a".to_string(), "2".to_string()),
        ];
        assert_eq!(
            super::HttpRequestHeaders::from(pairs.clone()).into_pairs(),
            pairs
        );
        assert!(super::HttpRequestHeaders::default().into_pairs().is_empty());
    }

    use super::*;

    // A trivial in-test implementation proves the traits are object-safe and
    // usable through `dyn`, which is how the runtime/driver consume them.
    struct FixedClock;
    impl Clock for FixedClock {
        fn monotonic_ms(&self) -> u64 {
            42
        }
        fn wall_ms(&self) -> u64 {
            1_000
        }
    }

    #[test]
    fn clock_is_object_safe() {
        let clock: &dyn Clock = &FixedClock;
        assert_eq!(clock.monotonic_ms(), 42);
        assert_eq!(clock.wall_ms(), 1_000);
    }

    #[test]
    fn provider_error_maps_to_exception() {
        let err = ProviderError::Entropy("no /dev/urandom".into());
        assert_eq!(err.exception_class(), ExceptionClass::Error);
        assert_eq!(
            ProviderError::Cancelled.exception_class(),
            ExceptionClass::NOT_ALLOWED
        );
    }

    // `EmbeddedDb` is consumed as `dyn` from the runtime's op layer, so its
    // object safety is part of the contract rather than an accident of the
    // current method set.
    struct NoDb;
    impl EmbeddedDb for NoDb {
        fn open(
            &self,
            _path: String,
            _opts: EmbeddedDbOptions,
        ) -> BoxFuture<Result<u64, ProviderError>> {
            Box::pin(async { Ok(1) })
        }
        fn query(
            &self,
            _db: u64,
            _sql: String,
            _params: DbParams,
            _max_bytes: usize,
        ) -> BoxFuture<Result<DbResult, ProviderError>> {
            Box::pin(async {
                Ok(DbResult {
                    cursor: None,
                    columns: Vec::new(),
                    first: RowBatch {
                        bytes: Vec::new(),
                        rows: 0,
                        done: true,
                    },
                })
            })
        }
        fn fetch(
            &self,
            _cursor: u64,
            _max_bytes: usize,
        ) -> BoxFuture<Result<RowBatch, ProviderError>> {
            Box::pin(async {
                Ok(RowBatch {
                    bytes: Vec::new(),
                    rows: 0,
                    done: true,
                })
            })
        }
        fn close_cursor(&self, _cursor: u64) -> BoxFuture<Result<(), ProviderError>> {
            Box::pin(async { Ok(()) })
        }
        fn execute(
            &self,
            _db: u64,
            _sql: String,
            _params: DbParams,
        ) -> BoxFuture<Result<ExecuteResult, ProviderError>> {
            Box::pin(async {
                Ok(ExecuteResult {
                    changes: 0,
                    last_insert_rowid: None,
                })
            })
        }
        fn execute_script(
            &self,
            _db: u64,
            _sql: String,
        ) -> BoxFuture<Result<Vec<ExecuteResult>, ProviderError>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn execute_many(
            &self,
            _db: u64,
            _sql: String,
            _params: Vec<DbParams>,
        ) -> BoxFuture<Result<ExecuteResult, ProviderError>> {
            Box::pin(async {
                Ok(ExecuteResult {
                    changes: 0,
                    last_insert_rowid: None,
                })
            })
        }

        fn cancel(&self, _db: u64) -> BoxFuture<Result<(), ProviderError>> {
            Box::pin(async { Ok(()) })
        }

        fn close(&self, _db: u64) -> BoxFuture<Result<(), ProviderError>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[test]
    fn embedded_db_is_object_safe() {
        let db: &dyn EmbeddedDb = &NoDb;
        drop(db.close(1));
    }
}
