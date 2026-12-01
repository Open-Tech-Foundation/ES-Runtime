//! `esdev upgrade` — replace `esdev`, and the `esrun` installed beside it, with
//! their latest releases.
//!
//! The same outcome as re-running `install.sh`, built in: for each binary,
//! find the newest GitHub release tagged for it, download the archive for this
//! platform, check it against the release's `checksums.txt`, and swap the
//! executable in place (DECISIONS.md D198).
//!
//! It lives in `esdev` alone (D204). `esrun` is the binary a deployment runs,
//! and a deployment pins its runtime in an image or an install step rather
//! than letting the binary replace itself; on a developer's machine, where
//! both are installed side by side, this one command updates both.

use std::cmp::Ordering;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use es_runtime_common::ErrorCode;
use es_runtime_default_providers::TrustStore;
use es_runtime_default_providers::client::{HttpClient, Outbound};
use es_runtime_providers::ProviderError;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};

/// The repository releases are published from.
const REPO: &str = "Open-Tech-Foundation/ES-Runtime";

/// The release listing. Newest-first, 100 per page — the API's maximum, and
/// far more history than an upgrade needs.
fn releases_url() -> String {
    format!("https://api.github.com/repos/{REPO}/releases?per_page=100")
}

/// The most of each download read: the listing, `checksums.txt`, the archive,
/// and the binary inside it. Each is far above anything a release publishes,
/// and each stops a server that never stops sending.
const LISTING_LIMIT: usize = 32 * 1024 * 1024;
const CHECKSUMS_LIMIT: usize = 1024 * 1024;
const ARCHIVE_LIMIT: usize = 512 * 1024 * 1024;
const BINARY_LIMIT: u64 = 1024 * 1024 * 1024;

/// One release of this binary: its version, and its assets by name.
#[derive(Debug)]
struct Release {
    version: Version,
    assets: Vec<(String, String)>,
}

impl Release {
    fn asset(&self, name: &str) -> Option<&str> {
        self.assets
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, url)| url.as_str())
    }
}

/// The bare semver a release tag carries, or `None` if the tag is not
/// `binary`'s.
///
/// Each binary is released under its own tag — `esrun@0.24.0`, `esdev@0.3.0`
/// — so `/releases/latest` answers with whichever was published last, and a
/// tag has to be matched to its binary before its version means anything.
/// `esrun` also answers to the pre-0.24 bare `v<version>` (release.toml's
/// `legacy_tag_formats`), so an old binary can still upgrade out of it; no
/// other binary has ever been tagged that way.
fn version_of<'a>(binary: &str, tag: &'a str) -> Option<&'a str> {
    tag.strip_prefix(binary)
        .and_then(|rest| rest.strip_prefix('@'))
        .or_else(|| {
            (binary == "esrun")
                .then(|| {
                    tag.strip_prefix('v')
                        .filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
                })
                .flatten()
        })
}

/// `binary`'s releases from a GitHub listing, newest version first. A tag that
/// is not semver after its prefix is skipped: one malformed release should not
/// make `upgrade` unusable.
fn parse_releases(binary: &str, listing: &[u8]) -> Result<Vec<Release>, String> {
    let listing: serde_json::Value =
        serde_json::from_slice(listing).map_err(|e| format!("the release listing: {e}"))?;
    let mut releases: Vec<Release> = listing
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| entry["draft"] != true && entry["prerelease"] != true)
        .filter_map(|entry| {
            let version = version_of(binary, entry["tag_name"].as_str()?)?;
            let version = Version::parse(version)?;
            let assets = entry["assets"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|asset| {
                    Some((
                        asset["name"].as_str()?.to_string(),
                        asset["browser_download_url"].as_str()?.to_string(),
                    ))
                })
                .collect();
            Some(Release { version, assets })
        })
        .collect();
    releases.sort_by(|a, b| b.version.cmp(&a.version));
    Ok(releases)
}

/// The `<os>-<arch>` token this platform's release assets are named with —
/// the same token `install.sh` builds from `uname`. A platform no release is
/// built for keeps Rust's own names (`freebsd-riscv64`), which match no asset,
/// so an upgrade says there is no build for it rather than installing one for
/// another machine.
fn target() -> String {
    let os = std::env::consts::OS;
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x86-64",
        other => other,
    };
    format!("{os}-{arch}")
}

#[cfg(test)]
mod target_tests {
    /// The token names this machine, never a stand-in for it.
    #[test]
    fn the_target_names_this_platform_and_never_another() {
        let target = super::target();
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "x86-64",
            other => other,
        };
        assert_eq!(target, format!("{}-{arch}", std::env::consts::OS));
    }
}

/// This platform's archive of `binary`: `esrun-linux-x86-64.tar.gz`,
/// `esrun-windows-x86-64.zip` (release.toml's naming).
fn archive_name(binary: &str) -> String {
    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
    format!("{binary}-{}.{ext}", target())
}

/// The binary's name inside the archive, which holds it at its root.
fn binary_file(binary: &str) -> String {
    if cfg!(windows) {
        format!("{binary}.exe")
    } else {
        binary.to_string()
    }
}

/// A semantic version (semver.org 2.0.0), compared by its precedence rules.
/// Build metadata is accepted and ignored, as precedence ignores it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Version {
    core: [u64; 3],
    pre: Vec<Identifier>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Identifier {
    Numeric(u64),
    Alpha(String),
}

impl Version {
    fn parse(text: &str) -> Option<Version> {
        let text = text.split_once('+').map_or(text, |(version, build)| {
            // Build metadata must still be well formed to be ignored.
            if build
                .split('.')
                .all(|id| !id.is_empty() && id.bytes().all(is_ident_byte))
            {
                version
            } else {
                ""
            }
        });
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (text, None),
        };
        let mut parts = core.split('.');
        let mut numbers = [0u64; 3];
        for slot in &mut numbers {
            *slot = numeric(parts.next()?)?;
        }
        if parts.next().is_some() {
            return None;
        }
        let pre = match pre {
            None => Vec::new(),
            Some(pre) => pre
                .split('.')
                .map(|id| {
                    if id.is_empty() || !id.bytes().all(is_ident_byte) {
                        None
                    } else if id.bytes().all(|b| b.is_ascii_digit()) {
                        numeric(id).map(Identifier::Numeric)
                    } else {
                        Some(Identifier::Alpha(id.to_string()))
                    }
                })
                .collect::<Option<Vec<_>>>()?,
        };
        Some(Version { core: numbers, pre })
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

/// A numeric identifier: digits, no leading zero unless it is `0`.
fn numeric(text: &str) -> Option<u64> {
    if text.is_empty()
        || !text.bytes().all(|b| b.is_ascii_digit())
        || (text.len() > 1 && text.starts_with('0'))
    {
        return None;
    }
    text.parse().ok()
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core.cmp(&other.core).then_with(|| {
            match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                // A pre-release precedes its release.
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&other.pre) {
                        let order = match (a, b) {
                            (Identifier::Numeric(a), Identifier::Numeric(b)) => a.cmp(b),
                            (Identifier::Numeric(_), Identifier::Alpha(_)) => Ordering::Less,
                            (Identifier::Alpha(_), Identifier::Numeric(_)) => Ordering::Greater,
                            (Identifier::Alpha(a), Identifier::Alpha(b)) => a.cmp(b),
                        };
                        if order != Ordering::Equal {
                            return order;
                        }
                    }
                    self.pre.len().cmp(&other.pre.len())
                }
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [major, minor, patch] = self.core;
        write!(f, "{major}.{minor}.{patch}")?;
        for (i, id) in self.pre.iter().enumerate() {
            f.write_str(if i == 0 { "-" } else { "." })?;
            match id {
                Identifier::Numeric(n) => write!(f, "{n}")?,
                Identifier::Alpha(s) => f.write_str(s)?,
            }
        }
        Ok(())
    }
}

/// Whether `latest` is newer than `current`. An unparseable version on either
/// side is never newer: it is reported, not acted on.
fn is_newer(current: &str, latest: &Version) -> bool {
    Version::parse(current).is_some_and(|current| *latest > current)
}

/// What a check reports: `current` against the newest listed release.
///
/// `latest` is the newest release's version and whether it published an
/// archive for this platform — `None` when no release of this binary is
/// listed at all. Pure so it is unit-testable; the network stays in [`check`].
fn describe(binary: &str, current_version: &str, latest: Option<(&Version, bool)>) -> String {
    let Some((version, has_asset)) = latest else {
        return format!("no {binary} releases found; nothing to upgrade to.");
    };
    if !is_newer(current_version, version) {
        // Equal, newer (a build ahead of the releases), or unparseable.
        return format!("{binary} is already up to date ({current_version}).");
    }
    let mut message =
        format!("{binary} {current_version} can upgrade to {version}: run `esdev upgrade`.");
    if !has_asset {
        message.push_str(&format!(
            " (this release published no {} build yet)",
            target()
        ));
    }
    message
}

/// How many times a download is tried before its failure is reported.
const ATTEMPTS: u32 = 3;

/// The wait before the second attempt, doubled before each one after.
const BACKOFF: Duration = if cfg!(test) {
    Duration::from_millis(10)
} else {
    Duration::from_secs(1)
};

/// The longest a download may go without a byte before it counts as stalled
/// and is tried again. A connection that hangs mid-body otherwise hangs the
/// upgrade with it.
const STALL: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(30)
};

/// Why one attempt at a download failed: worth another try, or not.
#[derive(Debug)]
enum Failure {
    /// The network, not the request: a dropped connection, a timeout, a
    /// server error. Another attempt may well succeed.
    Transient(String),
    /// Another attempt would get the same answer: a 404, a certificate that
    /// does not verify, a body over its limit.
    Final(String),
}

/// Whether a client error is the network's and may pass. A certificate that
/// fails to verify or a redirect loop will fail the same way again.
fn is_transient(error: &ProviderError) -> bool {
    matches!(
        error.code(),
        None | Some(
            ErrorCode::ConnectionRefused
                | ErrorCode::ConnectionReset
                | ErrorCode::TimedOut
                | ErrorCode::Unreachable
                | ErrorCode::Dns
                | ErrorCode::Io
        )
    )
}

/// GETs `url`, following redirects, refusing more than `limit` bytes, and
/// trying again — [`ATTEMPTS`] times in all — when the network fails it.
/// With `progress`, a bar on stderr follows the body as it arrives.
async fn download(
    client: &HttpClient,
    url: &str,
    limit: usize,
    progress: bool,
) -> Result<Vec<u8>, String> {
    let mut wait = BACKOFF;
    for attempt in 1.. {
        match download_once(client, url, limit, progress).await {
            Ok(bytes) => return Ok(bytes),
            Err(Failure::Final(e)) => return Err(e),
            Err(Failure::Transient(e)) if attempt < ATTEMPTS => {
                eprintln!(
                    "warning: {e}; retrying in {}s ({attempt}/{})",
                    wait.as_secs_f32(),
                    ATTEMPTS - 1
                );
                tokio::time::sleep(wait).await;
                wait *= 2;
            }
            Err(Failure::Transient(e)) => {
                return Err(format!("{e} (gave up after {ATTEMPTS} attempts)"));
            }
        }
    }
    unreachable!("the attempts loop returns")
}

async fn download_once(
    client: &HttpClient,
    url: &str,
    limit: usize,
    progress: bool,
) -> Result<Vec<u8>, Failure> {
    let parsed = url::Url::parse(url).map_err(|e| Failure::Final(format!("{url}: {e}")))?;
    let mut request = Outbound::get(parsed);
    // GitHub rejects a request with no user agent.
    request.headers = vec![(
        "user-agent".to_string(),
        concat!("es-runtime/", env!("CARGO_PKG_VERSION")).to_string(),
    )];
    let failed = |e: ProviderError| {
        let message = format!("{url}: {e}");
        if is_transient(&e) {
            Failure::Transient(message)
        } else {
            Failure::Final(message)
        }
    };
    let mut response = match tokio::time::timeout(STALL, client.send(request)).await {
        Ok(sent) => sent.map_err(failed)?,
        Err(_) => {
            return Err(Failure::Transient(format!(
                "{url}: no response in {}s",
                STALL.as_secs()
            )));
        }
    };
    let status = response.status;
    if !status.is_success() {
        let message = format!("{url} returned {status}");
        // A server error or a rate limit may clear; anything else is the
        // answer.
        return Err(if status.is_server_error() || status.as_u16() == 429 {
            Failure::Transient(message)
        } else {
            Failure::Final(message)
        });
    }
    let total = response
        .headers
        .get("content-length")
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
    if total.is_some_and(|total| total > limit as u64) {
        return Err(Failure::Final(format!(
            "{url}: the response is larger than {limit} bytes"
        )));
    }
    let mut bar = Progress::new(progress && std::io::stderr().is_terminal(), total);
    let mut body = Vec::with_capacity(total.map_or(0, |total| total as usize));
    loop {
        let chunk = match tokio::time::timeout(STALL, response.body.next()).await {
            Ok(Some(chunk)) => chunk.map_err(|e| {
                bar.abandon();
                failed(e)
            })?,
            Ok(None) => break,
            Err(_) => {
                bar.abandon();
                return Err(Failure::Transient(format!(
                    "{url}: no data for {}s",
                    STALL.as_secs()
                )));
            }
        };
        if body.len() + chunk.len() > limit {
            bar.abandon();
            return Err(Failure::Final(format!(
                "{url}: the response is larger than {limit} bytes"
            )));
        }
        body.extend_from_slice(&chunk);
        bar.advance(body.len() as u64);
    }
    if total.is_some_and(|total| total != body.len() as u64) {
        bar.abandon();
        return Err(Failure::Transient(format!(
            "{url}: the connection closed after {} of {} bytes",
            body.len(),
            total.unwrap_or_default()
        )));
    }
    bar.finish(body.len() as u64);
    Ok(body)
}

/// A download's progress bar, redrawn in place on stderr.
///
/// Drawn only on a terminal: piped into a log, a bar is a screenful of
/// carriage returns, so a non-terminal run gets the lines around it and no
/// bar at all.
struct Progress {
    shown: bool,
    total: Option<u64>,
    started: Instant,
    drawn: Option<Instant>,
}

/// How often the bar is redrawn at most. Chunks arrive far faster than a
/// terminal can usefully show them.
const REDRAW: Duration = Duration::from_millis(100);

impl Progress {
    fn new(shown: bool, total: Option<u64>) -> Progress {
        Progress {
            shown,
            total,
            started: Instant::now(),
            drawn: None,
        }
    }

    fn advance(&mut self, done: u64) {
        if !self.shown || self.drawn.is_some_and(|at| at.elapsed() < REDRAW) {
            return;
        }
        self.drawn = Some(Instant::now());
        self.draw(&progress_line(done, self.total, self.started.elapsed()));
    }

    fn finish(&mut self, done: u64) {
        if self.shown {
            let line = progress_line(done, Some(done), self.started.elapsed());
            self.draw(&line);
            eprintln!();
            self.shown = false;
        }
    }

    /// Clears the bar, so the error that follows starts on a clean line.
    fn abandon(&mut self) {
        if self.shown && self.drawn.is_some() {
            self.draw("");
        }
        self.shown = false;
    }

    fn draw(&self, line: &str) {
        use std::io::Write;
        // `\x1b[2K` clears the old line first, so a shorter one leaves no tail.
        let mut stderr = std::io::stderr().lock();
        let _ = write!(stderr, "\r\x1b[2K{line}");
        let _ = stderr.flush();
    }
}

/// The width of the bar itself, in cells.
const BAR_WIDTH: u64 = 30;

/// One frame of the progress bar: `done` of `total` bytes after `elapsed`.
///
/// `  [██████████████░░░░░░░░░░░░░░░░]  47%  19.4 MiB / 41.3 MiB  8.1 MiB/s`
///
/// With no `Content-Length`, the size is unknown and there is no bar to
/// fill, so the line is the count and the rate.
fn progress_line(done: u64, total: Option<u64>, elapsed: Duration) -> String {
    let seconds = elapsed.as_secs_f64();
    let rate = if seconds > 0.0 {
        format!("  {}/s", size(done as f64 / seconds))
    } else {
        String::new()
    };
    match total.filter(|&total| total > 0) {
        Some(total) => {
            let done = done.min(total);
            let filled = done * BAR_WIDTH / total;
            let bar: String = (0..BAR_WIDTH)
                .map(|cell| if cell < filled { '█' } else { '░' })
                .collect();
            format!(
                "  [{bar}] {:>3}%  {} / {}{rate}",
                done * 100 / total,
                size(done as f64),
                size(total as f64)
            )
        }
        None => format!("  {}{rate}", size(done as f64)),
    }
}

/// `bytes` in the largest binary unit that keeps it at or over one.
fn size(bytes: f64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// The SHA-256 `checksums.txt` lists for `name`, as lowercase hex.
///
/// Lines are `sha256sum`'s output, `<hex>  <name>` (or `<hex> *<name>` in
/// binary mode).
fn listed_checksum(checksums: &str, name: &str) -> Option<String> {
    checksums.lines().find_map(|line| {
        let (hash, file) = line.trim().split_once(char::is_whitespace)?;
        let file = file.trim_start().trim_start_matches('*');
        (file == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The file named `name` at the root of a `.tar.gz`, read whole. Only a
/// regular file counts: a link of that name is not the binary.
fn from_tar_gz(archive: &[u8], name: &str) -> Result<Vec<u8>, String> {
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    let entries = tar.entries().map_err(|e| format!("the archive: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("the archive: {e}"))?;
        let path = entry.path().map_err(|e| format!("the archive: {e}"))?;
        let at_root = path
            .strip_prefix(".")
            .unwrap_or(&path)
            .to_str()
            .is_some_and(|p| p == name);
        if !at_root {
            continue;
        }
        if !entry.header().entry_type().is_file() {
            return Err(format!("the archive's {name} is not a regular file"));
        }
        return read_capped(entry, name);
    }
    Err(format!("the archive has no {name} at its root"))
}

/// The file named `name` at the root of a `.zip`, read whole.
fn from_zip(archive: &[u8], name: &str) -> Result<Vec<u8>, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive))
        .map_err(|e| format!("the archive: {e}"))?;
    let file = zip
        .by_name(name)
        .map_err(|_| format!("the archive has no {name} at its root"))?;
    if !file.is_file() {
        return Err(format!("the archive's {name} is not a regular file"));
    }
    read_capped(file, name)
}

fn read_capped(reader: impl Read, name: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(BINARY_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("the archive's {name}: {e}"))?;
    if bytes.len() as u64 > BINARY_LIMIT {
        return Err(format!("the archive's {name} is larger than any release"));
    }
    Ok(bytes)
}

/// Writes `binary` beside `exe` and renames it into place.
///
/// The rename is what makes this safe to interrupt: until it happens the old
/// binary is untouched, and after it the new one is whole. On Windows a
/// running executable cannot be replaced but can be renamed, so it is moved
/// aside first, and the copy left behind is removed by the next upgrade.
fn install(exe: &Path, binary: &[u8]) -> Result<(), String> {
    let dir = exe
        .parent()
        .ok_or_else(|| format!("{} has no directory", exe.display()))?;
    let name = exe
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{} has no file name", exe.display()))?;
    let staged = dir.join(format!(".{name}.upgrade-{}", std::process::id()));
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::fs::File::create(&staged)?;
        file.write_all(binary)?;
        file.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(&staged);
        return Err(format!("cannot write {}: {e}", staged.display()));
    }
    let swapped = swap(exe, &staged);
    if swapped.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    swapped
}

#[cfg(not(windows))]
fn swap(exe: &Path, staged: &Path) -> Result<(), String> {
    std::fs::rename(staged, exe).map_err(|e| format!("cannot replace {}: {e}", exe.display()))
}

#[cfg(windows)]
fn swap(exe: &Path, staged: &Path) -> Result<(), String> {
    let aside = set_aside(exe);
    let _ = std::fs::remove_file(&aside);
    std::fs::rename(exe, &aside)
        .map_err(|e| format!("cannot move {} aside: {e}", exe.display()))?;
    if let Err(e) = std::fs::rename(staged, exe) {
        let _ = std::fs::rename(&aside, exe);
        return Err(format!("cannot replace {}: {e}", exe.display()));
    }
    // Gone now unless it is still running, in which case the next upgrade
    // removes it.
    let _ = std::fs::remove_file(&aside);
    Ok(())
}

/// Where Windows keeps the binary an upgrade replaced, until the next one.
#[cfg_attr(not(windows), allow(dead_code))]
fn set_aside(exe: &Path) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(".old");
    PathBuf::from(name)
}

/// The installed binary: the file behind `current_exe`, symlinks resolved, so
/// a link in `PATH` keeps pointing at the upgraded file rather than being
/// replaced by a copy.
fn installed_exe() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find this binary: {e}"))?;
    es_runtime_default_providers::path::canonicalize(&exe)
        .map_err(|e| format!("cannot resolve {}: {e}", exe.display()))
}

/// One installed binary an upgrade may replace.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Installed {
    /// `esdev` or `esrun`: the tag prefix its releases carry.
    binary: &'static str,
    /// The version it reports.
    version: String,
    /// The file to replace.
    exe: PathBuf,
}

/// The outbound proxy the upgrade goes through (D205).
pub type Proxy = Option<std::sync::Arc<es_runtime_default_providers::Proxies>>;

/// Which binaries `esdev upgrade` replaces — `install.sh`'s `--only=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Only {
    /// `esdev`, and the `esrun` installed beside it when there is one.
    Both,
    /// `--only=esdev`.
    Esdev,
    /// `--only=esrun`.
    Esrun,
}

impl Only {
    /// Parses `--only`'s value.
    pub fn parse(value: &str) -> Result<Only, String> {
        match value {
            "esdev" => Ok(Only::Esdev),
            "esrun" => Ok(Only::Esrun),
            other => Err(format!(
                "unknown --only value: {other} (expected esrun or esdev)"
            )),
        }
    }
}

/// The `esrun` installed beside `esdev_exe`, with the version it reports;
/// `None` when there is none.
///
/// Beside, because that is where `install.sh` puts both, and the only place
/// `esdev` can know is the one a developer meant: an `esrun` elsewhere on
/// `PATH` may be a system package or a container's, and is not this
/// installation's to replace. Its version is asked of it with `--version`,
/// which every release has answered as `esrun <version>`.
fn esrun_beside(esdev_exe: &Path) -> Result<Option<Installed>, String> {
    let dir = esdev_exe
        .parent()
        .ok_or_else(|| format!("{} has no directory", esdev_exe.display()))?;
    let path = dir.join(binary_file("esrun"));
    if !path.exists() {
        return Ok(None);
    }
    let exe = es_runtime_default_providers::path::canonicalize(&path)
        .map_err(|e| format!("cannot resolve {}: {e}", path.display()))?;
    let output = std::process::Command::new(&exe)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {} --version: {e}", exe.display()))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let version = text
        .trim()
        .strip_prefix("esrun ")
        .filter(|_| output.status.success())
        .ok_or_else(|| {
            format!(
                "{} --version did not answer `esrun <version>`",
                exe.display()
            )
        })?;
    Ok(Some(Installed {
        binary: "esrun",
        version: version.to_string(),
        exe,
    }))
}

/// The binaries `only` names, and a note for each one passed over.
fn targets(only: Only) -> Result<(Vec<Installed>, Vec<String>), String> {
    let exe = installed_exe()?;
    let esdev = Installed {
        binary: "esdev",
        version: env!("CARGO_PKG_VERSION").to_string(),
        exe: exe.clone(),
    };
    let dir = exe.parent().unwrap_or(Path::new("")).display().to_string();
    let mut notes = Vec::new();
    let esrun = match (only, esrun_beside(&exe)) {
        (Only::Esdev, _) => None,
        (_, Ok(Some(esrun))) => Some(esrun),
        (Only::Esrun, Ok(None)) => {
            return Err(format!(
                "no esrun is installed beside esdev (in {dir}); install it with \
                 install.sh --only=esrun"
            ));
        }
        (Only::Esrun, Err(e)) => return Err(e),
        (Only::Both, Ok(None)) => {
            notes.push(format!(
                "note: no esrun beside esdev (in {dir}); esdev only."
            ));
            None
        }
        (Only::Both, Err(e)) => {
            notes.push(format!("warning: {e}; leaving esrun as it is."));
            None
        }
    };
    let mut targets = Vec::new();
    if only != Only::Esrun {
        targets.push(esdev);
    }
    targets.extend(esrun);
    Ok((targets, notes))
}

/// What one upgrade attempt did.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Current(String),
    Upgraded(Version),
}

/// Upgrades each of `targets` against one release listing at `listing_url`.
/// A failure of the listing fails them all; after that, each binary succeeds
/// or fails on its own, so a broken `esrun` asset does not hold back `esdev`.
/// `report` hears each outcome as it happens, so a binary's line is printed
/// before the next one's download starts. Separate from [`run`] so tests can
/// point it at a local server and scratch files.
async fn upgrade(
    client: &HttpClient,
    listing_url: &str,
    targets: &[Installed],
    mut report: impl FnMut(&'static str, &Result<Outcome, String>),
) -> Result<Vec<(&'static str, Result<Outcome, String>)>, String> {
    let listing = download(client, listing_url, LISTING_LIMIT, false).await?;
    let mut outcomes = Vec::new();
    for target in targets {
        let outcome = upgrade_one(client, &listing, target).await;
        report(target.binary, &outcome);
        outcomes.push((target.binary, outcome));
    }
    Ok(outcomes)
}

async fn upgrade_one(
    client: &HttpClient,
    listing: &[u8],
    installed: &Installed,
) -> Result<Outcome, String> {
    let Installed {
        binary,
        version: current_version,
        exe,
    } = installed;
    #[cfg(windows)]
    let _ = std::fs::remove_file(set_aside(exe));
    let releases = parse_releases(binary, listing)?;
    let Some(latest) = releases.first() else {
        return Ok(Outcome::Current(format!(
            "no {binary} releases found; nothing to upgrade to."
        )));
    };
    if !is_newer(current_version, &latest.version) {
        return Ok(Outcome::Current(format!(
            "{binary} is already up to date ({current_version})."
        )));
    }
    let version = &latest.version;
    let name = archive_name(binary);
    let archive_url = latest
        .asset(&name)
        .ok_or_else(|| format!("{binary} {version} published no {} build", target()))?;
    // Required, not best-effort: this replaces a binary that already works,
    // so there is no reason to accept one nobody can vouch for.
    let checksums_url = latest.asset("checksums.txt").ok_or_else(|| {
        format!("{binary} {version} publishes no checksums.txt; refusing to install it unverified")
    })?;
    let checksums = download(client, checksums_url, CHECKSUMS_LIMIT, false).await?;
    let expected = listed_checksum(&String::from_utf8_lossy(&checksums), &name)
        .ok_or_else(|| format!("checksums.txt does not list {name}; refusing to install it"))?;
    eprintln!("Downloading {binary} {version} ({})...", target());
    let archive = download(client, archive_url, ARCHIVE_LIMIT, true).await?;
    let actual = sha256_hex(&archive);
    if actual != expected {
        return Err(format!(
            "{name} does not match checksums.txt (expected SHA-256 {expected}, got {actual}); \
             nothing was installed"
        ));
    }
    let file = binary_file(binary);
    let bytes = if name.ends_with(".zip") {
        from_zip(&archive, &file)?
    } else {
        from_tar_gz(&archive, &file)?
    };
    install(exe, &bytes)?;
    Ok(Outcome::Upgraded(version.clone()))
}

fn client() -> HttpClient {
    HttpClient::new(&TrustStore::bundled())
}

fn client_via(proxies: Proxy) -> HttpClient {
    client().with_proxy(proxies)
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> Result<T, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map(|runtime| runtime.block_on(future))
        .map_err(|e| format!("cannot start the upgrade: {e}"))
}

/// Asks whether each binary `only` names has a newer release, changing
/// nothing. Returns the lines to print.
fn check(only: Only, proxies: Proxy) -> Result<Vec<String>, String> {
    let (targets, notes) = targets(only)?;
    for note in notes {
        eprintln!("{note}");
    }
    let mut lines = Vec::new();
    let listing = block_on(async {
        download(&client_via(proxies), &releases_url(), LISTING_LIMIT, false).await
    })??;
    for target in &targets {
        let releases = parse_releases(target.binary, &listing)?;
        let latest = releases.first().map(|release| {
            (
                &release.version,
                release.asset(&archive_name(target.binary)).is_some(),
            )
        });
        lines.push(describe(target.binary, &target.version, latest));
    }
    Ok(lines)
}

/// Upgrades each binary `only` names to its newest release, in place,
/// printing each outcome as it happens. Returns whether every binary
/// succeeded.
fn run(only: Only, proxies: Proxy) -> Result<bool, String> {
    let (targets, notes) = targets(only)?;
    for note in notes {
        eprintln!("{note}");
    }
    let outcomes = block_on(async {
        upgrade(
            &client_via(proxies),
            &releases_url(),
            &targets,
            |binary, outcome| match outcome {
                Ok(Outcome::Current(message)) => println!("{message}"),
                Ok(Outcome::Upgraded(version)) => println!("Upgraded {binary} to {version}."),
                Err(e) => eprintln!("error: {binary} upgrade failed: {e}"),
            },
        )
        .await
    })??;
    Ok(outcomes.iter().all(|(_, outcome)| outcome.is_ok()))
}

/// Runs [`run`] on a thread of its own and prints the outcome, exiting the
/// process either way.
///
/// `esdev` dispatches `upgrade` from inside `#[tokio::main]`, where a second
/// runtime cannot be started on the same thread, so the thread hop lives here
/// with the reason it exists.
pub fn run_and_exit(only: Only, proxies: Proxy) -> ! {
    let result = std::thread::spawn(move || run(only, proxies))
        .join()
        .unwrap_or_else(|_| Err("the upgrade thread panicked".to_string()));
    match result {
        Ok(ok) => std::process::exit(if ok { 0 } else { 1 }),
        Err(e) => {
            eprintln!("error: upgrade failed: {e}");
            std::process::exit(1)
        }
    }
}

/// Runs [`check`] on a thread of its own and prints the outcome, exiting the
/// process either way. The same thread hop as [`run_and_exit`].
pub fn check_and_exit(only: Only, proxies: Proxy) -> ! {
    let result = std::thread::spawn(move || check(only, proxies))
        .join()
        .unwrap_or_else(|_| Err("the upgrade thread panicked".to_string()));
    match result {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            std::process::exit(0)
        }
        Err(e) => {
            eprintln!("error: upgrade check failed: {e}");
            std::process::exit(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap_or_else(|| panic!("{text} should parse"))
    }

    #[test]
    fn a_tag_belongs_to_one_binary() {
        assert_eq!(version_of("esrun", "esrun@0.24.0"), Some("0.24.0"));
        assert_eq!(version_of("esdev", "esdev@0.3.0"), Some("0.3.0"));
        // esdev's release is not an esrun release, whichever was published last.
        assert_eq!(version_of("esrun", "esdev@0.3.0"), None);
        assert_eq!(version_of("esdev", "esrun@0.24.0"), None);
    }

    #[test]
    fn only_esrun_answers_to_the_legacy_tags() {
        assert_eq!(version_of("esrun", "v0.23.0"), Some("0.23.0"));
        assert_eq!(version_of("esdev", "v0.23.0"), None);
        assert_eq!(version_of("esrun", "vnext"), None);
        assert_eq!(version_of("esrun", "nightly"), None);
    }

    // semver.org §11's own example, in order.
    #[test]
    fn versions_order_by_semver_precedence() {
        let ordered = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1",
            "1.1.0",
            "2.0.0",
            "10.0.0",
        ];
        for pair in ordered.windows(2) {
            assert!(v(pair[0]) < v(pair[1]), "{} < {}", pair[0], pair[1]);
        }
        assert_eq!(v("1.0.0+build.5"), v("1.0.0"), "build metadata is ignored");
        assert_eq!(v("1.2.3-rc.1").to_string(), "1.2.3-rc.1");
    }

    #[test]
    fn malformed_versions_are_refused() {
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.02.3",
            "1.2.03",
            "1.2.3-",
            "1.2.3-01",
            "1.2.3-a..b",
            "1.2.3+",
            "1.2.3+a..b",
            "1.2.x",
            "v1.2.3",
            "1.2.3-é",
            " 1.2.3",
        ] {
            assert!(Version::parse(bad).is_none(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn check_names_the_newer_release() {
        assert_eq!(
            describe("esdev", "0.7.0", Some((&v("0.8.0"), true))),
            "esdev 0.7.0 can upgrade to 0.8.0: run `esdev upgrade`."
        );
        assert!(describe("esdev", "0.7.0", Some((&v("0.8.0"), false))).contains("0.8.0"));
    }

    #[test]
    fn check_is_quiet_when_there_is_nothing_to_move_to() {
        assert_eq!(
            describe("esdev", "0.7.0", Some((&v("0.7.0"), true))),
            "esdev is already up to date (0.7.0)."
        );
        // A build ahead of the releases is current, never "upgraded" backwards.
        assert_eq!(
            describe("esdev", "0.8.0", Some((&v("0.7.0"), true))),
            "esdev is already up to date (0.8.0)."
        );
        assert_eq!(
            describe("esdev", "not-a-version", Some((&v("0.7.0"), true))),
            "esdev is already up to date (not-a-version)."
        );
        assert_eq!(
            describe("esdev", "0.7.0", None),
            "no esdev releases found; nothing to upgrade to."
        );
    }

    #[test]
    fn the_listing_is_sorted_by_version_not_by_order() {
        let listing = serde_json::json!([
            { "tag_name": "esrun@0.9.0", "assets": [] },
            { "tag_name": "esrun@0.10.0", "assets": [] },
            { "tag_name": "esdev@9.0.0", "assets": [] },
            { "tag_name": "esrun@0.11.0-rc.1", "assets": [], "prerelease": true },
            { "tag_name": "esrun@0.12.0", "assets": [], "draft": true },
            { "tag_name": "esrun@garbage", "assets": [] },
        ]);
        let releases = parse_releases("esrun", listing.to_string().as_bytes()).unwrap();
        let versions: Vec<String> = releases.iter().map(|r| r.version.to_string()).collect();
        assert_eq!(versions, ["0.10.0", "0.9.0"]);
    }

    #[test]
    fn reads_sha256sum_output() {
        let hash = "a".repeat(64);
        let text = format!(
            "{hash}  esrun-linux-x86-64.tar.gz\n{}  other.zip\n",
            "b".repeat(64)
        );
        assert_eq!(
            listed_checksum(&text, "esrun-linux-x86-64.tar.gz"),
            Some(hash.clone())
        );
        assert_eq!(
            listed_checksum(&format!("{hash} *x.zip"), "x.zip"),
            Some(hash.clone())
        );
        assert_eq!(
            listed_checksum(&text, "esrun-linux-x86-64"),
            None,
            "no prefix match"
        );
        assert_eq!(
            listed_checksum(&format!("{}  x.zip", "a".repeat(63)), "x.zip"),
            None
        );
        assert_eq!(
            listed_checksum(&format!("{}  x.zip", "g".repeat(64)), "x.zip"),
            None
        );
    }

    /// A `.tar.gz` holding `entries` (name, contents); a `None` content is a
    /// symlink of that name.
    fn tar_gz(entries: &[(&str, Option<&[u8]>)]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (name, contents) in entries {
            let mut header = tar::Header::new_gnu();
            match contents {
                Some(bytes) => {
                    header.set_size(bytes.len() as u64);
                    header.set_mode(0o755);
                    header.set_entry_type(tar::EntryType::Regular);
                    header.set_cksum();
                    builder.append_data(&mut header, name, *bytes).unwrap();
                }
                None => {
                    header.set_size(0);
                    header.set_entry_type(tar::EntryType::Symlink);
                    builder
                        .append_link(&mut header, name, "/etc/passwd")
                        .unwrap();
                }
            }
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, contents) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(contents).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn reads_only_the_binary_at_the_archive_root() {
        let archive = tar_gz(&[("README", Some(b"docs")), ("esrun", Some(b"BINARY"))]);
        assert_eq!(from_tar_gz(&archive, "esrun").unwrap(), b"BINARY");
        let dotted = tar_gz(&[("./esrun", Some(b"BINARY"))]);
        assert_eq!(from_tar_gz(&dotted, "esrun").unwrap(), b"BINARY");
        let nested = tar_gz(&[("bin/esrun", Some(b"BINARY"))]);
        assert!(
            from_tar_gz(&nested, "esrun")
                .unwrap_err()
                .contains("no esrun")
        );
        let missing = tar_gz(&[("other", Some(b"x"))]);
        assert!(
            from_tar_gz(&missing, "esrun")
                .unwrap_err()
                .contains("no esrun")
        );
        assert!(from_tar_gz(b"not gzip", "esrun").is_err());

        let zip = zip_of(&[("esrun.exe", b"WINBINARY")]);
        assert_eq!(from_zip(&zip, "esrun.exe").unwrap(), b"WINBINARY");
        assert!(
            from_zip(&zip, "esdev.exe")
                .unwrap_err()
                .contains("no esdev.exe")
        );
        assert!(from_zip(b"not a zip", "esrun.exe").is_err());
    }

    // A link named like the binary would install whatever it points at.
    #[test]
    fn a_link_in_place_of_the_binary_is_refused() {
        let archive = tar_gz(&[("esrun", None)]);
        let err = from_tar_gz(&archive, "esrun").unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("esrun-upgrade-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn install_replaces_the_file_and_leaves_nothing_behind() {
        let dir = scratch("install");
        let exe = dir.join("esrun");
        std::fs::write(&exe, b"OLD").unwrap();
        install(&exe, b"NEW").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"NEW");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&exe).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["esrun"], "a staging file was left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Windows refuses to overwrite a running executable but lets it be
    // renamed, which is what the swap relies on: the running copy moves
    // aside, the new one takes its name, and the next upgrade removes the old.
    #[cfg(windows)]
    #[test]
    fn a_running_executable_is_replaced_on_windows() {
        let dir = scratch("running");
        let exe = dir.join("running.exe");
        // A copy of this test binary, kept running by the ignored test below.
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let mut child = std::process::Command::new(&exe)
            .args(["--ignored", "--exact", "upgrade::tests::stays_running"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let installed = install(&exe, b"NEW");
        let _ = child.kill();
        let _ = child.wait();
        installed.unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"NEW");
        // The next upgrade clears the set-aside copy before swapping again.
        install(&exe, b"NEWER").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"NEWER");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Not a test: the process `a_running_executable_is_replaced_on_windows`
    /// keeps running while it replaces the file.
    #[test]
    #[ignore = "a helper process for the Windows replacement test"]
    fn stays_running() {
        std::thread::sleep(std::time::Duration::from_secs(30));
    }

    /// A release server on loopback: `GET <path>` answers with `files[path]`,
    /// anything else with a 404.
    async fn release_server(files: HashMap<String, Vec<u8>>) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let files = Arc::new(files);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let files = files.clone();
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(n) = socket.read(&mut buf).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        head.extend_from_slice(&buf[..n]);
                    }
                    let head = String::from_utf8_lossy(&head);
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let (status, body) = match files.get(&path) {
                        Some(body) => ("200 OK", body.clone()),
                        None => ("404 Not Found", Vec::new()),
                    };
                    let response = format!(
                        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        port
    }

    /// A release of `esrun` 9.9.9 whose archive holds `binary`, published with
    /// `checksums` (`None`: no checksums.txt at all).
    struct Published {
        archive: Vec<u8>,
        checksums: Option<String>,
    }

    impl Published {
        fn honest(binary: &[u8]) -> Published {
            let archive = if cfg!(windows) {
                zip_of(&[("esrun.exe", binary)])
            } else {
                tar_gz(&[("esrun", Some(binary))])
            };
            let checksums = Some(format!(
                "{}  {}\n",
                sha256_hex(&archive),
                archive_name("esrun")
            ));
            Published { archive, checksums }
        }
    }

    /// Runs an upgrade from `current` against `published`, over a scratch
    /// binary holding `OLD`. Returns the outcome and the binary's contents after.
    async fn upgrade_against(
        published: Published,
        current: &str,
    ) -> (Result<Outcome, String>, Vec<u8>) {
        let mut files = HashMap::new();
        files.insert("/archive".to_string(), published.archive);
        let port_placeholder = "PORT";
        let mut assets = vec![serde_json::json!({
            "name": archive_name("esrun"),
            "browser_download_url": format!("http://127.0.0.1:{port_placeholder}/archive"),
        })];
        if let Some(checksums) = published.checksums {
            files.insert("/checksums.txt".to_string(), checksums.into_bytes());
            assets.push(serde_json::json!({
                "name": "checksums.txt",
                "browser_download_url": format!("http://127.0.0.1:{port_placeholder}/checksums.txt"),
            }));
        }
        let listing =
            serde_json::json!([{ "tag_name": "esrun@9.9.9", "assets": assets }]).to_string();
        // The port is known only once the server is up, so the listing is
        // served from a second server that knows it.
        let port = release_server(files).await;
        let mut listing_files = HashMap::new();
        listing_files.insert(
            "/releases".to_string(),
            listing.replace("PORT", &port.to_string()).into_bytes(),
        );
        let listing_port = release_server(listing_files).await;

        let dir = scratch(&format!("flow-{port}"));
        let exe = dir.join("esrun");
        std::fs::write(&exe, b"OLD").unwrap();
        let client = HttpClient::new(&TrustStore::bundled());
        let url = format!("http://127.0.0.1:{listing_port}/releases");
        let target = Installed {
            binary: "esrun",
            version: current.to_string(),
            exe: exe.clone(),
        };
        let outcome = match upgrade(&client, &url, &[target], |_, _| {}).await {
            Ok(mut outcomes) => outcomes.remove(0).1,
            Err(e) => Err(e),
        };
        let after = std::fs::read(&exe).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        (outcome, after)
    }

    #[tokio::test]
    async fn a_verified_release_is_installed() {
        let (outcome, after) = upgrade_against(Published::honest(b"NEW"), "0.1.0").await;
        assert_eq!(outcome, Ok(Outcome::Upgraded(v("9.9.9"))));
        assert_eq!(after, b"NEW");
    }

    #[tokio::test]
    async fn an_archive_that_does_not_match_its_checksum_is_not_installed() {
        let mut published = Published::honest(b"NEW");
        published.checksums = Some(format!("{}  {}\n", "0".repeat(64), archive_name("esrun")));
        let (outcome, after) = upgrade_against(published, "0.1.0").await;
        let err = outcome.unwrap_err();
        assert!(err.contains("does not match checksums.txt"), "{err}");
        assert_eq!(after, b"OLD", "the binary was replaced anyway");
    }

    #[tokio::test]
    async fn a_tampered_archive_is_not_installed() {
        let honest = Published::honest(b"NEW");
        let tampered = Published {
            archive: Published::honest(b"EVIL").archive,
            checksums: honest.checksums,
        };
        let (outcome, after) = upgrade_against(tampered, "0.1.0").await;
        assert!(
            outcome
                .unwrap_err()
                .contains("does not match checksums.txt")
        );
        assert_eq!(after, b"OLD");
    }

    #[tokio::test]
    async fn a_release_without_checksums_is_not_installed() {
        let mut published = Published::honest(b"NEW");
        published.checksums = None;
        let (outcome, after) = upgrade_against(published, "0.1.0").await;
        let err = outcome.unwrap_err();
        assert!(err.contains("publishes no checksums.txt"), "{err}");
        assert_eq!(after, b"OLD");
    }

    #[tokio::test]
    async fn checksums_that_do_not_list_the_archive_are_refused() {
        let mut published = Published::honest(b"NEW");
        published.checksums = Some(format!("{}  something-else.tar.gz\n", "a".repeat(64)));
        let (outcome, after) = upgrade_against(published, "0.1.0").await;
        let err = outcome.unwrap_err();
        assert!(err.contains("does not list"), "{err}");
        assert_eq!(after, b"OLD");
    }

    #[tokio::test]
    async fn a_current_binary_downloads_nothing() {
        let (outcome, after) = upgrade_against(Published::honest(b"NEW"), "9.9.9").await;
        assert_eq!(
            outcome,
            Ok(Outcome::Current(
                "esrun is already up to date (9.9.9).".to_string()
            ))
        );
        assert_eq!(after, b"OLD");
        let (outcome, after) = upgrade_against(Published::honest(b"NEW"), "10.0.0").await;
        assert!(
            matches!(outcome, Ok(Outcome::Current(_))),
            "a newer build was downgraded"
        );
        assert_eq!(after, b"OLD");
    }

    /// How a [`flaky_server`] answers the attempts before it behaves.
    #[derive(Clone, Copy)]
    enum Misbehave {
        /// Closes the connection without a response.
        Hangup,
        /// Promises the whole body and sends half of it.
        Truncate,
        /// Answers with this status and no body.
        Status(u16),
        /// Sends the headers and then nothing at all.
        Stall,
    }

    /// Serves `body` at any path, misbehaving as `how` on the first `bad`
    /// requests. Returns the port and the count of requests seen.
    async fn flaky_server(
        body: Vec<u8>,
        bad: usize,
        how: Misbehave,
    ) -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(AtomicUsize::new(0));
        let counter = seen.clone();
        let body = Arc::new(body);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let n = counter.fetch_add(1, Ordering::SeqCst);
                let body = body.clone();
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                        }
                    }
                    let ok = |len: usize| {
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-length: {len}\r\nconnection: close\r\n\r\n"
                        )
                    };
                    if n >= bad {
                        let _ = socket.write_all(ok(body.len()).as_bytes()).await;
                        let _ = socket.write_all(&body).await;
                        return;
                    }
                    match how {
                        Misbehave::Hangup => {}
                        Misbehave::Truncate => {
                            let _ = socket.write_all(ok(body.len()).as_bytes()).await;
                            let _ = socket.write_all(&body[..body.len() / 2]).await;
                        }
                        Misbehave::Status(code) => {
                            let response = format!(
                                "HTTP/1.1 {code} Nope\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                            );
                            let _ = socket.write_all(response.as_bytes()).await;
                        }
                        Misbehave::Stall => {
                            let _ = socket.write_all(ok(body.len()).as_bytes()).await;
                            tokio::time::sleep(Duration::from_secs(5)).await;
                        }
                    }
                });
            }
        });
        (port, seen)
    }

    async fn fetch_flaky(bad: usize, how: Misbehave) -> (Result<Vec<u8>, String>, usize) {
        let (port, seen) = flaky_server(b"the archive".to_vec(), bad, how).await;
        let client = HttpClient::new(&TrustStore::bundled());
        let url = format!("http://127.0.0.1:{port}/archive");
        let result = download(&client, &url, 1024, true).await;
        (result, seen.load(std::sync::atomic::Ordering::SeqCst))
    }

    #[tokio::test]
    async fn a_dropped_connection_is_tried_again() {
        let (result, seen) = fetch_flaky(2, Misbehave::Hangup).await;
        assert_eq!(result.as_deref(), Ok(&b"the archive"[..]));
        assert_eq!(seen, 3);
    }

    #[tokio::test]
    async fn a_truncated_body_is_tried_again() {
        let (result, seen) = fetch_flaky(1, Misbehave::Truncate).await;
        assert_eq!(result.as_deref(), Ok(&b"the archive"[..]));
        assert_eq!(seen, 2);
    }

    #[tokio::test]
    async fn a_server_error_is_tried_again() {
        let (result, seen) = fetch_flaky(1, Misbehave::Status(503)).await;
        assert_eq!(result.as_deref(), Ok(&b"the archive"[..]));
        assert_eq!(seen, 2);
    }

    #[tokio::test]
    async fn a_stalled_body_is_tried_again() {
        let (result, seen) = fetch_flaky(1, Misbehave::Stall).await;
        assert_eq!(result.as_deref(), Ok(&b"the archive"[..]));
        assert_eq!(seen, 2);
    }

    #[tokio::test]
    async fn a_not_found_is_not_tried_again() {
        let (result, seen) = fetch_flaky(usize::MAX, Misbehave::Status(404)).await;
        let error = result.unwrap_err();
        assert!(error.contains("404"), "{error}");
        assert_eq!(seen, 1);
    }

    #[tokio::test]
    async fn the_network_is_given_up_on_after_every_attempt() {
        let (result, seen) = fetch_flaky(usize::MAX, Misbehave::Hangup).await;
        let error = result.unwrap_err();
        assert!(error.contains("gave up after 3 attempts"), "{error}");
        assert_eq!(seen, ATTEMPTS as usize);
    }

    #[tokio::test]
    async fn a_body_over_its_limit_is_refused_by_its_length() {
        let (port, seen) = flaky_server(vec![0; 2048], 0, Misbehave::Hangup).await;
        let client = HttpClient::new(&TrustStore::bundled());
        let url = format!("http://127.0.0.1:{port}/archive");
        let error = download(&client, &url, 1024, false).await.unwrap_err();
        assert!(error.contains("larger than 1024 bytes"), "{error}");
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn the_bar_fills_with_the_download() {
        let mib = 1024 * 1024;
        let line = progress_line(10 * mib, Some(40 * mib), Duration::from_secs(2));
        assert_eq!(
            line,
            format!(
                "  [{}{}]  25%  10.0 MiB / 40.0 MiB  5.0 MiB/s",
                "█".repeat(7),
                "░".repeat(23)
            )
        );
        let done = progress_line(40 * mib, Some(40 * mib), Duration::from_secs(4));
        assert!(done.contains(&"█".repeat(30)), "{done}");
        assert!(
            done.contains(" 100%  40.0 MiB / 40.0 MiB  10.0 MiB/s"),
            "{done}"
        );
    }

    #[test]
    fn an_unknown_size_shows_the_count_and_the_rate() {
        assert_eq!(
            progress_line(1536, None, Duration::from_secs(1)),
            "  1.5 KiB  1.5 KiB/s"
        );
        assert_eq!(progress_line(0, Some(0), Duration::ZERO), "  0 B");
    }

    #[test]
    fn sizes_are_in_binary_units() {
        assert_eq!(size(512.0), "512 B");
        assert_eq!(size(1024.0), "1.0 KiB");
        assert_eq!(size(41_309_862.0), "39.4 MiB");
        assert_eq!(size(3.0 * 1024.0 * 1024.0 * 1024.0), "3.0 GiB");
    }

    #[test]
    fn only_takes_the_names_install_sh_takes() {
        assert_eq!(Only::parse("esdev"), Ok(Only::Esdev));
        assert_eq!(Only::parse("esrun"), Ok(Only::Esrun));
        let error = Only::parse("both").unwrap_err();
        assert!(error.contains("expected esrun or esdev"), "{error}");
    }

    #[test]
    fn an_esrun_check_points_at_esdev_upgrade() {
        assert_eq!(
            describe("esrun", "0.46.0", Some((&v("0.47.0"), true))),
            "esrun 0.46.0 can upgrade to 0.47.0: run `esdev upgrade`."
        );
    }

    /// `esdev` and an `esrun` beside it, upgraded from one listing: each
    /// binary takes its own release, and one that cannot be installed does
    /// not hold the other back.
    #[tokio::test]
    async fn both_binaries_upgrade_from_one_listing_each_on_its_own() {
        let esdev_archive = if cfg!(windows) {
            zip_of(&[("esdev.exe", b"NEW ESDEV")])
        } else {
            tar_gz(&[("esdev", Some(b"NEW ESDEV"))])
        };
        let mut files = HashMap::new();
        files.insert("/esdev-archive".to_string(), esdev_archive.clone());
        // esrun's archive is listed in checksums.txt under a hash it does not
        // have, so its install fails while esdev's goes through.
        let esdev_checksum = sha256_hex(&esdev_archive);
        let checksums = format!(
            "{esdev_checksum}  {}\n{}  {}\n",
            archive_name("esdev"),
            "0".repeat(64),
            archive_name("esrun")
        );
        files.insert("/checksums.txt".to_string(), checksums.into_bytes());
        files.insert("/esrun-archive".to_string(), b"not it".to_vec());
        let port = release_server(files).await;
        let asset = |name: String, path: &str| {
            serde_json::json!({
                "name": name,
                "browser_download_url": format!("http://127.0.0.1:{port}/{path}"),
            })
        };
        let listing = serde_json::json!([
            { "tag_name": "esdev@0.30.0", "assets": [
                asset(archive_name("esdev"), "esdev-archive"),
                asset("checksums.txt".to_string(), "checksums.txt"),
            ]},
            { "tag_name": "esrun@0.50.0", "assets": [
                asset(archive_name("esrun"), "esrun-archive"),
                asset("checksums.txt".to_string(), "checksums.txt"),
            ]},
        ])
        .to_string();
        let mut listing_files = HashMap::new();
        listing_files.insert("/releases".to_string(), listing.into_bytes());
        let listing_port = release_server(listing_files).await;

        let dir = scratch(&format!("both-{port}"));
        let esdev_exe = dir.join("esdev");
        let esrun_exe = dir.join("esrun");
        std::fs::write(&esdev_exe, b"OLD").unwrap();
        std::fs::write(&esrun_exe, b"OLD").unwrap();
        let targets = [
            Installed {
                binary: "esdev",
                version: "0.26.0".to_string(),
                exe: esdev_exe.clone(),
            },
            Installed {
                binary: "esrun",
                version: "0.46.0".to_string(),
                exe: esrun_exe.clone(),
            },
        ];
        let url = format!("http://127.0.0.1:{listing_port}/releases");
        let mut heard = Vec::new();
        let outcomes = upgrade(&client(), &url, &targets, |binary, _| heard.push(binary))
            .await
            .unwrap();
        assert_eq!(heard, ["esdev", "esrun"]);
        assert_eq!(outcomes[0], ("esdev", Ok(Outcome::Upgraded(v("0.30.0")))));
        assert_eq!(outcomes[1].0, "esrun");
        let error = outcomes[1].1.as_ref().unwrap_err();
        assert!(error.contains("does not match checksums.txt"), "{error}");
        assert_eq!(std::fs::read(&esdev_exe).unwrap(), b"NEW ESDEV");
        assert_eq!(std::fs::read(&esrun_exe).unwrap(), b"OLD");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_esrun_beside_esdev_is_none() {
        let dir = scratch("beside-none");
        let esdev = dir.join(binary_file("esdev"));
        std::fs::write(&esdev, b"").unwrap();
        assert_eq!(esrun_beside(&esdev), Ok(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn fake_esrun(dir: &Path, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("esrun");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_esrun_beside_esdev_reports_its_version() {
        let dir = scratch("beside-version");
        let esdev = dir.join("esdev");
        std::fs::write(&esdev, b"").unwrap();
        fake_esrun(&dir, "#!/bin/sh\necho esrun 0.46.0\n");
        let found = esrun_beside(&esdev).unwrap().unwrap();
        assert_eq!(found.binary, "esrun");
        assert_eq!(found.version, "0.46.0");
        assert!(found.exe.ends_with("esrun"), "{}", found.exe.display());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn an_esrun_that_does_not_answer_its_version_is_refused() {
        let dir = scratch("beside-garbled");
        let esdev = dir.join("esdev");
        std::fs::write(&esdev, b"").unwrap();
        fake_esrun(&dir, "#!/bin/sh\necho something else\n");
        let error = esrun_beside(&esdev).unwrap_err();
        assert!(
            error.contains("did not answer `esrun <version>`"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
