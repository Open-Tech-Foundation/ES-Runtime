//! The outbound HTTP proxy (DECISIONS D205): which targets go through it.
//!
//! The proxy servers, the exceptions and the connections to them (forwarding a
//! `http:` target, tunnelling anything else with `CONNECT`) are `otf-http-net`'s
//! [`Proxies`](otf_http_net::Proxies) and [`ProxyServer`]. What stays here is
//! reading the configuration from `--proxy`, `--no-proxy` and, for `esdev`, the
//! environment, with errors that name the flag or variable and never repeat a
//! URL, which may hold a password.

use std::sync::Arc;

pub use otf_http_net::ProxyServer;

/// The process's proxy configuration: a server per target scheme, and the
/// targets that go direct.
#[derive(Debug, Clone)]
pub struct Proxies(otf_http_net::Proxies);

impl Proxies {
    /// `esrun`'s form: `--proxy=<url>` for every target, `--no-proxy` entries
    /// as exceptions. The error names the flag; it never repeats the URL.
    pub fn from_flags(url: &str, no_proxy: &[String]) -> Result<Proxies, String> {
        let server = parse_server(url).map_err(|e| format!("--proxy: {e}"))?;
        build(Some(server.clone()), Some(server), no_proxy, "--no-proxy")
    }

    /// `esdev`'s form: the flags when given, the environment otherwise —
    /// `https_proxy`/`HTTPS_PROXY`, `http_proxy`/`HTTP_PROXY` and
    /// `no_proxy`/`NO_PROXY`, the lowercase name first. `None` when nothing
    /// names a proxy, or `--no-proxy`/`NO_PROXY` is `*`.
    pub fn from_flags_or_env(
        url: Option<&str>,
        no_proxy: Option<&[String]>,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<Proxies>, String> {
        let var = |lower: &str, upper: &str| {
            env(lower)
                .or_else(|| env(upper))
                .filter(|v| !v.trim().is_empty())
        };
        let (bypass, bypass_name): (Vec<String>, &str) = match no_proxy {
            Some(list) => (list.to_vec(), "--no-proxy"),
            None => (
                var("no_proxy", "NO_PROXY").into_iter().collect(),
                "NO_PROXY",
            ),
        };
        let (http, https) = match url {
            Some(url) => {
                let server = parse_server(url).map_err(|e| format!("--proxy: {e}"))?;
                (Some(server.clone()), Some(server))
            }
            None => {
                let parse = |name: &str, value: Option<String>| {
                    value
                        .map(|v| parse_server(v.trim()).map_err(|e| format!("{name}: {e}")))
                        .transpose()
                };
                (
                    parse("HTTP_PROXY", var("http_proxy", "HTTP_PROXY"))?,
                    parse("HTTPS_PROXY", var("https_proxy", "HTTPS_PROXY"))?,
                )
            }
        };
        let none = http.is_none() && https.is_none();
        let proxies = build(http, https, &bypass, bypass_name)?;
        let off = bypass
            .iter()
            .flat_map(|list| list.split(|c: char| c == ',' || c.is_whitespace()))
            .any(|entry| entry == "*");
        Ok((!off && !none).then_some(proxies))
    }

    /// The proxy a `scheme://host:port` target goes through, `None` for
    /// direct. `scheme` is the target's: `http`/`ws` or `https`/`wss`.
    pub fn for_target(&self, scheme: &str, host: &str, port: u16) -> Option<&ProxyServer> {
        self.0.for_target(scheme, host, port)
    }

    /// Shared ownership, for the clients that hold it.
    pub fn shared(self) -> Arc<Proxies> {
        Arc::new(self)
    }

    /// The set `otf-http-net`'s clients take.
    pub fn net(&self) -> &otf_http_net::Proxies {
        &self.0
    }
}

fn build(
    http: Option<ProxyServer>,
    https: Option<ProxyServer>,
    bypass: &[String],
    name: &str,
) -> Result<Proxies, String> {
    let bypass: Vec<&str> = bypass.iter().map(String::as_str).collect();
    otf_http_net::Proxies::new(http, https, &bypass)
        .map(Proxies)
        .map_err(|e| format!("{name}: {e}"))
}

/// A proxy URL: `http://` or `https://`, optional `user:pass@`, a host and an
/// optional port. Checked here first, so the error reads the same as before
/// and never repeats the URL; then parsed by `otf-http-net`.
pub(crate) fn parse_server(text: &str) -> Result<ProxyServer, String> {
    let url = url::Url::parse(text).map_err(|e| format!("not a URL ({e})"))?;
    match url.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "a {other}: proxy is not supported; it must be http:// or https://"
            ));
        }
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("the URL has no host".to_string());
    }
    if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
        return Err("a proxy URL is a scheme, a host and a port; it has no path".to_string());
    }
    // The library takes the URL in its parsed form, so a host is ASCII and an
    // IPv4 address in its usual spelling, as before.
    let mut normal = url.clone();
    normal.set_path("");
    let text = normal.as_str().trim_end_matches('/');
    ProxyServer::parse(text).map_err(|e| e.to_string())
}

#[cfg(test)]
pub(crate) mod test_proxy {
    //! A forward proxy on loopback for the clients' tests: `CONNECT` tunnels,
    //! anything else is forwarded to the host in its absolute-form target.
    //! Every request head it receives is recorded.

    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    /// What the proxy does with a request.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Mode {
        /// Tunnels and forwards.
        Open,
        /// Answers `407` unless `Proxy-Authorization` is this value.
        Auth(&'static str),
        /// Answers every `CONNECT` with `403`.
        Refuse,
    }

    pub(crate) struct TestProxy {
        pub(crate) port: u16,
        pub(crate) heads: Arc<Mutex<Vec<String>>>,
    }

    impl TestProxy {
        pub(crate) fn heads(&self) -> Vec<String> {
            self.heads.lock().unwrap().clone()
        }
    }

    async fn read_head<S: AsyncRead + Unpin>(socket: &mut S) -> Option<String> {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if socket.read(&mut byte).await.ok()? == 0 {
                return None;
            }
            head.push(byte[0]);
        }
        Some(String::from_utf8_lossy(&head).into_owned())
    }

    /// `*.test` names are this machine, so a client's loopback exception
    /// does not route the test target around the proxy.
    fn resolve(authority: &str) -> String {
        match authority.rsplit_once(':') {
            Some((host, port)) if host.ends_with(".test") => format!("127.0.0.1:{port}"),
            _ => authority.to_string(),
        }
    }

    fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
        head.lines().skip(1).find_map(|line| {
            let (n, v) = line.split_once(':')?;
            n.trim().eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }

    async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
        mut socket: S,
        mode: Mode,
        seen: Arc<Mutex<Vec<String>>>,
    ) {
        let Some(head) = read_head(&mut socket).await else {
            return;
        };
        seen.lock().unwrap().push(head.clone());
        if let Mode::Auth(expected) = mode
            && header(&head, "proxy-authorization") != Some(expected)
        {
            let _ = socket
                .write_all(
                    b"HTTP/1.1 407 Proxy Authentication Required\r\ncontent-length: 0\r\n\r\n",
                )
                .await;
            return;
        }
        let target = head.split_whitespace().nth(1).unwrap_or("").to_string();
        if head.starts_with("CONNECT ") {
            if mode == Mode::Refuse {
                let _ = socket
                    .write_all(b"HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\n\r\n")
                    .await;
                return;
            }
            let Ok(mut upstream) = TcpStream::connect(resolve(&target)).await else {
                let _ = socket.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                return;
            };
            let _ = socket
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .await;
            let _ = tokio::io::copy_bidirectional(&mut socket, &mut upstream).await;
        } else {
            // Forwarded: the target is absolute-form.
            let Ok(url) = url::Url::parse(&target) else {
                return;
            };
            let addr = format!(
                "{}:{}",
                url.host_str().unwrap_or_default(),
                url.port_or_known_default().unwrap_or(80)
            );
            let Ok(mut upstream) = TcpStream::connect(resolve(&addr)).await else {
                let _ = socket.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                return;
            };
            let _ = upstream.write_all(head.as_bytes()).await;
            let _ = tokio::io::copy_bidirectional(&mut socket, &mut upstream).await;
        }
    }

    /// A plain-HTTP proxy.
    pub(crate) async fn start(mode: Mode) -> TestProxy {
        start_with(mode, None).await
    }

    /// A proxy spoken to over TLS, presenting `leaf`.
    pub(crate) async fn start_tls(mode: Mode, leaf: crate::trust::test_pki::Leaf) -> TestProxy {
        use tokio_rustls::rustls::ServerConfig;
        use tokio_rustls::rustls::crypto::aws_lc_rs;
        let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(leaf.chain, leaf.key)
            .unwrap();
        start_with(
            mode,
            Some(tokio_rustls::TlsAcceptor::from(Arc::new(config))),
        )
        .await
    }

    async fn start_with(mode: Mode, tls: Option<tokio_rustls::TlsAcceptor>) -> TestProxy {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let heads = Arc::new(Mutex::new(Vec::new()));
        let seen = heads.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let seen = seen.clone();
                let tls = tls.clone();
                tokio::spawn(async move {
                    match tls {
                        Some(acceptor) => {
                            if let Ok(stream) = acceptor.accept(socket).await {
                                serve(stream, mode, seen).await;
                            }
                        }
                        None => serve(socket, mode, seen).await,
                    }
                });
            }
        });
        TestProxy { port, heads }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proxies(url: &str, no_proxy: &[&str]) -> Proxies {
        let list: Vec<String> = no_proxy.iter().map(|s| s.to_string()).collect();
        Proxies::from_flags(url, &list).unwrap()
    }

    #[test]
    fn a_proxy_url_is_http_or_https_with_a_default_port() {
        let http = parse_server("http://proxy.corp").unwrap();
        assert_eq!(http.to_string(), "http://proxy.corp:80");
        let https = parse_server("https://proxy.corp").unwrap();
        assert_eq!(https.to_string(), "https://proxy.corp:443");
        let v6 = parse_server("http://[::1]:3128").unwrap();
        assert_eq!(v6.to_string(), "http://[::1]:3128");
        for bad in [
            "socks5://p:1080",
            "proxy.corp:3128",
            "http://p:3128/path",
            "ftp://p",
        ] {
            assert!(parse_server(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn credentials_become_basic_and_are_never_displayed() {
        let server = parse_server("http://al%40ice:s3cr%3At@proxy.corp:3128").unwrap();
        // base64("al@ice:s3cr:t")
        assert_eq!(server.authorization(), Some("Basic YWxAaWNlOnMzY3I6dA=="));
        assert_eq!(server.to_string(), "http://proxy.corp:3128");
        assert!(!format!("{server:?}").contains("s3cr"));
        let error = Proxies::from_flags("socks5://u:hunter2@p:1", &[]).unwrap_err();
        assert!(!error.contains("hunter2"), "{error}");
    }

    #[test]
    fn exceptions_match_domains_ips_blocks_and_ports() {
        let p = proxies(
            "http://p:3128",
            &[
                "example.com,.corp.internal",
                "*.svc.local",
                "10.0.0.0/8 192.168.1.5",
                "api.test:8443",
                "fd00::/8",
            ],
        );
        let direct = |host: &str, port: u16| p.for_target("https", host, port).is_none();
        assert!(direct("example.com", 443));
        assert!(direct("www.EXAMPLE.com.", 443));
        assert!(!direct("notexample.com", 443));
        assert!(direct("corp.internal", 443));
        assert!(direct("db.corp.internal", 443));
        assert!(direct("x.svc.local", 443));
        assert!(direct("10.1.2.3", 443));
        assert!(!direct("11.1.2.3", 443));
        assert!(direct("192.168.1.5", 443));
        assert!(direct("api.test", 8443));
        assert!(!direct("api.test", 443));
        assert!(direct("[fd12::1]", 443));
        assert!(!direct("other.org", 443));
    }

    #[test]
    fn loopback_always_goes_direct() {
        let p = proxies("http://p:3128", &[]);
        for host in [
            "localhost",
            "app.localhost",
            "127.0.0.1",
            "127.9.9.9",
            "[::1]",
        ] {
            assert!(
                p.for_target("http", host, 80).is_none(),
                "{host} was proxied"
            );
        }
        assert!(p.for_target("http", "example.org", 80).is_some());
    }

    #[test]
    fn a_bad_exception_is_refused_by_name() {
        let error = Proxies::from_flags("http://p:1", &["10.0.0.0/40".into()]).unwrap_err();
        assert!(error.contains("10.0.0.0/40"), "{error}");
        let error = Proxies::from_flags("http://p:1", &["host:port".into()]).unwrap_err();
        assert!(error.contains("not a number"), "{error}");
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn the_environment_names_a_proxy_per_scheme() {
        let p = Proxies::from_flags_or_env(
            None,
            None,
            env(&[
                ("HTTP_PROXY", "http://plain:1"),
                ("https_proxy", "http://lower:2"),
                ("HTTPS_PROXY", "http://upper:3"),
                ("NO_PROXY", "skip.me"),
            ]),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            p.for_target("http", "a.org", 80).unwrap().to_string(),
            "http://plain:1"
        );
        assert_eq!(
            p.for_target("wss", "a.org", 443).unwrap().to_string(),
            "http://lower:2"
        );
        assert!(p.for_target("https", "skip.me", 443).is_none());
    }

    #[test]
    fn flags_override_the_environment() {
        let vars = env(&[("HTTPS_PROXY", "http://env:1"), ("NO_PROXY", "a.org")]);
        let p = Proxies::from_flags_or_env(Some("http://flag:2"), Some(&[]), &vars)
            .unwrap()
            .unwrap();
        assert_eq!(
            p.for_target("https", "a.org", 443).unwrap().to_string(),
            "http://flag:2"
        );
        assert_eq!(
            p.for_target("http", "b.org", 80).unwrap().to_string(),
            "http://flag:2"
        );
        let off = Proxies::from_flags_or_env(None, Some(&["*".to_string()]), &vars).unwrap();
        assert!(off.is_none(), "--no-proxy=* left a proxy on");
        assert!(
            Proxies::from_flags_or_env(None, None, env(&[]))
                .unwrap()
                .is_none()
        );
    }
}
