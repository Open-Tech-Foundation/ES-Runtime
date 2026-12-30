//! Reference implementations of the [provider traits](es_runtime_providers),
//! plus a standalone [`Driver`] (ARCHITECTURE.md §2/§5, DECISIONS.md D5).
//!
//! This is the **only** crate that owns a real loop, a real clock, and real OS
//! entropy. It is what the binaries wire up, and what the tests use; a caller
//! supplies its own providers instead. Two families live here:
//!
//! - **Production** ([`SystemClock`], [`OsEntropy`], [`TokioTimers`],
//!   [`TokioTaskSpawner`]) — backed by the OS and tokio.
//! - **Deterministic** ([`testing`]) — seeded/manual providers that make runs
//!   reproducible (DECISIONS.md D5), for tests only.
//!
//! [`Driver`] ties a [`Runtime`](es_runtime::Runtime) to a clock and a
//! timer source and advances it to quiescence on tokio — the concrete loop the
//! `runtime` crate deliberately does not own (D4).

// `unsafe` is confined to `engine`, with one exception here: `dns::windows`,
// which reads Windows' DNS servers through `GetAdaptersAddresses` (DECISIONS
// D188). `deny` rather than `forbid` only so that one module can say so; no
// other module may.
#![deny(unsafe_code)]

mod accept_backoff;
mod broadcast;
mod checkout;
pub mod client;
mod clock;
mod console;
mod datagram;
mod db_stack;
mod dns;
mod driver;
mod entropy;
#[cfg(all(test, unix))]
mod escape_corpus;
mod esm_resolve;
mod host_allowlist;
mod jail;
mod listener;
mod modules;
#[cfg(test)]
mod mtls_tests;
mod net;
mod node_modules;
mod path_allowlist;
mod peer_limit;
mod ports;
mod prefixed;
mod process;
pub mod proxy;
mod refusal;
mod server_conn;
mod signals;
mod stdin;
mod system_command;
mod system_db;
mod system_fs;
mod system_http;
mod system_net;
mod system_sync_fs;
mod system_websocket;
mod task;
mod telemetry;
mod timers;
mod tls;
mod tls_facts;
mod tls_profile;
#[cfg(test)]
mod trace_capture;
mod trust;
mod worker;

/// A WebSocket for the host's own uses (esdev's HMR channel, inspector and
/// WebDriver BiDi client), on `otf-http-ws`, as the runtime's own are.
pub mod websocket {
    pub use otf_http_ws::{Limits, Message, Role, WebSocket, accept_key};

    /// Opens a WebSocket to `url` over `stream`, already connected to its host.
    ///
    /// # Errors
    ///
    /// When `url` is not a WebSocket URL, or the server refuses the handshake.
    pub async fn connect<S>(stream: S, url: &str) -> Result<WebSocket<S>, String>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let parsed = url::Url::parse(url).map_err(|e| format!("{url}: {e}"))?;
        let target = crate::client::target(&parsed).map_err(|e| e.to_string())?;
        otf_http_client::open_websocket(stream, otf_http_client::WebSocketRequest::new(target))
            .await
            .map(|opened| opened.socket)
            .map_err(|e| e.to_string())
    }
}

/// The DNS response reader, for `fuzz/` only (DECISIONS D188).
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub fn fuzz_dns_response(bytes: &[u8]) {
    dns::wire::fuzz(bytes);
}

pub mod path;
pub mod testing;

pub use broadcast::ProcessBroadcastHub;
pub use clock::SystemClock;
pub use console::{NullConsole, TracingConsole};
pub use db_stack::builder as runtime_builder;
pub use driver::{DriveFailure, Driver};
pub use entropy::OsEntropy;
pub use esm_resolve::ExtraConditions;
pub use host_allowlist::HostAllowlist;
pub use jail::Jail;
pub use modules::{DenyModuleLoader, FsModuleLoader, ModuleFiles, is_module_file};
pub use net::{HttpTransport, NoNetTransport};
pub use node_modules::{LinkedPackages, NodeModuleLoader, is_node_builtin};
pub use path_allowlist::PathAllowlist;
pub use ports::ProcessPortHub;
pub use process::SystemProcess;
pub use proxy::{Proxies, ProxyServer};
pub use signals::{ManualSignals, SystemSignals};
pub use stdin::restore_terminal;
pub use system_command::{SystemCommands, kill_children};
pub use system_db::SystemEmbeddedDb;
pub use system_fs::SystemFileSystem;
pub use system_http::SystemHttpServer;
pub use system_net::SystemNet;
pub use system_sync_fs::SystemSyncFileSystem;
pub use system_websocket::SystemWebSocket;
pub use task::TokioTaskSpawner;
pub use telemetry::OtlpHttpSink;
pub use timers::TokioTimers;
pub use tls_profile::{TlsProfile, parse_tls_profile, set_tls_profile};
pub use trust::{TrustSource, TrustStore};
pub use worker::{
    IsolatePool, IsolateProcess, ThreadWorkerHost, WorkerProcess, WorkerRuntimeFactory,
};
