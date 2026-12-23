//! `esdev start` — the dev loop: build, run, rebuild, reload.
//!
//! # It is `esdev build` on a loop, plus the two things a loop needs
//!
//! That framing is the design, not a summary of it. A dev build and a release
//! build differ in exactly two ways — `NODE_ENV` is `"development"` and nothing
//! is content-hashed — and in nothing else, because a dev and prod that
//! disagree about how a module *resolves* is the failure this whole toolchain
//! is arranged to prevent. Everything else here is the loop around it: watch,
//! rebuild, restart, tell the browser.
//!
//! # What runs the app is the app
//!
//! For a fullstack or backend project, a `dev.servers` entry names the target
//! whose output is the server, and that output is run as a child process with esdev's
//! normal development permissions. **It is the same file production runs**, on
//! the same runtime, under the same capability model — there is no development
//! server standing in for it, no middleware wrapping it, and no second code
//! path that only exists on a developer's machine.
//!
//! A frontend-only project has no such target, and there esdev serves the
//! output directory itself ([`crate::devserver`]) — because telling somebody to
//! write a server before they can look at their page is not parity with
//! anything.
//!
//! # A restart is a SIGTERM, and a failed rebuild leaves the server running
//!
//! The restart policy is `--watch`'s, for `--watch`'s reasons: a fresh process
//! cannot carry anything forward, and `SIGTERM` is the graceful stop production
//! gets, so a request in flight when a file is saved is answered rather than
//! dropped.
//!
//! What is new here is the build in front of it, and the rule that goes with
//! it: **a failed build leaves the server running.** A syntax error mid-edit is
//! the most ordinary event in a dev loop, and the right response is a message
//! and the server you already had — not a dead port and a browser that cannot
//! load the page that would tell you what you broke. The dev output is written
//! in place, so a failed build may have updated some of its files; the separate
//! deployment output stays untouched.
//!
//! # Two ports, and neither of them fights for one
//!
//! There are two: esdev's own endpoint ([`bind`]) and the port the application
//! binds ([`app_port`]). Both follow the same rule — **a port that was named is
//! a promise and a port that was not is a convenience** — and only one of them
//! has a flag.
//!
//! `--port` is **the port you open**, which is the application's whenever the
//! project has a server of its own. esdev's endpoint is plumbing: it carries one
//! message to the page, nobody types its address, and it takes a free port
//! quietly. A frontend project has no server of its own, so there esdev *is*
//! what is being opened and `--port` is this listener's.
//!
//! Before this, `--port` was the endpoint's in every case and only the endpoint
//! moved. Two projects open in two terminals both ran their server on whatever
//! the file named, so the second one died on a bound port — on a number
//! the developer had not chosen and had no reason to be thinking about, with the
//! one flag named after ports pointing somewhere else.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use es_runtime_default_providers::{TrustSource, TrustStore};
use ignore::Match;
use ignore::gitignore::Gitignore;
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, mpsc};

use crate::build::{BuildRequest, Dev, ProjectBuild};
use crate::config::Output;
use crate::devserver::{DevServer, Update};
use crate::settings::Settings;

/// The port the endpoint binds when the config does not say.
///
/// Vite's, deliberately: a developer who has seen a dev server before has seen
/// this number, and there is nothing to gain by being novel about it.
const DEFAULT_PORT: u16 = 5173;

/// Binds the endpoint, and reports the port it actually got.
///
/// **A port that was named is a promise, and a port that was not is a
/// convenience.** So the two cases are deliberately not the same:
///
/// * `--port=8080`, or `"port": 8080` in `esdev.json`, binds *that* port or
///   fails. Something is already there, and moving quietly to another one would
///   leave a bookmark, a proxy rule or a second terminal pointing at whatever
///   that something is. The message names what to do about it.
/// * Nothing named binds [`DEFAULT_PORT`] if it can, and any free port if it
///   cannot. A second project in a second terminal is an ordinary afternoon,
///   and refusing to start over a number nobody chose is the tool inventing a
///   problem. The port it settled on is printed, because it is now the only
///   place the URL exists.
///
/// `--port=0` asks for the second behaviour explicitly, and is what a script
/// that reads the printed URL should pass.
fn bind(
    open: bool,
    pinned: Option<u16>,
    preferred: Option<u16>,
) -> Result<(std::net::TcpListener, u16, Option<u16>), String> {
    let (listener, moved_from) = match (pinned, preferred) {
        // Named on the command line, so it is a promise: something else
        // holding it is an error rather than a reason to quietly serve on a
        // different address.
        (Some(port), _) => (
            std::net::TcpListener::bind(crate::devserver::listen_address(open, port)).map_err(
                |e| {
                    format!(
                        "cannot bind {}: {e}\n\n{} Start on another port with \
                     `--port=<n>`, or drop the flag and let esdev pick a free one.",
                        crate::devserver::listen_address(open, port),
                        why_unbound(port, &e)
                    )
                },
            )?,
            None,
        ),
        // The file's, or the default: a second project in a second terminal
        // is an ordinary afternoon, so a busy one moves.
        (None, Some(port)) => {
            match std::net::TcpListener::bind(crate::devserver::listen_address(open, port)) {
                Ok(listener) => (listener, None),
                Err(_) => (
                    std::net::TcpListener::bind(crate::devserver::listen_address(open, 0))
                        .map_err(|e| format!("cannot bind a port: {e}"))?,
                    Some(port),
                ),
            }
        }
        (None, None) => (
            std::net::TcpListener::bind(crate::devserver::listen_address(open, 0))
                .map_err(|e| format!("cannot bind a port: {e}"))?,
            None,
        ),
    };
    let port = listener
        .local_addr()
        .map_err(|e| format!("cannot read the port just bound: {e}"))?
        .port();
    Ok((listener, port, moved_from))
}

/// Where the application's own server listens in development.
#[derive(Debug)]
struct AppPort {
    /// The port, handed to the child as `PORT`.
    port: u16,
    /// The port the project asked for, when nothing named one and it was busy.
    /// A port that *was* named and then moved would be a broken promise, so
    /// there is no such case: it is an error instead.
    moved_from: Option<u16>,
}

/// Settles the port the application will listen on.
///
/// # Why esdev has an opinion about this at all
///
/// Because otherwise two projects fight over one number. The application reads
/// `PORT` and falls back to its configured `dev.app.port`, so a second
/// project can move to a free one and receive it through `PORT`.
///
/// So the same rule the endpoint follows applies here: `--port=3000` is a
/// **promise** and fails if something holds it, and an unnamed port is a
/// **convenience** — the project's own is tried first, and if it is busy a free
/// one is taken and printed.
///
/// `dev.app.port` is the app's declared default. It only moves the port when
/// that setting says the server follows the `PORT` environment variable; a
/// project binding some other way needs no opinion from esdev.
fn app_port(listen: Option<u16>, wanted: Option<u16>) -> Result<Option<AppPort>, String> {
    let Some(listen) = listen else {
        return match wanted {
            None => Ok(None),
            Some(port) => Err(format!(
                "a pinned app port ({port}) needs the server's `port` under `dev.servers` in {} to say which port the app uses by default; the server must read `PORT` to use a moved port.",
                crate::config::FILE_NAME,
            )),
        };
    };

    let port = match wanted {
        // Named, so it is a promise: something else holding it is an error
        // rather than a reason to quietly serve on a different address.
        Some(port) => {
            free(port).map_err(|e| {
                format!(
                    "cannot start the app on port {port}: {e}\n\n{} Choose another \
                     port with `--port=<n>`, or drop the flag and let esdev pick a \
                     free one.",
                    why_unbound(port, &e)
                )
            })?;
            port
        }
        None => match free(listen) {
            Ok(()) => listen,
            // Taken. A second project in a second terminal is an ordinary
            // afternoon, and refusing to start over a number that came with the
            // template is the tool inventing a problem.
            Err(_) => {
                any_free().map_err(|e| format!("cannot find a free port for the app: {e}"))?
            }
        },
    };

    Ok(Some(AppPort {
        port,
        // Only an unnamed port can have moved. A named port is a promise, so
        // reporting it as a fallback would misdescribe the user's choice.
        moved_from: (wanted.is_none() && port != listen).then_some(listen),
    }))
}

/// What stands in the way of listening on `port`, as a sentence.
///
/// A port in use is not always a server: the system gives every outgoing
/// connection a port of its own, from a range that starts at 32768 on Linux and
/// 49152 elsewhere, and keeps it a while after the connection closes. Nothing
/// can listen there meanwhile, and there is nothing to stop.
pub(crate) fn why_unbound(port: u16, error: &std::io::Error) -> &'static str {
    if error.kind() != std::io::ErrorKind::AddrInUse {
        return "The system does not allow listening there.";
    }
    let listening = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        std::time::Duration::from_millis(500),
    )
    .is_ok();
    if listening || port < 32768 {
        "Something is already listening there."
    } else {
        "Nothing answers there, so an outgoing connection probably holds it: the \
         system hands those ports from 32768 up, and keeps one for a minute after \
         it closes. A port below 32768 does not have this problem."
    }
}

/// Whether a port can be listened on, by listening on it and letting go.
///
/// Racy by construction — something can take it between here and the child's
/// own bind — and that is the same race every tool that picks a port runs. The
/// alternative is binding it here and passing the socket down, which would make
/// esdev part of how the application listens, and the whole point is that it is
/// not.
///
/// `0.0.0.0` rather than loopback, because that is what the templates bind and a
/// port is only free if it is free the way the child will ask for it.
fn free(port: u16) -> std::io::Result<()> {
    std::net::TcpListener::bind(("0.0.0.0", port)).map(drop)
}

/// A port nothing is listening on, chosen by the operating system.
fn any_free() -> std::io::Result<u16> {
    std::net::TcpListener::bind(("0.0.0.0", 0))?
        .local_addr()
        .map(|addr| addr.port())
}

/// Ready timing in human units: whole milliseconds under a second, one
/// decimal over it. Pure, so the banner's shape tests without a listener.
/// Shared with `run --watch`, which times its restarts in the same words.
pub(crate) fn format_duration(elapsed: std::time::Duration) -> String {
    if elapsed.as_secs() == 0 {
        format!("{}ms", elapsed.as_millis())
    } else {
        format!("{:.1}s", elapsed.as_secs_f64())
    }
}

/// One line of loop narration, from what was sent to the page and whether
/// the server is a new process. Pure, so the vocabulary tests without one.
fn cycle_summary(update: &Update, replaced_the_server: bool) -> String {
    let summary = match update {
        Update::Patch { changed_ids, .. } => {
            let n = changed_ids.len();
            format!("updated {n} module{}", if n == 1 { "" } else { "s" })
        }
        Update::Css => "swapped stylesheet".to_string(),
        Update::Reload if replaced_the_server => "restarted server".to_string(),
        Update::Reload => "reloaded".to_string(),
        // Never routed here: failures send before the cycle line. Named
        // anyway, so the vocabulary stays total if that ever changes.
        Update::Error { .. } | Update::ServerError { .. } => "errored".to_string(),
        Update::Event { .. } => "told the page".to_string(),
    };
    match (update, replaced_the_server) {
        (Update::Reload, _) => summary,
        (_, true) => format!("restarted server, {summary}"),
        (_, false) => summary,
    }
}

/// What `esdev start` was asked to do.
pub struct StartConfig {
    /// The project, and everything it builds, with the flags applied.
    pub project: Settings,
    /// Whether a change is patched into the running page rather than reloading
    /// it. On unless `--no-hot`.
    pub hot: bool,
    /// How long a child gets to drain before it is killed — `--shutdown-grace`,
    /// the same number production uses.
    pub grace: Duration,
    /// `--tls-ca`: what the server child and the dev proxy trust (D197).
    pub tls_ca: Vec<TrustSource>,
    /// `--tls-crl`: the CRLs they check servers against (D202).
    pub tls_crl: Vec<PathBuf>,
    /// `--proxy`/`--no-proxy` (D205), passed to the server child as given.
    /// Without them the child reads `HTTP(S)_PROXY` itself, as every program
    /// esdev runs does.
    pub proxy: Option<String>,
    /// `--no-proxy`, likewise.
    pub no_proxy: Option<Vec<String>>,
    /// `--host`: esdev's own listeners on every interface rather than
    /// loopback (D235). A server's binding is its own `serve()` call.
    pub host: bool,
}

/// Runs the dev loop until the user interrupts it.
pub async fn start(config: StartConfig) -> Result<(), String> {
    let started = std::time::Instant::now();
    // Loaded here as well as in the child: the dev proxy verifies with it, and
    // a CA file that cannot be trusted should stop the loop before a build.
    let trust = TrustStore::load(&config.tls_ca)?.with_crl_files(&config.tls_crl)?;
    // The child runs from the project root, so a relative file is made
    // absolute against the directory the flag was typed in.
    let tls_ca: Vec<String> = config
        .tls_ca
        .iter()
        .map(|source| match source {
            TrustSource::Bundled => Ok("--tls-ca=bundled".to_string()),
            TrustSource::File(path) => std::path::absolute(path)
                .map(|path| format!("--tls-ca={}", path.display()))
                .map_err(|e| format!("--tls-ca={}: {e}", path.display())),
        })
        .chain(config.tls_crl.iter().map(|path| {
            std::path::absolute(path)
                .map(|path| format!("--tls-crl={}", path.display()))
                .map_err(|e| format!("--tls-crl={}: {e}", path.display()))
        }))
        .chain(config.proxy.iter().map(|url| Ok(format!("--proxy={url}"))))
        .chain(
            config
                .no_proxy
                .iter()
                .flatten()
                .map(|list| Ok(format!("--no-proxy={list}"))),
        )
        .collect::<Result<_, String>>()?;
    let project = Arc::new(config.project);
    let serve = serve_dir(&project)?;

    // **One entry, one port to name** (D235). `--port` is that entry's: the
    // page esdev serves, or the one server's. With several, each says its own
    // in `dev.servers`, and the flag would have to guess which it means.
    let runs_servers = !project.start.servers.is_empty();
    let entries = project.start.servers.len() + usize::from(project.start.web.is_some());
    if project.start.pinned_port.is_some() && entries > 1 {
        return Err(format!(
            "--port names the port of the one entry, and `dev.servers` has {entries}.\n\n\
             Give each its `port` under `dev.servers` instead."
        ));
    }
    // **Without an entry esdev serves**, a server's own page is the address
    // opened, and esdev's listener carries only the update channel: nobody
    // types its address, so it takes a free port and says nothing about which.
    let opens_its_own = project.start.web.is_none();

    // Bound before the first build, so a port already in use is an error at the
    // top rather than after a build the developer then has to watch happen
    // again.
    let (listener, port, moved_from) = match &project.start.web {
        Some(web) => bind(
            config.host,
            project.start.pinned_port,
            Some(web.port.unwrap_or(DEFAULT_PORT)),
        )?,
        None => bind(config.host, None, None)?,
    };
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("cannot bind 127.0.0.1:{port}: {e}"))?;
    // A handful of slots: every open page holds one reload stream, and a burst
    // of them is a burst of the same word.
    let (reload, _) = broadcast::channel(16);
    // Each server's port, by name, for the proxy rules that name one (D208).
    let ports: crate::proxy::ServerPorts = Arc::default();
    let (error, _) = tokio::sync::watch::channel(None::<String>);
    let (first_build, built) = tokio::sync::watch::channel(false);
    tokio::spawn(crate::devserver::serve(
        listener,
        Arc::new(DevServer {
            serve: serve.clone(),
            reload: reload.clone(),
            error: error.clone(),
            proxy: crate::proxy::Rule::from_config(project.start.proxy(), Some(&ports)),
            trust,
            miss: crate::devserver::Miss::Spa,
            built,
            base: "/".to_string(),
            hosts: crate::devserver::AllowedHosts::new(&project.start.allowed_hosts),
        }),
    ));

    // The link to the server child (D207): its errors reach the overlay, it
    // says when it is listening, and it stops when asked or when esdev is gone.
    let mut leader = if runs_servers {
        Some(crate::link::Leader::bind()?)
    } else {
        None
    };
    // What the server says is heard on a task of its own, never in the loop's
    // `select!`: a link event winning that race would drop the watcher's wait
    // mid-debounce, and the change it had already taken with it — a save that
    // never rebuilds. Errors go to the page; `ready` to whoever is waiting.
    let (ready_tx, mut ready_rx) = tokio::sync::watch::channel(None::<(u32, u16)>);
    // Which server a pid is, for the overlay and for the proxy's ports.
    let names: Names = Arc::default();
    if let Some(events) = leader.as_mut().map(crate::link::Leader::take_events) {
        tokio::spawn(hear_servers(
            events,
            reload.clone(),
            ready_tx,
            names.clone(),
            ports.clone(),
            project.start.servers.len() > 1,
        ));
    }

    let root = project.source.root.clone();
    let ignored = output_dirs(&project);
    let watch_roots = watch_roots(&project);
    let scopes = watch_roots.clone();
    // The *paths*, not just the fact of a change: a stylesheet can be swapped
    // into a running page and everything else has to reload it, and only the
    // path says which this was.
    let (tx, mut rx) = mpsc::unbounded_channel::<PathBuf>();
    let edits = crate::watch::Edits::new();
    // Held for the duration: dropping the watch stops the thread behind it.
    // Only the directories nothing ignores are watched (watch_tree).
    let _watch = crate::watch_tree::watch_project(
        &watch_roots,
        &root,
        ignored.clone(),
        move |event, rules| {
            if !crate::watch::is_change(&event.kind) {
                return;
            }
            for path in &event.paths {
                if scopes
                    .iter()
                    .any(|scope| is_source(path, scope, &ignored, rules))
                    && edits.is_edit(&event.kind, path)
                {
                    let _ = tx.send(path.clone());
                }
            }
        },
    )?;

    let paint = crate::style::Palette::stderr();
    let tag = paint.dim("esdev:");
    // The page's port, moved because something else held it: said once, with
    // how to keep it.
    if let Some(asked) = moved_from {
        eprintln!("{tag} {asked} was taken; use --port to pin one");
    }

    let watched = dev_targets(&project);
    // The port `--port` pins, when the one entry is a server.
    let pinned = if opens_its_own {
        project.start.pinned_port
    } else {
        None
    };
    let mut running = Vec::with_capacity(project.start.servers.len());
    for spec in &project.start.servers {
        let output = running_output(&project, &spec.target)?;
        let port = Some(server_port(spec.port, pinned)?);
        if let Some(port) = &port {
            // The reason before the result, so the line a developer's eye lands
            // on is the URL rather than an aside about a port they are leaving.
            if let Some(asked) = port.moved_from {
                eprintln!("{tag} {asked} was taken; use --port to pin one");
            }
            ports
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(spec.name.clone(), port.port);
        }
        // Waited for only when something needs it listening: a server whose
        // `after` names it, a proxy rule, or the page — a worker that never
        // binds would otherwise cost every restart the whole wait.
        let needed = opens_its_own
            || project
                .start
                .servers
                .iter()
                .any(|s| s.after.contains(&spec.name))
            || project
                .start
                .proxy()
                .iter()
                .any(|(_, target)| target == &spec.name);
        running.push(Running {
            spec: spec.clone(),
            output,
            port,
            needed,
            child: None,
        });
    }
    let exe = std::env::current_exe().map_err(|e| format!("cannot find the esdev binary: {e}"))?;

    // The first build is allowed to fail like any other: the loop below is what
    // a developer fixes it in.
    // What the server targets wrote, which the page does not load (D219).
    let mut server_files = std::collections::HashSet::new();
    let built = match rebuild(&project, &watched, port, config.hot).await {
        Ok(servers) => {
            server_files = files_of(&project, servers);
            true
        }
        Err(err) => {
            eprintln!("esdev: {err}");
            error.send_replace(Some(crate::devserver::strip_ansi(&err)));
            false
        }
    };
    crate::build::publish_output().await;
    // Requests that arrived during it are answered now: with the page, or
    // with the failure.
    first_build.send_replace(true);

    // The banner goes last: ready means listening *and* built, with the first
    // build's own lines above it. One block with no per-line tags — the
    // process is the brand — and the URL as an affordance: it names what to
    // open, never plumbing (no served directory, no watch path, no ws://
    // line). A project with a server of its own names the app's URL instead
    // of this endpoint's; without one known, the endpoint's is the only URL
    // there is. The app sentence stays recognizable: the test helper reads it.
    // The page esdev serves is the address opened; beside servers it is the
    // app's, and each server's own port is listed under it.
    let app_port = match (opens_its_own, running.as_slice()) {
        (false, _) => Some(port),
        (true, [only]) => only.port.as_ref().map(|p| p.port),
        _ => None,
    };
    let mut addresses = Vec::new();
    match app_port {
        Some(app) if running.is_empty() => {
            addresses.push(format!(
                "  {}  Local:   {}",
                paint.dim("→"),
                paint.cyan(format_args!("http://localhost:{app}/"))
            ));
            if let Some(ip) = config.host.then(network_address).flatten() {
                addresses.push(format!(
                    "  {}  Network: {}",
                    paint.dim("→"),
                    paint.cyan(format_args!("http://{ip}:{app}/"))
                ));
            }
        }
        Some(app) => addresses.push(format!(
            "  {}  the app is on {}",
            paint.dim("→"),
            paint.cyan(format_args!("http://localhost:{app}/"))
        )),
        None => {}
    }
    if !opens_its_own || app_port.is_none() {
        for server in &running {
            if let Some(at) = &server.port {
                addresses.push(format!(
                    "  {}  {} is on {}",
                    paint.dim("→"),
                    server.spec.name,
                    paint.cyan(format_args!("http://localhost:{}/", at.port))
                ));
            }
        }
    }
    // **Ready is said only when it is true.** A first build that failed has
    // nothing running and nothing to load: saying "ready" with the URL sends
    // the developer to a page that cannot work, the error scrolled away above
    // it. The loop below says it once a build succeeds.
    let mut announced = built;
    if built {
        announce_ready(&addresses, started.elapsed());
    } else {
        eprintln!(
            "esdev {} — the build failed; fix it and save",
            env!("CARGO_PKG_VERSION")
        );
        // Only where something answers: esdev's own endpoint shows the failure
        // on a page. An app's own port has nothing on it until it builds.
        if !opens_its_own {
            eprintln!();
            eprintln!(
                "  {}  {} shows the error until then",
                paint.dim("→"),
                paint.cyan(format_args!("http://localhost:{port}/"))
            );
        }
        eprintln!();
    }
    if built {
        let all: Vec<usize> = (0..running.len()).collect();
        start_servers(
            &mut running,
            &all,
            &exe,
            &root,
            &tls_ca,
            leader.as_ref(),
            &names,
            &mut ready_rx,
        )
        .await?;
    }
    // What the page loads: the dev build's whole output.
    let devdir = project.source.root.join(project.start.out_dir());

    loop {
        let several = running.len() > 1;
        let woken = tokio::select! {
            (index, status) = any_exit(&mut running) => {
                report_exit(several.then_some(running[index].spec.name.as_str()), status);
                running[index].child = None;
                // Not a reason to rebuild: nothing changed. The watcher
                // outlives the program, because a program that exited is one
                // the developer is about to fix.
                Woken::Exited
            }
            change = wait_for_change(&mut rx) => Woken::from(change),
            () = interrupt() => Woken::Interrupted,
        };
        // The paths come out of the match rather than being counted and thrown
        // away: the loop's tail decides what to tell the page, and only what
        // changed says whether a stylesheet swap will do.
        let changed = match woken {
            Woken::Interrupted => {
                // Dependents first: the reverse of the order they started in.
                for server in running.iter_mut().rev() {
                    if let Some(process) = &mut server.child {
                        stop_child(process, leader.as_ref(), config.grace).await;
                    }
                }
                return Ok(());
            }
            Woken::Exited => continue,
            Woken::Changed(paths) => paths,
        };

        // What the server was reading, before the build replaces any of it.
        let before: Vec<u64> = running.iter().map(|r| fingerprint(&r.output)).collect();
        // And what the page was, with whether it is showing a failed build:
        // a fix that rebuilds to the last good output still has to clear the
        // overlay.
        let page_before = page_fingerprint(&devdir, &server_files);
        let was_failing = error.borrow().is_some();

        // **Before the rebuild, not after.** A hot update is computed by
        // scanning what changed against the graph the page is running; a full
        // build consumes exactly that change first, so asking afterwards gets
        // an honest answer to the wrong question — nothing changed since the
        // last build — and every save falls back to a reload.
        //
        // The full build still happens, and has to: what is on disk is what a
        // hard refresh and every page opened after this one will load, and a
        // patch updates neither.
        let cycle = std::time::Instant::now();
        // An edited plugin is loaded again, and the bundler holding the old
        // one is let go with it. No patch: every module the plugin compiled
        // may be different now, and the graph that would say which is the
        // one being thrown away.
        let plugins_changed = crate::plugins::invalidate_if_changed(&changed);
        if plugins_changed {
            crate::build::forget_warm().await;
        }
        let hot = if config.hot && !changed.is_empty() && !plugins_changed {
            crate::build::hot_update(&changed).await
        } else {
            Ok(None)
        };

        // **Rebuilt before anything is stopped.** A syntax error mid-edit is
        // the most ordinary event there is, and the server you were about to
        // fix it on should still be answering — including while the build runs,
        // which is why the stop is here and not above.
        match rebuild(&project, &watched, port, config.hot).await {
            Ok(servers) => server_files = files_of(&project, servers),
            // The build's codeframe says why; a hot update failing for the
            // same reason would say it twice.
            Err(err) => {
                eprintln!("esdev: {err}");
                // Keep this as current state as well as notifying connected
                // pages: clients that open or reconnect during the failure need
                // the same message. No cycle line: the codeframe above is the
                // message.
                error.send_replace(Some(crate::devserver::strip_ansi(&err)));
                continue;
            }
        }

        // **Restarted only if the build changed something it reads.** Editing a
        // stylesheet or a browser component rebuilds the client bundle and
        // leaves `server.js` byte for byte identical, and stopping a healthy
        // server to start the same one again costs every open connection, every
        // warm cache the process had, and a window where requests are refused —
        // to deliver nothing. A child that is not running is started whatever
        // the answer, because the developer is fixing the reason it stopped.
        let restarted: Vec<usize> = (0..running.len())
            .filter(|&i| running[i].child.is_none() || before[i] != fingerprint(&running[i].output))
            .collect();
        // Stopped dependents first, then started in order, each waited for —
        // `spawn` returns when the process starts, not when it is listening,
        // and the page's very next act is to fetch something from it. A page
        // that arrives in that window gets a connection refused, and a hot
        // update that cannot be fetched is a page that reloads.
        for &i in restarted.iter().rev() {
            if let Some(process) = &mut running[i].child {
                stop_child(process, leader.as_ref(), config.grace).await;
            }
            running[i].child = None;
        }
        let up = start_servers(
            &mut running,
            &restarted,
            &exe,
            &root,
            &tls_ca,
            leader.as_ref(),
            &names,
            &mut ready_rx,
        )
        .await?;
        let restarting = !restarted.is_empty() || running.is_empty();
        if !announced {
            announce_ready(&addresses, cycle.elapsed());
            announced = true;
        }

        // After the restart, not before: a page told to reload while the server
        // is still coming back gets a connection refused and stays blank. Sent
        // either way — the browser has new bundles to fetch whether or not the
        // server moved.
        //
        // A restart makes the question moot: the process the page is talking to
        // is a new one, so whatever it had is stale however narrow the edit was.
        // `restarting` alone will not do — a project with no server of its own
        // has no child, so it reads as "restarting" on every pass, and a
        // stylesheet edit would reload the page it could have swapped.
        let replaced_the_server = restarting && !running.is_empty();
        // A hot patch is tried first, and a restarted server is not a reason to
        // skip it. The page's state lives in the page: a stateless server coming
        // back as a new process invalidates nothing the browser is holding, and
        // in a fullstack project *every* component edit rebuilds the server
        // bundle — so treating a restart as a reload would mean Fast Refresh
        // never fired for the one project shape it was written for.
        //
        // The patch is still sent after the restart, because the page fetches it
        // from the application's own server and a server still coming back
        // refuses the connection.
        // What the page loads, after: the dev output without the servers' own
        // files.
        let page_after = page_fingerprint(&devdir, &server_files);
        // The build succeeded, so a hot update that could not be computed
        // failed for a reason of its own, and that is worth a line.
        let hot = hot.unwrap_or_else(|why| {
            eprintln!("esdev: no hot update — {why}");
            None
        });
        let update = match hot {
            Some(hot) => Some(Update::Patch {
                changed_ids: hot.changed_ids,
                stale_ids: hot.stale_ids,
                generation: hot.generation,
            }),
            // The page is showing the failure, so it is told something whatever
            // the output did (D166).
            None if was_failing => Some(if replaced_the_server {
                Update::Reload
            } else {
                update_for(&changed)
            }),
            // Nothing the page loads changed. A new file nothing imports, a
            // note, an editor's swap file (D166) — or an edit to server code
            // alone, a loader or an API route, whose restart leaves the page
            // and its state where they are; the event below tells it (D219).
            None if page_after == page_before => None,
            // A replaced server and new bundles with no patch to offer.
            None if replaced_the_server => Some(Update::Reload),
            // rolldown could not express this change as a patch, or there is no
            // graph to compute one against yet.
            None => Some(update_for(&changed)),
        };
        // **A restart is announced to the page** unless the page is reloading
        // anyway: once, after the servers are listening (D207 waited for
        // that above), so a framework that refetches does not meet the
        // restart's refused connections (D219).
        let announce = replaced_the_server && !matches!(update, Some(Update::Reload));
        crate::build::publish_output().await;
        if update.is_none() && !announce {
            continue;
        }
        // One line per pass, like the banner: what the save did and how long
        // it took. Untagged, like the banner — the loop's older event lines
        // keep their `esdev:` tags; these two lines are the new vocabulary.
        let summary = match &update {
            Some(update) => cycle_summary(update, replaced_the_server),
            None => "restarted server".to_string(),
        };
        // A server that exited as it started was not restarted. The top of the
        // loop says so, with how it ended.
        if up {
            eprintln!(
                "{} {} in {}",
                paint.green("✓"),
                summary,
                format_duration(cycle.elapsed())
            );
        }
        error.send_replace(None);
        if let Some(update) = update {
            let _ = reload.send(update);
        }
        if announce && up {
            let servers = restarted
                .iter()
                .map(|&i| running[i].spec.name.clone())
                .collect();
            let _ = reload.send(server_update(&root, servers, &changed));
        }
    }
}

/// The event a page's `import.meta.hot.on` hears after a server restart.
pub(crate) const SERVER_UPDATE: &str = "esdev:server-update";

/// [`SERVER_UPDATE`] for this restart: which servers came back, and the
/// sources that changed, root-relative with a leading `/` as Vite writes a
/// module's path. What they mean is the framework's question (D219).
fn server_update(root: &Path, servers: Vec<String>, changed: &[PathBuf]) -> Update {
    // Once each, in order: one save can reach the watcher as more than one
    // event inside the debounce, and a listener counting files should not
    // count it twice.
    let files: std::collections::BTreeSet<String> = changed
        .iter()
        .filter_map(|path| path.strip_prefix(root).ok())
        .map(|relative| {
            format!(
                "/{}",
                es_runtime_default_providers::path::to_slash(relative)
            )
        })
        .collect();
    Update::Event {
        name: SERVER_UPDATE.to_string(),
        data: serde_json::json!({ "servers": servers, "files": files }).to_string(),
    }
}

/// The server targets' files, as absolute paths the fingerprint can skip.
fn files_of(
    project: &Settings,
    servers: Vec<crate::build::ServerOutput>,
) -> std::collections::HashSet<PathBuf> {
    servers
        .into_iter()
        .flat_map(|server| server.files)
        .map(|file| project.source.root.join(file))
        .collect()
}

/// This machine's address on the network it reaches others by, for `--host`.
///
/// Asked of the routing table: connecting a UDP socket picks the interface and
/// sends nothing. The destination is a documentation address (RFC 5737), so
/// nothing is named. `None` with no network.
fn network_address() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.connect(("192.0.2.1", 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// The banner: ready, how long it took, and where to open it.
fn announce_ready(addresses: &[String], took: std::time::Duration) {
    eprintln!(
        "esdev {} — ready in {}",
        env!("CARGO_PKG_VERSION"),
        format_duration(took)
    );
    eprintln!();
    for line in addresses {
        eprintln!("{line}");
    }
}

/// Why the loop woke up.
enum Woken {
    /// Watched files changed, and these are they — a stylesheet can be swapped
    /// into the running page and anything else cannot, so the paths travel with
    /// the wake rather than being counted and thrown away.
    Changed(Vec<PathBuf>),
    /// The server exited on its own.
    Exited,
    /// ^C, or the watcher went away.
    Interrupted,
}

impl From<Option<Vec<PathBuf>>> for Woken {
    fn from(change: Option<Vec<PathBuf>>) -> Self {
        match change {
            Some(changed) => Self::Changed(changed),
            None => Self::Interrupted,
        }
    }
}

/// The targets the dev loop builds: `dev.watch.targets` when it names any,
/// otherwise every target but the `"then": "run"` steps.
///
/// A step that runs once built is a release step — a prerender writes the
/// deliverable, and the dev loop serves a development build instead. Running
/// it on every save is startup work whose output nothing reads. Naming one in
/// `dev.watch.targets` opts it back in; the `dev.run` target is always built,
/// since the loop runs its output.
fn dev_targets(project: &Settings) -> Vec<String> {
    if !project.start.watch_targets.is_empty() {
        return project.start.watch_targets.clone();
    }
    if !project.targets.iter().any(|target| target.run_after_build) {
        return Vec::new();
    }
    let runs = |name: &str| project.start.servers.iter().any(|s| s.target == name);
    project
        .targets
        .iter()
        .filter(|target| !target.run_after_build || runs(&target.name))
        .map(|target| target.name.clone())
        .collect()
}

/// Builds the project in dev mode, reporting the failure.
///
/// The error is returned rather than printed: in a loop a failed build is a
/// message and not an exit — the terminal prints it, and so does the page as
/// an overlay — because the developer is mid-edit either way, and the tool's
/// job is to still be there when they finish.
async fn rebuild(
    project: &Arc<Settings>,
    watched: &[String],
    port: u16,
    hot: bool,
) -> Result<Vec<crate::build::ServerOutput>, String> {
    let targets = if watched.is_empty() {
        None
    } else {
        Some(watched.to_vec())
    };
    let request = BuildRequest::Project(Box::new(ProjectBuild {
        settings: Arc::clone(project),
        targets,
        dev: Some(Dev {
            reload_port: port,
            serves_page: project.start.web.is_some(),
            hot,
            out_dir: PathBuf::from(project.start.out_dir()),
        }),
    }));
    // Unprefixed: callers print it with the terminal's `esdev:` tag, and the
    // loop sends it to the page stripped of paint.
    crate::build::run(request).await
}

/// Starts the application's server as a child process.
///
/// Under esdev's normal development permissions. Production permissions belong
/// on the `esrun` command that deploys the built program.
fn spawn(
    exe: &Path,
    output: &Path,
    root: &Path,
    port: Option<u16>,
    tls_ca: &[String],
    leader: Option<&crate::link::Leader>,
    spec: &crate::config::ServerSpec,
) -> Result<Option<Child>, String> {
    let mut command = Command::new(exe);
    command.envs(spec.env.iter().map(|(k, v)| (k, v)));
    if let Some(leader) = leader {
        let (flag, (name, token)) = leader.child_args();
        command.arg(flag).env(name, token);
    }
    // Set rather than merely allowed: the child reads `PORT` and falls back to
    // whatever number it was written with, and that fallback is the one two
    // projects collide on. Nothing is overridden that the developer chose — a
    // `PORT` already in the environment is what [`app_port`] would have found
    // busy, or is the port it settled on.
    if let Some(port) = port {
        command.env("PORT", port.to_string());
    }
    let child = command
        .args(tls_ca)
        .arg(output)
        .args(&spec.args)
        .current_dir(root)
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", output.display()))?;
    Ok(Some(child))
}

fn report_exit(name: Option<&str>, status: std::io::Result<std::process::ExitStatus>) {
    let server = name.map_or_else(
        || "the server".to_string(),
        |name| format!("the {name} server"),
    );
    match status {
        Ok(status) if status.success() => eprintln!("esdev: {server} exited"),
        Ok(status) => eprintln!("esdev: {server} exited ({status})"),
        Err(e) => eprintln!("esdev: cannot wait for {server}: {e}"),
    }
}

/// Which server each linked pid is (D208).
type Names = Arc<std::sync::Mutex<std::collections::HashMap<u32, String>>>;

/// One server the loop runs, and its process when it is up.
struct Running {
    spec: crate::config::ServerSpec,
    output: PathBuf,
    port: Option<AppPort>,
    /// Whether a start waits for it to listen.
    needed: bool,
    child: Option<Child>,
}

/// The port a `dev.servers` entry is handed (D208): `--port`'s when it pins
/// one, its own when free, and any free one otherwise.
fn server_port(declared: Option<u16>, pinned: Option<u16>) -> Result<AppPort, String> {
    if let Some(port) = pinned {
        return app_port(Some(port), Some(port)).map(|p| p.expect("a declared port"));
    }
    match declared {
        Some(port) => app_port(Some(port), None).map(|p| p.expect("a declared port")),
        None => Ok(AppPort {
            port: any_free().map_err(|e| format!("cannot find a free port: {e}"))?,
            moved_from: None,
        }),
    }
}

/// Starts the servers at `which` (indices in start order), each waited for
/// when another server's `after` names it, or when it is the one the page
/// will talk to — so nothing reaches a server that is not listening yet.
#[allow(clippy::too_many_arguments)]
async fn start_servers(
    running: &mut [Running],
    which: &[usize],
    exe: &Path,
    root: &Path,
    tls_ca: &[String],
    leader: Option<&crate::link::Leader>,
    names: &Names,
    ready: &mut tokio::sync::watch::Receiver<Option<(u32, u16)>>,
) -> Result<bool, String> {
    let mut up = true;
    for &i in which {
        let port = running[i].port.as_ref().map(|p| p.port);
        let child = spawn(
            exe,
            &running[i].output,
            root,
            port,
            tls_ca,
            leader,
            &running[i].spec,
        )?;
        let pid = child.as_ref().and_then(Child::id);
        if let Some(pid) = pid {
            names
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pid, running[i].spec.name.clone());
        }
        running[i].child = child;
        if let Some(port) = port.filter(|_| running[i].needed) {
            up &= wait_until_listening(port, &mut running[i].child, ready).await;
        }
    }
    Ok(up)
}

/// The first server to exit, and how; never, when none is running.
async fn any_exit(running: &mut [Running]) -> (usize, std::io::Result<std::process::ExitStatus>) {
    let waits: Vec<_> = running
        .iter_mut()
        .enumerate()
        .filter_map(|(i, server)| {
            server
                .child
                .as_mut()
                .map(|child| Box::pin(async move { (i, child.wait().await) }))
        })
        .collect();
    if waits.is_empty() {
        return std::future::pending().await;
    }
    futures_util::future::select_all(waits).await.0
}

/// Resolves after ^C or `SIGTERM`: either way the server is stopped first,
/// so it does not outlive the dev loop that started it.
async fn interrupt() {
    crate::watch::stopped().await;
}

/// Blocks until a change arrives, then swallows the burst that follows it.
async fn wait_for_change(rx: &mut mpsc::UnboundedReceiver<PathBuf>) -> Option<Vec<PathBuf>> {
    crate::watch::coalesce(rx).await
}

/// What to tell the page about a burst of changes.
///
/// **A stylesheet is the one thing that can be replaced in a page that is
/// already running.** Its content is not addressed by anything the document
/// holds — no component owns it, no state depends on it — so re-fetching it and
/// swapping the `<link>` is indistinguishable from having built it that way,
/// and it costs none of what a reload costs: scroll position, an open dialog,
/// whatever was typed into a form.
///
/// Anything else is a reload, and mixtures are too — once the output has
/// moved: a burst that rebuilt to the same bytes never gets here (D166). A burst containing a
/// stylesheet *and* a component is a burst whose module graph moved, and
/// swapping only the styles would leave a page half updated — which is worse
/// than reloading, because it looks like it worked.
fn update_for(changed: &[PathBuf]) -> Update {
    if !changed.is_empty() && changed.iter().all(|path| is_stylesheet(path)) {
        Update::Css
    } else {
        Update::Reload
    }
}

/// Blocks until the server is listening, or long enough that waiting is
/// clearly not the answer.
///
/// The link's `ready` (D207) answers first when the server binds through
/// `serve()`; a connect is the fallback, for a server that listens some other
/// way. A connect, not a health check: what the page needs is a socket that
/// answers. The bound is generous because a slow first request is better than
/// a reload, and finite because a child that never binds must not wedge the
/// dev loop. `false` when the server exited instead.
async fn wait_until_listening(
    port: u16,
    child: &mut Option<Child>,
    ready: &mut tokio::sync::watch::Receiver<Option<(u32, u16)>>,
) -> bool {
    let pid = child.as_ref().and_then(Child::id);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        // It will not listen now, and the loop reports the exit itself. The
        // status is kept for that.
        if let Some(child) = child
            && !matches!(child.try_wait(), Ok(None))
        {
            return false;
        }
        if ready
            .borrow_and_update()
            .is_some_and(|(from, _)| Some(from) == pid)
        {
            return true;
        }
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            return true;
        }
        // Both cancel-safe: a `changed` that loses the race is seen by the
        // `borrow_and_update` above on the next pass.
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(10)) => {}
            _ = ready.changed() => {}
        }
    }
    true
}

/// Hears every linked server for the life of the loop (D207): an unhandled
/// error or a crash becomes the overlay — the terminal already has it, the
/// child printed it — and `ready` is published for the restart that waits on
/// it.
async fn hear_servers(
    mut events: tokio::sync::mpsc::UnboundedReceiver<crate::link::Event>,
    reload: broadcast::Sender<Update>,
    ready: tokio::sync::watch::Sender<Option<(u32, u16)>>,
    names: Names,
    ports: crate::proxy::ServerPorts,
    several: bool,
) {
    use crate::link::Event;
    let name_of = |pid: u32| {
        names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&pid)
            .cloned()
    };
    while let Some(event) = events.recv().await {
        let (pid, message) = match event {
            Event::Error { pid, text } => (pid, text),
            Event::Crash { pid, message } => (pid, message),
            Event::Ready { pid, port } => {
                // The port a server says it bound is the one the proxy uses,
                // over the one it was handed.
                if let Some(name) = name_of(pid) {
                    ports
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(name, port);
                }
                ready.send_replace(Some((pid, port)));
                continue;
            }
            Event::Gone { .. } => continue,
        };
        let _ = reload.send(Update::ServerError {
            server: if several { name_of(pid) } else { None },
            message: crate::devserver::strip_ansi(&message),
        });
    }
}

/// Stops the server child: through the link when it has one — a graceful
/// drain on every platform, Windows included — and by signal otherwise.
async fn stop_child(process: &mut Child, leader: Option<&crate::link::Leader>, grace: Duration) {
    let linked = process
        .id()
        .zip(leader)
        .is_some_and(|(pid, leader)| leader.stop(pid));
    if !linked {
        crate::watch::stop(process, grace).await;
        return;
    }
    // The drain is bounded by the same grace inside the child; a little more
    // here, so its own deadline is the one that fires.
    if tokio::time::timeout(grace + Duration::from_millis(500), process.wait())
        .await
        .is_err()
    {
        eprintln!("esdev: the program did not stop within the grace period, killing it");
        let _ = process.kill().await;
        let _ = process.wait().await;
    }
}

/// Whether a path is a stylesheet: by extension, or because a build read it
/// as one — a `.scss` a plugin compiled to CSS is a stylesheet as much as a
/// `.css` is.
///
/// `.module.css` counts: a CSS Module's class names are derived from its
/// *path*, so editing its contents renames nothing and what comes out is the
/// same stylesheet with different rules in it.
fn is_stylesheet(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("css"))
        || crate::build::is_stylesheet_input(path)
        || es_runtime_default_providers::path::canonicalize(path)
            .is_ok_and(|canonical| crate::build::is_stylesheet_input(&canonical))
}

/// Where the output that `dev.run` names lands.
/// A fingerprint of everything the running server might read.
///
/// Its own output, and whatever else the build left **beside** it — the
/// template a server splices its render into, a manifest it loads at startup —
/// because a server reads from its own directory and the runtime resolves a
/// relative path against the entry module's.
///
/// The client asset directory is left out, and it is the whole point: it is
/// where every stylesheet and browser bundle lands, so including it would make
/// every CSS edit look like a reason to restart. Nothing in there is read by
/// the server; the browser fetches it over HTTP, from a URL that has not
/// changed.
///
/// **Contents, not timestamps.** Every rebuild rewrites `server.js` whether or
/// not a byte of it changed, so a modification time would say "different" every
/// time and this would be the unconditional restart it replaces. Reading a
/// megabyte twice is nothing beside the build that just produced it.
fn fingerprint(output: &Path) -> u64 {
    match output.parent() {
        Some(dir) => tree_fingerprint(dir, true),
        None => 0,
    }
}

/// A fingerprint of what the page loads: everything the dev build wrote
/// except the files the server targets wrote (D166, D219).
///
/// The page is told to reload only when this moves. A file created in the
/// project that nothing imports rebuilds to the same bytes, and reloading for
/// it throws away the page's state to show what it already shows. Comparing
/// the output rather than asking whether the file is in the module graph is
/// what keeps it right for every plugin: a glob, a file-based route or a
/// copied asset that does pick the new file up changes the output, and that
/// reloads. The servers' own files are left out, so an edit to server code
/// alone restarts the server and leaves the page and its state alone.
///
/// A project with no browser build has nothing left here, and nothing to
/// lose by it: no build injects esdev's client into a page its server renders
/// whole, so there is no page listening to tell.
fn page_fingerprint(devdir: &Path, server_files: &std::collections::HashSet<PathBuf>) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut entries: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    collect(devdir, false, &mut entries);
    entries.retain(|(path, _)| !server_files.contains(path));
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    entries.hash(&mut hasher);
    hasher.finish()
}

/// Every file under `dir`, path and contents, hashed in path order.
fn tree_fingerprint(dir: &Path, skip_assets: bool) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut entries: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    collect(dir, skip_assets, &mut entries);
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    entries.hash(&mut hasher);
    hasher.finish()
}

/// Walks `dir`, skipping the client assets when asked. Unreadable is empty: a
/// directory the build has not written yet is a fingerprint that changes once
/// it has.
fn collect(dir: &Path, skip_assets: bool, into: &mut Vec<(PathBuf, Vec<u8>)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            if skip_assets
                && path
                    .file_name()
                    .is_some_and(|name| name == crate::html::ASSET_DIR)
            {
                continue;
            }
            collect(&path, skip_assets, into);
        } else if let Ok(bytes) = std::fs::read(&path) {
            into.push((path, bytes));
        }
    }
}

fn running_output(project: &Settings, name: &str) -> Result<PathBuf, String> {
    let target = project
        .targets
        .iter()
        .find(|target| target.name == name)
        .ok_or_else(|| format!("no target called {name}"))?;
    if target.is_html() {
        return Err(format!(
            "`start`'s `run` names {name}, which builds an HTML file.\n\n\
             There is nothing to run: a document is served, not executed. Leave \
             `run` out and esdev serves the output itself."
        ));
    }
    // Under the dev directory: the loop runs the development build, which is
    // what the last rebuild wrote — never the deployment in `dist/`.
    Ok(project
        .source
        .root
        .join(project.start.out_dir())
        .join(crate::build::output_path(target)))
}

/// The directory to serve when no target is run.
///
/// The HTML target's output, because that is what a frontend-only project has
/// and there is nothing else it could sensibly mean. Two of them is a
/// multi-page app, where the directory is shared and either answer is the same
/// one — but nothing is guessed if the config already said.
fn serve_dir(project: &Settings) -> Result<Option<PathBuf>, String> {
    let Some(web) = &project.start.web else {
        if project.start.servers.is_empty() {
            return Err(nothing_to_start(project));
        }
        // Servers alone: each serves what it serves; esdev's listener is the
        // update channel.
        return Ok(None);
    };
    // A proxy rule taking every path leaves no file for esdev to answer with.
    if project
        .start
        .proxy()
        .iter()
        .any(|(prefix, _)| prefix == "/")
    {
        return Ok(None);
    }
    let target = project
        .targets
        .iter()
        .find(|target| target.name == web.target)
        .ok_or_else(|| format!("`dev.servers.{}` names no target", web.name))?;
    let Output::Dir(dir) = &target.output else {
        return Err("an HTML target writes a directory".to_string());
    };
    // The development build, like everything else the loop reads.
    Ok(Some(
        project.source.root.join(project.start.out_dir()).join(dir),
    ))
}

/// What `esdev start` says to a project with no `dev.servers`: the entry its
/// targets suggest, as the file would hold it (D235).
fn nothing_to_start(project: &Settings) -> String {
    let html = project
        .targets
        .iter()
        .find(|target| target.is_html() && !target.lib);
    let server = project.targets.iter().find(|target| {
        !target.is_html()
            && !target.lib
            && !target.run_after_build
            && target.runs_in() != crate::config::Platform::Browser
    });
    let entry = match (html, server) {
        (Some(html), _) if html.name == "web" => "\"web\": { \"port\": 5173 }".to_string(),
        (Some(html), _) => format!(
            "\"web\": {{ \"target\": \"{}\", \"port\": 5173 }}",
            html.name
        ),
        (None, Some(server)) => format!("\"{}\": {{ \"port\": 3000 }}", server.name),
        (None, None) => "\"server\": { \"port\": 3000 }".to_string(),
    };
    format!(
        "there is nothing for `esdev start` to run or serve.\n\n\
         `dev.servers` names each service and its port — an HTML target is served \
         by esdev, a server target is run:\n\n  \
         \"dev\": {{ \"servers\": {{ {entry} }} }}"
    )
}

/// Every directory the build writes into.
///
/// That is one directory: the dev loop mirrors every target output underneath
/// it, so ignoring it ignores them all. `dist` and `target` are ignored by
/// name already ([`crate::watch`]), but an output directory is whatever the
/// config called it, and only the config knows.
///
/// The watcher has to ignore these or it never settles: a rebuild writes files,
/// the watcher sees them, and it rebuilds.
fn output_dirs(project: &Settings) -> Vec<PathBuf> {
    vec![project.source.root.join(project.start.out_dir())]
}

/// Whether a changed path is one to rebuild for.
///
/// A wider net than `--watch`'s, because a build has more inputs than a run
/// does: an `index.html`, a stylesheet and an image in `public` are all things
/// a target names, and a save that appears to do nothing is worse than a
/// rebuild that costs milliseconds.
fn is_source(path: &Path, root: &Path, outputs: &[PathBuf], gitignore: Option<&Gitignore>) -> bool {
    if outputs.iter().any(|output| path.starts_with(output)) {
        return false;
    }
    // A path outside the rules' own root is not theirs to judge — a linked
    // package's, a watched path's — and asking `ignore` about one panics.
    if gitignore.is_some_and(|rules| {
        path.starts_with(rules.path())
            && matches!(
                rules.matched_path_or_any_parents(path, path.is_dir()),
                Match::Ignore(_)
            )
    }) {
        return false;
    }
    crate::watch::is_interesting(path, root)
        || crate::watch::is_asset(path, root)
        // Copied whole whatever its files are called (D296).
        || path.starts_with(root.join(crate::build::PUBLIC_DIR))
        || is_read_by_a_build(path)
}

/// Whether the last builds read `path`: a module a plugin compiles, whatever
/// its extension, or a file a plugin said its output depends on. The
/// extensions above cover what could become an input; this covers what is one.
fn is_read_by_a_build(path: &Path) -> bool {
    crate::build::is_input(path)
        || es_runtime_default_providers::path::canonicalize(path)
            .is_ok_and(|canonical| crate::build::is_input(&canonical))
}

/// The project tree plus every explicitly scoped read path in the config.
///
/// A scoped read path can name an external config, certificate or data file
/// that should rebuild the running program when it changes. Only scoped
/// `--allow-read=...` entries add roots; an unscoped grant has no finite path
/// to register.
fn watch_roots(project: &Settings) -> Vec<PathBuf> {
    let mut roots = vec![project.source.root.clone()];
    // What the project links from outside it builds into it, so an edit there
    // is a rebuild (D234).
    for linked in crate::linked::linked_sources(&project.source.root) {
        if !roots.contains(&linked) {
            roots.push(linked);
        }
    }
    for configured in &project.watch_paths {
        let paths: Vec<&str> = match configured.strip_prefix("--allow-read=") {
            Some(paths) => paths.split(',').map(str::trim).collect(),
            None => vec![configured],
        };
        for path in paths.into_iter().filter(|path| !path.is_empty()) {
            let path = Path::new(path);
            let path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                project.source.root.join(path)
            };
            if !roots.contains(&path) {
                roots.push(path);
            }
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    /// Ready timing reads in human units: milliseconds under a second, one
    /// decimal over it.
    #[test]
    fn ready_timing_reads_in_human_units() {
        assert_eq!(format_duration(std::time::Duration::from_millis(0)), "0ms");
        assert_eq!(
            format_duration(std::time::Duration::from_millis(182)),
            "182ms"
        );
        assert_eq!(
            format_duration(std::time::Duration::from_millis(999)),
            "999ms"
        );
        assert_eq!(
            format_duration(std::time::Duration::from_millis(1000)),
            "1.0s"
        );
        assert_eq!(
            format_duration(std::time::Duration::from_millis(2340)),
            "2.3s"
        );
    }

    /// One loop pass reads as one line: what was sent, and whether the
    /// server is new — a restart never passes as a plain reload.
    #[test]
    fn a_loop_pass_reads_as_one_line() {
        let patch = |n: usize| Update::Patch {
            changed_ids: (0..n).map(|i| format!("m{i}")).collect(),
            stale_ids: Vec::new(),
            generation: 1,
        };
        assert_eq!(cycle_summary(&patch(3), false), "updated 3 modules");
        assert_eq!(cycle_summary(&patch(1), false), "updated 1 module");
        assert_eq!(
            cycle_summary(&patch(2), true),
            "restarted server, updated 2 modules"
        );
        assert_eq!(cycle_summary(&Update::Css, false), "swapped stylesheet");
        assert_eq!(
            cycle_summary(&Update::Css, true),
            "restarted server, swapped stylesheet"
        );
        assert_eq!(cycle_summary(&Update::Reload, false), "reloaded");
        assert_eq!(cycle_summary(&Update::Reload, true), "restarted server");
        assert_eq!(
            cycle_summary(
                &Update::Error {
                    message: "boom".to_string()
                },
                false
            ),
            "errored"
        );
    }

    /// A stylesheet is the one thing that can be replaced in a page that is
    /// already running, so it is the one thing that does not cost a reload.
    #[test]
    fn a_stylesheet_only_burst_is_swapped_rather_than_reloaded() {
        assert!(matches!(
            update_for(&paths(&["styles/app.css"])),
            Update::Css
        ));
        // Several, which is what an `@import` chain saved at once looks like.
        assert!(matches!(
            update_for(&paths(&["styles/app.css", "src/app/Callout.module.css"])),
            Update::Css
        ));
        // A CSS Module counts: its class names come from its *path*, so editing
        // its contents renames nothing and the output is the same stylesheet.
        assert!(matches!(
            update_for(&paths(&["src/app/Callout.module.css"])),
            Update::Css
        ));
        assert!(matches!(
            update_for(&paths(&["styles/APP.CSS"])),
            Update::Css
        ));
    }

    /// Anything else moved the module graph, and so did a burst that merely
    /// *contained* something else — swapping only the styles there would leave
    /// a page half updated, which is worse than reloading it, because it looks
    /// like it worked.
    /// What the server targets wrote is not the page's: a changed server
    /// bundle leaves the page's fingerprint where it was (D219).
    #[test]
    fn the_page_fingerprint_leaves_out_the_servers_files() {
        let dir = std::env::temp_dir().join(format!("esdev-fp-server-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(crate::html::ASSET_DIR)).unwrap();
        std::fs::write(dir.join("index.html"), "<p>one</p>").unwrap();
        std::fs::write(dir.join("server.js"), "one").unwrap();
        std::fs::write(dir.join("server.js.map"), "{}").unwrap();
        let servers: std::collections::HashSet<PathBuf> =
            [dir.join("server.js"), dir.join("server.js.map")].into();
        let first = page_fingerprint(&dir, &servers);
        std::fs::write(dir.join("server.js"), "two").unwrap();
        std::fs::write(dir.join("server.js.map"), "{\"v\":3}").unwrap();
        assert_eq!(
            page_fingerprint(&dir, &servers),
            first,
            "a server edit moved the page"
        );
        std::fs::write(dir.join(crate::html::ASSET_DIR).join("main.js"), "1").unwrap();
        assert_ne!(
            page_fingerprint(&dir, &servers),
            first,
            "a page edit did not"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// `esdev:server-update` names the servers and the changed sources,
    /// root-relative with a leading `/`; a path outside the root is left out
    /// rather than leaked whole.
    #[test]
    fn the_server_update_names_servers_and_root_relative_files() {
        let root = Path::new("/work/app");
        let update = server_update(
            root,
            vec!["api".to_string()],
            &[
                root.join("app/todos/loader.js"),
                PathBuf::from("/elsewhere/x.js"),
                // One save, reported twice inside the debounce.
                root.join("app/todos/loader.js"),
            ],
        );
        let Update::Event { name, data } = update else {
            panic!("not an event");
        };
        assert_eq!(name, "esdev:server-update");
        let data: serde_json::Value = serde_json::from_str(&data).unwrap();
        assert_eq!(data["servers"], serde_json::json!(["api"]));
        assert_eq!(data["files"], serde_json::json!(["/app/todos/loader.js"]));
    }

    /// The page's fingerprint moves with what the build wrote — a new file
    /// or a changed byte — and with nothing else (D166).
    #[test]
    fn the_output_fingerprint_follows_contents_not_writes() {
        let dir = std::env::temp_dir().join(format!("esdev-fp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(crate::html::ASSET_DIR)).unwrap();
        std::fs::write(dir.join("index.html"), "<p>one</p>").unwrap();
        let first = page_fingerprint(&dir, &std::collections::HashSet::new());
        // Rewritten with the same bytes, as every rebuild does.
        std::fs::write(dir.join("index.html"), "<p>one</p>").unwrap();
        assert_eq!(
            page_fingerprint(&dir, &std::collections::HashSet::new()),
            first
        );
        // The client assets are the page's, so they count here — and only
        // here: the server's fingerprint leaves them out.
        let server = fingerprint(&dir.join("index.html"));
        std::fs::write(dir.join(crate::html::ASSET_DIR).join("main.js"), "1").unwrap();
        assert_ne!(
            page_fingerprint(&dir, &std::collections::HashSet::new()),
            first
        );
        assert_eq!(fingerprint(&dir.join("index.html")), server);
        std::fs::write(dir.join("robots.txt"), "User-agent: *").unwrap();
        let with_new = page_fingerprint(&dir, &std::collections::HashSet::new());
        std::fs::write(dir.join("robots.txt"), "User-agent: x").unwrap();
        assert_ne!(
            page_fingerprint(&dir, &std::collections::HashSet::new()),
            with_new
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn anything_but_a_stylesheet_reloads() {
        assert!(matches!(
            update_for(&paths(&["src/app/Home.tsx"])),
            Update::Reload
        ));
        assert!(matches!(
            update_for(&paths(&["index.html"])),
            Update::Reload
        ));
        assert!(matches!(
            update_for(&paths(&["styles/app.css", "src/app/Home.tsx"])),
            Update::Reload
        ));
        // A file with no extension at all, which is not a stylesheet by any
        // reading and must not be treated as one by an `unwrap_or(true)`.
        assert!(matches!(update_for(&paths(&["Makefile"])), Update::Reload));
        // And a wake carrying nothing is not an invitation to swap nothing.
        assert!(matches!(update_for(&[]), Update::Reload));
    }

    /// The app gets the declared default port when it is free.
    #[test]
    fn a_free_declared_port_is_the_one_the_app_gets() {
        let port = any_free().expect("a free port");
        let app = app_port(Some(port), None)
            .expect("settled")
            .expect("a movable port");
        assert_eq!(app.port, port);
        assert_eq!(app.moved_from, None);
    }

    /// The collision this exists for: a second project moves to a free port
    /// and the app learns it through `PORT`.
    #[test]
    fn a_taken_declared_port_moves() {
        let held = std::net::TcpListener::bind(("0.0.0.0", 0)).expect("hold a port");
        let taken = held.local_addr().expect("its address").port();
        let app = app_port(Some(taken), None)
            .expect("settled")
            .expect("a movable port");
        assert_ne!(app.port, taken);
        assert_eq!(app.moved_from, Some(taken));
    }

    /// A port that was named is the port that was asked for, so it is not
    /// reported as a fallback from the configured default.
    #[test]
    fn a_named_port_is_not_reported_as_a_move() {
        let free = any_free().expect("a free port");
        let app = app_port(Some(8080), Some(free))
            .expect("settled")
            .expect("a movable port");
        assert_eq!(app.port, free);
        assert_eq!(app.moved_from, None, "a deliberate port read as a fallback");
    }

    /// A named port is a promise, so a busy one is an error rather than a
    /// quiet move to an address nobody is pointing at.
    #[test]
    fn a_named_port_that_is_taken_is_an_error() {
        let held = std::net::TcpListener::bind(("0.0.0.0", 0)).expect("hold a port");
        let taken = held.local_addr().expect("its address").port();
        let refused = app_port(Some(8080), Some(taken)).expect_err("refused");
        assert!(refused.contains("--port"), "{refused}");
        assert!(refused.contains("already listening"), "{refused}");
    }

    /// A port an outgoing connection holds cannot be listened on either, and
    /// there is no server to go looking for.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_port_a_connection_holds_is_not_called_a_server() {
        let server = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("listen");
        let client =
            std::net::TcpStream::connect(server.local_addr().expect("address")).expect("connect");
        let held = client.local_addr().expect("its address").port();
        let refused = app_port(Some(8080), Some(held)).expect_err("refused");
        assert!(refused.contains("outgoing connection"), "{refused}");
        assert!(!refused.contains("already listening"), "{refused}");
    }

    /// Projects without a declared default are left alone unless the user
    /// explicitly pins a port, which cannot be honored safely without it.
    #[test]
    fn a_project_that_does_not_say_where_it_listens_is_left_alone() {
        assert!(app_port(None, None).expect("settled").is_none());
    }

    /// Pinning a port without declaring the app's normal port gives a useful
    /// error rather than silently doing nothing.
    #[test]
    fn naming_a_port_a_project_cannot_use_says_what_is_missing() {
        let refused = app_port(None, Some(3000)).expect_err("refused");
        assert!(refused.contains("dev.servers"), "{refused}");
        assert!(refused.contains("PORT"), "{refused}");
    }

    /// A directory added to `.gitignore` while `esdev start` runs is ignored
    /// from then on, not only after a restart.
    #[test]
    fn a_gitignore_edited_while_the_loop_runs_is_read_again() {
        let root = std::env::temp_dir().join(format!("esdev-ignore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("shots")).expect("create project");
        std::fs::write(root.join(".gitignore"), "node_modules/\n").expect("write .gitignore");
        let shot = root.join("shots/01.png");
        let rules = crate::watch_tree::IgnoreRules::load(&root).expect("load");
        assert!(is_source(&shot, &root, &[], rules.current().as_ref()));

        std::fs::write(root.join(".gitignore"), "node_modules/\nshots/\n")
            .expect("edit .gitignore");
        assert!(
            rules.refresh(&root.join(".gitignore")),
            "the file's own change is taken, not rebuilt for"
        );
        assert!(!is_source(&shot, &root, &[], rules.current().as_ref()));
        assert!(!rules.refresh(&shot));

        // A file that no longer parses keeps the rules it had.
        std::fs::write(root.join(".gitignore"), "shots/\n[").expect("break .gitignore");
        rules.refresh(&root.join(".gitignore"));
        assert!(!is_source(&shot, &root, &[], rules.current().as_ref()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_build_s_own_output_is_not_a_change() {
        let root = Path::new("/p");
        let outputs = vec![PathBuf::from("/p/dist"), PathBuf::from("/p/.dev")];
        assert!(!is_source(
            Path::new("/p/dist/server.js"),
            root,
            &outputs,
            None
        ));
        assert!(!is_source(
            Path::new("/p/dist/assets/main.js"),
            root,
            &outputs,
            None
        ));
        assert!(!is_source(
            Path::new("/p/.dev/index.html"),
            root,
            &outputs,
            None
        ));

        assert!(is_source(
            Path::new("/p/src/server.ts"),
            root,
            &outputs,
            None
        ));
        assert!(is_source(Path::new("/p/index.html"), root, &outputs, None));
        assert!(is_source(
            Path::new("/p/public/styles.css"),
            root,
            &outputs,
            None
        ));
    }

    /// The dev loop mirrors every target output under one directory, so the
    /// watcher ignores that directory rather than each output in turn — and a
    /// save can never rebuild into the deployment.
    #[test]
    fn the_dev_directory_is_what_the_watcher_ignores() {
        let project = crate::settings::Settings::from_project(
            crate::config::parse(
                r#"{"build": {"targets": {"server": {"entry": "src/s.ts", "out": "build/server.js"}, "web": {"entry": "index.html", "outDir": "public_html"}}}}"#,
                PathBuf::from("/p"),
                "esdev.json",
            )
            .expect("parsed")
            .expect("a config"),
        );

        assert_eq!(output_dirs(&project), vec![PathBuf::from("/p/.dev")]);
    }

    /// A named dev directory is the same directory by another name, for the
    /// watcher and for everything the loop runs or serves.
    #[test]
    fn a_named_dev_directory_is_used_everywhere() {
        let project = crate::settings::Settings::from_project(
            crate::config::parse(
                r#"{"build": {"targets": {"server": {"entry": "src/s.ts", "out": "dist/server.js"}, "web": {"entry": "index.html", "outDir": "dist"}}}, "dev": {"servers": {"server": {}}, "outDir": "tmp-dev"}}"#,
                PathBuf::from("/p"),
                "esdev.json",
            )
            .expect("parsed")
            .expect("a config"),
        );

        assert_eq!(output_dirs(&project), vec![PathBuf::from("/p/tmp-dev")]);
        assert_eq!(
            running_output(&project, "server").expect("output"),
            PathBuf::from("/p/tmp-dev/dist/server.js")
        );
    }

    /// What the loop runs and serves is the development build: the server
    /// bundle it restarts, and the directory it serves a frontend from, both
    /// mirrored under the dev directory rather than read from the deployment.
    #[test]
    fn the_loop_runs_and_serves_the_development_builds() {
        let backend = crate::settings::Settings::from_project(
            crate::config::parse(
                r#"{"build": {"targets": {"server": {"entry": "src/s.ts", "out": "dist/server.js"}}}, "dev": {"servers": {"server": {}}}}"#,
                PathBuf::from("/p"),
                "esdev.json",
            )
            .expect("parsed")
            .expect("a config"),
        );
        assert_eq!(
            running_output(&backend, "server").expect("output"),
            PathBuf::from("/p/.dev/dist/server.js")
        );
        assert!(serve_dir(&backend).expect("served").is_none());

        let frontend = crate::settings::Settings::from_project(
            crate::config::parse(
                r#"{"build": {"targets": {"web": {"entry": "index.html", "outDir": "dist"}}}, "dev": {"servers": {"web": {}}}}"#,
                PathBuf::from("/p"),
                "esdev.json",
            )
            .expect("parsed")
            .expect("a config"),
        );
        assert_eq!(
            serve_dir(&frontend).expect("served"),
            Some(PathBuf::from("/p/.dev/dist"))
        );
    }

    fn settings(json: &str) -> crate::settings::Settings {
        crate::settings::Settings::from_project(
            crate::config::parse(json, PathBuf::from("/p"), "esdev.json")
                .expect("parsed")
                .expect("a config"),
        )
    }

    /// What the error suggests is what the file reads: the `dev.servers` it
    /// names, put into the project that has none, parses and serves or runs
    /// that project's target — the suggestion once named a `start` key the file
    /// had stopped having, and then a `dev.run` that D235 removed.
    #[test]
    fn nothing_to_run_suggests_keys_the_file_has() {
        for (targets, entry) in [
            (
                r#""build": {"targets": {"site": {"entry": "index.html", "outDir": "dist"}}}"#,
                "web",
            ),
            (
                r#""build": {"targets": {"api": {"entry": "a.ts", "out": "dist/a.js"}}}"#,
                "api",
            ),
        ] {
            let err =
                serve_dir(&settings(&format!("{{{targets}}}"))).expect_err("nothing to serve");
            let snippet = err
                .lines()
                .find_map(|line| line.trim().strip_prefix("\"dev\": "))
                .unwrap_or_else(|| panic!("no suggestion: {err}"));
            let json = format!("{{{targets}, \"dev\": {snippet}}}");
            let project = settings(&json);
            let named = project
                .start
                .web
                .as_ref()
                .map(|web| web.name.clone())
                .or_else(|| project.start.servers.first().map(|s| s.name.clone()));
            assert_eq!(named.as_deref(), Some(entry), "{json}");
        }
    }

    /// A prerender step is a release step: the loop builds the site it
    /// serves and leaves the step that writes the deliverable alone.
    #[test]
    fn the_loop_leaves_out_run_after_build_steps() {
        let site = settings(
            r#"{"build": {"targets": {"web": {"entry": "index.html", "outDir": "dist"}, "ssg": {"entry": "ssg.js", "out": ".ssg/ssg.js", "then": "run"}}}}"#,
        );
        assert_eq!(dev_targets(&site), vec!["web".to_string()]);
    }

    /// Without a step to leave out, the list stays empty — "all of them" —
    /// so a target added later is built without anyone listing it.
    #[test]
    fn without_a_step_the_loop_builds_every_target() {
        let app = settings(
            r#"{"build": {"targets": {"server": {"entry": "s.ts", "out": "dist/server.js"}, "web": {"entry": "index.html", "outDir": "dist/public"}}}, "dev": {"servers": {"server": {}}}}"#,
        );
        assert!(dev_targets(&app).is_empty());
    }

    /// An explicit list is the developer's word, including a step it names.
    #[test]
    fn watch_targets_can_opt_a_step_back_in() {
        let site = settings(
            r#"{"build": {"targets": {"web": {"entry": "index.html", "outDir": "dist"}, "ssg": {"entry": "ssg.js", "out": ".ssg/ssg.js", "then": "run"}}}, "dev": {"watch": {"targets": ["web", "ssg"]}}}"#,
        );
        assert_eq!(
            dev_targets(&site),
            vec!["web".to_string(), "ssg".to_string()]
        );
    }

    /// The target the loop runs is built even when it is also a step,
    /// because its output is what the loop starts.
    #[test]
    fn the_run_target_is_always_built() {
        let app = settings(
            r#"{"build": {"targets": {"server": {"entry": "s.ts", "out": "dist/server.js", "then": "run"}, "gen": {"entry": "gen.ts", "out": "dist/gen.js", "then": "run"}}}, "dev": {"servers": {"server": {}}}}"#,
        );
        assert_eq!(dev_targets(&app), vec!["server".to_string()]);
    }

    #[test]
    fn configured_watch_paths_are_additional_roots() {
        let project = crate::settings::Settings::from_project(
            crate::config::parse(
                r#"{ "build": { "targets": { "web": { "entry": "index.html", "outDir": "dist" } } },
                "dev": { "watch": { "paths": ["./config,local", "/etc/example"] } } }"#,
                PathBuf::from("/p"),
                "esdev.json",
            )
            .expect("config")
            .expect("project"),
        );
        assert_eq!(
            watch_roots(&project),
            vec![
                PathBuf::from("/p"),
                PathBuf::from("/p/config,local"),
                PathBuf::from("/etc/example")
            ]
        );
    }
}
