//! `build.base` (D300): a release build served under a path.

use super::*;

/// Every URL the build writes starts with the base, whatever wrote it: the
/// document, a stylesheet, a module's imported file, `import.meta.env` and a
/// plugin. What the deployment serves itself is left as it was written.
#[test]
fn every_url_a_build_writes_starts_with_its_base() {
    let dir = build_dir("b_base");
    for sub in ["src", "public"] {
        std::fs::create_dir_all(dir.join(sub)).expect("create");
    }
    write_in(
        &dir,
        "public/icon.svg",
        "<svg xmlns='http://www.w3.org/2000/svg'/>",
    );
    write_in(&dir, "src/bg.png", "background");
    write_in(&dir, "src/logo.png", "logo");
    write_in(
        &dir,
        "src/linked.css",
        "body { background: url(./bg.png) }\n",
    );
    write_in(
        &dir,
        "src/more.module.css",
        ".a { background: url(./bg.png) }\n",
    );
    write_in(
        &dir,
        "src/main.ts",
        "import logo from './logo.png';\nimport s from './more.module.css';\n\
         document.title = [logo, s.a, 'BASE=' + import.meta.env.BASE_URL].join();\n\
         import('./later.ts');\n",
    );
    write_in(&dir, "src/later.ts", "document.body.id = 'later';\n");
    write_in(
        &dir,
        "src/server.ts",
        "import logo from './logo.png';\nconsole.log(logo);\n",
    );
    write_in(
        &dir,
        "index.html",
        "<!doctype html><html><head><link rel=\"icon\" href=\"/icon.svg\">\
         <link rel=\"stylesheet\" href=\"./src/linked.css\">\
         <script src=\"/analytics.js\"></script>\
         <script type=\"module\" src=\"./src/main.ts\"></script></head><body></body></html>\n",
    );
    write_in(
        &dir,
        "plug.js",
        "export default () => ({ name: 'p', html: { order: 'post', handler: (html, id, ctx) => \
         ({ html: html.replace('</body>', `<i>${ctx.base}</i></body>`) }) } });\n",
    );
    let config = |base: &str| {
        format!(
            r#"{{ "plugins": ["./plug.js"], "build": {{ {base} "subresourceIntegrity": true, "targets": {{
                "web": {{ "entry": "index.html", "outDir": "dist" }},
                "server": {{ "entry": "src/server.ts", "out": "out/server.js" }} }} }} }}"#
        )
    };
    let build = |base: &str| {
        write_in(&dir, "esdev.json", &config(base));
        let out = esdev_in(&dir).arg("build").output().expect("spawn esdev");
        assert!(out.status.success(), "{}", stderr(&out));
        let page = std::fs::read_to_string(dir.join("dist/index.html")).expect("the page");
        let mut written = String::new();
        for file in std::fs::read_dir(dir.join("dist/assets")).expect("assets") {
            let path = file.expect("entry").path();
            if path
                .extension()
                .is_some_and(|ext| ext == "js" || ext == "css")
            {
                written.push_str(&std::fs::read_to_string(path).expect("read"));
            }
        }
        (page, written)
    };

    let (page, written) = build(r#""base": "/docs/","#);
    assert!(page.contains("href=\"/docs/icon.svg\""), "{page}");
    assert!(page.contains("src=\"/analytics.js\""), "{page}");
    assert!(page.contains("src=\"/docs/assets/main-"), "{page}");
    // Two stylesheets, each with its integrity: the files were found.
    assert_eq!(page.matches("href=\"/docs/assets/").count(), 2, "{page}");
    assert_eq!(page.matches("integrity=\"sha384-").count(), 3, "{page}");
    assert!(page.contains("<i>/docs/</i>"), "{page}");
    assert!(written.contains("/docs/assets/logo-"), "{written}");
    assert!(written.contains("/docs/assets/bg-"), "{written}");
    assert!(
        written.contains("BASE=/docs/") || written.contains("\"/docs/\""),
        "{written}"
    );
    assert!(
        !written.contains("\"/assets/") && !written.contains("(/assets/"),
        "{written}"
    );
    // A server renders the URL its page's bundle has.
    let server = std::fs::read_to_string(dir.join("out/server.js")).expect("the server");
    assert!(server.contains("/docs/assets/logo-"), "{server}");

    let (page, written) = build("");
    assert!(page.contains("href=\"/icon.svg\""), "{page}");
    assert!(
        page.contains("src=\"/assets/main-") && page.contains("<i>/</i>"),
        "{page}"
    );
    assert!(written.contains("\"/assets/logo-"), "{written}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The dev loop serves from the root, and says so to the code it builds.
#[test]
fn the_dev_loop_serves_from_the_root() {
    let dir = build_dir("b_base_dev");
    write_in(
        &dir,
        "main.js",
        "document.title = 'BASE=' + import.meta.env.BASE_URL;\n",
    );
    write_in(
        &dir,
        "index.html",
        "<!doctype html><html><body><script type=\"module\" src=\"./main.js\"></script></body></html>\n",
    );
    write_in(
        &dir,
        "esdev.json",
        r#"{ "build": { "base": "/docs/", "targets": { "web": { "entry": "index.html", "outDir": "dist" } } },
             "dev": { "servers": { "web": {} } } }"#,
    );
    let (_supervisor, log) = start_in_logging(&dir, &[]);
    let port = announced_port(&log);
    let page = wait_for_http(port, "/", |body| body.contains("<script"));
    assert!(page.contains("src=\"/assets/main.js\""), "{page}");
    let code = wait_for_http(port, "/assets/main.js", |body| body.contains("BASE="));
    assert!(!code.contains("/docs/"), "{code}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A preview serves the site where it will be deployed: under the base, with
/// the root leading there and nothing beside it.
#[test]
fn a_preview_serves_the_site_under_its_base() {
    let dir = build_dir("b_base_preview");
    write_in(&dir, "main.js", "document.title = 'MAIN';\n");
    write_in(
        &dir,
        "index.html",
        "<!doctype html><html><body>HOME<script type=\"module\" src=\"./main.js\"></script></body></html>\n",
    );
    write_in(
        &dir,
        "esdev.json",
        r#"{ "build": { "base": "/docs/", "targets": { "web": { "entry": "index.html", "outDir": "dist" } } } }"#,
    );
    let built = esdev_in(&dir).arg("build").output().expect("spawn esdev");
    assert!(built.status.success(), "{}", stderr(&built));

    // The project's own output has the base however it was named.
    for args in [
        &["preview", "--port=0"][..],
        &["preview", "--port=0", "--dir=dist"],
    ] {
        let log = dir.join("preview.log");
        let mut child = esdev_in(&dir)
            .args(args)
            .stderr(std::fs::File::create(&log).expect("log"))
            .spawn()
            .expect("spawn esdev preview");
        let said = wait_for_file(&log, Duration::from_secs(15), |text| {
            text.contains("/docs/")
        });
        let port: u16 = said
            .split("localhost:")
            .nth(1)
            .and_then(|rest| rest.split('/').next())
            .and_then(|port| port.parse().ok())
            .unwrap_or_else(|| panic!("no address in {said}"));
        let status = |path: &str| {
            use std::io::{Read, Write};
            let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
            write!(
                stream,
                "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
            )
            .expect("ask");
            let mut answer = String::new();
            let _ = stream.read_to_string(&mut answer);
            answer
        };
        let page = status("/docs/");
        assert!(page.contains(" 200 ") && page.contains("HOME"), "{page}");
        let script = page
            .split("src=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("a script");
        assert!(status(script).contains("MAIN"), "{script}");
        for from in ["/", "/docs"] {
            let answer = status(from);
            assert!(
                answer.contains(" 302 ") && answer.contains("Location: /docs/"),
                "{from}: {answer}"
            );
        }
        for beside in ["/index.html", "/docsy/", &script["/docs".len()..]] {
            assert!(status(beside).contains(" 404 "), "{beside}");
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    let _ = std::fs::remove_dir_all(&dir);
}
