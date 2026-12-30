//! `esdev test` — find the test files, run each in its own process, report.
//!
//! **One process per file.** A test suite is the place where isolation matters
//! most: a file that wedges, exhausts its heap, or calls `process.exit()` must
//! not decide the fate of the others, and a global left behind by one file must
//! not be visible to the next. A child process gives all of that for free, and
//! the prelude snapshot makes starting one cheap. It is the same reasoning
//! `--watch` uses, and the same mechanism — `esdev` re-executing itself.
//!
//! **The test file is the entry, and nothing is added to it.** Module
//! resolution is jailed to the project root detected from the entry's own
//! directory (D25), so a generated driver living in a temp directory could not
//! import a test file in the project at all — the file being run has to be the
//! file the developer wrote.
//!
//! It once had a harness *prepended* to it: five globals — `test`, `assert`,
//! `assertEquals`, `assertThrows`, `assertRejects` — folded onto a single
//! physical line so that the file's line 1 stayed line 1, plus an epilogue
//! appended to await and report. That worked, and three things were wrong with
//! it, all of which an import fixes:
//!
//! * **Ambient globals are what this runtime does not do.** Every other piece
//!   of host functionality is a `runtime:` module, imported by name. A test file
//!   was the one place a program was handed names it never asked for.
//! * **Only the entry got them**, since only the entry was wrapped — so a
//!   shared `test-helpers.ts` beside it could not call `assertEquals`, which is
//!   exactly where a suite most wants to share code.
//! * **They had no types**, because there was nowhere to declare them. A `.ts`
//!   test file referenced five undeclared names, and `tsc --noEmit` failed on a
//!   suite that ran perfectly.
//!
//! So the API moved into [`runtime:test`](crate::guest::test), the score moved
//! into the host, and what runs now is byte for byte the file on disk. This
//! module is what is left: discovery, and a child process per file.
//!
//! The API itself is unchanged, and is the one this repository's own
//! conformance suite uses — a developer reading the runtime's tests and writing
//! their own should not have to learn two vocabularies.

use std::path::{Path, PathBuf};

use crate::config::TestIsolation;

/// What `esdev test` was asked to do: the whole run, as the parent sees it.
///
/// What one file's run reads is [`FileRun`], and it is all a child receives
/// (DECISIONS D125). Everything here outside it — the reporter, the watch,
/// which files — is the parent's, and cannot reach a child, because a child is
/// not given it.
#[derive(Clone)]
pub struct TestConfig {
    /// What each file's run reads, resolved once and handed to every child.
    pub run: FileRun,
    /// Run the files in a real browser over WebDriver BiDi instead, from
    /// `--browser` or the project's `test.browser`.
    pub browser: Option<crate::browser::Choice>,
    /// Show the browser's window rather than running it headless.
    pub headed: bool,
    /// Stop after this many tests have failed, from `--bail`.
    pub bail: Option<usize>,
    /// Where a machine reporter writes, from `--reporter-outfile`. With it, the
    /// terminal keeps the report a person reads.
    pub reporter_outfile: Option<PathBuf>,
    /// Run only this part of the discovered files, from `--shard`.
    pub shard: Option<Shard>,
    /// Run only the test files these changes reach, from `--changed` or
    /// `--related`.
    pub affected_by: Option<AffectedBy>,
    /// Shuffle the run's order, from `--randomize`.
    pub randomize: bool,
    /// Internal parent-to-child: where a child writes its pass and fail
    /// counts, for the parent to add up.
    pub summary: Option<PathBuf>,
    /// Run exactly this file, harness installed. This is what the parent
    /// invokes for each child, and it is a supported way to run one file
    /// directly.
    pub file: Option<String>,
    /// Substring filters on the discovered paths; empty means all of them.
    pub filters: Vec<String>,
    /// How many files may run at once, from `--jobs`. `None` is [`jobs`].
    pub jobs: Option<usize>,
    /// The process boundary between files. `None` keeps the default.
    pub isolation: Option<TestIsolation>,
    /// Keep running, re-running the files when a source file changes.
    pub watch: bool,
    /// `--_watch-keys`: read watch keys from stdin even when it is not a
    /// terminal, as the end-to-end tests do.
    pub watch_keys: bool,
    /// Modules run once before the files and torn down after, as file URLs,
    /// from `--global-setup` or the project's `test.globalSetup`.
    pub global_setup: Vec<String>,
    /// `--coverage`, and the project's `test.coverage` settings.
    pub coverage: Option<crate::coverage::Settings>,
    /// Whether `--coverage` itself was given, rather than `enabled` in the
    /// project: a run that cannot collect it refuses the flag, and quietly goes
    /// without what the project asks for every run.
    pub coverage_flag: bool,
    /// Internal parent-to-child: collect coverage, and write it here.
    pub coverage_out: Option<PathBuf>,
    /// Where each child of a coverage run writes, set by the parent.
    pub coverage_dir: Option<PathBuf>,
    /// `--typecheck`: run the project's `tsc --noEmit` too, and fail with it.
    pub typecheck: bool,
    /// `--list-tags[=json]`: print the project's tags and run nothing.
    pub list_tags: Option<bool>,
    /// Internal: this process is the global setup, and writes what it provides
    /// here once its `setup` functions have run.
    pub global_setup_out: Option<PathBuf>,
    /// How long one file may take before it is stopped and failed.
    pub timeout: Option<u64>,
    /// `"json"` for one object per line, or `None` for what a person reads.
    pub reporter: Option<String>,
    /// Internal parent-to-child: the [`FileRun`] to run with, written by the
    /// parent, in place of resolving the project again.
    pub settings_file: Option<PathBuf>,
    /// `--config`: the project file to read in place of `./esdev.json`.
    pub config_path: Option<String>,
}

/// What running one test file reads: the parent's settings a child needs, and
/// nothing a child must not have.
///
/// Written once by the parent and read by each child (`--_settings`), so a
/// child runs exactly as the parent resolved — the project read once, the
/// flags applied once.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct FileRun {
    /// How source is read: the project's `jsx`, aliases and plugins.
    pub source: crate::settings::Source,

    /// Install the esdev-only DOM realm before the test module evaluates:
    /// `--dom`, for every file.
    pub dom: bool,
    /// `test.dom`: the files that get it without `--dom` — globs relative to
    /// the project root (D225).
    #[serde(default)]
    pub dom_files: Vec<String>,
    /// What `import.meta.env` reads in every module of the run, as a JSON
    /// object: the `PUBLIC_*` values a build would compile in, and `MODE`
    /// `"test"` (D226).
    #[serde(default)]
    pub import_meta_env: Option<String>,
    /// Run only the tests whose full name matches, from `-t`.
    pub name_pattern: Option<String>,
    /// Skip the tests whose full name matches.
    pub skip_pattern: Option<String>,
    /// How many more times every test runs, from `--repeats`.
    pub repeats: Option<u32>,
    /// Name the tests instead of running them, from `--list`.
    pub list: bool,
    /// Internal parent-to-child: print no report; the parent writes it.
    pub quiet: bool,
    /// The seed the order is shuffled from, from `--seed` or chosen for a
    /// `--randomize` run. Passed to every file, so the whole run can be
    /// repeated.
    pub seed: Option<u32>,
    /// Modules imported before the file under test, from `--setup` or the
    /// project's `test.setup`. Absolute by the time they get here.
    pub setup: Vec<String>,
    /// `test.domSetup`: imported after `setup`, in the files that get the DOM
    /// only (D267). Absolute by the time they get here.
    #[serde(default)]
    pub dom_setup: Vec<String>,
    /// Internal parent-to-child: the file holding what global setup provided,
    /// for `inject`. Its presence also says the parent ran global setup.
    pub provided: Option<PathBuf>,
    /// `--max-concurrency` or `test.maxConcurrency`: how many concurrent cases
    /// in a file may run at once. `None` is 5.
    pub max_concurrency: Option<u64>,
    /// `esdev bench`: the benchmark files, with `bench` in the test context.
    pub bench: bool,
    /// `--tags-filter`, as given: each an expression a test's tags must match.
    pub tags_filter: Vec<String>,
    /// The project's `test.tags`.
    pub tag_definitions: Vec<crate::config::TagDefinition>,
    /// The project's `test.strictTags`; on unless it says otherwise.
    pub strict_tags: bool,
    /// `--detect-async-leaks`: what a file leaves pending after its tests is a
    /// failure, named with where it was started.
    pub detect_leaks: bool,
    /// `--inspect[=<addr>]` / `--inspect-brk[=<addr>]`: each file serves a
    /// debugger in turn, one file at a time.
    pub inspect: Option<crate::inspect::InspectConfig>,
    /// Rewrite snapshots whose value changed, and create snapshots that do not
    /// exist yet. This is deliberately a command action, not project config:
    /// committing a config that rewrites assertions would be a foot-gun.
    pub update_snapshots: bool,
    /// Refuse every implicit snapshot write. CI is an assertion of committed
    /// state, never a place that can create it.
    pub ci: bool,
    /// Print every changed snapshot line instead of the review-sized default.
    pub full_diff: bool,
    /// Internal parent-to-child signal: only a complete, unfiltered discovery
    /// pass may prune obsolete entries.
    pub snapshot_prune: bool,
    /// Permission flags shaping each test file's run (`--deny-all`,
    /// `--allow-read=…`): a rehearsal of the production grant, so a path the
    /// suite covers meets its deployment's capabilities before deployment.
    /// Forwarded to every child, which re-parses them as its own run; the
    /// parent keeps its full grant for discovery and reporting. Flags only,
    /// never an `esdev.json` key: a rehearsal decides a single run.
    pub permission_args: Vec<String>,
}

/// Where a test file runs, as the project's plugins read it (D148). A file
/// under `--dom` or `--browser` runs against a document, so it is the browser's
/// code that is being compiled.
pub fn site(dom: bool) -> crate::contract::Site {
    crate::contract::Site {
        command: Some("test"),
        platform: Some(if dom { "browser" } else { "server" }),
        sourcemap: true,
        ..crate::contract::Site::default()
    }
}

/// Where a run leaves [`FileRun`] for its children: one file per parent,
/// removed when the run ends ([`remove_settings`]).
fn settings_path() -> PathBuf {
    std::env::temp_dir().join(format!("esdev-test-settings-{}.json", std::process::id()))
}

/// Removes what [`TestConfig::settings_flag`] wrote, once no child is left to
/// read it.
pub fn remove_settings() {
    let _ = std::fs::remove_file(settings_path());
}

/// One `test.dom` pattern. `*` stays within a directory and `**` crosses
/// them, so `src/components/**` is a folder and `**/*.dom.test.ts` a naming
/// convention.
pub fn dom_glob(pattern: &str) -> Result<globset::GlobMatcher, String> {
    globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|e| format!("{pattern:?} is not a glob: {e}"))
}

/// Whether a `test.dom` pattern names `relative`, a `/`-separated path from
/// the project root.
fn dom_match(patterns: &[String], relative: &str) -> bool {
    patterns
        .iter()
        .filter_map(|pattern| dom_glob(pattern).ok())
        .any(|glob| glob.is_match(relative))
}

impl FileRun {
    /// Whether `file` runs with the DOM realm: `--dom`, or a `test.dom` glob
    /// naming it, matched against its path from the project root.
    /// The modules `file` imports before it runs: `setup`, then `domSetup`
    /// when it gets the DOM.
    pub fn setup_for(&self, file: &Path) -> Vec<String> {
        let mut modules = self.setup.clone();
        if self.dom_for(file) {
            modules.extend(self.dom_setup.iter().cloned());
        }
        modules
    }

    pub fn dom_for(&self, file: &Path) -> bool {
        if self.dom {
            return true;
        }
        if self.dom_files.is_empty() {
            return false;
        }
        let absolute = es_runtime_default_providers::path::canonicalize(file)
            .unwrap_or_else(|_| file.to_path_buf());
        let root = es_runtime_default_providers::path::canonicalize(&self.source.root)
            .unwrap_or_else(|_| self.source.root.clone());
        let Ok(relative) = absolute.strip_prefix(&root) else {
            return false;
        };
        let relative = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        dom_match(&self.dom_files, &relative)
    }

    /// Writes this for the children of a run to read with `--_settings`.
    pub fn write(&self, path: &Path) -> Result<(), String> {
        let text = serde_json::to_string(self)
            .map_err(|e| format!("cannot write the test settings: {e}"))?;
        std::fs::write(path, text)
            .map_err(|e| format!("cannot write the test settings to {}: {e}", path.display()))
    }

    /// What a parent wrote with [`FileRun::write`].
    pub fn read(path: &Path) -> Result<FileRun, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read the test settings {}: {e}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|e| format!("the test settings {} are not readable: {e}", path.display()))
    }
}

impl TestConfig {
    /// Writes [`FileRun`] where this run's children read it, and returns the
    /// flag that names it: what every process a run starts is given in place
    /// of its own reading of the project.
    pub fn settings_flag(&self) -> Result<String, String> {
        let path = settings_path();
        // A child prints no report while the parent writes a machine one.
        let mut run = self.run.clone();
        run.quiet = !self.terminal_human();
        run.write(&path)?;
        Ok(format!("--_settings={}", path.display()))
    }

    /// Whether the terminal shows the report a person reads: the default, or a
    /// machine reporter that writes to a file.
    pub fn terminal_human(&self) -> bool {
        matches!(self.reporter.as_deref(), None | Some("human")) || self.reporter_outfile.is_some()
    }

    /// What each file's `runtime:test` is told.
    pub fn run_options(&self) -> crate::guest::test::RunOptions {
        crate::guest::test::RunOptions {
            name_pattern: self.run.name_pattern.clone(),
            skip_pattern: self.run.skip_pattern.clone(),
            bail: self.bail,
            seed: self.run.seed,
            repeats: self.run.repeats,
            list: self.run.list,
            tags_filter: self
                .run
                .tags_filter
                .iter()
                .filter_map(|text| crate::tags::parse(text).ok())
                .map(|expr| expr.to_json())
                .collect(),
            tags: serde_json::to_value(&self.run.tag_definitions).unwrap_or_default(),
            strict_tags: self.run.strict_tags,
            module_tags: Vec::new(),
            max_concurrency: self.run.max_concurrency,
            bench: self.run.bench,
        }
    }
}

/// Puts the files in the order `seed` shuffles them into — the same
/// generator `runtime:test` shuffles tests with, so a seed names one order of
/// the whole run.
pub fn shuffle(files: &mut [PathBuf], seed: Option<u32>) {
    let Some(seed) = seed else {
        return;
    };
    let mut state = seed;
    let mut next = move || {
        state = state.wrapping_add(0x6d2b_79f5);
        let mut t = (state ^ (state >> 15)).wrapping_mul(1 | state);
        t = (t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t))) ^ t;
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    };
    for i in (1..files.len()).rev() {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a fraction below one of a small length"
        )]
        let j = (next() * (i + 1) as f64) as usize;
        files.swap(i, j);
    }
}

/// What selects the test files a change reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AffectedBy {
    /// `--changed[=<since>]`: what git says changed — uncommitted, or since a
    /// commit or branch.
    Changed(Option<String>),
    /// `--related <file>…`: these source files.
    Related(Vec<String>),
}

/// One part of a suite split across machines, from `--shard=<index>/<count>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shard {
    /// 1-based.
    pub index: usize,
    pub count: usize,
}

impl Shard {
    /// `<index>/<count>`, both whole numbers from 1, the index at most the
    /// count.
    pub fn parse(text: &str) -> Result<Self, String> {
        let malformed = || {
            format!(
                "--shard={text} is not a shard.\n\n\
                 Write <index>/<count>, counting from 1: --shard=1/3 runs the first of three."
            )
        };
        let (index, count) = text.split_once('/').ok_or_else(malformed)?;
        let index: usize = index.parse().map_err(|_| malformed())?;
        let count: usize = count.parse().map_err(|_| malformed())?;
        if index == 0 || count == 0 || index > count {
            return Err(malformed());
        }
        Ok(Self { index, count })
    }
}

impl std::fmt::Display for Shard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.index, self.count)
    }
}

/// Keeps this shard's files: all of them ordered by the SHA-1 of their path
/// inside the project, then cut into `count` runs of as near equal length as
/// they divide into, the first ones a file longer. As Jest and Vitest shard: a
/// hash rather than the path spreads one directory over every shard, and the
/// order does not depend on anything but the paths.
pub fn shard(files: &mut Vec<PathBuf>, root: &Path, shard: Shard) {
    use sha1::{Digest, Sha1};
    let mut keyed: Vec<_> = files
        .drain(..)
        .map(|path| {
            let inside = path.strip_prefix(root).unwrap_or(&path);
            let relative = inside
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            (Sha1::digest(relative.as_bytes()), path)
        })
        .collect();
    keyed.sort_by_key(|(hash, _)| *hash);
    let start = shard_start(keyed.len(), shard.count, shard.index - 1);
    let end = shard_start(keyed.len(), shard.count, shard.index);
    files.extend(keyed.drain(start..end).map(|(_, path)| path));
}

/// Where shard `index` (0-based) begins among `total` files.
fn shard_start(total: usize, count: usize, index: usize) -> usize {
    let (size, longer) = (total / count, total % count);
    index * size + index.min(longer)
}

/// A seed for a `--randomize` run that did not name one.
pub fn fresh_seed() -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    nanos ^ std::process::id().rotate_left(16)
}

/// How many test files run at once when `--jobs` did not say.
///
/// **A file is a process, and a process is an isolate.** That is what makes the
/// runner robust — a test that wedges or exhausts its heap takes only itself
/// down — and it is also what makes it expensive: every job holds a V8 heap, so
/// the useful number is bounded by memory as well as by cores. The cap is the
/// conservative half of that trade; a machine with more of both says so with
/// `--jobs`.
pub fn jobs() -> usize {
    std::thread::available_parallelism()
        .map(std::num::NonZero::get)
        .unwrap_or(1)
        .min(8)
}

/// Suffixes that make a file a test.
///
/// `.spec.` as well as `.test.`, because both conventions are everywhere and a
/// runner that knows only one silently runs no tests in half the projects it is
/// pointed at — which looks exactly like a suite that passes.
const TEST_SUFFIXES: &[&str] = &[
    ".test.js",
    ".test.mjs",
    ".test.ts",
    ".test.tsx",
    ".test.jsx",
    ".test.mts",
    ".spec.js",
    ".spec.mjs",
    ".spec.ts",
    ".spec.tsx",
    ".spec.jsx",
    ".spec.mts",
];

/// What `esdev bench` runs instead: benchmark files, which `esdev test` leaves
/// alone, as Vitest's `benchmark.include` does.
const BENCH_SUFFIXES: &[&str] = &[
    ".bench.js",
    ".bench.mjs",
    ".bench.ts",
    ".bench.tsx",
    ".bench.jsx",
    ".bench.mts",
    ".benchmark.js",
    ".benchmark.mjs",
    ".benchmark.ts",
    ".benchmark.tsx",
    ".benchmark.jsx",
    ".benchmark.mts",
];

/// Whether this run is `esdev bench`: discovery then finds benchmark files.
static BENCH_RUN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Makes discovery find benchmark files, for `esdev bench`.
pub fn discover_benchmarks() {
    BENCH_RUN.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The suffixes this run discovers.
fn sought() -> &'static [&'static str] {
    if BENCH_RUN.load(std::sync::atomic::Ordering::Relaxed) {
        BENCH_SUFFIXES
    } else {
        TEST_SUFFIXES
    }
}

/// Directories discovery never descends into.
const SKIP_DIRS: &[&str] = &["node_modules", ".git", "dist", "target", ".cache"];

/// What the "no test files found" message claims was looked for.
///
/// Derived from [`TEST_SUFFIXES`] rather than written out, so the two cannot
/// drift apart again: `*.test.js/.mjs/.ts/.tsx/.jsx/.mts and
/// *.spec.js/.mjs/.ts/.tsx/.jsx/.mts`, whatever the list becomes.
pub(crate) fn sought_description() -> String {
    let mut stems: Vec<&str> = Vec::new();
    let mut exts: Vec<Vec<&str>> = Vec::new();
    for suffix in sought() {
        // ".test.js" is the stem ".test" plus the extension "js".
        let rest = &suffix[1..];
        let dot = rest.find('.').expect("a test suffix names an extension");
        let (stem, ext) = (&suffix[..dot + 1], &rest[dot + 1..]);
        match stems.iter().position(|s| *s == stem) {
            Some(i) => exts[i].push(ext),
            None => {
                stems.push(stem);
                exts.push(vec![ext]);
            }
        }
    }
    stems
        .iter()
        .zip(exts.iter())
        .map(|(stem, exts)| format!("*.{}.{}", &stem[1..], exts.join("/.")))
        .collect::<Vec<_>>()
        .join(" and ")
}

/// Runs each file in its own process, up to `jobs` at a time, and reports how
/// many failed.
///
/// **Output is buffered per file whenever more than one runs at a time**, and
/// printed whole when that file finishes. Two suites writing to one terminal
/// interleave line by line, which turns a failure's message and the assertion
/// above it into two things a reader has to reassemble. With `--jobs=1` nothing
/// is buffered and the child writes straight through — which is what you want
/// from the run where you are watching a test hang.
pub async fn run_all(
    exe: &Path,
    root: &Path,
    files: &[PathBuf],
    jobs: usize,
    config: &TestConfig,
) -> Outcome {
    use futures_util::StreamExt;

    // What the parent hands down: what running a file reads, resolved once
    // here. A child runs one file and must run it the way the parent was asked
    // to, or the run reports something nobody configured.
    let settings = match config.settings_flag() {
        Ok(flag) => flag,
        Err(err) => {
            eprintln!("error: {err}");
            return Outcome {
                failed: files.len(),
                failing: files.to_vec(),
                report_written: true,
            };
        }
    };

    let named = |file: &Path| {
        file.strip_prefix(root)
            .unwrap_or(file)
            .display()
            .to_string()
    };
    // With a machine reporter writing to stdout, the report is the only thing
    // there: a filename above it, or what a test printed, would be something a
    // parser has to step over. What the tests print goes to stderr instead.
    let quiet = !config.terminal_human();
    let mut reporter = Reporter::new(config);

    // `--bail`: tests failed so far, added up from each child's results. A file
    // is not started once the limit is reached, and each one started is told
    // how many more may fail.
    let failed_tests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let not_run = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let bail = config.bail;
    let command = |file: &Path, index: usize| -> Option<(tokio::process::Command, PathBuf)> {
        let failed = failed_tests.load(std::sync::atomic::Ordering::SeqCst);
        let remaining = match bail {
            Some(limit) if failed >= limit => {
                not_run.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return None;
            }
            Some(limit) => Some(limit - failed),
            None => None,
        };
        let mut child = tokio::process::Command::new(exe);
        child
            .arg("test")
            .arg(format!("--file={}", file.display()))
            .arg(&settings);
        if let Some(remaining) = remaining {
            child.arg(format!("--bail={remaining}"));
        }
        // Every child reports its results to the parent in a file: what a
        // machine reporter is written from, and what `--bail` counts.
        let summary = std::env::temp_dir().join(format!(
            "esdev-test-summary-{}-{index}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&summary);
        child.arg(format!("--_summary={}", summary.display()));
        if let Some(dir) = &config.coverage_dir {
            child.arg(format!(
                "--_coverage={}",
                dir.join(format!("{index}.json")).display()
            ));
        }
        Some((child, summary))
    };
    // A file's results, from its summary — or, when it wrote none because it
    // timed out or died, one failure saying so.
    let take_result = |summary: PathBuf, file: &Path, why: Option<String>| {
        let written = crate::guest::test::read_result(&summary);
        let _ = std::fs::remove_file(&summary);
        let mut result = written.unwrap_or_else(|| {
            crate::report::FileResult::broken(
                file.display().to_string(),
                String::new(),
                why.as_deref()
                    .unwrap_or("the file ended before it reported its results"),
            )
        });
        result.name = named(file);
        if let Some(why) = why.filter(|_| result.failed() == 0) {
            result = crate::report::FileResult::broken(result.file, result.name, &why);
        }
        failed_tests.fetch_add(result.failed(), std::sync::atomic::Ordering::SeqCst);
        result
    };
    // What a finished child printed, and whether it failed and why.
    let settle = |output: std::io::Result<Finished>, failed: &mut usize, echo: bool| {
        match output {
            Ok(done) => {
                if echo {
                    let out = String::from_utf8_lossy(&done.output.stdout);
                    // With a machine reporter on stdout, what the tests printed
                    // goes to stderr.
                    if quiet {
                        eprint!("{out}");
                    } else {
                        print!("{out}");
                    }
                    eprint!("{}", String::from_utf8_lossy(&done.output.stderr));
                }
                if done.expired {
                    // What it managed to print came first: a file that hangs
                    // on its ninth test has eight results worth reading.
                    let message = timed_out(config.timeout);
                    eprintln!("{message}");
                    *failed += 1;
                    Some(message.trim().to_string())
                } else {
                    if !done.output.status.success() {
                        *failed += 1;
                    }
                    None
                }
            }
            Err(e) => {
                eprintln!("  cannot run it: {e}");
                *failed += 1;
                Some(format!("cannot run it: {e}"))
            }
        }
    };

    let mut failed = 0usize;
    // The files that failed, for the watch's `f`.
    let mut failing = Vec::new();
    if jobs <= 1 {
        for (index, file) in files.iter().enumerate() {
            let Some((child, summary)) = command(file, index) else {
                continue;
            };
            if !quiet {
                println!("{}", named(file));
            }
            // Not captured: with one job the child writes straight through,
            // which is the run to reach for when a test is hanging — unless a
            // machine reporter owns stdout.
            // A child serving a debugger says where on stderr, which has to
            // reach the terminal while it waits rather than after it ends.
            let capture = match (quiet, config.run.inspect.is_some()) {
                (false, _) => Capture::Nothing,
                (true, true) => Capture::Stdout,
                (true, false) => Capture::Both,
            };
            let output = supervise(child, config.timeout, capture).await;
            let before = failed;
            let why = settle(output, &mut failed, quiet);
            let result = take_result(summary, file, why);
            if failed > before || result.failed() > 0 {
                failing.push(file.clone());
            }
            reporter.file(&result);
        }
    } else {
        let runs = files.iter().enumerate().map(|(index, file)| {
            let name = named(file);
            let timeout = config.timeout;
            let command = &command;
            async move {
                let (child, summary) = command(file, index)?;
                Some((
                    name,
                    supervise(child, timeout, Capture::Both).await,
                    summary,
                    file,
                ))
            }
        });
        let mut results = futures_util::stream::iter(runs).buffer_unordered(jobs);
        while let Some(result) = results.next().await {
            let Some((name, output, summary, file)) = result else {
                continue;
            };
            if !quiet {
                println!("{name}");
            }
            let before = failed;
            let why = settle(output, &mut failed, true);
            let result = take_result(summary, file, why);
            if failed > before || result.failed() > 0 {
                failing.push(file.clone());
            }
            reporter.file(&result);
        }
    }
    report_not_run(not_run.load(std::sync::atomic::Ordering::SeqCst), quiet);
    let report_written = reporter.finish(files.len(), failed);
    Outcome {
        failed,
        failing,
        report_written,
    }
}

/// What a run of several files came to.
pub struct Outcome {
    /// How many files failed.
    pub failed: usize,
    /// Whether `--reporter-outfile`'s report was written; a run whose report
    /// is missing has failed, whatever its tests did.
    pub report_written: bool,
    /// Which, in the order they finished.
    pub failing: Vec<PathBuf>,
}

/// A machine reporter, written as files finish or at the end of the run, to
/// `--reporter-outfile` or stdout. The `human` report is each file's own and
/// needs nothing here.
pub struct Reporter<'a> {
    config: &'a TestConfig,
    format: &'a str,
    /// Everything reported, for the formats written at the end.
    files: Vec<crate::report::FileResult>,
    /// Written so far — the whole report goes to the outfile at the end.
    written: String,
}

impl<'a> Reporter<'a> {
    pub fn new(config: &'a TestConfig) -> Reporter<'a> {
        Reporter {
            config,
            format: config.reporter.as_deref().unwrap_or("human"),
            files: Vec::new(),
            written: String::new(),
        }
    }

    /// One file finished.
    pub fn file(&mut self, result: &crate::report::FileResult) {
        let text = match self.format {
            "json" => crate::report::json_file(result),
            "dots" => crate::report::dots(result),
            _ => String::new(),
        };
        self.emit(&text);
        self.files.push(result.clone());
    }

    /// The run is over. `false` when the report could not be written, which
    /// fails the run: a CI job archiving it would otherwise pass with nothing
    /// to archive.
    #[must_use]
    pub fn finish(&mut self, total: usize, failed: usize) -> bool {
        let text = match self.format {
            "json" => crate::report::json_summary(total, failed),
            "dots" => crate::report::dots_end(&self.files),
            "junit" => crate::report::junit(&self.files),
            "tap" => crate::report::tap(&self.files),
            _ => return true,
        };
        self.emit(&text);
        if self.config.reporter_outfile.is_some()
            && let Err(err) = write_report(self.config, &self.written)
        {
            eprintln!("error: {err}");
            return false;
        }
        true
    }

    fn emit(&mut self, text: &str) {
        if self.config.reporter_outfile.is_some() {
            self.written.push_str(text);
        } else {
            use std::io::Write as _;
            print!("{text}");
            let _ = std::io::stdout().flush();
        }
    }
}

/// Writes a machine report where the run was asked to: the outfile, or stdout.
pub fn write_report(config: &TestConfig, text: &str) -> Result<(), String> {
    match &config.reporter_outfile {
        Some(path) => {
            if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir)
                    .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
            }
            std::fs::write(path, text)
                .map_err(|err| format!("cannot write {}: {err}", path.display()))
        }
        None => {
            print!("{text}");
            Ok(())
        }
    }
}

/// Says how many files `--bail` kept from starting.
pub fn report_not_run(not_run: usize, quiet: bool) {
    if not_run > 0 && !quiet {
        println!(
            "\nbail: {not_run} file{} did not run after the failure limit",
            if not_run == 1 { "" } else { "s" }
        );
    }
}

/// Runs the child to completion, or **kills it** after `timeout` milliseconds.
///
/// The parent enforces the budget, because the case it exists for is a file
/// that wedges: a limit the child kept for itself is one it never gets round to
/// noticing. `None` is no limit, which stays the default — a test suite is not
/// a place to guess at how long a machine takes.
///
/// **Killing is the part that has to be explicit.** Dropping the future that
/// was waiting on the process does not end the process: the first version of
/// this abandoned the wait and left the child running, holding the inherited
/// stdout, so the run appeared to hang *after* the timeout had already fired.
/// So a watchdog holds the pid and signals it, and the flag it sets is how the
/// caller tells "it finished" from "we ended it".
async fn supervise(
    mut command: tokio::process::Command,
    timeout: Option<u64>,
    capture: Capture,
) -> Result<Finished, std::io::Error> {
    use std::sync::atomic::{AtomicBool, Ordering};

    if capture != Capture::Nothing {
        command.stdout(std::process::Stdio::piped());
    }
    if capture == Capture::Both {
        command.stderr(std::process::Stdio::piped());
    }
    // A run the watch cancels drops this future, and the child goes with it
    // rather than running on unwatched.
    command.kill_on_drop(true);
    let child = command.spawn()?;
    let pid = child.id();
    let expired = std::sync::Arc::new(AtomicBool::new(false));
    let watchdog = timeout.map(|ms| {
        let expired = expired.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            expired.store(true, Ordering::SeqCst);
            if let Some(pid) = pid {
                crate::watch::end(pid);
            }
        })
    });

    // Aborted however this ends — dropped included, or a watchdog outliving
    // its child would signal whatever process was given the pid next.
    let _watchdog = watchdog.map(AbortOnDrop);
    let output = child.wait_with_output().await?;
    Ok(Finished {
        expired: expired.load(Ordering::SeqCst),
        output,
    })
}

/// A task that ends when this is dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What of a child's output is held back, to print once it ends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Capture {
    Nothing,
    Stdout,
    Both,
}

/// How a child ended.
struct Finished {
    /// Whether it was still running when its budget ran out.
    expired: bool,
    output: std::process::Output,
}

/// What a file that ran out of time is told.
pub(crate) fn timed_out(timeout: Option<u64>) -> String {
    let ms = timeout.unwrap_or_default();
    format!(
        "  FAIL the file took longer than {ms}ms and was stopped\n    \
         Something in it never finished. Raise the budget with --timeout, \
         or run it alone with --jobs=1 to watch where it stops."
    )
}

/// Runs the files, then runs them again on every change, until interrupted.
///
/// **Discovery happens per run, not once.** A test you are about to write does
/// not exist when the watcher starts, and a watcher that only knew the files it
/// began with would be silent about the one you just created — which is the file
/// you are watching for.
///
/// The exit status of a watched run is nobody's: it ends when the developer ends
/// it, and what they read is the tally printed after each pass.
pub async fn watch(root: &Path, config: &TestConfig, exe: &Path) -> Result<WatchEnd, String> {
    use crate::watch_keys::Action;

    let (_watcher, mut rx) = change_watcher(root, &config.project_file(root))?;
    let paint = crate::style::Palette::stderr();
    let mut keys = crate::watch_keys::start(config.watch_keys);
    let stop = crate::watch::stopped();
    tokio::pin!(stop);
    let mut resumed = resumed();
    let mut filters = config.filters.clone();
    let mut name_pattern = config.run.name_pattern.clone();
    let mut failing: Vec<PathBuf> = Vec::new();
    let mut next = Pass::Filtered;

    loop {
        let (files, pass) = next.prepare(root, config, &filters, &name_pattern, &failing);
        let reached = matches!(next, Pass::Reached(_));
        if let Pass::Reached(changed) = &next {
            eprintln!(
                "{}",
                paint.dim(changed_line(
                    root,
                    changed,
                    files.len(),
                    &discover(root, &filters)
                ))
            );
        }
        // A key that starts a run, pressed while one is running: that run is
        // cancelled and this one takes its place.
        let mut interrupted = None;
        if files.is_empty() && reached {
            // Said above: nothing imports what changed.
        } else if files.is_empty() {
            eprintln!("no test files found (looked for {})", sought_description());
        } else {
            // A run in this process cannot be cut short; one in children can.
            let cancellable = pass.isolation != Some(TestIsolation::None);
            let run = run_pass(root, exe, &pass, &files);
            tokio::pin!(run);
            let outcome = loop {
                tokio::select! {
                    outcome = &mut run => break Some(outcome),
                    () = &mut stop => return Ok(WatchEnd::Stopped),
                    key = next_key(&mut keys), if cancellable => match key.and_then(Action::of) {
                        Some(Action::Quit) => return Ok(WatchEnd::Stopped),
                        Some(action) if action.runs() => {
                            interrupted = Some(action);
                            break None;
                        }
                        // Anything else waits for the run to end.
                        _ => {}
                    },
                }
            };
            match outcome {
                Some(outcome) => {
                    // What this run did not take still fails as it did.
                    failing.retain(|file| !files.contains(file) && file.exists());
                    if reached && !failing.is_empty() {
                        eprintln!("{}", still_failing(failing.len(), keys.is_some()));
                    }
                    failing.extend(outcome);
                }
                None => eprintln!("\n{}", paint.dim("cancelled")),
            }
        }

        next = 'idle: {
            if let Some(action) = interrupted.take()
                && let Some(pass) = start(action, &mut filters, &mut name_pattern, &failing)
            {
                break 'idle pass;
            }
            eprintln!(
                "{}",
                idle_line(&paint, keys.is_some(), &filters, &name_pattern)
            );
            loop {
                tokio::select! {
                    change = rx.recv() => {
                        let Some(first) = change else { return Ok(WatchEnd::Stopped) };
                        let burst = crate::watch::coalesce_from(first, &mut rx).await;
                        if burst.contains(&Change::Project) {
                            return Ok(WatchEnd::Restart(keys.map(crate::watch_keys::Keys::handover)));
                        }
                        let changed = worth_a_run(root, config, sources(burst));
                        if changed.is_empty() {
                            continue;
                        }
                        break 'idle Pass::Reached(changed);
                    }
                    () = &mut stop => return Ok(WatchEnd::Stopped),
                    () = next_resume(&mut resumed) => {
                        if let Some(terminal) = keys.as_ref().and_then(|keys| keys.terminal.as_ref()) {
                            let _ = terminal.apply();
                        }
                    }
                    key = next_key(&mut keys) => {
                        let Some(action) = key.and_then(Action::of) else { continue };
                        match action {
                            Action::Quit => return Ok(WatchEnd::Stopped),
                            Action::Help => {
                                eprint!("{}", crate::watch_keys::help(&paint));
                                continue;
                            }
                            Action::FilterFiles | Action::FilterNames => {
                                let Some(keys) = keys.as_mut() else { continue };
                                let answer = if action == Action::FilterFiles {
                                    crate::watch_keys::prompt(
                                        &mut keys.rx,
                                        "filter by filename ›",
                                        &filters.join(" "),
                                        |text| file_hint(root, text),
                                    )
                                    .await
                                } else {
                                    crate::watch_keys::prompt(
                                        &mut keys.rx,
                                        "filter by test name pattern ›",
                                        name_pattern.as_deref().unwrap_or_default(),
                                        |text| if text.is_empty() { "empty clears it".to_string() } else { String::new() },
                                    )
                                    .await
                                };
                                // Escape: nothing changed, nothing to run, and the
                                // line the watch waits under is still showing.
                                let Some(answer) = answer else { continue };
                                if action == Action::FilterFiles {
                                    filters = answer.split_whitespace().map(str::to_string).collect();
                                } else {
                                    name_pattern = (!answer.is_empty()).then_some(answer);
                                }
                                break 'idle Pass::Filtered;
                            }
                            _ => match start(action, &mut filters, &mut name_pattern, &failing) {
                                Some(pass) => break 'idle pass,
                                None => continue,
                            },
                        }
                    }
                }
            }
        };
        println!();
    }
}

/// Those of `tests` a watched run takes after `changed`: the ones that import
/// it, however far down (D299).
///
/// All of them when the imports cannot answer: a lockfile or a configuration
/// file changed, or data that no test imports and one may be reading at run
/// time.
pub fn reached_by(
    root: &Path,
    config: &TestConfig,
    tests: Vec<PathBuf>,
    changed: &[PathBuf],
) -> Vec<PathBuf> {
    use crate::related::Doubt;

    let setup = config.modules_for_every_file(root);
    let dom_for = |file: &Path| config.has_document(file);
    let mut related = crate::related::Related::new(root, &config.run.source, &setup, &dom_for);
    let data = changed.iter().filter(|path| {
        crate::watch::is_interesting(path, root) && oxc::span::SourceType::from_path(path).is_err()
    });
    for path in data {
        match related.affected(&tests, std::slice::from_ref(path), Doubt::Leave) {
            Ok(files) if !files.is_empty() => {}
            _ => return tests,
        }
    }
    related
        .affected(&tests, changed, Doubt::Take)
        .unwrap_or(tests)
}

/// Those of `changed` a watching run answers to: every module and data file,
/// and a file of another kind only when a test is made from it (D301). A test
/// may write any number of those, and a run for each would never end.
pub fn worth_a_run(root: &Path, config: &TestConfig, changed: Vec<PathBuf>) -> Vec<PathBuf> {
    let other = |path: &PathBuf| crate::watch::is_other(path, root);
    if !changed.iter().any(other) {
        return changed;
    }
    let tests = discover(root, &[]);
    let setup = config.modules_for_every_file(root);
    let dom_for = |file: &Path| config.has_document(file);
    let mut related = crate::related::Related::new(root, &config.run.source, &setup, &dom_for);
    changed
        .into_iter()
        .filter(|path| {
            !other(path)
                || related
                    .affected(
                        &tests,
                        std::slice::from_ref(path),
                        crate::related::Doubt::Leave,
                    )
                    .is_ok_and(|files| !files.is_empty())
        })
        .collect()
}

/// The files a burst of changes names, once each. None of it is the project
/// file, which restarts the watch instead.
pub fn sources(burst: Vec<Change>) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = burst
        .into_iter()
        .flat_map(|change| match change {
            Change::Source(paths) => paths,
            Change::Project => Vec::new(),
        })
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

/// What changed, and how many of the test files it reaches.
pub fn changed_line(root: &Path, changed: &[PathBuf], taken: usize, tests: &[PathBuf]) -> String {
    let name = |path: &PathBuf| {
        es_runtime_default_providers::path::to_slash(path.strip_prefix(root).unwrap_or(path))
    };
    let what = match changed {
        [one] => name(one),
        [first, rest @ ..] => format!("{} and {} more", name(first), rest.len()),
        [] => "files".to_string(),
    };
    if taken == 0 {
        format!("{what} changed; no test file imports it")
    } else {
        format!(
            "{what} changed; running {taken} of {} test file{}",
            tests.len(),
            if tests.len() == 1 { "" } else { "s" }
        )
    }
}

/// Said when a run of some files passed or failed with others still failing, so
/// its tally is not read as the suite's.
fn still_failing(count: usize, keys: bool) -> String {
    format!(
        "{count} other file{} failed when last run{}",
        if count == 1 { "" } else { "s" },
        if keys { " (press f to rerun)" } else { "" }
    )
}

/// Which files a watch run takes.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pass {
    /// Those of the filtered files that these changed files reach.
    Reached(Vec<PathBuf>),
    /// The files the filename filters select.
    Filtered,
    /// The files that failed last time.
    Failed,
    /// The filtered files, updating snapshots.
    Update,
}

impl Pass {
    /// The files, shuffled if asked, and the configuration to run them with.
    fn prepare(
        &self,
        root: &Path,
        config: &TestConfig,
        filters: &[String],
        name_pattern: &Option<String>,
        failing: &[PathBuf],
    ) -> (Vec<PathBuf>, TestConfig) {
        let mut files = match self {
            Pass::Failed => failing
                .iter()
                .filter(|file| file.exists())
                .cloned()
                .collect(),
            Pass::Reached(changed) => reached_by(root, config, discover(root, filters), changed),
            Pass::Filtered | Pass::Update => discover(root, filters),
        };
        shuffle(&mut files, config.run.seed);
        let mut pass = config.clone();
        pass.filters = filters.to_vec();
        pass.run.name_pattern = name_pattern.clone();
        pass.run.update_snapshots |= *self == Pass::Update;
        (files, pass)
    }
}

/// The run a key starts, with the filters it changes; `None` when there is
/// nothing to run.
fn start(
    action: crate::watch_keys::Action,
    filters: &mut Vec<String>,
    name_pattern: &mut Option<String>,
    failing: &[PathBuf],
) -> Option<Pass> {
    use crate::watch_keys::Action;
    match action {
        Action::RunAll => {
            filters.clear();
            *name_pattern = None;
            Some(Pass::Filtered)
        }
        Action::Rerun => Some(Pass::Filtered),
        Action::UpdateSnapshots => Some(Pass::Update),
        Action::RerunFailed if failing.is_empty() => {
            eprintln!("no failed files to rerun");
            None
        }
        Action::RerunFailed => Some(Pass::Failed),
        _ => None,
    }
}

/// One run of `files`, and which of them failed.
async fn run_pass(root: &Path, exe: &Path, config: &TestConfig, files: &[PathBuf]) -> Vec<PathBuf> {
    if config.isolation == Some(TestIsolation::None) {
        let code = crate::run_tests_unisolated(files, config).await;
        let failed = code != std::process::ExitCode::SUCCESS;
        report(files.len(), usize::from(failed));
        // One process ran them all, and did not say which failed.
        return if failed { files.to_vec() } else { Vec::new() };
    }
    let jobs = config.jobs.unwrap_or_else(jobs).min(files.len()).max(1);
    let outcome = run_all(exe, root, files, jobs, config).await;
    // A machine reporter wrote its own ending.
    if config.terminal_human() {
        report(files.len(), outcome.failed);
    }
    // Coverage for each pass, as Vitest's watch reports it.
    if let Some(dir) = &config.coverage_dir
        && let Err(err) = crate::coverage::finish(dir, root, config)
    {
        eprintln!("error: {err}");
    }
    outcome.failing
}

/// The line the watch waits under: what it is filtering by, and what to press.
fn idle_line(
    paint: &crate::style::Palette,
    keys: bool,
    filters: &[String],
    name_pattern: &Option<String>,
) -> String {
    let mut line = String::new();
    if !filters.is_empty() {
        line.push_str(&format!("files matching {}", filters.join(" ")));
    }
    if let Some(pattern) = name_pattern {
        if !line.is_empty() {
            line.push_str(", ");
        }
        line.push_str(&format!("tests matching /{pattern}/"));
    }
    let filter = if line.is_empty() {
        String::new()
    } else {
        format!("{} {line}\n", paint.bold("filter:"))
    };
    let hint = if keys {
        "watching for changes — press h for help, q to quit"
    } else {
        "watching for changes — ^C to stop"
    };
    format!("{filter}{}", paint.dim(hint))
}

/// How many files a filename filter would select, as it is typed.
fn file_hint(root: &Path, text: &str) -> String {
    let words: Vec<String> = text.split_whitespace().map(str::to_string).collect();
    if words.is_empty() {
        return "empty clears it".to_string();
    }
    match discover(root, &words).len() {
        0 => "no files".to_string(),
        1 => "1 file".to_string(),
        n => format!("{n} files"),
    }
}

/// The next key, or never when there are none to read.
async fn next_key(keys: &mut Option<crate::watch_keys::Keys>) -> Option<crate::watch_keys::Key> {
    match keys {
        Some(keys) => match keys.rx.recv().await {
            Some(key) => Some(key),
            // Stdin closed: no more keys, and nothing to wake for.
            None => std::future::pending().await,
        },
        None => std::future::pending().await,
    }
}

/// `SIGCONT`: the watch is back in the foreground after ^Z, and the shell has
/// put its own terminal mode back.
#[cfg(unix)]
fn resumed() -> Option<tokio::signal::unix::Signal> {
    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::from_raw(
        rustix::process::Signal::CONT.as_raw(),
    ))
    .ok()
}

#[cfg(not(unix))]
fn resumed() -> Option<()> {
    None
}

#[cfg(unix)]
async fn next_resume(signal: &mut Option<tokio::signal::unix::Signal>) {
    let Some(listener) = signal else {
        return std::future::pending().await;
    };
    if listener.recv().await.is_none() {
        *signal = None;
        std::future::pending::<()>().await;
    }
}

#[cfg(not(unix))]
async fn next_resume(_: &mut Option<()>) {
    std::future::pending().await
}

/// What changed, as far as a watching run is concerned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Source files: run the tests that import them again.
    Source(Vec<PathBuf>),
    /// The project file itself: what every setting was resolved from, so the
    /// session starts again rather than running on with what it read before.
    Project,
}

/// How a watch session ended.
#[derive(Debug)]
pub enum WatchEnd {
    /// The developer stopped it.
    Stopped,
    /// The project file changed: start the session again. Carries the keys
    /// still being read, for a restart that cannot replace this process and
    /// has to pass them on (see `crate::watch_keys::Keys::handover`).
    Restart(Option<crate::watch_keys::Handover>),
}

impl TestConfig {
    /// Whether `file` runs against a document: esdev's, or a browser's.
    pub fn has_document(&self, file: &Path) -> bool {
        self.browser.is_some() || self.run.dom_for(file)
    }

    /// The modules every test file runs with: a change they reach, reaches all.
    pub fn modules_for_every_file(&self, root: &Path) -> Vec<PathBuf> {
        self.run
            .setup
            .iter()
            .chain(&self.run.dom_setup)
            .chain(&self.global_setup)
            .filter_map(|module| match url::Url::parse(module) {
                Ok(url) => es_runtime_default_providers::path::file_path(&url),
                Err(_) => Some(root.join(module)).filter(|path| path.exists()),
            })
            .collect()
    }

    /// The project file a watching run restarts for: `--config`, or
    /// `./esdev.json`.
    pub fn project_file(&self, root: &Path) -> PathBuf {
        root.join(
            self.config_path
                .as_deref()
                .unwrap_or(crate::config::FILE_NAME),
        )
    }
}

/// Watches `root` for the changes a test run cares about, telling a change to
/// `project_file` from any other. The watcher must be kept alive for as long as
/// changes are wanted.
pub fn change_watcher(
    root: &Path,
    project_file: &Path,
) -> Result<
    (
        crate::watch_tree::TreeWatch,
        tokio::sync::mpsc::UnboundedReceiver<Change>,
    ),
    String,
> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Change>();
    let scope = root.to_path_buf();
    let same = |a: &Path, b: &Path| {
        es_runtime_default_providers::path::canonicalize(a).unwrap_or_else(|_| a.to_path_buf())
            == es_runtime_default_providers::path::canonicalize(b)
                .unwrap_or_else(|_| b.to_path_buf())
    };
    let project_file = project_file.to_path_buf();
    let edits = crate::watch::Edits::new();
    // What the project's `.gitignore` names is not watched at all (watch_tree).
    // And what it links from outside itself, which its tests import (D234).
    let roots: Vec<std::path::PathBuf> = std::iter::once(root.to_path_buf())
        .chain(crate::linked::linked_sources(root))
        .collect();
    let watch = crate::watch_tree::watch_project(&roots, root, Vec::new(), move |event, _| {
        if !crate::watch::is_change(&event.kind) {
            return;
        }
        if event
            .paths
            .iter()
            .any(|path| same(path, &project_file) && edits.is_edit(&event.kind, path))
        {
            let _ = tx.send(Change::Project);
        } else {
            let edited: Vec<PathBuf> = event
                .paths
                .iter()
                .filter(|path| {
                    (crate::watch::is_interesting(path, &scope)
                        || crate::watch::is_other(path, &scope))
                        && edits.is_edit(&event.kind, path)
                })
                .cloned()
                .collect();
            if !edited.is_empty() {
                let _ = tx.send(Change::Source(edited));
            }
        }
    })?;

    Ok((watch, rx))
}

/// The line a `--list` run ends with: nothing passed, because nothing ran.
pub fn report_listed(total: usize, failed: usize) {
    let files = if total == 1 { "file" } else { "files" };
    if failed == 0 {
        println!("\n{total} {files} listed");
    } else {
        println!("\n{total} {files} listed, {failed} could not be loaded");
    }
}

/// The tally a run ends with.
pub fn report(total: usize, failed: usize) {
    let files = if total == 1 { "file" } else { "files" };
    if failed == 0 {
        println!("\n{total} {files} passed");
    } else {
        println!("\n{failed} of {total} {files} failed");
    }
}

/// Every test file under `root`, sorted, honouring `filters`.
///
/// A folder whose name starts with a dot is not searched, so a tool's cache is
/// not run as tests. A filter that is the path of a test file, or of a folder
/// inside such a one, is not a search: what it names is run.
pub fn discover(root: &Path, filters: &[String]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    collect(root, &mut found);
    // Matched against the path inside the project, not the absolute one: a
    // filter that happens to spell part of where the project lives — `src`
    // for a project under `~/src` — would otherwise select every file.
    found.retain(|p| {
        let text = p
            .strip_prefix(root)
            .unwrap_or(p)
            .to_string_lossy()
            .into_owned();
        filters.is_empty()
            || filters
                .iter()
                .any(|f| text.contains(f.strip_prefix("./").unwrap_or(f)))
    });
    for filter in filters {
        named(root, filter, &mut found);
    }
    found.sort();
    found.dedup();
    found
}

/// Adds what `filter` names by its path and the search leaves out.
fn named(root: &Path, filter: &str, out: &mut Vec<PathBuf>) {
    use std::path::Component;
    let path = Path::new(filter);
    let path = path.strip_prefix(root).unwrap_or(path);
    // Component by component, so `./a` is the `root/a` the search finds.
    let mut inside = PathBuf::new();
    let mut hidden = false;
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => {
                hidden |= name.to_string_lossy().starts_with('.');
                inside.push(name);
            }
            // Outside the project, which a run cannot load from.
            _ => return,
        }
    }
    let at = root.join(&inside);
    let name = inside.file_name().map(|n| n.to_string_lossy().into_owned());
    if at.is_file() && name.is_some_and(|name| is_run_file(&name)) {
        out.push(at);
    } else if hidden && at.is_dir() {
        collect(&at, out);
    }
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if !SKIP_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                collect(&path, out);
            }
        } else if is_run_file(&name) {
            out.push(path);
        }
    }
}

/// Whether a filename names a test.
pub fn is_test_file(name: &str) -> bool {
    TEST_SUFFIXES
        .iter()
        .chain(BENCH_SUFFIXES)
        .any(|s| name.ends_with(s))
}

/// Whether discovery takes `name`: a test file, or under `esdev bench` a
/// benchmark file.
fn is_run_file(name: &str) -> bool {
    sought().iter().any(|s| name.ends_with(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder, a naming convention, and `*` within one directory (D225).
    #[test]
    fn a_test_dom_glob_names_a_folder_or_a_convention() {
        let patterns = vec![
            "src/ui/**".to_string(),
            "**/*.dom.test.ts".to_string(),
            "e2e/*.test.ts".to_string(),
        ];
        for yes in [
            "src/ui/button.test.ts",
            "src/ui/deep/x.test.ts",
            "lib/form.dom.test.ts",
            "e2e/a.test.ts",
        ] {
            assert!(dom_match(&patterns, yes), "{yes}");
        }
        for no in [
            "src/lib/math.test.ts",
            "src/uix/a.test.ts",
            "e2e/nested/a.test.ts",
            "lib/form.test.ts",
        ] {
            assert!(!dom_match(&patterns, no), "{no}");
        }
        assert!(dom_glob("src/[ui").is_err());
    }

    /// What a child reads is what the parent resolved: the project's source
    /// settings and the flags, whole.
    #[test]
    fn a_file_run_reads_back_as_it_was_written() {
        let run = FileRun {
            source: crate::settings::Source {
                root: PathBuf::from("/p"),
                import_policy: Some(PathBuf::from("/p/import-policy.json")),
                subresource_integrity: true,
                base: "/docs/".to_string(),
                jsx: crate::transform::JsxSettings {
                    function: Some(crate::transform::JsxFunction::InScope {
                        factory: "h".to_string(),
                        fragment: None,
                    }),
                    development: false,
                    react_compiler: false,
                },
                alias: vec![("@".to_string(), "/p/src".to_string())],
                plugins: vec![crate::config::PluginSpec {
                    module: "./framework.mjs".to_string(),
                    export: None,
                    options: Some(serde_json::json!({ "greeting": "hi" })),
                }],
                tsconfig: Some(PathBuf::from("/p/jsconfig.json")),
            },
            dom: true,
            dom_files: vec!["src/**".to_string()],
            dom_setup: Vec::new(),
            import_meta_env: Some(r#"{"MODE":"test"}"#.to_string()),
            setup: vec!["file:///p/setup.ts".to_string()],
            provided: Some(PathBuf::from("/tmp/provided.json")),
            quiet: true,
            update_snapshots: false,
            ci: true,
            full_diff: false,
            snapshot_prune: true,
            name_pattern: Some("adds".to_string()),
            skip_pattern: None,
            seed: Some(7),
            repeats: Some(2),
            list: false,
            bench: false,
            max_concurrency: Some(3),
            tags_filter: vec!["db".to_string()],
            detect_leaks: true,
            tag_definitions: Vec::new(),
            strict_tags: false,
            inspect: None,
            permission_args: vec!["--deny-all".to_string()],
        };
        let path = std::env::temp_dir().join(format!("esdev-file-run-{}.json", std::process::id()));
        run.write(&path).expect("written");
        let read = FileRun::read(&path).expect("read");
        std::fs::remove_file(&path).ok();
        assert_eq!(
            serde_json::to_value(&read).unwrap(),
            serde_json::to_value(&run).unwrap()
        );
    }

    /// What each watch key runs, and which filters it clears.
    #[test]
    fn watch_keys_choose_the_next_run() {
        use crate::watch_keys::Action;
        let mut filters = vec!["db".to_string()];
        let mut pattern = Some("adds".to_string());
        let failing = vec![PathBuf::from("/p/a.test.ts")];

        assert_eq!(
            start(Action::Rerun, &mut filters, &mut pattern, &failing),
            Some(Pass::Filtered)
        );
        assert_eq!(filters, ["db"]);
        assert_eq!(
            start(Action::RerunFailed, &mut filters, &mut pattern, &failing),
            Some(Pass::Failed)
        );
        assert_eq!(
            start(Action::RerunFailed, &mut filters, &mut pattern, &[]),
            None
        );
        assert_eq!(
            start(
                Action::UpdateSnapshots,
                &mut filters,
                &mut pattern,
                &failing
            ),
            Some(Pass::Update)
        );
        assert_eq!(
            start(Action::RunAll, &mut filters, &mut pattern, &failing),
            Some(Pass::Filtered)
        );
        assert!(filters.is_empty() && pattern.is_none());
    }

    #[test]
    fn the_idle_line_names_the_filters_and_the_keys() {
        let paint = crate::style::Palette::plain();
        assert_eq!(
            idle_line(&paint, true, &[], &None),
            "watching for changes — press h for help, q to quit"
        );
        assert_eq!(
            idle_line(
                &paint,
                false,
                &["db".to_string()],
                &Some("adds".to_string())
            ),
            "filter: files matching db, tests matching /adds/\nwatching for changes — ^C to stop"
        );
    }

    /// Benchmark files are not tests to `esdev test`, and are never measured
    /// for coverage as though they were source.
    #[test]
    fn benchmark_files_are_their_own_kind() {
        for name in ["parse.bench.ts", "parse.benchmark.mjs"] {
            assert!(BENCH_SUFFIXES.iter().any(|s| name.ends_with(s)), "{name}");
            assert!(!TEST_SUFFIXES.iter().any(|s| name.ends_with(s)), "{name}");
            assert!(is_test_file(name), "{name}");
        }
        assert!(!BENCH_SUFFIXES.iter().any(|s| "a.test.ts".ends_with(s)));
    }

    fn files(n: usize) -> Vec<PathBuf> {
        (0..n)
            .map(|i| PathBuf::from(format!("/p/src/t{i}.test.ts")))
            .collect()
    }

    fn shard_of(all: &[PathBuf], index: usize, count: usize) -> Vec<PathBuf> {
        let mut files = all.to_vec();
        shard(&mut files, Path::new("/p"), Shard { index, count });
        files
    }

    #[test]
    fn shards_cover_every_file_once_in_near_equal_parts() {
        let all = files(10);
        let parts: Vec<_> = (1..=3).map(|i| shard_of(&all, i, 3)).collect();
        assert_eq!(parts.iter().map(Vec::len).collect::<Vec<_>>(), [4, 3, 3]);
        let mut seen: Vec<_> = parts.concat();
        seen.sort();
        let mut want = all.clone();
        want.sort();
        assert_eq!(seen, want);
    }

    #[test]
    fn a_shard_depends_on_the_paths_not_their_order() {
        let all = files(7);
        let mut reversed = all.clone();
        reversed.reverse();
        assert_eq!(shard_of(&all, 2, 3), shard_of(&reversed, 2, 3));
    }

    #[test]
    fn a_shard_beyond_the_files_is_empty() {
        let all = files(2);
        assert_eq!(shard_of(&all, 3, 3), Vec::<PathBuf>::new());
        assert_eq!(shard_of(&all, 1, 3).len() + shard_of(&all, 2, 3).len(), 2);
    }

    #[test]
    fn a_shard_is_index_over_count_from_one() {
        assert_eq!(Shard::parse("2/3"), Ok(Shard { index: 2, count: 3 }));
        assert_eq!(Shard::parse("1/1").unwrap().to_string(), "1/1");
        for bad in ["0/3", "4/3", "1/0", "3", "a/b", "1/3/4", "-1/3", ""] {
            let err = Shard::parse(bad).unwrap_err();
            assert!(err.contains("counting from 1"), "{bad}: {err}");
        }
    }

    #[test]
    fn test_files_are_recognised_by_suffix() {
        assert!(is_test_file("app.spec.ts"));
        assert!(is_test_file("app.spec.tsx"));
        assert!(!is_test_file("spec.ts"));
        assert!(is_test_file("app.test.ts"));
        assert!(is_test_file("app.test.mjs"));
        assert!(is_test_file("deep.name.test.tsx"));
        assert!(!is_test_file("app.ts"));
        assert!(!is_test_file("testing.ts"));
        // `test.ts` alone is a module named "test", not a test file: the suffix
        // is `.test.<ext>`, and treating a bare name as a test would sweep in
        // ordinary source.
        assert!(!is_test_file("test.ts"));
    }

    #[test]
    fn discovery_skips_machine_written_directories() {
        let dir = std::env::temp_dir().join(format!("esdev-discover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).expect("mkdir");
        std::fs::create_dir_all(dir.join("node_modules/pkg")).expect("mkdir");
        std::fs::write(dir.join("src/a.test.mjs"), "").expect("write");
        std::fs::write(dir.join("src/b.mjs"), "").expect("write");
        std::fs::write(dir.join("node_modules/pkg/c.test.mjs"), "").expect("write");

        let found = discover(&dir, &[]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].ends_with("a.test.mjs"), "{found:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The "no test files" message names what discovery looks for, and it is
    /// derived from the suffix list rather than written out — so adding a
    /// suffix updates the message, or fails here.
    #[test]
    fn the_no_tests_message_names_what_discovery_looks_for() {
        assert_eq!(
            sought_description(),
            "*.test.js/.mjs/.ts/.tsx/.jsx/.mts and *.spec.js/.mjs/.ts/.tsx/.jsx/.mts"
        );
        for suffix in TEST_SUFFIXES {
            let ext = suffix.rsplit('.').next().expect("an extension");
            assert!(
                sought_description().contains(ext),
                "the message is missing {suffix}"
            );
        }
    }

    #[test]
    fn filters_match_on_the_path() {
        let dir = std::env::temp_dir().join(format!("esdev-filter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("alpha.test.mjs"), "").expect("write");
        std::fs::write(dir.join("beta.test.mjs"), "").expect("write");

        assert_eq!(discover(&dir, &["alpha".to_string()]).len(), 1);
        assert_eq!(discover(&dir, &["nope".to_string()]).len(), 0);
        assert_eq!(discover(&dir, &[]).len(), 2);
        // Part of where the project lives is not part of any file's path in it.
        assert_eq!(discover(&dir, &["esdev-filter".to_string()]).len(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
