//! Clearing the dev loop's own old chunks out of the directory it writes to.
//!
//! # Why they pile up
//!
//! A chunk's name carries a hash of its content, so each edit to a page writes
//! a new file and leaves the one before it. A release build stages its output
//! and replaces the directory ([`crate::staging`]); the dev loop writes in
//! place, under a page that is running, and removed nothing — one documentation
//! site held 9,000 files and 648 MB.
//!
//! # What is deleted
//!
//! **Only what esdev wrote.** The application's server runs out of this
//! directory in development and may keep data of its own beside the bundle, so
//! emptying it is not an option. Each build's hashed names are recorded in
//! [`RECORD`], in the directory they are in, and only a recorded name is ever
//! removed.
//!
//! **When** depends on whether a page can still ask for it:
//!
//! * While the loop runs, a chunk a build no longer produces is kept for
//!   [`BUILDS_KEPT`] more changes: an open tab may not have loaded it yet.
//! * What an earlier session left goes after the first build that works.
//!
//! # A directory from before there was a record
//!
//! It is swept once, by name *and* content: a hashed `.js` name holding one of
//! the marks rolldown leaves in an unminified bundle. A file that carries no
//! mark stays, which is the right way round for a guess.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// The record, in the directory whose files it names, one name per line. A
/// dotfile, which the dev server does not serve.
const RECORD: &str = ".esdev-chunks";

/// How many builds that changed the output a chunk outlives its last use by.
const BUILDS_KEPT: usize = 8;

/// What is known of one output directory.
#[derive(Default)]
struct Directory {
    /// Each build that writes here, by what it builds: two documents may share
    /// one `outDir`, and one's rebuild says nothing about the other's chunks.
    builds: HashMap<String, Build>,
}

#[derive(Default)]
struct Build {
    /// What the last build produced.
    live: HashSet<String>,
    /// What each change before it stopped producing, oldest first.
    retired: VecDeque<HashSet<String>>,
}

impl Build {
    /// Records a build's output.
    fn produced(&mut self, names: HashSet<String>) {
        if names == self.live {
            return;
        }
        for retired in &mut self.retired {
            retired.retain(|name| !names.contains(name));
        }
        self.retired
            .push_back(self.live.difference(&names).cloned().collect());
        while self.retired.len() > BUILDS_KEPT {
            self.retired.pop_front();
        }
        self.live = names;
    }

    fn names(&self) -> impl Iterator<Item = &String> {
        self.live.iter().chain(self.retired.iter().flatten())
    }
}

/// Records what a dev build wrote into `dir` under a hashed name, and deletes
/// what no page can still want.
///
/// `build` names what was built, so that two builds sharing a directory keep
/// each other's files. Nothing here fails a build: a file that cannot be
/// removed is tried again next session.
pub fn sweep(dir: &Path, build: &str, names: impl IntoIterator<Item = String>) {
    static DIRECTORIES: OnceLock<Mutex<HashMap<PathBuf, Directory>>> = OnceLock::new();
    let mut directories = DIRECTORIES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let first = !directories.contains_key(dir);
    sweep_in(
        directories.entry(dir.to_path_buf()).or_default(),
        dir,
        build,
        // A chunk's map is only beside it when the build wrote one.
        names
            .into_iter()
            .filter(|name| dir.join(name).is_file())
            .collect(),
        first,
    );
}

fn sweep_in(
    directory: &mut Directory,
    dir: &Path,
    build: &str,
    names: HashSet<String>,
    first: bool,
) {
    directory
        .builds
        .entry(build.to_string())
        .or_default()
        .produced(names);
    let keep: HashSet<&str> = directory
        .builds
        .values()
        .flat_map(Build::names)
        .map(String::as_str)
        .collect();

    let record = dir.join(RECORD);
    let recorded = std::fs::read_to_string(&record).ok();
    let mut stale: Vec<String> = match &recorded {
        Some(text) => text.lines().map(str::to_string).collect(),
        None => unrecorded(dir),
    };
    if first {
        stale.extend(patches(dir));
    }
    let mut left: Vec<&str> = Vec::new();
    for name in &stale {
        // A plain relative name, or not one this module wrote: the record is a
        // file on disk, and a line in it must not reach outside its directory.
        if keep.contains(name.as_str()) || !is_inside(name) {
            continue;
        }
        match std::fs::remove_file(dir.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => left.push(name),
            _ => {}
        }
    }

    let mut lines: Vec<&str> = keep.into_iter().chain(left).collect();
    lines.sort_unstable();
    let text = lines.join("\n");
    if recorded.as_deref() != Some(text.as_str()) && dir.is_dir() {
        let _ = std::fs::write(&record, text);
    }
}

/// Whether `name` is a relative path with nothing but ordinary parts.
fn is_inside(name: &str) -> bool {
    !name.is_empty()
        && Path::new(name)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}

/// The hot patches an earlier session left. Numbered from zero each session, so
/// at this session's first build none of them is one a page was told about.
fn patches(dir: &Path) -> Vec<String> {
    files(dir)
        .filter(|name| {
            name.strip_prefix("hmr_patch_")
                .and_then(|rest| rest.strip_suffix(".js"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .collect()
}

/// The chunks a version that kept no record left in `dir`.
fn unrecorded(dir: &Path) -> Vec<String> {
    files(dir)
        .filter(|name| is_hashed(name) && is_bundled(&dir.join(name)))
        .collect()
}

fn files(dir: &Path) -> impl Iterator<Item = String> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
}

/// `[name]-[hash].js`: eight characters of URL-safe base64, and the number
/// rolldown adds when two chunks would share the name.
fn is_hashed(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".js") else {
        return false;
    };
    let hash = |stem: &str| {
        let bytes = stem.as_bytes();
        bytes.len() > 9
            && bytes[bytes.len() - 9] == b'-'
            && bytes[bytes.len() - 8..]
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    // A hash may itself end in digits, so the added number is tried one digit
    // at a time rather than trimmed off whole.
    let added = stem.bytes().rev().take_while(u8::is_ascii_digit).count();
    (0..=added.min(3)).any(|n| hash(&stem[..stem.len() - n]))
}

/// Whether the file opens as rolldown writes a development chunk.
fn is_bundled(path: &Path) -> bool {
    use std::io::Read;
    let mut head = Vec::new();
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    if file.take(64 * 1024).read_to_end(&mut head).is_err() {
        return false;
    }
    let head = String::from_utf8_lossy(&head);
    head.contains("__rolldown_runtime__") || head.contains("//#region ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHUNK: &str = "//#region src/page.js\nexport {};\n//#endregion\n";

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("esdev-stale-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create");
            Self(dir)
        }
        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.0.join(name), text).expect("write");
        }
        fn has(&self, name: &str) -> bool {
            self.0.join(name).exists()
        }
        /// One build in one session: its files written, then the sweep.
        fn build(&self, session: &mut Option<Directory>, build: &str, names: &[&str]) {
            for name in names {
                self.write(name, CHUNK);
            }
            let first = session.is_none();
            sweep_in(
                session.get_or_insert_with(Directory::default),
                &self.0,
                build,
                names.iter().map(ToString::to_string).collect(),
                first,
            );
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn version(n: usize) -> String {
        format!("page-{n:08}.js")
    }

    #[test]
    fn a_session_keeps_the_last_few_versions_of_a_page() {
        let dir = Dir::new("versions");
        let mut session = None;
        for n in 0..20 {
            dir.build(&mut session, "web", &["layout-aaaaaaaa.js", &version(n)]);
        }
        assert!(dir.has("layout-aaaaaaaa.js"));
        for n in 0..20 {
            assert_eq!(dir.has(&version(n)), n >= 19 - BUILDS_KEPT, "version {n}");
        }
    }

    #[test]
    fn a_build_that_changes_nothing_ages_nothing() {
        let dir = Dir::new("unchanged");
        let mut session = None;
        dir.build(&mut session, "web", &[&version(0)]);
        for _ in 0..BUILDS_KEPT * 2 {
            dir.build(&mut session, "web", &[&version(1)]);
        }
        assert!(dir.has(&version(0)), "one change ago, whatever was saved");
    }

    /// A page edited and put back is current again, not one on its way out.
    #[test]
    fn a_version_that_comes_back_is_kept() {
        let dir = Dir::new("undo");
        let mut session = None;
        dir.build(&mut session, "web", &[&version(0)]);
        dir.build(&mut session, "web", &[&version(1)]);
        dir.build(&mut session, "web", &[&version(0)]);
        for n in 2..2 + BUILDS_KEPT {
            dir.build(&mut session, "web", &[&version(0), &version(n)]);
        }
        assert!(dir.has(&version(0)));
        assert!(!dir.has(&version(1)));
    }

    #[test]
    fn the_next_session_clears_what_the_last_one_left() {
        let dir = Dir::new("sessions");
        let mut first = None;
        dir.build(&mut first, "web", &[&version(0)]);
        dir.build(&mut first, "web", &[&version(1)]);
        dir.write("hmr_patch_7.js", "patch");
        dir.build(&mut None, "web", &[&version(1)]);
        assert!(!dir.has(&version(0)));
        assert!(!dir.has("hmr_patch_7.js"));
        assert!(dir.has(&version(1)));
    }

    #[test]
    fn two_builds_in_one_directory_keep_each_others_chunks() {
        let dir = Dir::new("shared");
        let mut session = None;
        dir.build(&mut session, "app", &["app-aaaaaaaa.js"]);
        for n in 0..20 {
            dir.build(&mut session, "admin", &[&version(n)]);
        }
        assert!(dir.has("app-aaaaaaaa.js"));
    }

    /// The server's own data, whatever it is called: never recorded, so never
    /// removed — with a record or without one.
    #[test]
    fn a_file_esdev_did_not_write_is_never_removed() {
        let dir = Dir::new("foreign");
        let theirs = ["cache-abcdefgh.js", "app.sqlite", "hmr_patch_x.js"];
        for name in theirs {
            dir.write(name, "the server's");
        }
        dir.build(&mut None, "web", &[&version(0)]);
        dir.build(&mut None, "web", &[&version(1)]);
        assert!(!dir.has(&version(0)));
        for name in theirs {
            assert!(dir.has(name), "{name}");
        }
    }

    #[test]
    fn a_directory_with_no_record_is_swept_once() {
        let dir = Dir::new("legacy");
        dir.write("page-zvt2tSFS.js", CHUNK);
        dir.write(
            "page-zqT9I-pw2.js",
            "__rolldown_runtime__.registerGraph({})",
        );
        dir.write("entry.js", CHUNK);
        let mut session = None;
        dir.build(&mut session, "web", &[&version(0)]);
        assert!(!dir.has("page-zvt2tSFS.js"));
        assert!(!dir.has("page-zqT9I-pw2.js"));
        assert!(dir.has("entry.js"), "a stable name is not a leftover");
        // Only once: from here the record is what says whose a file is.
        dir.write("page-zvt2tSFS.js", CHUNK);
        dir.build(&mut session, "web", &[&version(1)]);
        dir.build(&mut None, "web", &[&version(1)]);
        assert!(dir.has("page-zvt2tSFS.js"));
    }

    #[test]
    fn a_record_cannot_name_a_file_outside_its_directory() {
        let dir = Dir::new("escape");
        std::fs::create_dir_all(dir.0.join("assets")).expect("create");
        dir.write("keep.js", CHUNK);
        std::fs::write(dir.0.join("assets").join(RECORD), "../keep.js").expect("record");
        let assets = dir.0.join("assets");
        sweep_in(
            &mut Directory::default(),
            &assets,
            "web",
            HashSet::new(),
            true,
        );
        assert!(dir.has("keep.js"));
    }

    #[test]
    fn a_hashed_name_is_recognised() {
        for name in [
            "page-zvt2tSFS.js",
            "page-ZC38LSyD2.js",
            "page--Ab_d-f12.js",
            "a-1234567812.js",
        ] {
            assert!(is_hashed(name), "{name}");
        }
        for name in [
            "entry.js",
            "page-short.js",
            "page-zvt2tSFS.css",
            "-abcdefgh.js",
        ] {
            assert!(!is_hashed(name), "{name}");
        }
    }
}
