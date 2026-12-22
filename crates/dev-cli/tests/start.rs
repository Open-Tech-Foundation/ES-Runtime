//! `esdev start` writes development builds under the dev directory.
//!
//! No browser here: what is asserted is where the loop's builds land, not what
//! a page does with them (that is `tests/hot.rs`). Each test starts the real
//! loop on a fixture server project, waits until the app answers, and then
//! checks that the development bundle is under the dev directory — and that
//! `dist/`, the deployment `esdev build` writes, was never touched.
//!
//! The app port is never pinned: the fixture declares a default, the loop takes
//! it or any free one, and the test reads which from the loop's own stderr. A
//! fixed port would collide with whatever else is running, and the symptom
//! would not read as a collision.

// A test reporting why it skipped is talking to whoever reads the run.
#![allow(clippy::print_stderr)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

const SERVER: &str = r#"import { serve } from "runtime:http";
import { env } from "runtime:process";
const port = Number(env.PORT ?? "8080");
serve({ port }, () => new Response("ok"));
"#;

fn project(name: &str, esdev_json: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("esdev-start-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).expect("create the fixture");
    std::fs::write(dir.join("src/server.ts"), SERVER).expect("write the server");
    std::fs::write(dir.join("esdev.json"), esdev_json).expect("write the config");
    dir
}

/// A running dev loop, stopped and cleaned up however the test ends.
struct Loop {
    child: Child,
    dir: PathBuf,
}

impl Drop for Loop {
    fn drop(&mut self) {
        // Asked to stop, as a person or a CI job would ask, so it stops the
        // server it started. Killed outright, it cannot, and the server
        // outlives the test.
        #[cfg(unix)]
        {
            let _ = Command::new("kill")
                .args(["-TERM", &self.child.id().to_string()])
                .status();
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = self.child.try_wait() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Loop {
    fn start(dir: PathBuf) -> Loop {
        let child = Command::new(env!("CARGO_BIN_EXE_esdev"))
            .arg("start")
            .current_dir(&dir)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn esdev start");
        Loop { child, dir }
    }

    /// Reads stderr until the loop names the port the app is on, then polls it
    /// until it answers — the loop builds before it spawns, so the port is
    /// known before the server exists.
    fn wait_for_app(&mut self) -> u16 {
        let stderr = self.child.stderr.take().expect("stderr");
        let mut lines = BufReader::new(stderr).lines();
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut port = None;
        while Instant::now() < deadline {
            let Ok(Some(line)) = lines.next().transpose() else {
                break;
            };
            if let Some(at) = line.find("the app is on http://localhost:") {
                port = line[at + "the app is on http://localhost:".len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse()
                    .ok();
                break;
            }
        }
        let port = port.expect("the loop never named the app port");
        while Instant::now() < deadline {
            if get(port).contains("200") {
                return port;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        panic!("the app never answered on {port}");
    }
}

/// A plain HTTP GET over std, since these tests take no client dependency.
fn get(port: u16) -> String {
    let mut stream = match std::net::TcpStream::connect(("127.0.0.1", port)) {
        Ok(stream) => stream,
        Err(_) => return String::new(),
    };
    let _ = stream.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    let mut out = String::new();
    let _ = stream.read_to_string(&mut out);
    out
}

fn server_project(devdir: Option<&str>) -> String {
    // The start integration tests run in parallel. Distinct declared ports
    // keep their app listeners independent instead of making a test depend on
    // whether another one won the probe/release race.
    static NEXT_PORT: AtomicU16 = AtomicU16::new(20_000);
    let listen = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
    let start = match devdir {
        Some(dev) => format!(
            r#""dev": {{ "servers": {{ "server": {{ "port": {listen} }} }}, "outDir": "{dev}" }}"#
        ),
        None => format!(r#""dev": {{ "servers": {{ "server": {{ "port": {listen} }} }} }}"#),
    };
    format!(
        r#"{{ "build": {{ "targets": {{ "server": {{ "entry": "src/server.ts", "out": "dist/server.js" }} }} }},
              {start} }}"#
    )
}

#[test]
fn the_loop_builds_into_dot_dev_and_leaves_dist_alone() {
    let dir = project("default", &server_project(None));
    let mut dev = Loop::start(dir.clone());
    let port = dev.wait_for_app();

    assert!(get(port).contains("ok"), "the dev server answers");
    assert!(
        dir.join(".dev/dist/server.js").is_file(),
        "the development bundle is under .dev: {:?}",
        dir.join(".dev")
    );
    assert!(
        !dir.join("dist").exists(),
        "the deployment directory was written by the dev loop"
    );
}

#[test]
fn a_named_dev_directory_is_used_instead() {
    let dir = project("named", &server_project(Some("tmp-dev")));
    let mut dev = Loop::start(dir.clone());
    let port = dev.wait_for_app();

    assert!(get(port).contains("ok"), "the dev server answers");
    assert!(
        dir.join("tmp-dev/dist/server.js").is_file(),
        "the development bundle is under tmp-dev"
    );
    assert!(
        !dir.join(".dev").exists() && !dir.join("dist").exists(),
        "a build landed outside the named dev directory"
    );
}

#[test]
fn the_dev_child_uses_esdev_permissions_not_the_configured_production_grant() {
    let held = std::net::TcpListener::bind(("0.0.0.0", 0)).expect("hold the default port");
    let listen = held.local_addr().expect("held port").port();
    let dir = project(
        "development-permissions",
        &format!(
            r#"{{
              "build": {{ "targets": {{ "server": {{ "entry": "src/server.ts", "out": "dist/server.js" }} }} }},
              "dev": {{ "servers": {{ "server": {{ "port": {listen} }} }} }}
            }}"#
        ),
    );
    std::fs::write(
        dir.join("src/server.ts"),
        format!(
            "import {{ serve }} from \"runtime:http\";\n\
             import {{ env }} from \"runtime:process\";\n\
             serve({{ port: Number(env.PORT ?? \"{listen}\") }}, () => new Response(\"ok\"));\n"
        ),
    )
    .expect("write server that follows PORT");

    let mut dev = Loop::start(dir);
    let port = dev.wait_for_app();
    assert_ne!(port, listen, "esdev moved off the occupied declared port");
    assert!(
        get(port).contains("ok"),
        "the development child can read PORT"
    );
}

/// The loop narrates itself: a banner with ready timing and the app URL on
/// startup, then one line per save. No plumbing (no `ws://` line, no watch
/// path, no `127.0.0.1`) and the port still reads from the app sentence.
#[test]
fn the_loop_narrates_startup_and_every_save() {
    let dir = project("narrates", &server_project(None));
    let mut dev = Loop::start(dir.clone());
    let stderr = dev.child.stderr.take().expect("stderr");
    let mut lines = BufReader::new(stderr).lines();
    let deadline = Instant::now() + Duration::from_secs(120);

    let mut saw_ready = false;
    let mut port = None;
    while Instant::now() < deadline {
        let Ok(Some(line)) = lines.next().transpose() else {
            break;
        };
        assert!(!line.contains("ws://"), "plumbing in the banner: {line}");
        assert!(
            !line.contains("watching "),
            "plumbing in the banner: {line}"
        );
        assert!(!line.contains("127.0.0.1"), "use localhost: {line}");
        if line.contains("ready in") {
            saw_ready = true;
        }
        if let Some(at) = line.find("the app is on http://localhost:") {
            port = line[at + "the app is on http://localhost:".len()..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse()
                .ok();
        }
        if saw_ready && port.is_some() {
            break;
        }
    }
    assert!(saw_ready, "no ready banner");
    let port: u16 = port.expect("the loop never named the app port");

    // A save restarts the server and says so, once.
    std::fs::write(dir.join("src/server.ts"), SERVER.replace("ok", "ok2"))
        .expect("touch the server");
    let mut restarts = 0;
    while Instant::now() < deadline {
        let Ok(Some(line)) = lines.next().transpose() else {
            break;
        };
        if line.contains("restarted server") {
            restarts += 1;
            break;
        }
    }
    assert_eq!(restarts, 1, "no cycle line for the save");
    assert!(get(port).contains("ok"), "the restarted server answers");
}

/// A `"then": "run"` step is a release step: the loop builds and runs the
/// server, and neither bundles nor runs the step beside it.
#[test]
fn the_loop_skips_run_after_build_steps() {
    static PORT: AtomicU16 = AtomicU16::new(20_500);
    let listen = PORT.fetch_add(1, Ordering::Relaxed);
    let dir = project(
        "skips-steps",
        &format!(
            r#"{{ "build": {{ "targets": {{
                    "server": {{ "entry": "src/server.ts", "out": "dist/server.js" }},
                    "prerender": {{ "entry": "src/prerender.ts", "out": "gen/prerender.js", "then": "run" }} }} }},
                  "dev": {{ "servers": {{ "server": {{ "port": {listen} }} }} }} }}"#
        ),
    );
    std::fs::write(
        dir.join("src/prerender.ts"),
        "console.log(\"prerendered\");\n",
    )
    .expect("write the step");
    let mut dev = Loop::start(dir.clone());
    let port = dev.wait_for_app();

    assert!(get(port).contains("ok"), "the dev server answers");
    assert!(
        dir.join(".dev/dist/server.js").is_file(),
        "the server was built"
    );
    assert!(
        !dir.join(".dev/gen/prerender.js").exists(),
        "the release step was bundled by the dev loop"
    );
}

/// The esdev.json of a static site whose dev loop renders through a server of
/// its own (D224): `esdev build` prerenders, `esdev start` runs `render`.
fn dev_only_project(name: &str, listen: u16) -> PathBuf {
    let dir = project(
        name,
        &format!(
            r#"{{ "build": {{ "targets": {{
                    "prerender": {{ "entry": "src/prerender.ts", "out": "gen/prerender.js", "then": "run" }} }} }},
                  "dev": {{ "targets": {{ "render": {{ "entry": "src/server.ts", "out": "devserver/render.js" }} }},
                           "servers": {{ "render": {{ "port": {listen} }} }} }} }}"#
        ),
    );
    std::fs::write(
        dir.join("src/prerender.ts"),
        "import { write } from \"runtime:fs\";\nawait write(\"prerendered.txt\", \"yes\");\n",
    )
    .expect("write the step");
    dir
}

/// A `dev.targets` target is the dev loop's: `esdev start` builds it and runs
/// it as `dev.run` says (D224).
#[test]
fn the_loop_builds_and_runs_a_dev_target() {
    static PORT: AtomicU16 = AtomicU16::new(20_520);
    let listen = PORT.fetch_add(1, Ordering::Relaxed);
    let dir = dev_only_project("dev-target-runs", listen);
    let mut dev = Loop::start(dir.clone());
    let port = dev.wait_for_app();
    assert!(get(port).contains("ok"), "the dev target is the server");
    assert!(
        dir.join(".dev/devserver/render.js").is_file(),
        "built under .dev"
    );
}

/// ...and `esdev build` never builds it: the release output has no trace of
/// it, and naming it is refused with the reason (D224).
#[test]
fn a_release_build_never_builds_a_dev_target() {
    let dir = dev_only_project("dev-target-release", 20_539);
    let esdev = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_esdev"));
        command.current_dir(&dir);
        command
    };
    let built = esdev().arg("build").output().expect("spawn esdev build");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    assert!(
        dir.join("gen/prerendered.txt").is_file(),
        "the release step ran"
    );
    assert!(
        !dir.join("devserver").exists(),
        "a dev target was built for release"
    );
    assert!(
        !dir.join(".dev").exists(),
        "a release build wrote the dev directory"
    );

    let named = esdev()
        .args(["build", "--target=render"])
        .output()
        .expect("spawn esdev build");
    let stderr = String::from_utf8_lossy(&named.stderr);
    assert!(!named.status.success(), "a dev target was built by name");
    assert!(
        stderr.contains("--target=render is in `dev.targets`"),
        "{stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `finish` belongs to a release build (D153): the dev loop builds and runs
/// the project without calling it.
#[test]
fn the_loop_never_calls_finish() {
    static PORT: AtomicU16 = AtomicU16::new(20_600);
    let listen = PORT.fetch_add(1, Ordering::Relaxed);
    let dir = project(
        "never-finishes",
        &format!(
            r#"{{ "plugins": ["./finish.mjs"],
                  "build": {{ "targets": {{ "server": {{ "entry": "src/server.ts", "out": "dist/server.js" }} }} }},
                  "dev": {{ "servers": {{ "server": {{ "port": {listen} }} }} }} }}"#
        ),
    );
    std::fs::write(
        dir.join("finish.mjs"),
        "import { write } from \"runtime:fs\";\n\
         export default { name: \"finish\", finish: { handler: () => write(\"finished.txt\", \"yes\") } };\n",
    )
    .expect("write the plugin");
    let mut dev = Loop::start(dir.clone());
    let port = dev.wait_for_app();

    assert!(get(port).contains("ok"), "the dev server answers");
    assert!(
        !dir.join("finished.txt").exists(),
        "the dev loop called finish"
    );
}

/// `(ca, cert, key)` PEM: a private CA and a `localhost` server it signed.
fn private_ca() -> (String, String, String) {
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.distinguished_name.push(DnType::CommonName, "Private CA");
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().unwrap();
    let ca_pem = ca.self_signed(&ca_key).unwrap().pem();
    let key = KeyPair::generate().unwrap();
    let cert = CertificateParams::new(vec!["localhost".to_string()])
        .unwrap()
        .signed_by(&key, &Issuer::from_params(&ca, &ca_key))
        .unwrap();
    (ca_pem, cert.pem(), key.serialize_pem())
}

/// A server that answers with what its `fetch` of its own HTTPS listener got:
/// `secure` when the private CA is trusted, `refused` when it is not.
const TLS_CLIENT_SERVER: &str = r#"import { serve } from "runtime:http";
import { env } from "runtime:process";
const tls = serve(
  { hostname: "127.0.0.1", port: 0, secureTransport: "on", cert: env.CERT, key: env.KEY },
  () => new Response("secure"),
);
const secure = (await tls.addr).port;
serve({ port: Number(env.PORT ?? "8080") }, async () => {
  try { return new Response(await (await fetch(`https://localhost:${secure}/`)).text()); }
  catch { return new Response("refused"); }
});
"#;

/// Runs the loop over `TLS_CLIENT_SERVER` with `flags`, returning what the
/// app answered.
fn fetch_through_the_loop(name: &str, flags: &[&str]) -> String {
    let (ca, cert, key) = private_ca();
    let dir = project(name, &server_project(None));
    std::fs::write(dir.join("src/server.ts"), TLS_CLIENT_SERVER).expect("write the server");
    std::fs::write(dir.join("ca.pem"), ca).expect("write the CA");
    let child = Command::new(env!("CARGO_BIN_EXE_esdev"))
        .arg("start")
        .args(flags)
        .current_dir(&dir)
        .env("CERT", cert)
        .env("KEY", key)
        .env_remove("SSL_CERT_FILE")
        .env_remove("NODE_EXTRA_CA_CERTS")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn esdev start");
    let mut dev = Loop { child, dir };
    let port = dev.wait_for_app();
    get(port)
}

// `esdev start --tls-ca` reaches the server it runs (D197): the child's
// `fetch` trusts the named CA, and without the flag refuses it.
#[test]
fn the_dev_child_trusts_what_tls_ca_names() {
    let trusted = fetch_through_the_loop("tls-ca-trusted", &["--tls-ca=ca.pem"]);
    assert!(trusted.ends_with("secure"), "{trusted}");
    let refused = fetch_through_the_loop("tls-ca-refused", &[]);
    assert!(refused.ends_with("refused"), "{refused}");
}

// A CA file that cannot be trusted stops the loop before it builds anything.
#[test]
fn a_bad_tls_ca_stops_the_loop_before_it_starts() {
    let dir = project("tls-ca-missing", &server_project(None));
    let out = Command::new(env!("CARGO_BIN_EXE_esdev"))
        .args(["start", "--tls-ca=no-such-ca.pem"])
        .current_dir(&dir)
        .output()
        .expect("spawn esdev start");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!out.status.success(), "the loop started");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("--tls-ca=no-such-ca.pem: cannot read it"),
        "{err}"
    );
}

/// One GET of `path`; the whole response, or empty when nothing answers.
fn get_path(port: u16, path: &str) -> String {
    let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
        return String::new();
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    );
    let mut out = String::new();
    let _ = stream.read_to_string(&mut out);
    out
}

/// Stderr's lines, read on a thread of their own, so a wait for one can give
/// up at its deadline instead of blocking on a loop that never prints it.
fn lines_of(stderr: std::process::ChildStderr) -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// Reads lines until one contains `needle`; every line read, in order. Fails
/// at the deadline rather than waiting for ever.
fn read_until(lines: &std::sync::mpsc::Receiver<String>, needle: &str) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut seen = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok(line) = lines.recv_timeout(left) else {
            break;
        };
        let found = line.contains(needle);
        seen.push(line);
        if found {
            return seen;
        }
    }
    panic!("never saw {needle:?} in:\n{}", seen.join("\n"));
}

/// The port in the first `http://localhost:<port>` among `lines`.
fn port_in(lines: &[String]) -> u16 {
    lines
        .iter()
        .find_map(|line| {
            let at = line.find("http://localhost:")?;
            line[at + "http://localhost:".len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .ok()
        })
        .expect("no address named")
}

/// A first build that fails is not "ready": nothing runs and there is no app
/// address to open. The loop says so, and says ready once a save fixes it.
#[test]
fn a_failed_first_build_is_not_called_ready() {
    let dir = project("failed-first", &server_project(None));
    std::fs::write(dir.join("src/server.ts"), "export const x = ;\n").expect("break the server");
    let mut dev = Loop::start(dir.clone());
    let lines = lines_of(dev.child.stderr.take().expect("stderr"));

    let before = read_until(&lines, "the build failed");
    assert!(
        !before.iter().any(|line| line.contains("ready in")),
        "called ready after a failed build:\n{}",
        before.join("\n")
    );
    assert!(
        !before.iter().any(|line| line.contains("the app is on")),
        "an app address nothing listens on:\n{}",
        before.join("\n")
    );

    std::fs::write(dir.join("src/server.ts"), SERVER).expect("fix the server");
    let after = read_until(&lines, "the app is on http://localhost:");
    assert!(
        after.iter().any(|line| line.contains("ready in")),
        "{}",
        after.join("\n")
    );
    let port = port_in(&after);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !get(port).contains("ok") {
        assert!(Instant::now() < deadline, "the fixed app never answered");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// With a failed build and nothing built to load, a page request is answered
/// with the failure — not a blank 404 on every route — and a missing asset is
/// still a 404. Once a save fixes it, the page is served.
#[test]
fn a_page_with_nothing_built_shows_the_build_failure() {
    let dir = project(
        "failure-page",
        r#"{ "build": { "targets": { "web": { "entry": "index.html", "outDir": "dist" } } }, "dev": { "servers": { "web": {} } } }"#,
    );
    std::fs::write(
        dir.join("index.html"),
        "<!doctype html><title>t</title><script type=\"module\" src=\"./src/main.js\"></script>\n",
    )
    .expect("write the page");
    std::fs::write(dir.join("src/main.js"), "export const x = \"<b>\" + ;\n")
        .expect("break the script");
    let mut child = Command::new(env!("CARGO_BIN_EXE_esdev"))
        .args(["start", "--port=0"])
        .current_dir(&dir)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn esdev start");
    let stderr = child.stderr.take().expect("stderr");
    let mut dev = Loop {
        child,
        dir: dir.clone(),
    };
    let _ = &mut dev;
    let lines = lines_of(stderr);
    let before = read_until(&lines, "shows the error until then");
    assert!(!before.iter().any(|line| line.contains("ready in")));
    let port = port_in(&before);

    for route in ["/", "/about"] {
        let page = get_path(port, route);
        assert!(page.starts_with("HTTP/1.1 500"), "{route}: {page}");
        assert!(page.contains("text/html"), "{route}: {page}");
        assert!(page.contains("Build failed"), "{route}: {page}");
        assert!(page.contains("PARSE_ERROR"), "{route}: {page}");
        assert!(
            page.contains("/@esdev/hmr"),
            "no client to reload it: {page}"
        );
    }
    // Source quoted in the error is text, never markup.
    let page = get_path(port, "/");
    assert!(!page.contains("\"<b>\""), "unescaped source: {page}");
    assert!(page.contains("&lt;b&gt;"), "{page}");
    let asset = get_path(port, "/missing.png");
    assert!(asset.starts_with("HTTP/1.1 404"), "{asset}");

    std::fs::write(dir.join("src/main.js"), "export const x = 1;\n").expect("fix the script");
    read_until(&lines, "ready in");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let page = get_path(port, "/");
        if page.starts_with("HTTP/1.1 200") {
            assert!(page.contains("<title>t</title>"), "{page}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the fixed page was never served: {page}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The endpoint is bound before the first build, so a taken port fails at
/// once; a page asked for while that build runs waits for it and is the page,
/// never a 404 for a file that is about to exist.
#[test]
fn a_page_asked_for_during_the_first_build_waits_for_it() {
    let dir = project(
        "early-request",
        r#"{ "plugins": ["./slow.mjs"],
             "build": { "targets": { "web": { "entry": "index.html", "outDir": "dist" } } },
             "dev": { "servers": { "web": {} } } }"#,
    );
    std::fs::write(
        dir.join("index.html"),
        "<!doctype html><title>early</title><script type=\"module\" src=\"./src/main.js\"></script>\n",
    )
    .expect("write the page");
    std::fs::write(dir.join("src/main.js"), "export const x = 1;\n").expect("write the script");
    // Two seconds inside the first build: the request below lands in them.
    std::fs::write(
        dir.join("slow.mjs"),
        "export default { name: \"slow\", transform: { filter: { id: /main\\.js$/ },\n\
         handler: async () => { await new Promise((r) => setTimeout(r, 2000)); return null; } } };\n",
    )
    .expect("write the plugin");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .expect("a free port");
    let child = Command::new(env!("CARGO_BIN_EXE_esdev"))
        .args(["start", &format!("--port={port}")])
        .current_dir(&dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn esdev start");
    let _dev = Loop {
        child,
        dir: dir.clone(),
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    let page = loop {
        assert!(Instant::now() < deadline, "the endpoint never answered");
        let answer = get_path(port, "/");
        if !answer.is_empty() {
            break answer;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(page.starts_with("HTTP/1.1 200"), "the first answer: {page}");
    assert!(page.contains("<title>early</title>"), "{page}");
}

/// Behind a mapped port or a reverse proxy the browser's address is not the one
/// esdev bound, so the page esdev serves connects back to its own origin, and
/// esdev answers there. The dev directory's old chunks go at startup, and what
/// esdev did not write stays.
#[test]
fn a_page_esdev_serves_updates_over_its_own_origin_and_old_chunks_go() {
    let dir = project(
        "origin",
        r#"{ "build": { "targets": { "web": { "entry": "index.html", "outDir": "dist" } } }, "dev": { "servers": { "web": {} } } }"#,
    );
    std::fs::write(
        dir.join("index.html"),
        "<!doctype html><title>t</title><script type=\"module\" src=\"./src/main.js\"></script>\n",
    )
    .expect("write the page");
    std::fs::write(
        dir.join("src/main.js"),
        "import('./page.js').then((m) => m.default());\n",
    )
    .expect("write the script");
    let page = |n: usize| {
        std::fs::write(
            dir.join("src/page.js"),
            format!("export default () => console.log('version {n}');\n"),
        )
        .expect("write the page's module");
    };
    page(0);
    let assets = dir.join(".dev/dist/assets");
    std::fs::create_dir_all(&assets).expect("create assets");
    std::fs::write(
        assets.join("page-zvt2tSFS.js"),
        "__rolldown_runtime__.registerGraph({});",
    )
    .expect("write an old chunk");
    std::fs::write(assets.join("data-zvt2tSFS.js"), "the server's own").expect("write data");

    let mut child = Command::new(env!("CARGO_BIN_EXE_esdev"))
        .args(["start", "--port=0"])
        .current_dir(&dir)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn esdev start");
    let stderr = child.stderr.take().expect("stderr");
    let _dev = Loop {
        child,
        dir: dir.clone(),
    };
    let lines = lines_of(stderr);
    let port = port_in(&read_until(&lines, "http://localhost:"));
    let html = get_path(port, "/");
    assert!(html.contains("[location.host,location.hostname+"), "{html}");

    // The handshake as a browser sends it from a port mapped to this one.
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    write!(
        stream,
        "GET /@esdev/hmr HTTP/1.1\r\nHost: localhost:18080\r\nOrigin: http://localhost:18080\r\n\
         Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    )
    .expect("send the handshake");
    let mut head = [0u8; 12];
    stream.read_exact(&mut head).expect("an answer");
    assert_eq!(&head, b"HTTP/1.1 101");

    let chunks = || {
        let mut names: Vec<String> = std::fs::read_dir(&assets)
            .expect("read assets")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("page-"))
            .collect();
        names.sort();
        names
    };
    assert_eq!(chunks().len(), 1, "an old chunk stayed: {:?}", chunks());
    assert!(!assets.join("page-zvt2tSFS.js").exists());

    // Saved often enough that the first versions are no longer kept.
    for n in 1..=11 {
        page(n);
        read_until(&lines, "updated 1 module");
    }
    assert_eq!(chunks().len(), 9, "{:?}", chunks());
    assert!(assets.join("data-zvt2tSFS.js").exists());
}

/// `public/` is served by the dev loop with nothing naming it (D296), and a
/// save in it reaches the page, whatever the file is called.
#[test]
fn the_loop_serves_public_and_follows_a_save_in_it() {
    let dir = project(
        "public",
        r#"{ "build": { "targets": { "web": { "entry": "index.html", "outDir": "dist" } } }, "dev": { "servers": { "web": {} } } }"#,
    );
    std::fs::write(
        dir.join("index.html"),
        "<!doctype html><title>t</title><script type=\"module\" src=\"./src/main.js\"></script>\n",
    )
    .expect("write the page");
    std::fs::write(dir.join("src/main.js"), "console.log(1);\n").expect("write the script");
    std::fs::create_dir_all(dir.join("public")).expect("create public");
    std::fs::write(dir.join("public/data.custom"), "first").expect("write a file");
    let mut child = Command::new(env!("CARGO_BIN_EXE_esdev"))
        .args(["start", "--port=0"])
        .current_dir(&dir)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn esdev start");
    let stderr = child.stderr.take().expect("stderr");
    let _dev = Loop {
        child,
        dir: dir.clone(),
    };
    let lines = lines_of(stderr);
    let port = port_in(&read_until(&lines, "http://localhost:"));
    let served = |want: &str| {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let answer = get_path(port, "/data.custom");
            if answer.ends_with(want) {
                return;
            }
            assert!(Instant::now() < deadline, "never served {want:?}: {answer}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    served("\r\n\r\nfirst");
    // The same length, so only its time says it changed.
    std::fs::write(dir.join("public/data.custom"), "again").expect("save it");
    served("\r\n\r\nagain");
}

/// A server that exits as it starts is not reported as restarted, and is not
/// waited for as one that is slow to listen.
#[test]
fn a_server_that_exits_as_it_starts_was_not_restarted() {
    let dir = project("dies", &server_project(None));
    let mut child = Command::new(env!("CARGO_BIN_EXE_esdev"))
        .arg("start")
        .current_dir(&dir)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn esdev start");
    let lines = lines_of(child.stderr.take().expect("stderr"));
    let app = Loop {
        child,
        dir: dir.clone(),
    };
    let port = port_in(&read_until(&lines, "http://localhost:"));
    let deadline = Instant::now() + Duration::from_secs(60);
    while !get(port).contains("200") {
        assert!(Instant::now() < deadline, "the server never answered");
        std::thread::sleep(Duration::from_millis(50));
    }

    std::fs::write(
        dir.join("src/server.ts"),
        "throw new Error(\"no database\");\n",
    )
    .expect("break the server");
    let seen = read_until(&lines, "the server exited").join("\n");
    assert!(seen.contains("no database"), "{seen}");
    assert!(!seen.contains("restarted"), "{seen}");

    // Mended, it is.
    std::fs::write(dir.join("src/server.ts"), SERVER).expect("mend the server");
    read_until(&lines, "restarted server");
    assert!(get(port).contains("200"));
    drop(app);
}
