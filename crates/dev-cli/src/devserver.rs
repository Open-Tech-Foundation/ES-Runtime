//! The endpoint `esdev start` binds: the reload stream, and — for a stack with
//! no server of its own — the files.
//!
//! # Why esdev serves anything at all
//!
//! It nearly does not. For a fullstack or backend project the server is the
//! **application's**: `esdev start` builds it and runs it, the same file that
//! runs in production, and what is bound here is one endpoint carrying one
//! message. That is the shape to keep — the thing serving your app in
//! development should be the thing serving it in production.
//!
//! A frontend-only project has no server to be that, and telling somebody to
//! write one before they can look at their page is not parity with any tool
//! they have used. So when there is no target to run, this serves the output
//! directory: `GET` and `HEAD`, files, an SPA fallback, and the HTTP file
//! semantics a browser leans on — validators and revalidation (`ETag`,
//! `Last-Modified`, `304`), single and multiple ranges (`206`, `416`) — so a
//! preview answers about the build rather than about itself. No module graph,
//! no transform, no middleware — those would be a second, different way to run
//! the app, which is what this design is arranged to avoid.
//!
//! Dev and preview only: production static traffic belongs on a CDN or a
//! proxy with real hardening, and nothing here — loopback-bound, unlogged,
//! unmetered — pretends otherwise.
//!
//! # The update channel
//!
//! `GET /@esdev/hmr` is a **WebSocket** carrying successful rebuild updates and
//! the current build failure, if there is one. It is esdev's rather than the
//! application's, so no template carries dev-only code. It accepts a page from
//! any port, because the page it talks to is usually on the application's port
//! rather than this one — but only from a name [`AllowedHosts`] admits (D257).
//!
//! # Which names it answers to
//!
//! Every request is checked against [`AllowedHosts`] before anything else:
//! loopback keeps other machines out, but not a page in the developer's own
//! browser whose name re-resolves to `127.0.0.1` (DNS rebinding).
//!
//! ## Why a WebSocket and not the event stream it used to be
//!
//! Only one of these reasons is about today, and it is the weakest: what a
//! rebuild has to say is `reload`, which fits in a line of `text/event-stream`
//! perfectly well. The other two are about what this channel is being built to
//! carry.
//!
//! **A hot update is a module's source**, which is multi-line JavaScript. SSE is
//! a line protocol, so every patch would have to be JSON-escaped or split across
//! `data:` lines — a re-encoding on the hot path, for ever, to fit a shape the
//! payload does not have.
//!
//! **And SSE runs out of connections.** HTTP/1.1 caps a browser at roughly six
//! per origin and a stream holds one open for as long as the page is; the
//! seventh tab of your own app simply stops hot updating, with nothing anywhere
//! saying why. A silent failure a developer would reasonably blame on their own
//! code is not a thing to build a foundation on.
//!
//! What SSE gave up in exchange is real: `EventSource` reconnects on its own,
//! and a dev server restarts constantly. That is bought back by hand, in the
//! client below — the one part of this worth reading twice.
//!
//! The handshake and framing cost nothing here: `--inspect` already speaks
//! WebSocket in its server role, in this binary, on this accept loop
//! ([`crate::inspect`]).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use es_runtime_default_providers::websocket::{Limits, Message, Role, WebSocket, accept_key};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::broadcast;

use crate::inspect::{read_head, request_path};

/// The path the injected script connects to.
pub const HMR_PATH: &str = "/@esdev/hmr";

/// What the dev server tells a page after a build.
///
/// An enum with one variant today, and that is the point of it being an enum:
/// the transport, the client's dispatch and the broadcast channel are all
/// already shaped for a message that says *what* changed, so the CSS swap and
/// the module patch are new variants rather than a new protocol.
#[derive(Clone, Debug)]
pub enum Update {
    /// A hot update: the page walks its own graph from `changed_ids` to decide
    /// what to re-run, and asks on this channel for the code it lacks — or
    /// reloads itself if nothing on the way up accepted the change.
    Patch {
        /// The modules that changed.
        changed_ids: Vec<String>,
        /// Every module whose earlier code is out of date.
        stale_ids: Vec<String>,
        /// The update's number. A page that sees one skipped knows it missed
        /// an update, and asks for that too.
        generation: u32,
    },
    /// Only stylesheets changed. The page keeps everything it has — scroll
    /// position, an open dialog, whatever was typed into a form — and fetches
    /// its stylesheets again.
    Css,
    /// Nothing finer-grained is available: load the page again.
    Reload,
    /// The build failed. The page shows it rather than sitting on the last
    /// good build in silence; the next patch, swap or reload clears it.
    Error {
        /// The failure as the terminal prints it, without colour.
        message: String,
    },
    /// A server the loop runs reported an unhandled error or crashed (D207).
    /// Shown like a build failure, under its own heading, and cleared by the
    /// next update; not replayed to pages that connect later, since the
    /// request it belonged to is over.
    ServerError {
        /// Which server, when the loop runs more than one (D208).
        server: Option<String>,
        /// The report as the server printed it, without colour.
        message: String,
    },
    /// A named event for the page's `import.meta.hot.on(name, cb)` listeners
    /// — `esdev:server-update` after a restart (D219). Changes nothing on its
    /// own: what it means is the listener's.
    Event {
        /// The event's name.
        name: String,
        /// Its payload, already JSON.
        data: String,
    },
}

impl Update {
    /// The message as it goes over the wire.
    ///
    /// Written by hand rather than derived: it is two fields on the far side of
    /// a socket from a `JSON.parse` in a string literal, and a serde dependency
    /// for that would be a dependency for a brace.
    fn as_message(&self) -> String {
        match self {
            Self::Patch {
                changed_ids,
                stale_ids,
                generation,
            } => {
                // Ids come from module paths, which can hold a quote or a
                // backslash on a filesystem that allows one, so they are
                // escaped rather than trusted.
                let list = |ids: &[String]| {
                    ids.iter()
                        .map(|id| format!("\"{}\"", escape_json(id)))
                        .collect::<Vec<_>>()
                        .join(",")
                };
                format!(
                    "{{\"type\":\"patch\",\"gen\":{generation},\"changedIds\":[{}],\"staleIds\":[{}]}}",
                    list(changed_ids),
                    list(stale_ids)
                )
            }
            Self::Css => "{\"type\":\"css\"}".to_string(),
            Self::Reload => "{\"type\":\"reload\"}".to_string(),
            Self::Error { message } => {
                format!(
                    "{{\"type\":\"error\",\"message\":\"{}\"}}",
                    escape_json(message)
                )
            }
            Self::ServerError { server, message } => {
                let title = match server {
                    Some(name) => format!("Server error: {name}"),
                    None => "Server error".to_string(),
                };
                format!(
                    "{{\"type\":\"error\",\"title\":\"{}\",\"message\":\"{}\"}}",
                    escape_json(&title),
                    escape_json(message)
                )
            }
            Self::Event { name, data } => format!(
                "{{\"type\":\"event\",\"name\":\"{}\",\"data\":{data}}}",
                escape_json(name)
            ),
        }
    }
}

/// What the endpoint serves.
pub struct DevServer {
    /// The directory to serve files from, when there is no application server
    /// doing it.
    pub serve: Option<PathBuf>,
    /// Told after every successful rebuild.
    pub reload: broadcast::Sender<Update>,
    /// The current build failure, replayed to pages that connect after it.
    pub error: tokio::sync::watch::Sender<Option<String>>,
    /// Path prefixes forwarded to another server (`dev.server.proxy`, D150),
    /// longest first. Asked after esdev's own paths and before the files.
    pub proxy: Vec<crate::proxy::Rule>,
    /// What an `https` proxy target is verified against (D197).
    pub trust: es_runtime_default_providers::TrustStore,
    /// What a request for a file that is not there gets.
    pub miss: Miss,
    /// Whether the first build has finished, worked or not. The endpoint is
    /// bound before it, so a port that is taken fails at once; a request that
    /// arrives in between waits for it rather than meeting a 404 for a page
    /// that is about to exist.
    pub built: tokio::sync::watch::Receiver<bool>,
    /// The path the site is served under, with a slash at both ends (D300).
    pub base: String,
    /// The names this endpoint answers to (D257).
    pub hosts: AllowedHosts,
}

/// The names esdev's listeners answer to, and the pages its update channel
/// talks to (D257): `localhost`, names under `.localhost`, IP literals, and
/// what `dev.allowedHosts` adds — an exact name, or `.name` for the name and
/// every name under it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AllowedHosts {
    /// From `dev.allowedHosts`, lower-cased.
    extra: Vec<String>,
}

impl AllowedHosts {
    /// The defaults plus `extra`, as `dev.allowedHosts` spells them.
    pub fn new(extra: &[String]) -> AllowedHosts {
        AllowedHosts {
            extra: extra.iter().map(|name| name.to_ascii_lowercase()).collect(),
        }
    }

    /// Whether a `Host` value (`name[:port]`, `[v6][:port]`) is admitted.
    pub fn admits_authority(&self, authority: &str) -> bool {
        let name = match authority.strip_prefix('[') {
            Some(rest) => {
                return match rest.split_once(']') {
                    Some((v6, after)) if after.is_empty() || after.starts_with(':') => {
                        v6.parse::<std::net::Ipv6Addr>().is_ok()
                    }
                    _ => false,
                };
            }
            None => authority
                .rsplit_once(':')
                .map_or(authority, |(name, _port)| name),
        };
        self.admits_name(name)
    }

    /// Whether a host name, without a port, is admitted.
    fn admits_name(&self, name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        let name = name.strip_suffix('.').unwrap_or(&name);
        if name.is_empty() {
            return false;
        }
        if name == "localhost"
            || name.ends_with(".localhost")
            || name.parse::<std::net::Ipv4Addr>().is_ok()
        {
            return true;
        }
        self.extra
            .iter()
            .any(|entry| match entry.strip_prefix('.') {
                Some(domain) => name == domain || name.ends_with(entry.as_str()),
                None => name == entry,
            })
    }

    /// Whether an `Origin` may use the update channel: an `http`/`https` page
    /// on an admitted name, on any port. `null` and other schemes are not.
    pub fn admits_origin(&self, origin: &str) -> bool {
        let Some(authority) = origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"))
        else {
            return false;
        };
        !authority.contains(['/', '@']) && self.admits_authority(authority)
    }
}

/// What a request for a missing file is answered with (D154).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Miss {
    /// A single-page app: a path that looks like a route (no extension) gets
    /// `index.html`, so a reload reaches the router in the bundle. Anything
    /// else is a plain 404. The dev loop's answer, and `esdev preview --spa`'s.
    Spa,
    /// A static site: every miss is a 404, with the site's own top-level
    /// `404.html` as the body when it ships one. `esdev preview`'s default,
    /// because it is what a static host does.
    Static,
}

/// Accepts connections until the process ends.
pub async fn serve(listener: std::net::TcpListener, server: std::sync::Arc<DevServer>) {
    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
        return;
    };
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        // Each connection on its own task. The reload stream is held open for
        // as long as the page is, so anything sharing this task with it would
        // wait for the developer to close their browser.
        tokio::spawn(handle(stream, server.clone()));
    }
}

/// Serves one connection.
async fn handle(mut stream: TcpStream, server: std::sync::Arc<DevServer>) {
    let Some(head) = read_head(&mut stream).await else {
        return;
    };
    // Before anything is served or forwarded: a name the developer did not
    // reach this by is a page that rebound its own (D257).
    let host = crate::inspect::header(&head, "host").unwrap_or("");
    if !server.hosts.admits_authority(host) {
        let head_only = matches!(crate::inspect::request_method(&head), Some("HEAD"));
        let message = format!(
            "esdev does not answer to the name \"{host}\". It answers to localhost, \
             names under .localhost, IP addresses, and the names in `dev.allowedHosts` \
             in esdev.json — add this one there if you reach the project by it."
        );
        respond_error(&mut stream, "403 Forbidden", &message, head_only, &[]).await;
        return;
    }
    let Some(target) = request_path(&head) else {
        return;
    };
    // The query string belongs to the page, not to the file it names.
    let target_path = target.split(['?', '#']).next().unwrap_or("/");
    let Some(path) = decode_path(target_path) else {
        let head_only = matches!(crate::inspect::request_method(&head), Some("HEAD"));
        respond_error(&mut stream, "400 Bad Request", "bad path", head_only, &[]).await;
        return;
    };

    if path == HMR_PATH {
        // The handshake is a GET-only upgrade (RFC 6455 §4.1: the method
        // MUST be GET), so only GET reaches the upgrader: a HEAD is
        // answered like any error here — headers, no body — and anything
        // else is refused rather than upgraded.
        // A WebSocket is not subject to CORS: any page may open one, and says
        // which page it is. Only one on an admitted name is told about builds.
        if let Some(origin) = crate::inspect::header(&head, "origin")
            && !server.hosts.admits_origin(origin)
        {
            respond_error(
                &mut stream,
                "403 Forbidden",
                "esdev's update channel answers pages on localhost, IP addresses \
                 and the names in `dev.allowedHosts`.",
                false,
                &[],
            )
            .await;
            return;
        }
        match crate::inspect::request_method(&head) {
            Some("GET") => {
                // Before subscribing: an update published in between is then
                // heard twice, not missed.
                let output = crate::build::published_output();
                updates(
                    stream,
                    &head,
                    server.reload.subscribe(),
                    server.error.subscribe(),
                    output,
                )
                .await;
                return;
            }
            Some("HEAD") => {
                respond_error(
                    &mut stream,
                    "426 Upgrade Required",
                    "esdev's update channel is a WebSocket.",
                    true,
                    // A 426 names the protocol it wants: required, not
                    // courtesy.
                    &[("Upgrade", "websocket")],
                )
                .await;
                return;
            }
            _ => {
                respond_error(
                    &mut stream,
                    "405 Method Not Allowed",
                    "esdev's update channel is a WebSocket.",
                    false,
                    &[("Allow", "GET, HEAD")],
                )
                .await;
                return;
            }
        }
    }
    // Matched on the path as the page wrote it, which is what the prefix in
    // esdev.json was written against, and forwarded with its query.
    if let Some(rule) = crate::proxy::matching(&server.proxy, target_path) {
        crate::proxy::forward(stream, &head, rule, &server.trust).await;
        return;
    }
    // Errors below honour HEAD like everything else: the same headers a GET
    // would name, no body bytes.
    let head_only = matches!(crate::inspect::request_method(&head), Some("HEAD"));
    let Some(root) = &server.serve else {
        respond_error(
            &mut stream,
            "404 Not Found",
            "esdev serves only the reload stream here: this project has a server of its own.",
            head_only,
            &[],
        )
        .await;
        return;
    };
    // Not before the first build: until it finishes there is nothing to
    // serve, and a 404 now would be a page that loads a moment later.
    let mut built = server.built.clone();
    let _ = built.wait_for(|done| *done).await;
    // The build that failed, if the last one did: a page that has nothing
    // built to load is shown the failure instead of a blank miss.
    let failure = server.error.borrow().clone();
    let failed = failure.as_deref().map(|message| Failed { message });
    // Under its base a site has no other paths, as on the host it is deployed
    // to; the base without its slash, and the root, lead to it.
    let path = match path.strip_prefix(server.base.trim_end_matches('/')) {
        Some(within) if within.starts_with('/') => within,
        _ if path == "/" || format!("{path}/") == server.base => {
            respond_error(
                &mut stream,
                "302 Found",
                "",
                head_only,
                &[("Location", &server.base)],
            )
            .await;
            return;
        }
        _ => {
            respond_error(
                &mut stream,
                "404 Not Found",
                &format!("this site is served under {}", server.base),
                head_only,
                &[],
            )
            .await;
            return;
        }
    };
    serve_file(&mut stream, root, path, &head, server.miss, failed).await;
}

/// The dev loop's last build failed with `message`.
#[derive(Clone, Copy)]
struct Failed<'a> {
    message: &'a str,
}

/// An error answer: `text/plain` with the length a GET would carry, and no
/// body on a HEAD. `no-store` throughout: a cached 404 outlives the rebuild
/// that creates the file.
async fn respond_error(
    stream: &mut TcpStream,
    status: &str,
    message: &str,
    head_only: bool,
    extra: &[(&str, &str)],
) {
    let mut headers = vec![
        (
            "Content-Type".to_string(),
            "text/plain; charset=utf-8".to_string(),
        ),
        ("Content-Length".to_string(), message.len().to_string()),
        ("Cache-Control".to_string(), "no-store".to_string()),
    ];
    for (name, value) in extra {
        headers.push((name.to_string(), value.to_string()));
    }
    let body = (!head_only).then_some(message.as_bytes());
    let _ = respond_static(stream, status, &headers, body).await;
}

/// Holds the connection open, writing an event per rebuild.
async fn updates(
    mut stream: TcpStream,
    head: &str,
    mut reload: broadcast::Receiver<Update>,
    mut error: tokio::sync::watch::Receiver<Option<String>>,
    output: (u32, u32),
) {
    // Not an upgrade, so not this endpoint. Answered rather than dropped: this
    // is the URL somebody reaches for when they want to know whether the dev
    // server is up, and a closed connection tells them nothing.
    let Some(key) = crate::inspect::websocket_key(head) else {
        respond_error(
            &mut stream,
            "426 Upgrade Required",
            "esdev's update channel is a WebSocket.",
            false,
            &[("Upgrade", "websocket")],
        )
        .await;
        return;
    };

    let accept = accept_key(key.as_bytes());
    let handshake = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    if stream.write_all(handshake.as_bytes()).await.is_err() {
        return;
    }
    let mut socket = WebSocket::new(stream, Vec::new(), Role::Server, Limits::default());

    // A page may connect after the failed build (or reconnect while the error
    // is still current). Read the state after subscribing so a concurrent
    // transition is either represented here or wakes the select below.
    let current_error = { error.borrow_and_update().clone() };
    if let Some(message) = current_error
        && socket
            .send(Message::Text(Update::Error { message }.as_message().into()))
            .await
            .is_err()
    {
        return;
    }

    // Which output the page has loaded, which it cannot tell by itself. After a
    // dropped connection it is how the page finds out what it missed.
    let (epoch, generation) = output;
    if socket
        .send(Message::Text(
            format!("{{\"type\":\"hello\",\"epoch\":{epoch},\"gen\":{generation}}}").into(),
        ))
        .await
        .is_err()
    {
        return;
    }

    loop {
        tokio::select! {
            changed = error.changed() => {
                if changed.is_err() {
                    return;
                }
                let current_error = { error.borrow_and_update().clone() };
                if let Some(message) = current_error
                    && socket.send(Message::Text(Update::Error { message }.as_message().into())).await.is_err()
                {
                    return;
                }
            }
            update = reload.recv() => {
                let message = match update {
                    Ok(update) => update,
                    // The page missed a rebuild, or several. Whatever they were,
                    // the state it is in now is stale, and the answer that is
                    // correct for every combination is to start over.
                    Err(broadcast::error::RecvError::Lagged(_)) => Update::Reload,
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                if socket.send(Message::Text(message.as_message().into())).await.is_err() {
                    return;
                }
            }
            // A page asks for the code an update needs. Reading is also what
            // sends a pong and notices a close.
            frame = socket.recv() => match frame {
                Some(Ok(Message::Close { .. })) | None | Some(Err(_)) => return,
                Some(Ok(Message::Text(text))) => {
                    hear_reload(&text);
                    if let Some(answer) = answer_pull(&text).await
                        && socket.send(Message::Text(answer.into())).await.is_err()
                    {
                        return;
                    }
                }
                Some(Ok(_)) => {}
            },
        }
    }
}

/// Says on the terminal that a page reloaded rather than take a hot update, and
/// why: `{"type":"reloading","why":…}`. Only the page knows, since it is the page
/// that walks its modules for one that accepts the change (D297). Said once for
/// each update, however many tabs are open.
fn hear_reload(text: &str) {
    static SAID: std::sync::Mutex<Option<(u32, u32)>> = std::sync::Mutex::new(None);
    let Some(why) = reload_reason(text) else {
        return;
    };
    let output = crate::build::published_output();
    let mut said = SAID
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if said.replace(output) != Some(output) {
        eprintln!("  the page reloaded: {why}");
    }
}

/// The reason in a page's `reloading` message, fit to print: one short line,
/// with nothing a terminal would act on.
fn reload_reason(text: &str) -> Option<String> {
    let message: serde_json::Value = serde_json::from_str(text).ok()?;
    if message.get("type")?.as_str()? != "reloading" {
        return None;
    }
    let why: String = message
        .get("why")?
        .as_str()?
        .chars()
        .take_while(|c| *c != '\n')
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    Some(if why.is_empty() {
        "it could not take the update".to_string()
    } else {
        why
    })
}

/// The answer to `{"type":"pull","id":…,"query":…}`, or `None` for a message
/// that is not one.
async fn answer_pull(text: &str) -> Option<String> {
    let message: serde_json::Value = serde_json::from_str(text).ok()?;
    if message.get("type")?.as_str()? != "pull" {
        return None;
    }
    let id = message.get("id")?.as_u64()?;
    let answer = match crate::build::pull(message.get("query")?.as_str()?).await {
        // From the page's own origin: see `crate::build::pull`.
        Ok(crate::build::Pulled::Patch(name)) => {
            format!("\"url\":\"/{}/{name}\"", crate::html::ASSET_DIR)
        }
        Ok(crate::build::Pulled::Reload(reason)) => {
            format!("\"reload\":\"{}\"", escape_json(&reason))
        }
        Err(why) => format!("\"error\":\"{}\"", escape_json(&strip_ansi(&why))),
    };
    Some(format!("{{\"type\":\"pulled\",\"id\":{id},{answer}}}"))
}

/// Answers a file request, falling back to `index.html` the way a single-page
/// app needs, and honouring validators and ranges the way a browser expects.
///
/// Routing settles paths rather than trusting them: the root once per
/// request, then each candidate path once (one more for a directory's
/// `index.html`, one more for the SPA fallback). Each candidate costs a
/// canonicalization for containment plus a kind metadata — the kind must
/// come from metadata because opening a directory fails on Windows — and
/// the surviving candidate costs one open whose metadata feeds the
/// validators. Every body then streams off that handle in fixed 64 KiB
/// chunks: full, single-range and multi-range alike, so no request ever
/// holds a file (or a span of one) in memory whole. The conditionals and
/// ranges parse the head already in memory.
async fn serve_file(
    stream: &mut TcpStream,
    root: &Path,
    path: &str,
    head: &str,
    miss: Miss,
    failed: Option<Failed<'_>>,
) {
    let head_only = match crate::inspect::request_method(head) {
        Some("GET") => false,
        Some("HEAD") => true,
        _ => {
            // HEAD passes the gate above, so this arm is unreachable on
            // one — `false` is what `head_only` would be here.
            respond_error(
                stream,
                "405 Method Not Allowed",
                "this server serves files",
                false,
                &[("Allow", "GET, HEAD")],
            )
            .await;
            return;
        }
    };
    let Some(relative) = safe_path(path) else {
        respond_error(stream, "400 Bad Request", "bad path", head_only, &[]).await;
        return;
    };
    let file = root.join(&relative);
    // The served root, settled once: every resolution below is checked
    // against this. `None` when the root itself is unreachable, in which
    // case nothing under it resolves either.
    let canonical_root = es_runtime_default_providers::path::canonicalize(root).ok();
    // `symlink_metadata` only reveals a link at the final component, while a
    // link in any parent (`linkdir -> /etc`, asking for `/linkdir/passwd`)
    // is followed silently — so the check cannot be "is this a link", it has
    // to be "is this path, fully settled, still inside". The root is settled
    // once per request; each candidate path is settled once more (see the
    // call count note on `serve_file`).
    // Moved by value a few times per request against syscalls that cost a
    // thousand times more; boxing it would buy nothing measurable.
    #[allow(clippy::large_enum_variant)]
    enum Resolved {
        /// Ready to answer: the path as requested (which names the MIME
        /// type), the one open handle, and that handle's metadata — so
        /// length, validators and every byte below are always one version.
        File {
            logical: PathBuf,
            file: std::fs::File,
            meta: std::fs::Metadata,
        },
        /// A path settling outside the served directory.
        Outside,
        /// Nothing to serve here.
        Missing,
    }
    fn resolve(canonical_root: Option<&Path>, logical: PathBuf) -> Resolved {
        let contained =
            |canonical: &Path| canonical_root.is_none_or(|root| canonical.starts_with(root));
        let Ok(canonical) = es_runtime_default_providers::path::canonicalize(&logical) else {
            return Resolved::Missing;
        };
        if !contained(&canonical) {
            return Resolved::Outside;
        }
        // The kind comes from metadata, never from opening: opening a
        // directory fails on Windows (CreateFileW without directory flags),
        // so a dir must be recognised before any handle exists. This
        // metadata answers routing only — length, mtime and bytes all come
        // from the handle below, so the single-version guarantee holds.
        let Ok(kind) = std::fs::metadata(&canonical) else {
            return Resolved::Missing;
        };
        // The kind decides before any handle exists. Opening a directory
        // fails on Windows, and opening a FIFO blocks until a writer
        // arrives — either one turns the request into a failure or a hung
        // connection, so only regular files reach `File::open`. The index
        // target gets its own kind check: a directory entry can name
        // anything, FIFO included. Kind metadata answers routing only —
        // length, mtime and bytes all come from the handle below, so the
        // single-version guarantee holds.
        let (canonical, logical) = if kind.is_dir() {
            let index = logical.join("index.html");
            let Ok(settled) = es_runtime_default_providers::path::canonicalize(&index) else {
                return Resolved::Missing;
            };
            if !contained(&settled) {
                return Resolved::Outside;
            }
            match std::fs::metadata(&settled) {
                Ok(kind) if kind.is_file() => (settled, index),
                _ => return Resolved::Missing,
            }
        } else if kind.is_file() {
            (canonical, logical)
        } else {
            return Resolved::Missing;
        };
        let Ok(file) = std::fs::File::open(&canonical) else {
            return Resolved::Missing;
        };
        let Ok(meta) = file.metadata() else {
            return Resolved::Missing;
        };
        Resolved::File {
            logical,
            file,
            meta,
        }
    }
    let mut resolved = resolve(canonical_root.as_deref(), file);
    let missing = !matches!(&resolved, Resolved::File { meta, .. } if meta.is_file())
        && !matches!(resolved, Resolved::Outside);
    // **A page with nothing built to load shows why.** After a failed build a
    // route has no document — none was ever written, or the target that
    // writes it is the one failing — and a blank 404 on every route sends the
    // developer looking for a routing bug. A page request gets the failure,
    // and a client that reloads once a build succeeds. A missing asset is
    // still a plain 404: an image or a script answered with HTML helps no one.
    if missing
        && let Some(failed) = failed
        && Path::new(path)
            .extension()
            .is_none_or(|extension| extension == "html")
    {
        respond_build_failed(stream, head_only, failed).await;
        return;
    }
    match miss {
        // **A static site's own 404.html is its answer to a miss**, with the
        // status it is named for — what GitHub Pages, Cloudflare Pages and
        // `serve` all do with the file.
        Miss::Static => {
            if missing
                && let Resolved::File { file, meta, .. } =
                    resolve(canonical_root.as_deref(), root.join("404.html"))
            {
                respond_not_found_page(stream, head_only, file, &meta).await;
                return;
            }
        }
        // **The fallback is what makes client-side routing work.** A reload on
        // /about asks for a file nobody wrote; the app's router is in the bundle
        // index.html loads. It applies only to paths that look like routes — a
        // missing .js answered with HTML is a syntax error three steps from its
        // cause, and a missing image should be a missing image.
        Miss::Spa => {
            if missing && Path::new(path).extension().is_none() {
                resolved = resolve(canonical_root.as_deref(), root.join("index.html"));
            }
        }
    }
    match resolved {
        Resolved::Outside => {
            respond_error(
                stream,
                "403 Forbidden",
                "outside the served directory",
                head_only,
                &[],
            )
            .await;
        }
        Resolved::Missing => {
            respond_error(
                stream,
                "404 Not Found",
                &format!("no {path} here"),
                head_only,
                &[],
            )
            .await;
        }
        Resolved::File { meta, .. } if !meta.is_file() => {
            respond_error(
                stream,
                "404 Not Found",
                &format!("no {path} here"),
                head_only,
                &[],
            )
            .await;
        }
        Resolved::File {
            logical,
            file,
            meta,
        } => {
            serve_resolved(stream, head, head_only, file, &meta, &logical).await;
        }
    }
}

/// The page for a request that has nothing built to load because the build
/// failed: the failure as text, readable with scripts off, and a client on the
/// update channel that shows the next failure in its place and reloads on any
/// other message — the build that works.
///
/// `500`, as Vite answers a page it could not transform. `no-store`, so the
/// working page is fetched once there is one.
async fn respond_build_failed(stream: &mut TcpStream, head_only: bool, failed: Failed<'_>) {
    let body = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <title>Build failed</title>\n\
         <style>body{{margin:0;background:#180404;color:#ffd9d9;font:14px/1.5 monospace}}\
         main{{padding:24px}}h1{{font-size:14px;margin:0 0 12px}}\
         pre{{margin:0;white-space:pre-wrap;word-break:break-word}}</style>\n\
         </head>\n<body>\n<main>\n<h1>Build failed &#8212; fix and save</h1>\n\
         <pre id=\"__esdev_err_pre\">{message}</pre>\n</main>\n\
         <script>(function(){{var wait=250;function open(){{\
         var s=new WebSocket((location.protocol===\"https:\"?\"wss://\":\"ws://\")+location.host+\"{path}\");\
         s.onopen=function(){{wait=250;}};\
         s.onmessage=function(e){{var m;try{{m=JSON.parse(e.data);}}catch(_){{return;}}\
         if(m.type===\"error\"){{document.getElementById(\"__esdev_err_pre\").textContent=m.message||\"\";return;}}\
         location.reload();}};\
         s.onclose=function(){{setTimeout(open,wait);wait=Math.min(wait*2,5000);}};\
         s.onerror=function(){{s.close();}};}}open();}})();</script>\n\
         </body>\n</html>\n",
        message = escape_html(failed.message),
        path = HMR_PATH,
    );
    let head = format!(
        "HTTP/1.1 500 Internal Server Error\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    if !head_only {
        let _ = stream.write_all(body.as_bytes()).await;
    }
    let _ = stream.flush().await;
}

/// Text as HTML character data: the five characters that could end it early
/// or start markup. A build error quotes source code, and source code is
/// exactly where `<script>` appears.
fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// The site's own `404.html`, with the status it is named for.
///
/// No validators and no ranges: they describe a resource, and a miss is not
/// one. `no-store` for the reason [`respond_error`] gives — the page that
/// is missing now may be the next build's.
async fn respond_not_found_page(
    stream: &mut TcpStream,
    head_only: bool,
    mut file: std::fs::File,
    meta: &std::fs::Metadata,
) {
    let len = meta.len();
    let headers = vec![
        (
            "Content-Type".to_string(),
            "text/html; charset=utf-8".to_string(),
        ),
        ("Content-Length".to_string(), len.to_string()),
        ("Cache-Control".to_string(), "no-store".to_string()),
    ];
    if head_only {
        let _ = respond_static(stream, "404 Not Found", &headers, None).await;
        return;
    }
    if write_head(stream, "404 Not Found", &headers).await.is_err() {
        return;
    }
    if len > 0
        && copy_span(
            &mut file,
            crate::static_serve::Span {
                start: 0,
                end: len - 1,
            },
            stream,
        )
        .await
        .is_err()
    {
        return;
    }
    let _ = stream.flush().await;
}

/// Whether `path` is a content-hashed build asset: in `assets/`, named
/// `<stem>-<8 hex>.<ext>` — the one shape every hashed name a build writes has
/// (`html::hashed_name`, and the bundler's chunks).
fn is_content_hashed(path: &Path) -> bool {
    let in_assets = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|dir| dir == crate::html::ASSET_DIR);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    in_assets
        && stem.rsplit_once('-').is_some_and(|(name, hash)| {
            !name.is_empty() && hash.len() == 8 && hash.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

/// Serves a resolved file: validators, conditionals and ranges around the
/// read. Split from routing above so the two stay readable apart — one finds
/// and opens the file, the other answers for it.
///
/// The handle is taken by value and every byte below comes out of it, so the
/// length, the validators and the body cannot straddle a rebuild.
#[allow(clippy::too_many_arguments)]
async fn serve_resolved(
    stream: &mut TcpStream,
    head: &str,
    head_only: bool,
    mut file: std::fs::File,
    meta: &std::fs::Metadata,
    logical: &Path,
) {
    let len = meta.len();
    let mtime = meta.modified().ok();
    let mtime_secs = mtime.map(|t| {
        t.duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    });
    let tag = crate::static_serve::etag(len, mtime.unwrap_or(UNIX_EPOCH));
    // Typed by what was asked for, read from where it settled: an in-root
    // `app.js` pointing at a `.bin` is JavaScript to the browser that
    // asked for it.
    let content_type = content_type(logical).to_string();
    // `no-cache`: always revalidate, so a rebuild is never stale — but
    // revalidations still answer `304` instead of resending. A content-hashed
    // asset is the exception, cached for good: its name changes when its
    // bytes do, which is what a release build is shaped for and what
    // production serves it with. The dev loop hashes nothing, so this is
    // `esdev preview` serving a release build the way it will be served.
    let cache = if is_content_hashed(logical) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut headers = vec![
        ("ETag".to_string(), tag.clone()),
        ("Accept-Ranges".to_string(), "bytes".to_string()),
        ("Cache-Control".to_string(), cache.to_string()),
    ];
    if let Some(t) = mtime {
        headers.push((
            "Last-Modified".to_string(),
            crate::static_serve::last_modified(t),
        ));
    }
    match crate::static_serve::decide(head, len, &tag, mtime_secs) {
        crate::static_serve::Decision::NotModified => {
            let _ = respond_static(stream, "304 Not Modified", &headers, None).await;
        }
        crate::static_serve::Decision::Unsatisfiable => {
            headers.push(("Content-Range".to_string(), format!("bytes */{len}")));
            let _ = respond_static(
                stream,
                "416 Range Not Satisfiable",
                &headers,
                Some(b"".as_slice()),
            )
            .await;
        }
        crate::static_serve::Decision::Full => {
            headers.push(("Content-Type".to_string(), content_type));
            headers.push(("Content-Length".to_string(), len.to_string()));
            if head_only {
                let _ = respond_static(stream, "200 OK", &headers, None).await;
                return;
            }
            // Streamed like every other body: the head promises the length
            // from the handle's metadata, then the bytes follow in fixed
            // chunks — no request ever holds a whole file in memory.
            if write_head(stream, "200 OK", &headers).await.is_err() {
                return;
            }
            if len > 0
                && copy_span(
                    &mut file,
                    crate::static_serve::Span {
                        start: 0,
                        end: len - 1,
                    },
                    stream,
                )
                .await
                .is_err()
            {
                return;
            }
            let _ = stream.flush().await;
        }
        crate::static_serve::Decision::Single(span) => {
            headers.push(("Content-Type".to_string(), content_type));
            headers.push((
                "Content-Range".to_string(),
                format!("bytes {}-{}/{len}", span.start, span.end),
            ));
            headers.push(("Content-Length".to_string(), span.len().to_string()));
            if head_only {
                let _ = respond_static(stream, "206 Partial Content", &headers, None).await;
                return;
            }
            if write_head(stream, "206 Partial Content", &headers)
                .await
                .is_err()
            {
                return;
            }
            if copy_span(&mut file, span, stream).await.is_err() {
                return;
            }
            let _ = stream.flush().await;
        }
        crate::static_serve::Decision::Multi(spans) => {
            let boundary = crate::static_serve::boundary();
            // The length up front, arithmetically — it is what a `HEAD`
            // answers with, and what a `GET` streams exactly.
            let length = crate::static_serve::multipart_content_length(
                &boundary,
                &content_type,
                len,
                &spans,
            );
            headers.push((
                "Content-Type".to_string(),
                format!("multipart/byteranges; boundary={boundary}"),
            ));
            headers.push(("Content-Length".to_string(), length.to_string()));
            if head_only {
                let _ = respond_static(stream, "206 Partial Content", &headers, None).await;
                return;
            }
            // Streamed, never assembled: framing lines plus span bytes copied
            // in chunks off the one handle, so thirty-two duplicate
            // full-file ranges cost a 64 KiB buffer rather than tens of
            // gigabytes. Past the status line the only honest failure is a
            // closed connection, so errors end the body rather than
            // answering anything.
            if write_head(stream, "206 Partial Content", &headers)
                .await
                .is_err()
            {
                return;
            }
            let mut ok = true;
            for span in &spans {
                let head = crate::static_serve::part_head(&boundary, &content_type, len, *span);
                if stream.write_all(head.as_bytes()).await.is_err()
                    || copy_span(&mut file, *span, stream).await.is_err()
                    || stream.write_all(b"\r\n").await.is_err()
                {
                    ok = false;
                    break;
                }
            }
            if ok {
                let tail = format!("--{boundary}--\r\n");
                let _ = stream.write_all(tail.as_bytes()).await;
            }
            let _ = stream.flush().await;
        }
    }
}

/// A response with caller-chosen headers and an optional body.
///
/// [`respond`] stays for the fixed-shape text answers; this one is for file
/// responses, whose headers depend on the decision and whose `HEAD` answers
/// carry lengths without bodies. Callers name every header except `Date` —
/// the server has a clock, so HTTP wants it stamped on 2xx, 3xx and 4xx,
/// and stamping it here covers them all — including `Content-Length` when
/// there is one.
async fn respond_static(
    stream: &mut TcpStream,
    status: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
) -> std::io::Result<()> {
    write_head(stream, status, headers).await?;
    if let Some(body) = body {
        stream.write_all(body).await?;
    }
    stream.flush().await
}

/// The status line and headers, without the body: what a streamed response
/// writes before producing its bytes.
async fn write_head(
    stream: &mut TcpStream,
    status: &str,
    headers: &[(String, String)],
) -> std::io::Result<()> {
    let date = crate::static_serve::http_date(std::time::SystemTime::now());
    let mut head = format!("HTTP/1.1 {status}\r\nDate: {date}\r\n");
    for (name, value) in headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("Connection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).await
}

/// Copies one span onto the socket in chunks, off the shared handle.
///
/// The buffer is fixed at 64 KiB no matter how long the span: a full-file
/// body streams through it rather than landing in memory whole, and a
/// `<video>` seek never reads the bytes around its span. Sharing the handle
/// with every other read is what keeps the spans of one response on one
/// version of the file.
async fn copy_span(
    file: &mut std::fs::File,
    span: crate::static_serve::Span,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(span.start))?;
    let mut remaining = span.len();
    let mut buf = [0u8; 65536];
    while remaining > 0 {
        let n = remaining.min(65536) as usize;
        file.read_exact(&mut buf[..n])?;
        stream.write_all(&buf[..n]).await?;
        remaining -= n as u64;
    }
    Ok(())
}

/// The request path as a relative path, or `None` if it tries to leave the
/// directory being served.
///
/// A dev server binds loopback and serves a directory the developer chose, so
/// this is not the last line of anything — but `..` in a URL is never a
/// legitimate way to ask for a file, and a tool that followed one would be
/// handing out whatever the browser asked for.
fn safe_path(path: &str) -> Option<PathBuf> {
    let trimmed = path.trim_start_matches('/');
    if trimmed.is_empty() {
        return Some(PathBuf::from("index.html"));
    }
    let mut safe = PathBuf::new();
    for part in trimmed.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            part if part.contains('\\') => return None,
            part => safe.push(part),
        }
    }
    Some(safe)
}

/// Decodes one URL path before filesystem routing. `+` remains a plus (it is
/// not a space in a URL path), malformed escapes and invalid UTF-8 are refused.
/// Traversal is checked after decoding by [`safe_path`].
fn decode_path(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let high = *bytes.get(at + 1)?;
            let low = *bytes.get(at + 2)?;
            decoded.push((hex(high)? << 4) | hex(low)?);
            at += 3;
        } else {
            decoded.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// The `Content-Type` for a file, by extension — the runtime's table
/// (`es_runtime_common::mime`), so a file esdev serves in development is typed
/// as `new Response(file(path))` types it in production.
///
/// The default is `application/octet-stream`, which a browser downloads rather
/// than guesses at — the safe direction to be wrong in.
pub(crate) fn content_type(path: &Path) -> &'static str {
    es_runtime_common::mime::content_type(&path.to_string_lossy())
        .unwrap_or("application/octet-stream")
}

/// [`respond`] for a body that is not text.
pub(crate) async fn respond_bytes(
    stream: &mut TcpStream,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

/// The address the endpoint binds: loopback, always.
///
/// Not an option, and not for the reason `--inspect`'s is warned about rather
/// than refused. A debugger port is a way to run code in a process; this one
/// hands out files from a directory and says one word. What makes it loopback
/// is that it is *development*: it exists for the person at the keyboard, and a
/// build tool that puts a port on a coffee-shop network by default has made a
/// decision nobody asked it to make.
pub fn address(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

/// [`address`], or every interface when the developer opened it with
/// `esdev start --host` — for a phone on the same network, or a container
/// whose port is forwarded (D235). Asked for, never defaulted.
pub fn listen_address(open: bool, port: u16) -> SocketAddr {
    if open {
        SocketAddr::from(([0, 0, 0, 0], port))
    } else {
        address(port)
    }
}

/// A string, as a JSON string body.
///
/// The two characters that end a JSON string early, plus the control range that
/// is not allowed in one raw. Enough for module ids and a URL this code built —
/// and deliberately not a JSON library, for one field of one message.
fn escape_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Terminal escapes out of overlay text.
///
/// The server's stderr is usually a terminal, so diagnostics arrive painted —
/// and a painted string in the DOM reads as garbage around the message. Only
/// CSI sequences (`ESC [ params … final`: SGR colours and the reset this
/// codebase and its diagnostics emit); anything else passes through.
pub(crate) fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        // An escape: consume a CSI sequence, keep anything else as written
        // (a lone ESC is data, not paint, and dropping data corrupts).
        let mut clipped = String::from(c);
        let mut is_csi = false;
        for c in chars.by_ref() {
            clipped.push(c);
            if !is_csi {
                if c == '[' {
                    is_csi = true;
                } else {
                    break;
                }
                continue;
            }
            if ('@'..='~').contains(&c) {
                clipped.clear();
                break;
            }
        }
        out.push_str(&clipped);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::AllowedHosts;

    /// D257's defaults: the names a developer reaches a local server by.
    #[test]
    fn loopback_names_and_addresses_are_answered_by_default() {
        let hosts = AllowedHosts::default();
        for host in [
            "localhost",
            "localhost:5173",
            "LocalHost:5173",
            "app.localhost:5173",
            "localhost.:5173",
            "127.0.0.1:5173",
            "192.168.1.20:5173",
            "[::1]:5173",
            "[::1]",
        ] {
            assert!(hosts.admits_authority(host), "{host}");
        }
    }

    /// DNS rebinding: the attacker's own name, now resolving to loopback.
    #[test]
    fn a_rebound_name_is_refused() {
        let hosts = AllowedHosts::default();
        for host in [
            "",
            "evil.example",
            "evil.example:5173",
            "localhost.evil.example",
            "127.0.0.1.nip.io:5173",
            "evillocalhost:5173",
            "[::1]evil:5173",
            "[not-an-address]:5173",
        ] {
            assert!(!hosts.admits_authority(host), "{host}");
        }
    }

    #[test]
    fn dev_allowed_hosts_adds_exact_names_and_dotted_domains() {
        let hosts = AllowedHosts::new(&["myapp.test".into(), ".Tunnel.Example".into()]);
        for host in [
            "myapp.test:5173",
            "MYAPP.TEST",
            "tunnel.example",
            "a.tunnel.example:443",
            "a.b.tunnel.example",
        ] {
            assert!(hosts.admits_authority(host), "{host}");
        }
        for host in [
            "sub.myapp.test",
            "xmyapp.test",
            "eviltunnel.example",
            "tunnel.example.evil",
        ] {
            assert!(!hosts.admits_authority(host), "{host}");
        }
    }

    /// The update channel takes a page from any port on an admitted name, and
    /// nothing else a browser can say.
    #[test]
    fn an_origin_is_admitted_by_its_name_on_any_port() {
        let hosts = AllowedHosts::new(&["myapp.test".into()]);
        for origin in [
            "http://localhost:3000",
            "https://localhost",
            "http://127.0.0.1:5173",
            "http://[::1]:8080",
            "http://myapp.test:3000",
        ] {
            assert!(hosts.admits_origin(origin), "{origin}");
        }
        for origin in [
            "https://evil.example",
            "null",
            "file://",
            "chrome-extension://abc",
            "http://localhost@evil.example",
            "http://evil.example/localhost",
            "localhost:3000",
        ] {
            assert!(!hosts.admits_origin(origin), "{origin}");
        }
    }

    /// A content-hashed build asset is cached for good by `esdev preview`, as
    /// production would; anything else, the dev loop's unhashed output among
    /// it, is revalidated.
    #[test]
    fn a_content_hashed_asset_is_recognised_and_nothing_else_is() {
        for hashed in [
            "/srv/dist/assets/entry.client-90174a31.js",
            "assets/styles-dc947854.css",
            "/x/assets/icon-0a1b2c3d.svg",
        ] {
            assert!(is_content_hashed(Path::new(hashed)), "{hashed}");
        }
        for plain in [
            "/srv/.dev/dist/assets/entry.client.js",
            "/srv/dist/index.html",
            "/srv/dist/logo-deadbeef.png",
            "/srv/dist/assets/my-component.js",
            "/srv/dist/assets/-deadbeef.js",
            "/srv/dist/assets/x-DEADBEEZ.js",
        ] {
            assert!(!is_content_hashed(Path::new(plain)), "{plain}");
        }
    }

    /// esdev's listeners are loopback unless `--host` opens them, and then
    /// every interface — asked for, never defaulted (D235).
    #[test]
    fn listeners_are_loopback_unless_opened() {
        assert_eq!(
            listen_address(false, 5173),
            SocketAddr::from(([127, 0, 0, 1], 5173))
        );
        assert_eq!(
            listen_address(true, 5173),
            SocketAddr::from(([0, 0, 0, 0], 5173))
        );
        assert_eq!(listen_address(false, 5173), address(5173));
    }

    use super::*;

    #[test]
    fn an_error_update_carries_its_message_as_json() {
        let message = Update::Error {
            message: "target \"web\": boom \"quoted\"".to_string(),
        }
        .as_message();
        assert_eq!(
            message,
            r#"{"type":"error","message":"target \"web\": boom \"quoted\""}"#
        );
        // And it parses as the object the client reads.
        assert!(message.starts_with("{\"type\":\"error\","));
    }

    /// An event names itself and carries its payload as JSON, for the page's
    /// `import.meta.hot.on` (D219).
    #[test]
    fn an_event_update_carries_its_name_and_payload() {
        let message = Update::Event {
            name: "esdev:server-update".to_string(),
            data: r#"{"servers":["server"],"files":["/src/a.js"]}"#.to_string(),
        }
        .as_message();
        assert_eq!(
            message,
            r#"{"type":"event","name":"esdev:server-update","data":{"servers":["server"],"files":["/src/a.js"]}}"#
        );
        let parsed: serde_json::Value = serde_json::from_str(&message).expect("JSON");
        assert_eq!(parsed["data"]["files"][0], "/src/a.js");
    }

    /// Paint out, text intact: SGR colours and the reset go, everything else
    /// — including a lone ESC and a truncated sequence — stays byte for byte.
    #[test]
    fn overlay_text_is_stripped_of_paint() {
        assert_eq!(
            strip_ansi("\x1b[32mbuilt\x1b[0m → dist/\nplain"),
            "built → dist/\nplain"
        );
        assert_eq!(strip_ansi("no escapes here"), "no escapes here");
        assert_eq!(strip_ansi("lone \x1b"), "lone \x1b");
        assert_eq!(strip_ansi("cut \x1b[32"), "cut \x1b[32");
        assert_eq!(strip_ansi("\x1b[mreset-empty\x1b[0m"), "reset-empty");
    }

    #[test]
    fn a_path_that_climbs_out_is_refused() {
        assert_eq!(safe_path("/"), Some(PathBuf::from("index.html")));
        assert_eq!(safe_path("/app.js"), Some(PathBuf::from("app.js")));
        assert_eq!(
            safe_path("/assets/main-abc.js"),
            Some(PathBuf::from("assets/main-abc.js"))
        );
        assert_eq!(safe_path("/./a.js"), Some(PathBuf::from("a.js")));

        assert_eq!(safe_path("/../../etc/passwd"), None);
        assert_eq!(safe_path("/assets/../../secret"), None);
        assert_eq!(safe_path("/a\\..\\b"), None);
    }

    #[test]
    fn url_paths_are_decoded_before_filesystem_safety_checks() {
        assert_eq!(
            decode_path("/assets/my%20image-%C3%A9.png"),
            Some("/assets/my image-é.png".into())
        );
        assert_eq!(decode_path("/a+b.txt"), Some("/a+b.txt".into()));
        assert_eq!(decode_path("/%2e%2e/secret"), Some("/../secret".into()));
        assert_eq!(safe_path(&decode_path("/%2e%2e/secret").unwrap()), None);
        assert_eq!(decode_path("/bad%2"), None);
        assert_eq!(decode_path("/%FF"), None);
    }

    #[test]
    fn the_content_type_follows_the_extension() {
        assert_eq!(
            content_type(Path::new("/d/index.html")),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            content_type(Path::new("/d/assets/main-abc.js")),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(content_type(Path::new("/d/logo.png")), "image/png");
        // Unknown is downloaded rather than guessed at.
        assert_eq!(
            content_type(Path::new("/d/data.bin")),
            "application/octet-stream"
        );
    }

    /// A page's reason is printed on one line, without what a terminal obeys.
    #[test]
    fn a_reload_reason_is_one_plain_line() {
        let reason = |why: &str| {
            reload_reason(&serde_json::json!({ "type": "reloading", "why": why }).to_string())
        };
        assert_eq!(
            reason("no module accepts the change").as_deref(),
            Some("no module accepts the change")
        );
        assert_eq!(reason("a\u{1b}[2Jb\nc").as_deref(), Some("a[2Jb"));
        assert_eq!(reason("").as_deref(), Some("it could not take the update"));
        assert_eq!(reason(&"x".repeat(500)).map(|why| why.len()), Some(200));
        assert_eq!(reload_reason(r#"{"type":"pull","id":1,"query":""}"#), None);
        assert_eq!(reload_reason("not json"), None);
    }
}
