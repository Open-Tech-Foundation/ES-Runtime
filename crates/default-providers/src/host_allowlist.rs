//! A network address allowlist — the policy behind `esrun --allow-net=<hosts>`
//! and `--allow-listen=<addresses>` (DECISIONS D38).
//!
//! One type, shared by every provider that reaches or binds an address, because
//! the *capability* is one grant and the guest should not have to learn which
//! provider serves which API: `fetch`, `runtime:net` `connect`, and `WebSocket`
//! all consult the same list for `net`, and `runtime:net` `listen` and
//! `runtime:http` `serve` the same list for `listen`.
//!
//! **Matching is exact and never widens.** A host entry matches that host and
//! no other — `example.com` does not admit `api.example.com`, because a
//! subdomain is a different server, often a different operator, and a list that
//! quietly covered them would grant more than it reads as. There are no
//! wildcards for the same reason.
//!
//! **What a name entry does and does not bound.** The check runs before
//! resolution, so a name is judged as a name: the entry decides *who may be
//! asked*, and DNS decides *which address answers*. Whoever controls the zone
//! therefore chooses the address a name entry permits — including a loopback or
//! link-local one — and chooses it again on every reconnect. Checking after
//! resolution instead would not close that: a name entry has no address to
//! compare against, so the only rule it could add is "and not these ranges",
//! which would refuse `db.internal:5432` — the shape this flag exists for.
//! Bounding the *machine* is what an IP entry is for, and an IP entry is never
//! satisfied by a name; the two say different things on purpose, and the CLI
//! docs say which to reach for.
//!
//! **A Unix socket path is an entry of its own** (`unix:/var/run/docker.sock`,
//! D140). It matches that path, written the same way, and nothing else; no host
//! entry ever matches a path. Whether an *unscoped* grant covers paths is not
//! this list's business — the provider decides that — but a list that exists
//! permits exactly the paths it names.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use es_runtime_common::ErrorCode;
use es_runtime_providers::ProviderError;

/// The host half of an entry: an IP literal (compared as an address, so `::1`
/// and `0:0:0:0:0:0:0:1` are one host, and so are `127.0.0.1` and its
/// IPv4-mapped form `::ffff:127.0.0.1`, which a dual-stack socket reports) or a name (compared lowercased, as DNS
/// is case-insensitive).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Host {
    Ip(IpAddr),
    Name(String),
}

impl Host {
    fn parse(text: &str) -> Host {
        match text.parse::<IpAddr>() {
            Ok(ip) => Host::Ip(ip.to_canonical()),
            Err(_) => Host::Name(text.to_ascii_lowercase()),
        }
    }

    fn matches(&self, host: &str) -> bool {
        match self {
            // An IP entry matches the same address however it was written; it
            // never matches a *name* that happens to resolve there, since the
            // check runs before resolution and a name is a different fact.
            Host::Ip(ip) => host
                .parse::<IpAddr>()
                .is_ok_and(|other| other.to_canonical() == *ip),
            Host::Name(name) => !host.contains(':') && host.eq_ignore_ascii_case(name),
        }
    }
}

/// One entry of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    /// `example.com` — that host, on any port.
    AnyPort(Host),
    /// `example.com:443` — that host, that port.
    Exact(Host, u16),
    /// `unix:/run/app.sock` — that socket path, and no other.
    Path(PathBuf),
}

/// Addresses a capability may be used with. An empty list permits nothing.
#[derive(Clone, Debug, Default)]
pub struct HostAllowlist {
    entries: Vec<Entry>,
}

impl HostAllowlist {
    /// Parses `entries` — each `host`, `host:port` or `unix:<path>` — into a
    /// list, or returns a message naming the entry that is malformed.
    ///
    /// **A bare port is refused** (D221): it would grant that port on any
    /// host, and on a listener the program picks the interface, so the grant
    /// would leave exposure to the code it exists to constrain.
    ///
    /// An IPv6 literal must be bracketed when it carries a port
    /// (`[::1]:8080`), exactly as it is in a URL; bare `::1` is a host.
    pub fn parse<I, S>(entries: I) -> Result<HostAllowlist, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut parsed = Vec::new();
        for entry in entries {
            parsed.push(parse_entry(entry.as_ref())?);
        }
        Ok(HostAllowlist { entries: parsed })
    }

    /// Whether `host` on `port` is permitted. `host` is a hostname or an IP
    /// literal, as written by the guest — the check runs **before** resolution,
    /// so a name is judged as a name.
    pub fn permits(&self, host: &str, port: u16) -> bool {
        self.entries.iter().any(|entry| match entry {
            Entry::AnyPort(h) => h.matches(host),
            Entry::Exact(h, p) => *p == port && h.matches(host),
            Entry::Path(_) => false,
        })
    }

    /// Whether a DNS query about `name` is permitted (DECISIONS D188): the
    /// name, with its leading `_`-labels removed, must be a host an entry names
    /// (on any port). So allowing `cluster0.example.net` permits
    /// `_mongodb._tcp.cluster0.example.net`, and `example.com` permits
    /// `_dmarc.example.com` — records *about* a host the program may reach.
    /// An IP entry is never a name, so it permits no query.
    pub fn permits_query(&self, name: &str) -> bool {
        let name = name.strip_suffix('.').unwrap_or(name);
        let mut host = name;
        while let Some(rest) = host
            .strip_prefix('_')
            .and_then(|h| h.split_once('.'))
            .map(|(_, rest)| rest)
        {
            host = rest;
        }
        !host.is_empty()
            && self.entries.iter().any(|entry| match entry {
                Entry::AnyPort(h @ Host::Name(_)) | Entry::Exact(h @ Host::Name(_), _) => {
                    h.matches(host)
                }
                _ => false,
            })
    }

    /// Whether the Unix socket at `path` is named by an entry. Compared as
    /// written, like a host name: `/var/run/x.sock` and `/run/x.sock` are two
    /// entries even where one is a symlink to the other, because resolving
    /// links would let whoever controls the link choose the socket.
    pub fn permits_path(&self, path: &Path) -> bool {
        self.entries
            .iter()
            .any(|entry| matches!(entry, Entry::Path(p) if p == path))
    }

    /// [`permits`](Self::permits), as a provider error naming what was refused.
    ///
    /// The code is [`ErrorCode::PermissionDenied`] — a **scoped** denial, and
    /// deliberately not the `ERR_CAPABILITY_DENIED` a missing capability
    /// raises: "you have `net`, but not this host" and "you never had `net`"
    /// are different facts, and a caller that degrades or retries needs to tell
    /// them apart.
    pub fn check(&self, host: &str, port: u16, action: &str) -> Result<(), ProviderError> {
        if self.permits(host, port) {
            return Ok(());
        }
        Err(ProviderError::Coded {
            code: ErrorCode::PermissionDenied,
            message: format!("{host}:{port} is not an allowed address ({action})"),
        })
    }

    /// [`check`](Self::check) against a URL's host and port, defaulting the
    /// port from the scheme (`https` ⇒ 443, `wss` ⇒ 443, …) the way the guest's
    /// own connection will.
    pub fn check_url(&self, url: &url::Url, action: &str) -> Result<(), ProviderError> {
        let host = url.host_str().ok_or_else(|| ProviderError::Coded {
            code: ErrorCode::PermissionDenied,
            // The scheme only: a URL's credentials and query are the program's
            // secrets, and a refusal is text that ends up in logs (D141).
            message: format!(
                "a {}: URL has no host to check against the allowed addresses",
                url.scheme()
            ),
        })?;
        // `host_str` keeps IPv6 brackets; the entries store bare addresses.
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let port = url.port_or_known_default().ok_or_else(|| {
            // No default port for the scheme, and none given: there is nothing
            // to match, and guessing would be the wrong direction to guess in.
            ProviderError::Coded {
                code: ErrorCode::PermissionDenied,
                message: format!(
                    "a {}: URL to {host} has no port to check against the allowed addresses",
                    url.scheme()
                ),
            }
        })?;
        self.check(host, port, action)
    }
}

/// Parses one entry. Returns the entry, or a message naming what is wrong with
/// it — an unusable entry is always an error, never a silently dropped one: a
/// list item that vanished would leave the run *narrower* than it reads, which
/// fails a working program mysteriously, or (if it was the only entry) wider.
fn parse_entry(entry: &str) -> Result<Entry, String> {
    if let Some(path) = entry.strip_prefix("unix:") {
        // Absolute on every platform's terms, or starting at `/`, so that one
        // command line parses everywhere even where the socket cannot be used.
        if !(path.starts_with('/') || Path::new(path).is_absolute()) {
            return Err(format!(
                "{entry} is not an absolute socket path — write unix:/full/path/to.sock"
            ));
        }
        return Ok(Entry::Path(PathBuf::from(path)));
    }
    // Bracketed IPv6, with or without a port: [::1] / [::1]:8080.
    if let Some(rest) = entry.strip_prefix('[') {
        let (inside, after) = rest
            .split_once(']')
            .ok_or_else(|| format!("{entry} is missing the closing ']' of its IPv6 address"))?;
        let ip: IpAddr = inside
            .parse()
            .map_err(|_| format!("{inside} (in {entry}) is not an IPv6 address"))?;
        return match after {
            "" => Ok(Entry::AnyPort(Host::Ip(ip.to_canonical()))),
            port => Ok(Entry::Exact(
                Host::Ip(ip.to_canonical()),
                parse_port(entry, port)?,
            )),
        };
    }
    // A bare number names a port and no host (D221).
    if !entry.is_empty() && entry.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "{entry} is a port with no address — name the interface: \
             0.0.0.0:{entry} for every interface (as a container binds), \
             127.0.0.1:{entry} for loopback (behind a proxy), or the one address it uses"
        ));
    }
    match entry.rsplit_once(':') {
        // `host:port`, unless the left half is itself part of an unbracketed
        // IPv6 address (`::1`, `fe80::1`), which is a host and nothing more.
        Some((host, port)) if !host.contains(':') => {
            if host.is_empty() {
                return Err(format!("{entry} has no host before its port"));
            }
            Ok(Entry::Exact(Host::parse(host), parse_port(entry, port)?))
        }
        _ => {
            if entry.contains(':') {
                // Unbracketed IPv6: accept it as a host, reject a typo.
                let ip: IpAddr = entry.parse().map_err(|_| {
                    format!("{entry} is not an address (bracket IPv6 as [::1]:8080)")
                })?;
                return Ok(Entry::AnyPort(Host::Ip(ip.to_canonical())));
            }
            Ok(Entry::AnyPort(Host::parse(entry)))
        }
    }
}

fn parse_port(entry: &str, port: &str) -> Result<u16, String> {
    let port = port.strip_prefix(':').unwrap_or(port);
    port.parse::<u16>()
        .map_err(|_| format!("{port} (in {entry}) is not a port number"))
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_dns_query_is_judged_by_the_host_it_is_about() {
        let list = HostAllowlist::parse([
            "cluster0.example.net",
            "example.com:25",
            "10.0.0.1",
            "0.0.0.0:8080",
        ])
        .unwrap();
        assert!(list.permits_query("cluster0.example.net"));
        assert!(list.permits_query("_mongodb._tcp.cluster0.example.net"));
        assert!(
            list.permits_query("_dmarc.example.com."),
            "a port-scoped entry still names its host"
        );
        assert!(list.permits_query("EXAMPLE.com"));
        assert!(
            !list.permits_query("api.example.com"),
            "a subdomain is another host"
        );
        assert!(!list.permits_query("example.net"));
        assert!(!list.permits_query("10.0.0.1"), "an IP entry is not a name");
        assert!(
            !list.permits_query("_x._tcp"),
            "underscores alone name nothing"
        );
        assert!(
            !list.permits_query("selector._domainkey.example.com"),
            "only leading _-labels are removed"
        );
    }
    use super::*;

    fn list(entries: &[&str]) -> HostAllowlist {
        HostAllowlist::parse(entries).expect("parse")
    }

    #[test]
    fn a_unix_entry_names_one_path_and_no_host() {
        let allow = list(&["unix:/var/run/docker.sock", "db.internal"]);
        assert!(allow.permits_path(Path::new("/var/run/docker.sock")));
        assert!(!allow.permits_path(Path::new("/run/docker.sock")));
        assert!(!allow.permits_path(Path::new("/var/run")));
        assert!(!allow.permits("unix", 0));
        assert!(!allow.permits("/var/run/docker.sock", 0));
        // A host entry never admits a path.
        assert!(!list(&["db.internal", "0.0.0.0:8080"]).permits_path(Path::new("/tmp/a.sock")));
    }

    #[test]
    fn a_relative_unix_entry_is_refused() {
        let e = HostAllowlist::parse(["unix:app.sock"]).unwrap_err();
        assert!(e.contains("absolute"), "{e}");
        assert!(HostAllowlist::parse(["unix:"]).is_err());
    }

    #[test]
    fn a_bare_host_matches_any_port() {
        let allow = list(&["example.com"]);
        assert!(allow.permits("example.com", 443));
        assert!(allow.permits("example.com", 8080));
        assert!(!allow.permits("other.com", 443));
    }

    #[test]
    fn a_host_with_a_port_matches_only_that_port() {
        let allow = list(&["db.internal:5432"]);
        assert!(allow.permits("db.internal", 5432));
        assert!(!allow.permits("db.internal", 5433));
    }

    /// A bare port grants that port on any host, and so is refused, naming
    /// the addresses that say what was meant (D221).
    #[test]
    fn a_bare_port_is_refused_with_the_addresses_to_write() {
        let err = HostAllowlist::parse(["8080"]).unwrap_err();
        assert!(
            err.contains("0.0.0.0:8080") && err.contains("127.0.0.1:8080"),
            "{err}"
        );
    }

    /// `0.0.0.0` is an address: it matches a bind to it, and not a bind to
    /// loopback, which is a different exposure.
    #[test]
    fn every_interface_is_an_address_of_its_own() {
        let allow = list(&["0.0.0.0:8080"]);
        assert!(allow.permits("0.0.0.0", 8080));
        assert!(!allow.permits("127.0.0.1", 8080));
        assert!(!allow.permits("0.0.0.0", 9090));
        let loopback = list(&["127.0.0.1:8080"]);
        assert!(loopback.permits("127.0.0.1", 8080));
        assert!(
            !loopback.permits("0.0.0.0", 8080),
            "loopback granted every interface"
        );
    }

    #[test]
    fn a_subdomain_is_a_different_host() {
        // No implicit widening: api.example.com is a different server, and a
        // list that covered it would grant more than it reads as.
        let allow = list(&["example.com"]);
        assert!(!allow.permits("api.example.com", 443));
        assert!(!allow.permits("example.com.evil.test", 443));
        assert!(!allow.permits("notexample.com", 443));
    }

    #[test]
    fn host_names_match_case_insensitively() {
        assert!(list(&["Example.COM"]).permits("example.com", 80));
        assert!(list(&["example.com"]).permits("EXAMPLE.com", 80));
    }

    #[test]
    fn ip_literals_match_as_addresses_not_strings() {
        assert!(list(&["::1"]).permits("0:0:0:0:0:0:0:1", 80));
        assert!(list(&["[::1]:8080"]).permits("::1", 8080));
        assert!(!list(&["[::1]:8080"]).permits("::1", 9090));
        assert!(list(&["127.0.0.1"]).permits("127.0.0.1", 80));
        // Never a name for the address it might resolve to: the check runs
        // before resolution, and DNS is not part of the policy.
        assert!(!list(&["127.0.0.1"]).permits("localhost", 80));
    }

    #[test]
    fn an_ip_entry_is_the_way_to_bound_the_machine() {
        // The two kinds of entry answer different questions, and this is the
        // pair that says so. A name entry permits the name whatever it resolves
        // to — that is DNS's answer to give, and the zone's owner gives it. An
        // IP entry permits the address and is never satisfied by a name, so a
        // program that must reach one machine writes the machine.
        let by_name = list(&["api.vendor.example:443"]);
        assert!(by_name.permits("api.vendor.example", 443));
        assert!(!by_name.permits("203.0.113.7", 443));

        let by_address = list(&["203.0.113.7:443"]);
        assert!(by_address.permits("203.0.113.7", 443));
        assert!(!by_address.permits("api.vendor.example", 443));
        // Including the names a rebind would aim at.
        assert!(!by_address.permits("localhost", 443));
        assert!(!by_name.permits("127.0.0.1", 443));
    }

    #[test]
    fn an_empty_list_permits_nothing() {
        let allow = HostAllowlist::default();
        assert!(!allow.permits("example.com", 443));
    }

    #[test]
    fn entries_accumulate() {
        let allow = list(&["example.com", "db.internal:5432", "0.0.0.0:8080"]);
        assert!(allow.permits("example.com", 443));
        assert!(allow.permits("db.internal", 5432));
        assert!(allow.permits("0.0.0.0", 8080));
        assert!(!allow.permits("anything", 8080), "no entry admits any host");
        assert!(!allow.permits("0.0.0.0", 8081));
    }

    #[test]
    fn a_malformed_entry_is_an_error_not_a_dropped_entry() {
        // Dropping it would leave the run narrower than it reads (a working
        // program fails mysteriously) or, if it was the only entry, wider.
        for bad in [
            "example.com:99999",
            "example.com:http",
            "example.com:",
            ":443",
            "[::1",
            "[not-an-ip]:80",
            "fe80::1:oops",
        ] {
            assert!(
                HostAllowlist::parse([bad]).is_err(),
                "{bad} should not parse"
            );
        }
    }

    /// An IPv4 address and its IPv4-mapped IPv6 form are one host, written
    /// either way on either side; any other IPv6 address is not.
    #[test]
    fn an_ipv4_mapped_address_is_the_ipv4_address() {
        let v4 = HostAllowlist::parse(["127.0.0.1:80"]).unwrap();
        assert!(v4.check("::ffff:127.0.0.1", 80, "connect").is_ok());
        assert!(v4.check("::ffff:7f00:1", 80, "connect").is_ok());
        assert!(v4.check("::ffff:127.0.0.2", 80, "connect").is_err());
        assert!(v4.check("::1", 80, "connect").is_err());
        let mapped = HostAllowlist::parse(["[::ffff:10.0.0.1]:443"]).unwrap();
        assert!(mapped.check("10.0.0.1", 443, "connect").is_ok());
        assert!(mapped.check("10.0.0.2", 443, "connect").is_err());
    }

    #[test]
    fn check_names_the_address_and_the_action() {
        let err = list(&["example.com"])
            .check("evil.test", 443, "fetch")
            .unwrap_err();
        let message = err.to_string();
        assert!(message.contains("evil.test:443"), "{message}");
        assert!(message.contains("fetch"), "{message}");
        // A scoped denial, distinct from a missing capability.
        assert_eq!(err.code(), Some(ErrorCode::PermissionDenied));
    }

    #[test]
    fn check_url_defaults_the_port_from_the_scheme() {
        let allow = list(&["example.com:443"]);
        let https = url::Url::parse("https://example.com/x").unwrap();
        let http = url::Url::parse("http://example.com/x").unwrap();
        assert!(allow.check_url(&https, "fetch").is_ok());
        assert!(allow.check_url(&http, "fetch").is_err());
    }

    #[test]
    fn check_url_strips_ipv6_brackets_before_matching() {
        let allow = list(&["[::1]:8080"]);
        let url = url::Url::parse("http://[::1]:8080/x").unwrap();
        assert!(allow.check_url(&url, "fetch").is_ok());
    }
}
