//! `esdev start` and `esdev preview`: the release build, before it is a deployment.

use super::*;

/// The dev loop serves a build that is not the one that ships — NODE_ENV is
/// "development" and nothing is hashed — so the last look before deploying has
/// to be at the release output itself.
#[test]
fn preview_serves_the_build_with_a_route_fallback() {
    let dir = build_dir("b_preview");
    std::fs::create_dir_all(dir.join("src")).expect("create src");
    write_in(
        &dir,
        "src/main.ts",
        "document.body.innerHTML = `<h1>${import.meta.env.MODE}</h1>`;\n",
    );
    write_in(
        &dir,
        "index.html",
        "<!doctype html><html><body>\
         <script type=\"module\" src=\"./src/main.ts\"></script></body></html>\n",
    );
    write_in(
        &dir,
        "esdev.json",
        "{ \"build\": { \"targets\": { \"web\": { \"entry\": \"index.html\", \"outDir\": \"dist\" } } } }\n",
    );

    // Nothing built yet: a preview serves what a build wrote, and says so
    // rather than opening a port onto an empty directory.
    let unbuilt = esdev_in(&dir)
        .args(["preview", "--port=0"])
        .output()
        .expect("spawn esdev preview");
    assert!(!unbuilt.status.success(), "{}", stdout(&unbuilt));
    assert!(
        stderr(&unbuilt).contains("esdev build"),
        "{}",
        stderr(&unbuilt)
    );

    let built = esdev_in(&dir)
        .arg("build")
        .output()
        .expect("spawn esdev build");
    assert!(built.status.success(), "{}", stderr(&built));

    let port = test_port("preview");
    let mut command = esdev_in(&dir);
    command
        .args(["preview", "--spa", &format!("--port={port}")])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let _server = Supervisor(Some(command.spawn().expect("spawn esdev preview")));

    let index = wait_for_http(port, "/", |response| response.contains("<!doctype html"));
    assert!(index.contains("<script"), "{index}");
    // The document points at the hashed bundle a release build wrote, which is
    // the half `esdev start` cannot show.
    assert!(index.contains("/assets/main-"), "{index}");

    // With --spa, a reload on a route the router owns has to reach the router.
    let route = http_get(port, "/about").expect("a response");
    assert!(route.contains("200 OK"), "{route}");
    assert!(route.contains("<script"), "{route}");

    // …and a missing file that is not a route is still missing.
    let missing = http_get(port, "/nope.js").expect("a response");
    assert!(missing.contains("404"), "{missing}");
}

/// `--spa` is a switch: a value would read as a fallback file it does not take.
#[test]
fn preview_spa_takes_no_value() {
    let out = esdev()
        .args(["preview", "--spa=shell.html", "--dir=."])
        .output()
        .expect("spawn esdev preview");
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("--spa"), "{}", stderr(&out));
}

/// A server bundle is run, not served — and by the binary that will run it in
/// production.
#[test]
fn preview_says_a_server_project_is_run_rather_than_served() {
    let dir = build_dir("b_preview_server");
    std::fs::create_dir_all(dir.join("src")).expect("create src");
    write_in(&dir, "src/api.ts", "export default 1;\n");
    write_in(
        &dir,
        "esdev.json",
        "{ \"build\": { \"targets\": { \"api\": { \"entry\": \"src/api.ts\", \
         \"out\": \"dist/api.js\" } } } }\n",
    );

    let out = esdev_in(&dir)
        .args(["preview", "--port=0"])
        .output()
        .expect("spawn esdev preview");
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("esrun"), "{}", stderr(&out));
}

/// A raw request head with the given `Host` and extra header lines; the whole
/// answer, as text.
fn raw_request(port: u16, path: &str, host: &str, extra: &str) -> String {
    use std::io::{Read, Write};

    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set read timeout");
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {host}\r\n{extra}Connection: close\r\n\r\n"
    )
    .expect("write");
    let mut response = Vec::new();
    // An upgrade holds the connection open: what arrived before the timeout
    // is the answer.
    let _ = stream.read_to_end(&mut response);
    String::from_utf8_lossy(&response).into_owned()
}

/// D257 through the real binary: a rebound name is refused before anything is
/// served, `dev.allowedHosts` admits a name of the project's, the update
/// channel refuses a page from a foreign origin, and a 404 does not name the
/// directory on disk.
#[test]
fn preview_answers_only_names_it_is_reached_by() {
    let dir = build_dir("b_preview_hosts");
    write_in(
        &dir,
        "index.html",
        "<!doctype html><html><body>hi</body></html>\n",
    );
    write_in(
        &dir,
        "esdev.json",
        "{ \"build\": { \"targets\": { \"web\": { \"entry\": \"index.html\", \"outDir\": \"dist\" } } },\n  \
           \"dev\": { \"allowedHosts\": [\"myapp.test\"] } }\n",
    );
    let built = esdev_in(&dir)
        .arg("build")
        .output()
        .expect("spawn esdev build");
    assert!(built.status.success(), "{}", stderr(&built));

    let port = test_port("preview_hosts");
    let mut command = esdev_in(&dir);
    command
        .args(["preview", &format!("--port={port}")])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let _server = Supervisor(Some(command.spawn().expect("spawn esdev preview")));
    wait_for_http(port, "/", |response| response.contains("hi"));

    for host in ["localhost", "127.0.0.1", "app.localhost", "myapp.test"] {
        let answer = raw_request(port, "/", &format!("{host}:{port}"), "");
        assert!(answer.starts_with("HTTP/1.1 200"), "{host}: {answer}");
    }
    let rebound = raw_request(port, "/", "evil.example", "");
    assert!(rebound.starts_with("HTTP/1.1 403"), "{rebound}");
    assert!(rebound.contains("dev.allowedHosts"), "{rebound}");
    assert!(!rebound.contains("hi</body>"), "{rebound}");

    let upgrade = "Upgrade: websocket\r\nConnection: Upgrade\r\n\
                   Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n";
    let foreign = raw_request(
        port,
        "/@esdev/hmr",
        "localhost",
        &format!("{upgrade}Origin: https://evil.example\r\n"),
    );
    assert!(foreign.starts_with("HTTP/1.1 403"), "{foreign}");
    let own = raw_request(
        port,
        "/@esdev/hmr",
        "localhost",
        &format!("{upgrade}Origin: http://localhost:3000\r\n"),
    );
    assert!(own.starts_with("HTTP/1.1 101"), "{own}");

    let missing = raw_request(port, "/nope.js", "localhost", "");
    assert!(missing.contains("404"), "{missing}");
    assert!(
        !missing.contains(&*dir.to_string_lossy()),
        "a 404 names the directory: {missing}"
    );
}
