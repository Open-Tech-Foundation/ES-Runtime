//! `esdev build` — a server entry and its dependencies, as one ES module.
//!
//! This is the increment that makes the npm ecosystem reachable **without
//! weakening anything about `esrun`**. The runtime loads ES modules only (D22),
//! and a large share of the registry — React among it — still ships CommonJS.
//! Rather than teach the runtime `require`, the conversion happens here, at
//! build time, on the developer's machine. What `esrun` receives is ordinary
//! ESM, and the non-goal holds completely.
//!
//! It also **narrows what production needs to be granted.** An unbundled
//! program needs `--allow-imports`, because the loader must walk `node_modules`
//! at runtime; a bundle resolved to one file has no imports left to resolve, so
//! that grant can go:
//!
//! ```text
//! unbundled:  esrun --allow-imports --allow-listen=0.0.0.0:8080 app.js
//! bundled:    esrun --allow-listen=0.0.0.0:8080 dist/app.js
//! ```
//!
//! A bundle that code-splits is the exception. A dynamic `import()` becomes a
//! chunk of its own, and a module a `new URL(…, import.meta.url)` names becomes
//! a chunk too; loading either at run time is an import the runtime must
//! resolve, so that build needs the grant as well:
//!
//! ```text
//! split:      esrun --allow-imports --allow-listen=0.0.0.0:8080 dist/app.js
//! ```
//!
//! Four settings are what make this a command rather than a note in the README
//! telling people to run a bundler with the right flags. Getting any of them
//! wrong is silent:
//!
//! * **`runtime:*` stays external.** It is served by the runtime itself and
//!   there is nothing on disk to inline; bundling it produces an artifact that
//!   fails at the first import. This is the one a hand-written config gets
//!   wrong.
//! * **The output is ESM.** The runtime has no other module system.
//! * **`process.env.NODE_ENV` is defined**, because packages branch on it
//!   before doing anything else and nothing defines it here — there is no
//!   `process` global on this runtime.
//! * **The `worker` condition is asserted**, which is how a package with an
//!   `exports` map hands over its Web-API build rather than its `node:`-based
//!   one.
//!
//! # `--lib`: the same command, for something that is not deployed
//!
//! All four are right for an application and wrong for a **library**, because a
//! library is not the end of the line — it is an input to somebody else's build,
//! and every one of those settings is a decision that belongs to *them*:
//!
//! * **The unit is a source directory, not an entry.** Which modules a consumer
//!   may import is decided by the package's `exports` map, long after this build
//!   ran — so there is no root to start from and nothing is unreachable. Every
//!   module under the directory is built, and built as an *entry*, which is what
//!   keeps an export no current caller uses (see [`source_entries`]).
//! * **Dependencies stay external.** Inlining `hono` into a published package
//!   ships a private copy of it that the consumer cannot dedupe, override or
//!   patch. In `--lib` every bare specifier is left alone, so a dependency
//!   stays a dependency.
//! * **Module structure is preserved**, file for file. That is what makes a
//!   subpath `exports` map possible (`./pool` has to *be* a file), what keeps a
//!   stack trace pointing at a module rather than an offset into a bundle, and
//!   what lets a test import one internal module without the package exporting
//!   it.
//! * **Nothing is defined and no condition is asserted**, because
//!   `NODE_ENV=production` and `worker` are the consumer's build's call. Baking
//!   them in freezes their environment into your package.
//! * **`.d.ts` travels with the `.js`** ([`crate::declarations`]). A library is
//!   a typed contract; a build that emitted only JavaScript would leave every
//!   author reaching for a second tool.
//!
//! # `--format=cjs`: the same library, for a consumer who is not on this runtime
//!
//! And one decision that is *not* the consumer's, because it is about who the
//! consumers can be at all. A published package is imported by builds this one
//! will never see, and a great many of them still end in a `require()` — so
//! `--lib` writes CommonJS beside the ES modules when asked ([`Format`]): the
//! same tree, one pass per module system, `dist/**.cjs` beside `dist/**.js`
//! with a `.d.cts` beside each `.cjs`.
//!
//! Nothing about D22 moves. The runtime loads ES modules only, this build is
//! the developer's machine, and what it writes for a `require()` is for other
//! people's runtimes — the CommonJS-to-ESM conversion above, in the other
//! direction.

use std::path::{Path, PathBuf};

use rolldown::InputItem;

/// A module system a `--lib` build writes its output in.
///
/// **CommonJS is an output, never an input.** The runtime loads ES modules only
/// (D22) and nothing about that moves: `require` is not being taught to `esrun`,
/// and `--format=cjs` is not a way to run CommonJS. It is a way to *publish* to
/// the half of the registry's consumers who are still on it — a package built
/// here is an input to somebody else's build, and a great many of those builds
/// are a `require()` in a Node program that will never be an ES module.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    /// `dist/**.js`, with a `.d.ts` beside each.
    Esm,
    /// `dist/**.cjs`, with a `.d.cts` beside each.
    Cjs,
}

impl Format {
    /// What `--format` calls it.
    pub fn parse(name: &str) -> Option<Format> {
        match name {
            "esm" => Some(Format::Esm),
            "cjs" => Some(Format::Cjs),
            _ => None,
        }
    }

    /// The name it was written under, and the one the bundler knows.
    pub fn name(self) -> &'static str {
        match self {
            Format::Esm => "esm",
            Format::Cjs => "cjs",
        }
    }

    /// The extension the output takes.
    ///
    /// **Fixed, rather than read off the package's `type` field.** `.js` is the
    /// ES module and `.cjs` is the CommonJS one, in a package that declares
    /// `"type": "module"` and in one that does not — so an `exports` map written
    /// against this output keeps working when somebody flips that field, and a
    /// reader of the tree can tell the two apart without opening a second file.
    pub fn extension(self) -> &'static str {
        match self {
            Format::Esm => "js",
            Format::Cjs => "cjs",
        }
    }

    /// The extension its declaration takes.
    ///
    /// TypeScript resolves types by the *module file's* extension under
    /// `node16`/`nodenext`: a `.cjs` is typed by the `.d.cts` beside it and by
    /// nothing else, so a CommonJS output whose only declaration is a `.d.ts`
    /// is an untyped package to the consumers it was built for.
    pub fn declaration_extension(self) -> &'static str {
        match self {
            Format::Esm => "d.ts",
            Format::Cjs => "d.cts",
        }
    }
}

/// What `esdev build` was asked to do.
pub struct BuildConfig {
    /// What to build, as written on the command line: the **entry module** for
    /// an application, the **source directory** for `--lib`.
    ///
    /// The asymmetry is the difference between the two artifacts. A bundle has
    /// one root — that is what makes it one file. A library has no root at all:
    /// which of its modules a consumer imports is decided by the package's
    /// `exports` map, long after this build ran, so the unit is the tree.
    pub source: String,
    /// Where the output goes: a **file** for an application build (default
    /// `dist/<entry stem>.js`), a **directory** for `--lib` (default `dist`).
    pub out: Option<String>,
    /// A **directory** for an application build — a target's `outDir`, where
    /// `out` names one file.
    ///
    /// The distinction is not cosmetic: a dynamic `import()` emits a chunk
    /// beside its entry ([`config::Output::Dir`](crate::config::Output::Dir)),
    /// and a build whose whole output is one named file has nowhere to put a
    /// second one.
    pub out_dir: Option<String>,
    /// Which environment the output runs in. Decides the conditions a
    /// dependency's `exports` map is read under.
    pub platform: crate::config::Platform,
    /// Files and directories copied into the output directory verbatim.
    pub assets: Vec<String>,
    /// The directory the paths above are relative to, and the bundler's working
    /// directory. `None` is the process's own — which is every command line,
    /// since a path typed into a shell is relative to where it was typed.
    pub root: Option<PathBuf>,
    /// Whether this is a build for the dev loop rather than for deploying.
    ///
    /// Two things follow, and only two: `NODE_ENV` is `"development"` (so React
    /// and everything like it hands over the build with the warnings in it),
    /// and nothing is content-hashed. A stable filename is what keeps a reload
    /// cheap and a stack trace readable, and it is exactly wrong for a
    /// deployment, where the unchanged name is what serves last week's bundle
    /// to half your users.
    ///
    /// Everything else is identical to a release build, deliberately. Dev and
    /// prod differing on how a module *resolves* is the failure this whole
    /// toolchain is arranged to prevent.
    pub dev: bool,
    /// Whether to minify.
    pub minify: bool,
    /// Extra `exports` conditions, from `--conditions`. These **add** to the
    /// defaults rather than replacing them.
    pub conditions: Vec<String>,
    /// Extra compile-time replacements, from `--define=<name>=<value>`.
    pub defines: Vec<(String, String)>,
    /// Whether to write source maps, and in which shape: `"external"`,
    /// `"inline"` or `"hidden"`. `None` writes none.
    pub sourcemap: Option<String>,
    /// Specifier rewrites, from the project's `alias` or `--alias=<find>=<to>`.
    ///
    /// Empty for a `--lib` build, and not because it would be hard: a published
    /// module keeps the specifier its source wrote, and a consumer's build
    /// resolves it. Rewriting one here would ship a package whose imports only
    /// work under this toolchain.
    pub alias: Vec<(String, String)>,
    /// Build a library rather than a deployable application.
    pub lib: bool,
    /// The module systems a `--lib` build writes, from `--format`. ESM alone
    /// unless the command line asked for more; ignored by an application build,
    /// which has one consumer and it is `esrun`.
    pub formats: Vec<Format>,
    /// Whether a `--lib` build emits `.d.ts` files. On unless `--no-types`.
    pub types: bool,
    /// The entry whose declarations are linked into one file, from
    /// `--dts-bundle[=<entry>]`. `None` leaves a `.d.ts` beside each module.
    pub dts_bundle: Option<String>,
    /// What a `--lib` build's stylesheets do with the files their `url()`s
    /// name, from `--css-urls` or the target's `cssUrls` (D158).
    pub css_urls: crate::config::CssUrls,
    /// The project's plugins that apply to this build ([`crate::plugins`]).
    ///
    /// Passes like any other, and installed in the same list as this
    /// toolchain's own — which is what lets one declare `order: "pre"` and
    /// claim a `.css` module before `esdev:css-modules` sees it. A plugin that
    /// could only be ordered against other plugins could not do that, and
    /// claiming a file type ahead of a built-in pass is most of what a
    /// framework's plugin is for.
    pub plugins: Vec<std::sync::Arc<dyn crate::contract::Pass>>,
    /// How the project's JSX compiles, so a bundle means what a test of the
    /// same source meant.
    pub jsx: crate::transform::JsxSettings,
    /// The project's `jsconfig.json`, when it has one and no `tsconfig.json`
    /// ([`crate::settings::Source::tsconfig`]).
    pub tsconfig: Option<PathBuf>,
    /// The import policy file applied to what this build ships (D193).
    pub import_policy: Option<PathBuf>,
}

/// A bundler failure, in the shape a person reads.
///
/// Rolldown's own `Display` is the message alone — "Unexpected token" — which
/// in a project of twenty files is most of a question rather than an answer.
/// The **frame** is what turns it into one: the file, the line, the column and
/// the offending source with the span underlined, which the bundler already
/// renders for its own output. That is the first thing a dev loop's user needs,
/// because they are looking at the editor rather than the terminal when it
/// happens. Where a diagnostic has no frame — an unresolved import names no
/// span — the module id and the summary are what is left, and that is what
/// prints.
macro_rules! reported {
    () => {
        |error| $crate::bundler::report(&$crate::failures!(error))
    };
}

/// The `process.env.NODE_ENV` a build defines before any `--define` overrides
/// it.
fn node_env(dev: bool) -> &'static str {
    if dev {
        "\"development\""
    } else {
        "\"production\""
    }
}

/// The prefix that makes a variable safe to compile into an artifact.
///
/// **A build's output is read by whoever has it**: a browser bundle is served to
/// the public, and a server bundle is a file on a machine you may not be the
/// only one on. So the environment is not swept into the build — a variable is
/// compiled in when its name says out loud that it may be. Everything else is
/// read at *run* time through `runtime:env`, under the `env` capability, which
/// is where a secret belongs.
pub const PUBLIC_PREFIX: &str = "PUBLIC_";

/// `import.meta.env`, as compile-time replacements.
///
/// Three sources, later winning over earlier: the project's `.env` file, the
/// process environment, and the build's own mode. A variable exported in the
/// shell therefore beats the file, which is the way round CI needs — the file
/// is what a machine has checked out, and the environment is what that machine
/// was told.
///
/// `import.meta.env` itself is replaced as well as each of its properties, so
/// `const { PUBLIC_API } = import.meta.env` works and does not become a read of
/// something undefined. The bundler takes the longest match, so the object never
/// shadows the property.
pub fn env_defines(root: &Path, dev: bool) -> Result<Vec<(String, String)>, String> {
    Ok(compile_env(public_env(root)?, dev))
}

/// The `PUBLIC_*` values a build compiles in: the project's `.env`, then the
/// process environment, later winning. Also what `esdev test` gives
/// `import.meta.env` (D226).
pub fn public_env(root: &Path) -> Result<Vec<(String, String)>, String> {
    let mut values: Vec<(String, String)> = Vec::new();
    let mut put = |name: String, value: String| match values
        .iter_mut()
        .find(|(existing, _)| *existing == name)
    {
        Some(slot) => slot.1 = value,
        None => values.push((name, value)),
    };

    let file = root.join(".env");
    if file.is_file() {
        // The label the shared parser puts on its errors names `esrun`'s flag,
        // and this is a build reading a file it found. The rest of the message
        // — the line number and what is wrong with it — is what matters and is
        // kept as written.
        let entries =
            es_runtime_cli_common::dotenv::load(&file).map_err(|e| e.replace("--env-file ", ""))?;
        for (name, value) in entries {
            if name.starts_with(PUBLIC_PREFIX) {
                put(name, value);
            }
        }
    }
    for (name, value) in std::env::vars() {
        if name.starts_with(PUBLIC_PREFIX) {
            put(name, value);
        }
    }

    Ok(values)
}

/// `import.meta.env` from the `PUBLIC_*` values a build was given, folded
/// already (later sources won), plus the build's own mode. The one place the
/// replacements are written, for `esdev build` and `runtime:build` alike.
pub fn compile_env(mut values: Vec<(String, String)>, dev: bool) -> Vec<(String, String)> {
    values.retain(|(name, _)| name.starts_with(PUBLIC_PREFIX));
    let mode = if dev { "development" } else { "production" };
    values.push(("MODE".to_string(), mode.to_string()));

    let mut defines: Vec<(String, String)> = values
        .iter()
        .map(|(name, value)| {
            (
                format!("import.meta.env.{name}"),
                serde_json::Value::String(value.clone()).to_string(),
            )
        })
        .collect();
    // Booleans rather than strings, because they are read as conditions:
    // `if (import.meta.env.DEV)` on the string "false" is a branch that always
    // runs, and it would be dead code in the deployment.
    defines.push(("import.meta.env.DEV".to_string(), dev.to_string()));
    defines.push(("import.meta.env.PROD".to_string(), (!dev).to_string()));

    let object: serde_json::Map<String, serde_json::Value> = values
        .into_iter()
        .map(|(name, value)| (name, serde_json::Value::String(value)))
        .chain([
            ("DEV".to_string(), serde_json::Value::Bool(dev)),
            ("PROD".to_string(), serde_json::Value::Bool(!dev)),
        ])
        .collect();
    defines.push((
        "import.meta.env".to_string(),
        serde_json::Value::Object(object).to_string(),
    ));
    defines
}

/// The source-map setting one target's build runs under.
///
/// **The dev loop maps itself and a release build asks.** A `.map` in a
/// deployment is a decision with two halves — it costs bytes beside the bundle,
/// and it discloses the source to anyone who fetches it — and neither is the
/// toolchain's to make. In the dev loop neither half applies: nothing is
/// deployed, and the whole point of the loop is that what breaks is findable.
///
/// Inline in the dev loop rather than a file beside the bundle, because the file
/// would be one more thing the dev server has to serve and one more stale
/// artifact after a rebuild that no longer produces it.
pub fn sourcemap_for(target: &crate::config::Target, dev: bool) -> Option<String> {
    match (&target.sourcemap, dev) {
        (Some(kind), _) => Some(kind.clone()),
        (None, true) => Some("inline".to_string()),
        (None, false) => None,
    }
}

/// Whether a build under this source-map setting writes any: `"none"` is a
/// setting too, and the one that turns the dev loop's own off.
pub fn writes_maps(sourcemap: Option<&str>) -> bool {
    sourcemap.is_some_and(|kind| kind != "none")
}

/// Where a bundle goes when `--out` did not say.
fn default_out(entry: &str) -> PathBuf {
    let stem = Path::new(entry)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("bundle");
    PathBuf::from("dist").join(format!("{stem}.js"))
}

/// The equivalent of [`default_out`] for a stylesheet entry. CSS is its own
/// output type, so preserving the old JavaScript suffix here would recreate
/// the empty-module bug in a less obvious form.
fn default_stylesheet_out(entry: &str) -> PathBuf {
    let stem = Path::new(entry)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("styles");
    PathBuf::from("dist").join(format!("{stem}.css"))
}

/// The extensions a library's source tree is built from.
const SOURCE_EXTENSIONS: &[&str] = &["ts", "tsx", "mts", "cts", "js", "mjs", "jsx"];
const CSS_EXTENSION: &str = "css";

/// Every source module under `root`, as an entry: its path, and the name the
/// output takes (the path relative to `root`, without the extension).
///
/// **Every module is an entry, and that is the whole reason a library builds
/// from a directory rather than from a file.** A module reached only as an
/// import keeps just the exports its importer used — which is correct for an
/// application, where nothing else will ever run, and wrong for a library,
/// whose callers have not been written yet. Making each one an entry says what
/// is true: every module here is somebody's starting point.
///
/// The layout that falls out is `tsc`'s — `src/**` becomes `dist/**`, one file
/// each — which is the layout a package's `exports` map is already written
/// against.
///
/// Skipped: `*.test.*` (esdev's own name for a test, and not something to
/// publish), `.d.ts` files (already declarations), and dot-directories.
fn source_entries(root: &Path) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    collect_sources(root, root, &mut entries);
    entries.sort();
    entries
}

fn collect_sources(root: &Path, dir: &Path, entries: &mut Vec<(String, String)>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for item in read.flatten() {
        let path = item.path();
        let name = item.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        if path.is_dir() {
            collect_sources(root, &path, entries);
            continue;
        }
        let is_source = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| SOURCE_EXTENSIONS.contains(&e));
        if !is_source || name.ends_with(".d.ts") || name.contains(".test.") {
            continue;
        }
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        // Forward slashes even on Windows: the name becomes `[name].js`, and
        // a backslash in it is an illegal filename there rather than a
        // directory — nested modules would silently never be written.
        entries.push((
            es_runtime_default_providers::path::to_slash(relative.with_extension("")),
            path.to_string_lossy().into_owned(),
        ));
    }
}

/// Deletes the files a `--lib` build wrote for its stylesheet stubs, and drops
/// them from what the build reports.
///
/// The import of a plain stylesheet is already gone from every module (see
/// [`crate::cssmodules::CssModules::for_library`]); what is left is the empty
/// module the stylesheet became, written as `button2.js` beside the real
/// `button.js` because tree-shaking is off in a library. Nothing imports it, it
/// has no content, and shipping it would put a file in the package that only
/// exists because of how the build works.
fn remove_stylesheet_stubs(
    files: Vec<crate::contract::Output>,
    stubs: &crate::cssmodules::Stubs,
    dir: &Path,
) -> Vec<crate::contract::Output> {
    files
        .into_iter()
        .filter(|file| {
            let crate::contract::Output::Chunk {
                file_name,
                module_ids,
                ..
            } = file
            else {
                return true;
            };
            if module_ids.is_empty() || !module_ids.iter().all(|id| stubs.contains(id)) {
                return true;
            }
            let path = dir.join(file_name);
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(path.with_file_name(format!("{file_name}.map")));
            false
        })
        .collect()
}

/// CSS is a published library surface too: packages commonly export
/// `./styles.css`, and an exports map cannot name a content-hashed file.  Keep
/// each stylesheet at its source-relative name, so its own relative @imports
/// continue to work without inventing a URL policy for the consumer.
fn copy_library_styles(
    root: &Path,
    dir: &Path,
    out: &Path,
    copied: &mut Vec<String>,
    urls: &mut LibraryUrls,
) -> Result<(), String> {
    let read = std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in read.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') || name == "node_modules" {
            continue;
        }
        if path.is_dir() {
            copy_library_styles(root, &path, out, copied, urls)?;
        } else if path
            .extension()
            .is_some_and(|extension| extension == CSS_EXTENSION)
        {
            let relative = path.strip_prefix(root).expect("walked below root");
            let target = out.join(relative);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
            // As written, except for what a `url()` names (D158). A file that
            // is not text is not CSS anyone can rewrite, and goes as it is.
            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    let from = path.parent().unwrap_or(Path::new("."));
                    let code = rewrite_urls(&text, from, |file| urls.url_for(file, &target))?;
                    std::fs::write(&target, code)
                        .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
                }
                Err(_) => {
                    std::fs::copy(&path, &target)
                        .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
                }
            }
            copied.push(es_runtime_default_providers::path::to_slash(relative));
        }
    }
    Ok(())
}

/// What a library's stylesheets turn their `url()`s into (D158): a hashed copy
/// in the output's `assets/`, or a `data:` URL.
struct LibraryUrls {
    mode: crate::config::CssUrls,
    assets: PathBuf,
    /// Every file a stylesheet named, once each.
    files: std::collections::BTreeSet<PathBuf>,
}

impl LibraryUrls {
    fn new(mode: crate::config::CssUrls, out: &Path) -> Self {
        LibraryUrls {
            mode,
            assets: out.join(crate::html::ASSET_DIR),
            files: std::collections::BTreeSet::new(),
        }
    }

    /// The URL `file` takes in the stylesheet written at `stylesheet`.
    fn url_for(&mut self, file: &Path, stylesheet: &Path) -> Result<String, String> {
        let bytes =
            std::fs::read(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        // One file however it was spelled: a relative `url()` in a copied
        // sheet and the absolute path a CSS Module records are the same file.
        self.files.insert(
            es_runtime_default_providers::path::canonicalize(file)
                .unwrap_or_else(|_| file.to_path_buf()),
        );
        match self.mode {
            crate::config::CssUrls::Inline => {
                use base64::Engine as _;
                // `text/plain; charset=utf-8` has a space a data: URL may not.
                let mime = crate::devserver::content_type(file).replace("; ", ";");
                Ok(format!(
                    "data:{mime};base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(&bytes)
                ))
            }
            crate::config::CssUrls::Copy => {
                let name = crate::html::hashed_name(file, &bytes);
                let target = self.assets.join(&name);
                if !target.is_file() {
                    std::fs::create_dir_all(&self.assets)
                        .map_err(|e| format!("cannot create {}: {e}", self.assets.display()))?;
                    std::fs::write(&target, &bytes)
                        .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
                }
                let from = stylesheet.parent().unwrap_or(Path::new("."));
                let url = crate::bundler::relative_to(from, &target)
                    .map(es_runtime_default_providers::path::to_slash)
                    .unwrap_or_else(|| target.to_string_lossy().into_owned());
                Ok(if url.starts_with("../") {
                    url
                } else {
                    format!("./{url}")
                })
            }
        }
    }
}

/// Every `url()` in `css` that names a local file, replaced by what `map`
/// makes of that file; everything else exactly as written.
///
/// Left alone: `@import`s (a stylesheet is copied as a stylesheet), `data:`,
/// remote and rooted URLs, a fragment-only `#id`, and a path that names no file
/// — a consumer may provide it, and a build cannot tell. A `?query` or
/// `#fragment` on a file (`font.woff2?#iefix`) stays on a copied URL and is
/// dropped from an inlined one, which has no file to ask.
fn rewrite_urls(
    css: &str,
    from: &Path,
    mut map: impl FnMut(&Path) -> Result<String, String>,
) -> Result<String, String> {
    static URL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?i)url\(\s*(?:"([^"]*)"|'([^']*)'|([^)'"\s]*))\s*\)"#)
            .expect("a literal pattern")
    });
    let mut out = String::with_capacity(css.len());
    let mut last = 0;
    for found in URL.captures_iter(css) {
        let whole = found.get(0).expect("a match");
        let value = (1..=3)
            .find_map(|group| found.get(group))
            .map_or("", |value| value.as_str());
        // The statement this url() is in, back to the last `;`, `{` or `}`.
        let statement = css[..whole.start()]
            .rfind([';', '{', '}'])
            .map_or(0, |at| at + 1);
        let in_import = css[statement..whole.start()]
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("@import");
        let remote = value.is_empty()
            || value.starts_with('#')
            || value.starts_with('/')
            || value.starts_with("data:")
            || value.contains("://");
        if in_import || remote {
            continue;
        }
        let cut = value.find(['?', '#']).unwrap_or(value.len());
        let (path, suffix) = value.split_at(cut);
        let file = from.join(path);
        if !file.is_file() {
            continue;
        }
        let mapped = map(&file)?;
        let suffix = if mapped.starts_with("data:") {
            ""
        } else {
            suffix
        };
        out.push_str(&css[last..whole.start()]);
        out.push_str(&format!("url(\"{mapped}{suffix}\")"));
        last = whole.end();
    }
    out.push_str(&css[last..]);
    Ok(out)
}

/// Writes a library's CSS Modules as the scoped stylesheets its modules use.
///
/// The JavaScript a `.module.css` import becomes maps `btn` to `btn_c2e58308`;
/// the copy [`copy_library_styles`] made still says `.btn`, so a consumer
/// importing it got rules that matched nothing. The CSS pass already produced
/// the scoped sheet, under the same root the names were hashed against, so it
/// is written over the copy: the names agree because one pass made both
/// (D157).
///
/// A module a `composes … from` reached is written too. A stylesheet a plugin
/// compiled (`button.module.scss`) is written as `.css`, which is what it now
/// is. Its `@import`s are inlined, as scoping needs them; its `url()`s become
/// what the library's `cssUrls` says (D158).
/// Plain stylesheets keep their passthrough copy. A sheet from outside the
/// source directory is not part of the package and is left alone.
fn write_library_modules(
    root: &Path,
    out: &Path,
    sheets: Vec<crate::cssmodules::Sheet>,
    written: &mut Vec<String>,
    urls: &mut LibraryUrls,
) -> Result<(), String> {
    for sheet in sheets {
        if !crate::cssmodules::is_css_module(&sheet.path.to_string_lossy()) {
            continue;
        }
        let Ok(relative) = sheet.path.strip_prefix(root) else {
            continue;
        };
        let relative = relative.with_extension(CSS_EXTENSION);
        let from = sheet.path.parent().unwrap_or(Path::new("."));
        let url_to = |path: &Path| {
            let url = crate::bundler::relative_to(from, path)
                .map(es_runtime_default_providers::path::to_slash)
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            if url.starts_with("../") {
                url
            } else {
                format!("./{url}")
            }
        };
        // What it composes from, imported, so a consumer that imports this one
        // file gets every rule its class names reach.
        let mut code: String = sheet
            .composes
            .iter()
            .map(|composed| {
                format!(
                    "@import \"{}\";\n",
                    url_to(&composed.with_extension(CSS_EXTENSION))
                )
            })
            .collect();
        code.push_str(&sheet.code);
        let target = out.join(&relative);
        for referenced in &sheet.referenced {
            let url = urls.url_for(&referenced.path, &target)?;
            code = code.replace(&referenced.placeholder, &url);
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        std::fs::write(&target, code)
            .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
        written.push(es_runtime_default_providers::path::to_slash(relative));
    }
    Ok(())
}

/// Warns when a library ships stylesheets its `package.json` does not export.
///
/// A library's JavaScript no longer imports its CSS (D156), so a consumer
/// imports `my-lib/button.css` — and Node, and every bundler that follows
/// `exports`, refuses a subpath the map does not list. esdev does not edit
/// `package.json`: `exports` is the package's public surface and its author's
/// to write. It reads it, and names the line that is missing.
///
/// Quiet when there is no `package.json` above the output, or it has no
/// `exports` — without one, every file in the package is importable.
fn warn_unexported_styles(root: &Path, out: &Path, styles: &[String]) {
    if styles.is_empty() {
        return;
    }
    let out = root.join(out);
    let Some(package) = out
        .ancestors()
        .find(|dir| dir.join("package.json").is_file())
    else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(package.join("package.json")) else {
        return;
    };
    let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    let Some(exports) = manifest.get("exports") else {
        return;
    };
    let mut targets = Vec::new();
    export_targets(exports, &mut targets);
    let dir =
        es_runtime_default_providers::path::to_slash(out.strip_prefix(package).unwrap_or(&out));
    let prefix = if dir.is_empty() {
        ".".to_string()
    } else {
        format!("./{dir}")
    };
    let missing: Vec<String> = styles
        .iter()
        .map(|style| format!("{prefix}/{style}"))
        .filter(|file| !targets.iter().any(|target| exported(target, file)))
        .collect();
    if missing.is_empty() {
        return;
    }
    let shown: Vec<&str> = missing
        .iter()
        .map(|file| file.trim_start_matches("./"))
        .collect();
    crate::bundler::warn(format!(
        "{} not in package.json \"exports\", so a consumer cannot import {}: {}\n\
         Add to \"exports\": \"./*.css\": \"{prefix}/*.css\"",
        if missing.len() == 1 {
            "this stylesheet is"
        } else {
            "these stylesheets are"
        },
        if missing.len() == 1 { "it" } else { "them" },
        shown.join(", "),
    ));
}

/// Every file target an `exports` value names: a string, an array of
/// fallbacks, a conditions object, or a subpath map of any of those.
fn export_targets(value: &serde_json::Value, targets: &mut Vec<String>) {
    match value {
        serde_json::Value::String(target) => targets.push(target.clone()),
        serde_json::Value::Array(items) => {
            for item in items {
                export_targets(item, targets);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values() {
                export_targets(item, targets);
            }
        }
        _ => {}
    }
}

/// Whether one `exports` target reaches `file` (`./dist/button.css`): the file
/// itself, a `*` pattern around it, or a folder mapping ending in `/`.
fn exported(target: &str, file: &str) -> bool {
    if let Some((before, after)) = target.split_once('*') {
        return file.len() >= before.len() + after.len()
            && file.starts_with(before)
            && file.ends_with(after);
    }
    if target.ends_with('/') {
        return file.starts_with(target);
    }
    target == file
}

/// A stylesheet named directly on the command line is an entry in its own
/// right, not an empty JavaScript module.  Its imports are bundled just as they
/// are for an HTML target.
/// Returns the report and the written file's name.
fn build_stylesheet_entry(config: &BuildConfig, cwd: &Path) -> Result<(String, String), String> {
    let source = cwd.join(&config.source);
    let out = config
        .out
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| default_stylesheet_out(&config.source));
    let out = if out.is_absolute() {
        out
    } else {
        cwd.join(out)
    };
    let assets = out
        .parent()
        .unwrap_or(Path::new("."))
        .join(crate::html::ASSET_DIR);
    let bundled = crate::css::build(&source, config.minify)?;
    let shipped = crate::policy::Graph::from_files(
        std::iter::once(source.clone())
            .chain(bundled.read_files.iter().cloned())
            .chain(bundled.referenced.iter().map(|r| r.path.clone())),
    );
    for warning in crate::policy::judge_bundle(config.import_policy.as_deref(), &shipped, cwd)? {
        crate::bundler::warn(warning);
    }
    let mut code = bundled.code;
    for referenced in bundled.referenced {
        let bytes = std::fs::read(&referenced.path)
            .map_err(|e| format!("cannot read {}: {e}", referenced.path.display()))?;
        let name = crate::html::hashed_name(&referenced.path, &bytes);
        std::fs::create_dir_all(&assets)
            .map_err(|e| format!("cannot create {}: {e}", assets.display()))?;
        std::fs::write(assets.join(&name), bytes)
            .map_err(|e| format!("cannot write {name}: {e}"))?;
        code = code.replace(
            &referenced.placeholder,
            &format!("{}/{}", crate::html::ASSET_DIR, name),
        );
    }
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(&out, code).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    let file_name = out
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok((
        out.strip_prefix(cwd).unwrap_or(&out).display().to_string(),
        file_name,
    ))
}

/// Whether a specifier names a file in the project rather than a package.
///
/// The distinction `--lib` turns on: a relative or absolute specifier is part
/// of the library and is emitted, anything else is a dependency and is left for
/// the consumer's resolver to find.
fn is_local(specifier: &str) -> bool {
    specifier.starts_with('.') || Path::new(specifier).is_absolute()
}

/// Refuses an output directory a library build must not be allowed to replace.
///
/// **A library build owns its output tree, so a stale file in it is a published
/// file.** Delete a module from `src` and without this its `.js` and `.d.ts`
/// would stay in `dist` for ever — and `"files": ["dist"]` puts them in the
/// tarball, where a consumer can still import a module the library no longer
/// has. So the directory is *replaced* rather than written into
/// ([`crate::staging`]), which is the `rm -rf dist` a hand-written build script
/// always grows, moved to the end where a failed build cannot benefit from it.
///
/// Only `--lib` owns its output. An application build's `--out` names a *file*,
/// in a directory that may hold other builds and other people's files; replacing
/// it would be a surprise with no upside, since the one file is overwritten
/// anyway.
///
/// The refusals are the point of the function. `--out` is a path off a command
/// line, and the difference between replacing `dist` and replacing `src` is one
/// keystroke.
fn guard_replacement(out_dir: &Path, source_root: &Path) -> Result<(), String> {
    if !out_dir.exists() {
        return Ok(());
    }
    if !out_dir.is_dir() {
        return Err(format!(
            "--out={} is a file, and --lib writes a directory of them.",
            out_dir.display()
        ));
    }
    // Resolved rather than compared as written: `dist`, `./dist` and an absolute
    // path to it are one directory, and a symlink is whatever it points at.
    // Every question below is about that real directory.
    let resolved = es_runtime_default_providers::path::canonicalize(out_dir)
        .map_err(|e| format!("cannot read {}: {e}", out_dir.display()))?;
    let source = es_runtime_default_providers::path::canonicalize(source_root)
        .map_err(|e| format!("cannot read {}: {e}", source_root.display()))?;
    let cwd = std::env::current_dir().map_err(|e| format!("cannot read working directory: {e}"))?;

    // Replacing the output would replace the input. `--out=src` is the whole
    // library, one keystroke away from `--out=dist`.
    if source.starts_with(&resolved) {
        return Err(format!(
            "--out={} holds the source ({}), and a library build replaces its \
             output directory.\n\n\
             That would delete what it is about to build. Write somewhere the \
             build owns: --out=dist.",
            out_dir.display(),
            source_root.display()
        ));
    }
    // …and replacing the project would take everything else in it too.
    if cwd.starts_with(&resolved) {
        return Err(format!(
            "--out={} holds the working directory, and a library build replaces \
             its output directory.\n\n\
             Name a directory the build owns: --out=dist.",
            out_dir.display()
        ));
    }
    Ok(())
}

/// The directories a whole-project release build **replaces** rather than
/// writes into.
///
/// # Why a build has to replace anything at all
///
/// Because output filenames are content-hashed and inputs change. `app-1a2b.js`
/// becomes `app-9f8e.js` and the old one would stay, for ever, in the directory
/// that gets deployed — and beside it whatever `esdev start` left, which is
/// *not* hashed and so is a file with an ordinary name that nothing will ever
/// overwrite. What ships is then bigger than the build, and a cache or a
/// hand-edited URL can still reach a version of the app nobody is testing.
///
/// The replacement happens at the end, when the staged build is moved into
/// place ([`crate::staging`]). It used to happen at the start, and that is
/// exactly how a failed build came to destroy the deployment that was working.
///
/// # Only when the build owns everything it is replacing
///
/// Two conditions, and both are about ownership rather than tidiness:
///
/// * **Every target is being built.** `--target=web` writes one target's output
///   into a directory that may be shared with another's, and replacing it would
///   delete a bundle this run is not going to rebuild.
/// * **It is not the dev loop.** `esdev start` rebuilds one target at a time
///   into files with stable names, so nothing accumulates — and a rebuild that
///   replaced the directory would delete the other targets' output with it.
///
/// Only `outDir` directories are owned. `out` names one file in a directory the
/// build does not own ([`crate::config::Output`]); such a file is replaced here
/// only when it happens to sit inside another target's `outDir`, and a
/// whole-project build writes it again on the way past.
///
/// A directory that holds the project root is refused rather than replaced. It
/// is the same keystroke `--lib` guards against, arriving by a different route:
/// `"outDir": "."` is a config away from `"outDir": "dist"`.
fn owned_dirs(
    project: &ProjectBuild,
    selected: &[&crate::config::Target],
) -> Result<Vec<PathBuf>, String> {
    if project.targets.is_some() || project.dev.is_some() {
        return Ok(Vec::new());
    }
    let root = es_runtime_default_providers::path::canonicalize(&project.settings.source.root)
        .unwrap_or_else(|_| project.settings.source.root.clone());

    let mut owned = Vec::new();
    for target in selected {
        let crate::config::Output::Dir(dir) = &target.output else {
            continue;
        };
        let out = project.settings.source.root.join(dir);
        // A directory that is not there yet is the first build, which has
        // nothing to replace and still owns where it is going.
        if let Ok(resolved) = es_runtime_default_providers::path::canonicalize(&out)
            && root.starts_with(&resolved)
        {
            return Err(format!(
                "target \"{}\": `outDir` is {}, which holds the project itself.\n\n\
                 A build replaces the directory it owns, and that would delete \
                 everything else here too. Name a directory the build owns: \
                 \"outDir\": \"dist\".",
                target.name,
                out.display()
            ));
        }
        owned.push(PathBuf::from(dir));
    }
    Ok(owned)
}

/// What [`build`] wrote.
pub struct Built {
    /// The line the build prints for it.
    pub report: String,
    /// Every chunk and asset the bundler wrote, `file_name` relative to the
    /// output directory: what a `finish` hook is shown (D153).
    pub produced: Vec<crate::contract::Output>,
    /// A library's copied stylesheets, relative to its output directory —
    /// what [`warn_unexported_styles`] checks against `exports`.
    pub styles: Vec<String>,
}

/// Bundles `config` and reports what was written.
pub async fn build(config: BuildConfig) -> Result<Built, String> {
    let cwd = match &config.root {
        Some(root) => root.clone(),
        None => {
            std::env::current_dir().map_err(|e| format!("cannot read working directory: {e}"))?
        }
    };
    if !cwd.join(&config.source).exists() {
        return Err(format!("cannot read {}", config.source));
    }
    if !config.lib
        && Path::new(&config.source)
            .extension()
            .is_some_and(|extension| extension == CSS_EXTENSION)
    {
        return build_stylesheet_entry(&config, &cwd).map(|(report, file_name)| Built {
            report,
            produced: vec![crate::contract::Output::Asset { file_name }],
            styles: Vec::new(),
        });
    }

    // An application build names one file; a library build names a source
    // directory and mirrors it. Everything below that differs between the two
    // follows from that one difference — a library has an output *tree*,
    // because its module structure is part of what it publishes.
    let (out_dir, filenames, preserve_root, inputs) = if config.lib {
        let root = PathBuf::from(&config.source);
        let entries = source_entries(&root);
        if entries.is_empty() {
            return Err(format!(
                "no source modules under {}\n\n\
                 --lib builds a source directory the way tsc builds a rootDir: \
                 every module in it becomes a file in the output.",
                root.display()
            ));
        }
        // A target's `outDir` (staged), or `--out`: a library's output is a
        // directory whichever of the two named it.
        let out = config
            .out_dir
            .clone()
            .or_else(|| config.out.clone())
            .unwrap_or_else(|| "dist".to_string());
        (
            PathBuf::from(out),
            "[name].js".to_string(),
            Some(root),
            entries
                .into_iter()
                .map(|(name, import)| InputItem {
                    // Named explicitly, so `[name].js` reproduces the source
                    // tree. Left to default it would be the file *stem*, and
                    // `a/config.ts` and `b/config.ts` would collide on one
                    // output file — silently, since a collision is just a
                    // second write.
                    name: Some(name),
                    import,
                })
                .collect(),
        )
    } else if let Some(dir) = &config.out_dir {
        // A directory output. The entry keeps its own name — `[name].js` with
        // the stem given explicitly — so a rebuild overwrites the same file
        // and the HTML that points at it does not have to be rewritten to
        // follow. Chunks land beside it under rolldown's own hashed names.
        let stem = Path::new(&config.source)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("bundle")
            .to_string();
        (
            PathBuf::from(dir),
            "[name].js".to_string(),
            None,
            vec![InputItem {
                name: Some(stem),
                import: config.source.clone(),
            }],
        )
    } else {
        let out = config
            .out
            .as_ref()
            .map_or_else(|| default_out(&config.source), PathBuf::from);
        let dir = out
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let name = out
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("--out={} does not name a file", out.display()))?
            .to_string();
        // `[name].<ext>` with the entry named after the file, rather than the
        // file name itself as the pattern: the same output for the entry, and a
        // module a `new URL()` names (D134) gets its own name beside it instead
        // of colliding with the one fixed name every entry would otherwise take.
        let (stem, ext) = match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), ext.to_string()),
            _ => (name.clone(), "js".to_string()),
        };
        (
            dir,
            format!("[name].{ext}"),
            None,
            vec![InputItem {
                name: Some(stem),
                import: config.source.clone(),
            }],
        )
    };

    // `process.env.NODE_ENV` first, so an explicit --define of the same name
    // overrides it rather than fighting it. A library defines nothing by
    // default: a replacement made here is one the consumer's build can no
    // longer make, and which environment their code runs in is theirs to say.
    let mut define: Vec<(String, String)> = if config.lib {
        Vec::new()
    } else {
        let mut define = vec![(
            "process.env.NODE_ENV".to_string(),
            node_env(config.dev).to_string(),
        )];
        // A library gets none of this either, and for the reason the rest of
        // `--lib` exists: which environment the code runs in is the consuming
        // build's to say, and a value compiled in here is one they cannot
        // change.
        define.extend(env_defines(&cwd, config.dev)?);
        define
    };
    define.extend(config.defines);

    // Same reasoning for conditions: `worker` picks which build of a dependency
    // is inlined, and a library inlines none of them.
    //
    // A **browser** target asserts `browser` instead. The two are alternatives,
    // not additions: a package that offers both means them for different
    // places, and asserting `worker` while bundling for a browser hands over a
    // build written for somewhere without a `document`. Conditions match in the
    // order the *package author* wrote them (D40), so the wrong one being
    // present at all is enough to win.
    let target = if config.lib {
        crate::resolve::Target::Library
    } else {
        match config.platform {
            crate::config::Platform::Server => crate::resolve::Target::Server,
            crate::config::Platform::Browser => crate::resolve::Target::Browser,
        }
    };

    let lib = config.lib;
    // One pass per module system, because the bundler's `write()` renders the
    // options it was built with — there is no per-output override to hand a
    // second format to. A library is small and its passes are independent, so
    // the cost is a second walk over the same source tree rather than anything
    // that has to be shared between them.
    let formats: Vec<Format> = if lib && !config.formats.is_empty() {
        config.formats.clone()
    } else {
        vec![Format::Esm]
    };

    // Recorded here rather than read back off the output: a `runtime:` import is
    // resolved in every pass, and the resolver is the one place that sees all of
    // them — including the ones in a module no entry of this build reaches.
    let runtime_imports = std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::<
        String,
    >::new()));
    let recorded = std::sync::Arc::clone(&runtime_imports);
    // The setting a hand-written config gets wrong. `runtime:fs` is served
    // by the runtime and has no file behind it; inlining it would produce a
    // bundle that dies on its first import.
    //
    // A library externalises everything that is not its own source as well.
    // That is the difference between publishing a package and publishing a
    // private copy of the registry: a consumer can dedupe, override or patch
    // a dependency they still have, and can do none of those to one that was
    // inlined into a file they did not write.
    // The files the modules import: recorded as the graph is walked, written
    // once the whole build has succeeded.
    let assets = crate::assets::Emitted::new();
    let external = crate::bundler::External::when(move |specifier, _, _| {
        if specifier.starts_with("runtime:") {
            if let Ok(mut seen) = recorded.lock() {
                seen.insert(specifier.to_string());
            }
            return true;
        }
        lib && !is_local(specifier)
    });

    let mut produced = Vec::new();
    let stubs = crate::cssmodules::Stubs::default();
    // What the CSS pass made of each stylesheet. An application's HTML target
    // links these; a library writes its CSS Modules from them (D157).
    let scoped = crate::cssmodules::Collected::new();
    for format in &formats {
        // A library's output tree is named after its module system: `[name].js`
        // for the ES modules and `[name].cjs` for the CommonJS ones, so both can
        // sit in one directory and an `exports` map can name either. An
        // application build writes the one file `--out` asked for.
        let filenames = if lib {
            format!("[name].{}", format.extension())
        } else {
            filenames.clone()
        };
        let options = crate::bundler::Options {
            jsx_settings: config.jsx.clone(),
            tsconfig: config.tsconfig.clone(),
            input: inputs
                .iter()
                .map(|i| (i.name.clone(), i.import.clone()))
                .collect(),
            cwd: Some(cwd.clone()),
            platform: target,
            conditions: config.conditions.clone(),
            define: define.clone(),
            minify: config.minify,
            // **A library keeps every export it wrote.** Tree-shaking asks "what
            // does the entry use?", and for an application that is the whole
            // question — nothing else will ever run. For a library it is the wrong
            // question: the code that will use these modules has not been written
            // yet, so an export no *current* caller reaches is not dead, it is the
            // API.
            //
            // Found by building this repository's own Redis driver with it: shaking
            // removed `BLOCKING_COMMANDS` from `protocol/blocking.js` because only a
            // test imported it, and the failure was a SyntaxError at import time in
            // the consumer rather than anything the build said. Whatever really is
            // dead here, the consumer's own build removes — it can only shake what
            // it was given.
            treeshake: lib.then_some(false),
            // Only meaningful for `--lib`, where a module that is not an entry is
            // still a file somebody may import.
            preserve_modules: lib.then_some(true),
            preserve_modules_root: preserve_root
                .as_ref()
                .map(|root| root.to_string_lossy().into_owned()),
            alias: config
                .alias
                .iter()
                .map(|(find, to)| (find.clone(), vec![to.clone()]))
                .collect(),
            external: Some(external.clone()),
            output: crate::bundler::OutputOptions {
                format: Some(format.name().to_string()),
                // Named exports, rather than the bundler's `auto`. `auto` cannot
                // decide for a module that has a default export *and* named ones:
                // it emits both and warns, once per module, because `require(…)`
                // then hands back the namespace and the default is `.default`.
                // Saying `named` is that same output with the shape settled — and
                // it is the shape the `.d.cts` beside it describes.
                exports: matches!(format, Format::Cjs).then(|| "named".to_string()),
                sourcemap: config.sourcemap.clone(),
                dir: Some(out_dir.to_string_lossy().into_owned()),
                entry_filenames: Some(filenames.clone()),
                // Left at the same pattern as an entry so the emitted tree mirrors
                // the source tree exactly, with no hashes in it — a hashed filename
                // is unimportable and unpublishable.
                chunk_filenames: lib.then(|| filenames.clone()),
                ..crate::bundler::OutputOptions::default()
            },
            ..crate::bundler::Options::default()
        };

        // The same CSS Modules plugin the browser build runs, and for the same
        // reason the *server* needs it: a component importing `./x.module.css`
        // renders `className={styles.button}`, so the server has to resolve that to
        // the identical scoped name or the markup it sends will not match the
        // stylesheet the browser fetched.
        //
        // Its CSS output is discarded here. The name is derived from the file's
        // path relative to the project root, so both builds arrive at it
        // independently and neither has to tell the other. What the browser build
        // writes is the one copy.
        let mut own_plugins: Vec<std::sync::Arc<dyn crate::contract::Pass>> = Vec::new();
        if config.jsx.react_compiler {
            own_plugins.push(std::sync::Arc::new(
                crate::react_compiler::ReactCompiler::new(
                    !config.lib && config.platform == crate::config::Platform::Server,
                    config.jsx.clone(),
                ),
            ));
        }
        let styles = crate::cssmodules::CssModules::new(&cwd, scoped.clone(), config.minify);
        let styles = if config.lib {
            styles.for_library(stubs.clone())
        } else {
            styles
        };
        own_plugins.extend([
            std::sync::Arc::new(styles) as std::sync::Arc<dyn crate::contract::Pass>,
            std::sync::Arc::new(crate::jsx::JsxPass::new(config.jsx.clone())),
            std::sync::Arc::new(crate::module_url::ModuleUrl::new()),
            if config.lib {
                std::sync::Arc::new(crate::assets::Assets::refusing())
                    as std::sync::Arc<dyn crate::contract::Pass>
            } else {
                std::sync::Arc::new(crate::assets::Assets::new(assets.clone()))
            },
        ]);
        // What the import policy judges: every module read into this bundle.
        let graph = crate::policy::Graph::default();
        let mut plugins = installed(own_plugins, &config.plugins);
        plugins.push(graph.plugin());
        let mut bundler = crate::bundler::builder(
            &options,
            options.output.clone(),
            Some(crate::bundler::printed()),
            plugins,
        )?
        .build()
        .map_err(reported!())?;
        // Which pass failed, when there is more than one. The two write the
        // same source tree and their diagnostics are identical apart from this:
        // a top-level `await` is a module in CommonJS's case and nothing at all
        // in ESM's, and without the line a reader has no way to tell which of
        // the two they are looking at.
        let written = bundler.write().await;
        record_inputs(&bundler);
        written
            .map_err(reported!())
            .map_err(|failed| {
                // The backend renders a plugin's refusal as "plugin `x` threw an
                // error" and keeps only that: it stringifies the outermost error,
                // and what the pass said is the cause underneath it. So the one
                // refusal a person can actually hit is explained here, where the
                // build knows why it installed a pass that refuses.
                let failed = if lib && failed.contains(crate::assets::PASS_NAME) {
                    format!("{failed}\n\n{}", crate::assets::WHY_A_LIBRARY_REFUSES)
                } else {
                    failed
                };
                if formats.len() == 1 {
                    return failed;
                }
                format!(
                    "{failed}\n\nThat is the {} output. A build writes one tree per \
                 --format and lands none of them unless every one succeeds.",
                    format.name()
                )
            })
            .and_then(|output| {
                let files = crate::adapter::produced(&output.assets);
                crate::settle_warnings!(output, &files, &cwd, config.platform.name())?;
                for warning in
                    crate::policy::judge_bundle(config.import_policy.as_deref(), &graph, &cwd)?
                {
                    crate::bundler::warn(warning);
                }
                let files = remove_stylesheet_stubs(files, &stubs, &cwd.join(&out_dir));
                produced.extend(files);
                Ok(())
            })?;
    }

    // Beside the bundle that imports them, under `assets/`, which is where the
    // rooted URL the module now exports points. `out_dir` is the directory in
    // every shape this command takes: the one `--out` named, the one a target's
    // `outDir` named, or the parent of the single file `--out` wrote.
    assets.write(&cwd.join(&out_dir).join(crate::assets::ASSET_DIR))?;
    // A library's chunks are named after their sources, so a rebuild overwrites
    // them.
    if config.dev && !config.lib {
        crate::stale::sweep(&cwd.join(&out_dir), &config.source, hashed_names(&produced));
    }

    if !config.lib {
        // `[name].js` is a pattern, not a filename, so the directory case is
        // reported by the name the entry was given rather than by the literal
        // it was written with.
        let written = match &config.out_dir {
            Some(dir) => {
                let stem = Path::new(&config.source)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("bundle");
                PathBuf::from(dir).join(format!("{stem}.js"))
            }
            // The pattern with the entry's own name in it: the file `--out` named.
            None => out_dir.join(
                filenames.replace(
                    "[name]",
                    inputs
                        .first()
                        .and_then(|i| i.name.as_deref())
                        .unwrap_or("bundle"),
                ),
            ),
        };
        let size = std::fs::metadata(cwd.join(&written))
            .map(|m| m.len())
            .unwrap_or(0);
        let copied = copy_assets(&config.assets, &cwd, &cwd.join(&out_dir))?;
        return Ok(Built {
            report: format!(
                "{} ({:.1} KB{copied})",
                written.display(),
                size as f64 / 1024.0
            ),
            produced,
            styles: Vec::new(),
        });
    }

    let root = preserve_root.unwrap_or_else(|| PathBuf::from("."));
    let modules = crate::declarations::emitted_modules(&out_dir);
    let mut counted = format!(
        "{} module{}",
        modules.len(),
        if modules.len() == 1 { "" } else { "s" }
    );
    // Named only when there is something to say: an ESM-only build is the
    // default, and a report that spells the default out is noise on every line.
    if formats != [Format::Esm] {
        counted.push_str(&format!(
            ", {}",
            formats
                .iter()
                .map(|format| format.name())
                .collect::<Vec<_>>()
                .join(" + ")
        ));
    }
    if config.types {
        counted.push_str(&match &config.dts_bundle {
            Some(entry) => {
                let written = bundle_declarations(entry, &modules, &out_dir, &root, &formats)?;
                format!(
                    ", {} declaration{} ({})",
                    written.len(),
                    if written.len() == 1 { "" } else { "s" },
                    written.join(", ")
                )
            }
            None => {
                let declared = crate::declarations::emit(&modules, &out_dir, &root, &formats)?;
                format!(
                    ", {declared} declaration{}",
                    if declared == 1 { "" } else { "s" }
                )
            }
        });
    }
    // The README and the LICENSE a package ships, and whatever else it carries
    // verbatim. Copied here rather than nowhere: a library is the artifact that
    // most needs them — npm shows the README on the package page — and until
    // `esdev.json` could describe a library build, a `--lib` target had no way
    // to name them at all.
    let mut styles = Vec::new();
    let mut urls = LibraryUrls::new(config.css_urls, &out_dir);
    copy_library_styles(&root, &root, &out_dir, &mut styles, &mut urls)?;
    write_library_modules(
        &cwd.join(&root),
        &out_dir,
        scoped.take(),
        &mut styles,
        &mut urls,
    )?;
    styles.sort();
    styles.dedup();
    let copied = copy_assets(&config.assets, &cwd, &out_dir)?;
    counted.push_str(&copied);
    if !styles.is_empty() {
        counted.push_str(&format!(
            ", {} stylesheet{}",
            styles.len(),
            if styles.len() == 1 { "" } else { "s" }
        ));
    }
    let used = urls.files.len();
    if used > 0 {
        counted.push_str(&format!(
            ", {used} file{} from stylesheets {}",
            if used == 1 { "" } else { "s" },
            match config.css_urls {
                crate::config::CssUrls::Copy => "copied",
                crate::config::CssUrls::Inline => "inlined",
            }
        ));
    }
    warn_about_runtime_imports(&formats, &runtime_imports);
    Ok(Built {
        report: format!("{}/ ({counted})", out_dir.display()),
        produced,
        styles,
    })
}

/// Says so when a CommonJS build carries an import only `esrun` can serve.
///
/// `runtime:fs` stays external in every build, which is right — there is no file
/// behind it and inlining it would produce an artifact that dies on its first
/// import. In the CommonJS output it becomes `require("runtime:fs")`, and the
/// consumers CommonJS was built for cannot load that: Node has no `runtime:`
/// scheme, and the package it names is not on npm.
///
/// A note rather than a refusal, because a library may reach for one behind a
/// capability check and still be perfectly usable elsewhere — and because what
/// to do about it (drop the module from the `require` half of the `exports` map,
/// or import it dynamically) is the author's call, not the build's.
fn warn_about_runtime_imports(
    formats: &[Format],
    imports: &std::sync::Mutex<std::collections::BTreeSet<String>>,
) {
    if !formats.contains(&Format::Cjs) {
        return;
    }
    let Ok(seen) = imports.lock() else {
        return;
    };
    if seen.is_empty() {
        return;
    }
    let paint = crate::style::Palette::stderr();
    eprintln!(
        "{} the CommonJS output imports {}, which only esrun serves — a\n     \
         require() of it from Node cannot resolve",
        paint.dim("note"),
        paint.cyan(
            seen.iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    );
}

/// Bundles the module scripts an HTML file names, and reports what each of them
/// was written as.
///
/// Separate from [`build`] because the unit is different: that builds *one*
/// entry to a name the caller chose, and this builds **every entry one document
/// referenced** to names the bundler chooses — content-hashed, so the HTML has
/// to be told what they turned out to be. Building them in one bundler run
/// rather than one each is what lets two scripts on a page share a chunk instead
/// of carrying two copies of their common imports.
///
/// **`runtime:*` is not external here, and that is deliberate.** In a server
/// bundle it is left for the runtime to serve; in a browser there is nothing to
/// serve it, so leaving it external would emit a bundle whose first import fails
/// in somebody's browser. Unresolved, it fails here instead, naming the module
/// and the file that imported it.
#[allow(
    clippy::too_many_arguments,
    reason = "every one is a distinct build setting; a struct would only move the list"
)]
pub async fn bundle_browser_entries(
    entries: Vec<(String, String)>,
    root: &Path,
    out_dir: &Path,
    dev: bool,
    minify: bool,
    defines: Vec<(String, String)>,
    conditions: Vec<String>,
    alias: Vec<(String, String)>,
    sourcemap: Option<String>,
    hmr: Option<String>,
    jsx: crate::contract::Jsx,
    jsx_settings: crate::transform::JsxSettings,
    tsconfig: Option<PathBuf>,
    import_policy: Option<&Path>,
    plugins: &[std::sync::Arc<dyn crate::contract::Pass>],
) -> Result<BrowserBundle, String> {
    // Hashed for a deployment, stable for the dev loop — the same call `dev`
    // makes everywhere, spelled once here.
    let hash = !dev;
    let mut define: Vec<(String, String)> = vec![(
        "process.env.NODE_ENV".to_string(),
        node_env(dev).to_string(),
    )];
    define.extend(defines);

    let names: Vec<String> = entries.iter().map(|(name, _)| name.clone()).collect();
    // Everything that shapes the build, before any of it is moved into the
    // options. A held bundler whose settings no longer match is the wrong
    // bundler, and reusing it would apply the first run's options to the
    // second's inputs.
    let key = format!(
        "{entries:?}|{}|{}|{minify}|{hash}|{jsx:?}|{jsx_settings:?}|{tsconfig:?}|{define:?}|{conditions:?}|{alias:?}|{sourcemap:?}|{}",
        root.display(),
        out_dir.display(),
        // A plugin list that changed is a different build, and a warm bundler
        // carrying the old one would apply plugins the project no longer has.
        plugins
            .iter()
            .map(|p| p.name())
            .collect::<Vec<_>>()
            .join(","),
    );
    let options = crate::bundler::Options {
        jsx_settings,
        tsconfig,
        input: entries
            .into_iter()
            .map(|(name, import)| (Some(name), import))
            .collect(),
        cwd: Some(root.to_path_buf()),
        platform: crate::resolve::Target::Browser,
        conditions,
        alias: alias
            .into_iter()
            .map(|(find, to)| (find, vec![to]))
            .collect(),
        define,
        minify,
        hmr_runtime: hmr,
        jsx,
        output: crate::bundler::OutputOptions {
            dir: Some(out_dir.to_string_lossy().into_owned()),
            // Hashed by the bundler itself in a release build, stable in the
            // dev loop. Hashing here rather than renaming afterwards is what
            // keeps inter-chunk imports correct: a shared chunk the bundler
            // places behind an entry is imported *by name* from the chunks
            // that share it, so renaming an entry file after the fact —
            // without rewriting every chunk that names it — ships a reference
            // to a file that is not on disk. The bundler rewrites those
            // references as it hashes; a rename afterwards cannot.
            entry_filenames: Some(if hash {
                "[name]-[hash].js".to_string()
            } else {
                "[name].js".to_string()
            }),
            // A chunk is always hashed: nothing names one, so there is no
            // filename to keep stable, and a shared chunk that changed without
            // its name changing is a browser running two halves of two builds.
            chunk_filenames: Some("[name]-[hash].js".to_string()),
            // A file a module names by `new URL()` (D155), beside the chunks
            // rather than in an `assets/` of their own: this directory already
            // is the document's assets directory.
            asset_filenames: Some("[name]-[hash][extname]".to_string()),
            sourcemap,
            ..crate::bundler::OutputOptions::default()
        },
        ..crate::bundler::Options::default()
    };

    // The one plugin: a `.module.css` import becomes its name mapping, and the
    // scoped CSS is pushed into a collector for the caller to write out. See
    // [`crate::cssmodules`].
    //
    // In the dev loop the bundler and its plugin are *held* between rebuilds
    // ([`warm`]); everywhere else they are built for this run and dropped with
    // it. Which is why the collector is the bundler's rather than the caller's:
    // a held plugin keeps the handle it was constructed with, so a caller that
    // made a fresh one each build would be reading an empty one.
    let (styles, assets, produced, graph) = if dev {
        let held = warm().lock().await;
        build_warm(held, &key, root, out_dir, &options, minify, plugins).await?
    } else {
        let styles = crate::cssmodules::Collected::new();
        let assets = crate::assets::Emitted::new();
        let graph = crate::policy::Graph::default();
        let mut bundler = crate::bundler::builder(
            &options,
            options.output.clone(),
            Some(crate::bundler::printed()),
            browser_plugins(
                root,
                &styles,
                &assets,
                minify,
                &options.jsx_settings,
                plugins,
                &graph,
            ),
        )?
        .build()
        .map_err(reported!())?;
        let written = bundler.write().await;
        record_inputs(&bundler);
        let output = written.map_err(reported!())?;
        let produced = crate::adapter::produced(&output.assets);
        crate::settle_warnings!(output, &produced, root, "browser")?;
        (styles.take(), assets, produced, graph)
    };
    for warning in crate::policy::judge_bundle(import_policy, &graph, root)? {
        crate::bundler::warn(warning);
    }
    // Into the same directory the bundle and its chunks go: a document's build
    // writes everything hashed under one `assets/`, and an imported file is one
    // more hashed thing.
    let emitted = assets.write(out_dir)?;
    if dev {
        crate::stale::sweep(
            out_dir,
            &names.join(","),
            hashed_names(&produced).chain(assets.take().into_iter().map(|asset| asset.name)),
        );
    }

    let mut written = Vec::new();
    for name in names {
        if !hash {
            written.push((name.clone(), format!("{name}.js")));
            continue;
        }
        // The filename the bundler gave this entry, read from its own report
        // rather than assumed: the HTML tag has to point at what is on disk,
        // and every chunk-to-chunk import already names it.
        let filename = produced
            .iter()
            .find_map(|output| match output {
                crate::contract::Output::Chunk {
                    file_name,
                    name: chunk_name,
                    is_entry: true,
                    ..
                } if chunk_name == &name => Some(file_name.clone()),
                _ => None,
            })
            .ok_or_else(|| {
                format!("the bundler did not report an output file for the {name} entry")
            })?;
        written.push((name, filename));
    }
    Ok(BrowserBundle {
        entries: written,
        sheets: styles,
        assets: emitted,
        produced,
    })
}

/// The files of a dev build whose names carry a hash, with the map a chunk may
/// have beside it. An entry's name is stable, so a rebuild overwrites it.
fn hashed_names(produced: &[crate::contract::Output]) -> impl Iterator<Item = String> + '_ {
    produced.iter().flat_map(|output| match output {
        crate::contract::Output::Chunk { is_entry: true, .. } => Vec::new(),
        crate::contract::Output::Chunk { file_name, .. } => {
            vec![file_name.clone(), format!("{file_name}.map")]
        }
        crate::contract::Output::Asset { file_name } => vec![file_name.clone()],
    })
}

/// What [`bundle_browser_entries`] wrote.
pub struct BrowserBundle {
    /// Each entry's name, and the file it became.
    pub entries: Vec<(String, String)>,
    /// The CSS the modules imported, for the caller to write and link.
    pub sheets: Vec<crate::cssmodules::Sheet>,
    /// How many imported assets were written beside the bundle.
    pub assets: usize,
    /// Every chunk and asset, by the name it has on disk relative to the
    /// output directory: what an `html` hook is shown (D151).
    pub produced: Vec<crate::contract::Output>,
}

/// The passes a browser build runs, in the order they are declared.
///
/// Fast Refresh's wrapper only exists in a dev loop that asked for it: it makes
/// every component module a hot boundary, which is exactly right when a page is
/// being patched and pointless weight in anything shipped.
fn browser_plugins(
    root: &Path,
    styles: &crate::cssmodules::Collected,
    assets: &crate::assets::Emitted,
    minify: bool,
    jsx_settings: &crate::transform::JsxSettings,
    configured: &[std::sync::Arc<dyn crate::contract::Pass>],
    graph: &crate::policy::Graph,
) -> Vec<rolldown::plugin::__inner::SharedPluginable> {
    let mut own: Vec<std::sync::Arc<dyn crate::contract::Pass>> = Vec::new();
    if jsx_settings.react_compiler {
        own.push(std::sync::Arc::new(
            crate::react_compiler::ReactCompiler::new(false, jsx_settings.clone()),
        ));
    }
    own.extend([
        std::sync::Arc::new(crate::cssmodules::CssModules::new(
            root,
            styles.clone(),
            minify,
        )) as std::sync::Arc<dyn crate::contract::Pass>,
        std::sync::Arc::new(crate::assets::Assets::new(assets.clone())),
        std::sync::Arc::new(crate::module_url::ModuleUrl::new()),
    ]);
    let mut plugins = installed(own, configured);
    plugins.push(graph.plugin());
    plugins
}

/// This toolchain's own pass, then the project's, through one adapter each.
///
/// One list, deliberately. A configured plugin is a
/// [`Pass`](crate::contract::Pass) exactly as `esdev:css-modules` is, so the
/// backend sorts them together by the `order` each declared — which is how a
/// plugin that says `order: "pre"` gets a `.css` file before the CSS Modules
/// pass does. Keeping the project's plugins in a list of their own would make
/// `pre` mean "before the other plugins", which is not what anyone writing it
/// means.
fn installed(
    own: Vec<std::sync::Arc<dyn crate::contract::Pass>>,
    configured: &[std::sync::Arc<dyn crate::contract::Pass>],
) -> Vec<rolldown::plugin::__inner::SharedPluginable> {
    own.into_iter()
        .chain(configured.iter().cloned())
        .map(|pass| rolldown::plugin::Pluginable::new_shared(crate::adapter::Adapter::new(pass)))
        .collect()
}

/// Every file a build in this process has read: the module graph, what a
/// plugin declared it depends on (`dependsOn`), and what a linked stylesheet
/// pulled in.
///
/// The dev loop rebuilds for a change to any of them, whatever its extension.
/// A fixed list of extensions cannot know that a plugin made `.scss`, `.vue`
/// or `.mdx` a source, and a save that rebuilds nothing looks exactly like a
/// plugin that ignored the edit. Only added to: a file that stopped being an
/// input costs at most a rebuild nobody needed.
static INPUTS: std::sync::OnceLock<std::sync::RwLock<std::collections::HashSet<PathBuf>>> =
    std::sync::OnceLock::new();

fn inputs() -> &'static std::sync::RwLock<std::collections::HashSet<PathBuf>> {
    INPUTS.get_or_init(Default::default)
}

/// Records files a build read.
pub fn record_input_files(files: impl IntoIterator<Item = PathBuf>) {
    if let Ok(mut held) = inputs().write() {
        held.extend(files);
    }
}

/// Records what a bundler read in its last build, after it ran — failed builds
/// included, since the file being fixed is one of them.
fn record_inputs(bundler: &rolldown::Bundler) {
    record_input_files(
        bundler
            .watch_files()
            .iter()
            .map(|file| PathBuf::from(file.as_str())),
    );
}

/// Whether a build in this process read `path`.
pub fn is_input(path: &Path) -> bool {
    inputs().read().is_ok_and(|held| held.contains(path))
}

/// The inputs that were read **as stylesheets**: a linked sheet, a CSS
/// Module, what either `@import`ed — `.scss` as much as `.css` once a plugin
/// made it CSS. A change to only these is a stylesheet swap, not a reload.
static STYLESHEETS: std::sync::OnceLock<std::sync::RwLock<std::collections::HashSet<PathBuf>>> =
    std::sync::OnceLock::new();

fn stylesheets() -> &'static std::sync::RwLock<std::collections::HashSet<PathBuf>> {
    STYLESHEETS.get_or_init(Default::default)
}

/// Records files a build read as stylesheets. They are inputs too.
pub fn record_stylesheet_files(files: impl IntoIterator<Item = PathBuf>) {
    let files: Vec<PathBuf> = files.into_iter().collect();
    if let Ok(mut held) = stylesheets().write() {
        held.extend(files.iter().cloned());
    }
    record_input_files(files);
}

/// Whether a build in this process read `path` as a stylesheet.
pub fn is_stylesheet_input(path: &Path) -> bool {
    stylesheets().read().is_ok_and(|held| held.contains(path))
}

/// Lets go of the held browser bundler, so the next build makes a new one.
///
/// For when what it was made with is gone: its plugins were loaded from files
/// that have since been edited ([`crate::plugins::invalidate_if_changed`]).
pub async fn forget_warm() {
    *warm().lock().await = None;
}

/// The browser bundler, held across the rebuilds of one `esdev start`.
///
/// # Why it is held at all
///
/// Two reasons, and the second is the one that makes it necessary rather than
/// nice. A rebuild re-walks a module graph it has already walked, which is work
/// the bundler's own cache can skip. And **rolldown's HMR refuses to run without
/// it** — `compute_hmr_update_for_file_changes` needs the bundler that produced
/// the bundle the browser is currently running, and errors with *"HMR requires
/// to run at least one bundle before invalidation"* against a fresh one.
///
/// # Why a static rather than an argument
///
/// It belongs to the process, there can only ever be one dev loop in one, and
/// reaching it from `bundle_browser_entries` means threading a handle down
/// through `start`, `run` and `html::build` for a value with exactly one
/// instance. That is D71's reasoning for the test tally, and it holds here for
/// the same reason.
///
/// A `tokio::sync::Mutex` because a `Bundler` is `Send` but not `Sync`, and
/// because it is held across an `await`.
static WARM: std::sync::OnceLock<tokio::sync::Mutex<Option<Warm>>> = std::sync::OnceLock::new();

fn warm() -> &'static tokio::sync::Mutex<Option<Warm>> {
    WARM.get_or_init(|| tokio::sync::Mutex::new(None))
}

/// A held bundler, and what it was built for.
struct Warm {
    /// Every module read into this bundler's graph, for the import policy
    /// (D193). Accumulates across rebuilds, as the bundler's own cache does.
    modules: crate::policy::Graph,
    /// The HMR session: what has been shipped to the page, when each module was
    /// last rendered, and the counter that names the next patch file.
    ///
    /// **One session, not one per page.** rolldown's API takes a list of clients
    /// with a ship map each, because two tabs opened at different times can
    /// legitimately need different patches. esdev keeps one: the pages of a dev
    /// loop have almost always loaded the same bundle, and the one that has not
    /// is caught on the other side — a patch whose factories do not fit the
    /// graph a page holds makes that page reload itself. A registry of clients
    /// is a real thing to want and it is not worth its weight yet.
    hmr: Option<HmrSession>,
    /// Where the bundle is written, and so where a patch has to go: the page
    /// fetches it from the same directory it fetched the bundle from.
    out_dir: PathBuf,
    /// Every build setting that shaped it. A run whose settings differ is a
    /// different build, and reusing a bundler across that would silently apply
    /// the first run's options to the second's inputs.
    key: String,
    bundler: rolldown::Bundler,
    /// The plugin's collector, drained after each build. Held here because the
    /// plugin holds the handle it was constructed with, and the plugin is
    /// inside the bundler.
    styles: crate::cssmodules::Collected,
    /// The assets pass's collector, held for the same reason and **not**
    /// drained: a rebuild the bundler answered from its cache never re-runs the
    /// `load` hook, so a collector emptied each time would forget a file that
    /// is still imported and stop writing it.
    assets: crate::assets::Emitted,
    /// Whether the last build on `bundler` succeeded, and so whether it holds
    /// a module graph a hot update can be computed against.
    ///
    /// **Not optional to check.** A failed build leaves rolldown with no scan
    /// snapshot, and its hot-update entry point unwraps that snapshot rather
    /// than reporting its absence — so the save that *fixes* a syntax error
    /// panicked the dev loop. rolldown's API has no way to ask, so the answer
    /// is kept here, beside the bundler it describes.
    graph: bool,
}

/// How many patch files stay on disk.
///
/// Enough that a page which was told about one can still fetch it after several
/// more saves — a tab on a slow machine, a paused debugger, a second browser —
/// and few enough that a directory served to a browser does not fill with them.
const PATCHES_KEPT: usize = 8;

/// What one dev loop has told the browser so far.
struct HmrSession {
    /// Module stable id → the rebuild stamp of the copy the page holds.
    shipped: rustc_hash::FxHashMap<arcstr::ArcStr, u32>,
    /// When each module was last rendered, which is how rolldown decides what a
    /// patch has to carry.
    stamps: rolldown_common::HmrStampTable,
    /// Names the next `hmr_patch_N.js`. Shared with rolldown, which increments
    /// it as it builds one.
    next_patch: std::sync::Arc<std::sync::atomic::AtomicU32>,
    /// The patches still on disk, oldest first.
    ///
    /// They are never overwritten — each one is a new number — so without this
    /// a long afternoon leaves hundreds of them in the directory the browser is
    /// served from. Deleting the newest few is not safe: a page told about a
    /// patch fetches it a moment later, and a slow tab, a paused debugger or a
    /// second browser can still be reaching for one. So a few are kept and the
    /// rest go.
    written: std::collections::VecDeque<String>,
}

/// A hot update, ready to hand to the page.
pub struct Hot {
    /// The patch file, relative to the output directory.
    pub filename: String,
    /// The modules that changed. The page walks its own graph from these.
    pub changed_ids: Vec<String>,
}

/// Forgets what the browser has been sent, so the next patch carries all of it.
///
/// Called when a page connects. The ship map records what *has been delivered*,
/// and a patch is trimmed against it — so a tab that arrives later, having
/// loaded a bundle rather than the patches before it, is missing exactly the
/// factories the next patch assumes it already has. It cannot apply that patch
/// and reloads itself, which is safe and costs it its state.
///
/// Forgetting is the cheap half of the fix: the next patch is computed as though
/// nothing had been delivered, so it carries what the newest page needs, and the
/// pages that already had those modules are handed a superset — which is what
/// rolldown ships anyway, and what the client's own graph walk is built to
/// filter. One slightly larger patch per page opened, against a page that would
/// otherwise have been reloaded.
///
/// The thorough half is a ship map per client, which this deliberately is not.
pub async fn forget_shipped() {
    if let Some(warm) = warm().lock().await.as_mut()
        && let Some(session) = warm.hmr.as_mut()
    {
        session.shipped.clear();
    }
}

/// Computes a hot update for `changed`, writing the patch beside the bundle.
///
/// `Ok(None)` means there is nothing to hot-apply and the caller should fall
/// back to a reload — either rolldown said so (a change no patch can represent,
/// like a tsconfig that re-transforms every module), or there is no held bundler
/// to compute against, which is the first build, or the last build failed and
/// left it no graph ([`Warm::graph`]). The page is showing the error overlay in
/// that last case, so the reload the full build answers with is what it needs.
///
/// The patch is *written*, not returned: rolldown hands back the code and the
/// name it should have, and leaves the writing to whoever is serving it — which
/// is us, out of the same directory the bundle is served from.
///
/// `Err` is rolldown failing to compute one, with its words. Not printed here:
/// the usual reason is a module that no longer parses, and the full build that
/// follows reports exactly that with a codeframe — so the caller says it only
/// when that build succeeds, which is when it is news.
pub async fn hot_update(changed: &[PathBuf]) -> Result<Option<Hot>, String> {
    let mut failure = None;
    let hot = compute_hot_update(changed, &mut failure).await;
    match failure {
        Some(why) => Err(why),
        None => Ok(hot),
    }
}

async fn compute_hot_update(changed: &[PathBuf], failure: &mut Option<String>) -> Option<Hot> {
    let mut held = warm().lock().await;
    let warm = held.as_mut()?;
    if !warm.graph {
        return None;
    }
    let out_dir = warm.out_dir.clone();
    let session = warm.hmr.get_or_insert_with(|| HmrSession {
        shipped: rustc_hash::FxHashMap::default(),
        stamps: rolldown_common::HmrStampTable::default(),
        next_patch: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
        written: std::collections::VecDeque::new(),
    });

    let mut files: rolldown_utils::indexmap::FxIndexMap<
        String,
        rolldown_common::WatcherChangeKind,
    > = rolldown_utils::indexmap::FxIndexMap::default();
    for path in changed {
        files.insert(
            path.to_string_lossy().into_owned(),
            rolldown_common::WatcherChangeKind::Update,
        );
    }

    // `top_level_evaluated` is left empty, which rolldown documents as inert: a
    // module missing from it is only shipped again. Filling it would need the
    // set the page ran at load, re-taken on every reload, for bytes a local
    // dev loop does not miss.
    let evaluated = rustc_hash::FxHashMap::default();
    let clients = [rolldown_common::ClientHmrInput {
        client_id: "esdev",
        shipped: &session.shipped,
        top_level_evaluated: &evaluated,
    }];
    let updates = warm
        .bundler
        .compute_hmr_update_for_file_changes(
            &files,
            &clients,
            &mut session.stamps,
            std::sync::Arc::clone(&session.next_patch),
            false,
            // rolldown's `hotUpdate` plugin hook stays off: esdev's plugins
            // speak its own contract, not rolldown's.
            false,
        )
        .await;
    let updates = match updates {
        Ok(updates) => updates,
        // Reported rather than swallowed — by the caller, once it knows the
        // build did not say it first. A patch that cannot be computed is a page
        // that reloads, which looks exactly like a dev loop with no hot updates
        // at all. Human words (this is anyhow, so Display is the message, not
        // the backtrace); the loop's cycle line states the reload itself.
        Err(errors) => {
            *failure = Some(errors.to_string());
            return None;
        }
    };

    let update = updates.into_iter().next()?;
    match update.update {
        rolldown_common::HmrUpdate::Patch(patch) => {
            std::fs::write(out_dir.join(&patch.filename), &patch.code).ok()?;
            // Only once the patch is on disk: the ship map records what the page
            // *can* have, and recording a delivery that failed would leave the
            // next patch assuming a module the page never got.
            for (id, stamp) in patch.carried {
                session.shipped.insert(id, stamp);
            }
            session.written.push_back(patch.filename.clone());
            while session.written.len() > PATCHES_KEPT {
                if let Some(old) = session.written.pop_front() {
                    let _ = std::fs::remove_file(out_dir.join(old));
                }
            }
            Some(Hot {
                filename: patch.filename,
                changed_ids: patch.changed_ids,
            })
        }
        // Something no patch can express. The loop's cycle line states the
        // reload this causes, so this stays quiet: a second line saying it
        // again would be the loop narrating twice.
        rolldown_common::HmrUpdate::FullReload { reason: _ } => None,
        rolldown_common::HmrUpdate::Noop => None,
    }
}

/// Builds the browser entries on the held bundler, making one if there is none
/// or if the settings have changed.
#[allow(
    clippy::too_many_arguments,
    reason = "every one is a distinct build setting; a struct would only move the list"
)]
async fn build_warm(
    mut held: tokio::sync::MutexGuard<'_, Option<Warm>>,
    key: &str,
    root: &Path,
    out_dir: &Path,
    options: &crate::bundler::Options,
    minify: bool,
    plugins: &[std::sync::Arc<dyn crate::contract::Pass>],
) -> Result<
    (
        Vec<crate::cssmodules::Sheet>,
        crate::assets::Emitted,
        Vec<crate::contract::Output>,
        crate::policy::Graph,
    ),
    String,
> {
    if held.as_ref().is_none_or(|warm| warm.key != key) {
        let styles = crate::cssmodules::Collected::new();
        let assets = crate::assets::Emitted::new();
        let modules = crate::policy::Graph::default();
        let bundler = crate::bundler::builder(
            options,
            options.output.clone(),
            Some(crate::bundler::printed()),
            browser_plugins(
                root,
                &styles,
                &assets,
                minify,
                &options.jsx_settings,
                plugins,
                &modules,
            ),
        )?
        .build()
        .map_err(reported!())?;
        *held = Some(Warm {
            modules,
            key: key.to_string(),
            bundler,
            styles,
            assets,
            out_dir: out_dir.to_path_buf(),
            // A new bundler is a new graph, so whatever the page was told about
            // the old one is worthless. Starting the session empty is what stops
            // a patch being computed against a ship map for a build that no
            // longer exists.
            hmr: None,
            graph: false,
        });
    }

    let warm = held.as_mut().expect("just built");
    // A failed build must not leave the next one reading half a graph, and
    // rolldown keeps its own cache coherent across a failure — so the handle
    // stays held either way and the error is simply reported.
    let written = warm.bundler.write().await;
    warm.graph = written.is_ok();
    record_inputs(&warm.bundler);
    let output = written.map_err(reported!())?;
    let produced = crate::adapter::produced(&output.assets);
    // Drained, not read: the same collector serves every rebuild, and sheets
    // left in it would be emitted again next time. The assets collector is the
    // other way round — see [`Warm::assets`].
    let styles = warm.styles.take();
    crate::settle_warnings!(output, &produced, root, "browser")?;
    Ok((styles, warm.assets.clone(), produced, warm.modules.clone()))
}

/// Copies a target's `assets` into its output directory, and reports how many.
///
/// **A file is copied by name; a directory is copied by its contents.** So
/// `"assets": ["index.html", "public"]` puts `index.html` and everything under
/// `public/` at the root of the output — which is what makes `/styles.css` the
/// URL of `public/styles.css` without anything having to rewrite a path. A
/// directory copied *as* a directory would put it at `/public/styles.css`, and
/// every href in the project would have to know that.
///
/// This is also what makes a deployment one directory. The runtime resolves a
/// relative path against the **entry module's** directory, so a server bundle in
/// `dist/` reading `index.html` reads `dist/index.html` — not the one in the
/// source tree, which is not shipped and, on the machine that runs it, is not
/// there at all.
fn copy_assets(assets: &[String], root: &Path, into: &Path) -> Result<String, String> {
    if assets.is_empty() {
        return Ok(String::new());
    }
    let mut copied = 0usize;
    for asset in assets {
        let from = root.join(asset);
        if !from.exists() {
            return Err(format!(
                "cannot read {asset}, listed in this target's assets"
            ));
        }
        if from.is_dir() {
            copied += copy_tree(&from, into, false)?;
        } else {
            let name = from
                .file_name()
                .ok_or_else(|| format!("{asset} does not name a file"))?;
            std::fs::create_dir_all(into)
                .map_err(|e| format!("cannot create {}: {e}", into.display()))?;
            std::fs::copy(&from, into.join(name))
                .map_err(|e| format!("cannot copy {asset}: {e}"))?;
            copied += 1;
        }
    }
    Ok(format!(
        ", {copied} asset{}",
        if copied == 1 { "" } else { "s" }
    ))
}

/// The directory a page's build copies to its output root without being asked.
pub const PUBLIC_DIR: &str = "public";

/// The project's `public/`, when an HTML target copies it by convention (D296).
///
/// Not when the target's own `assets` name it or something in it: the list then
/// says what of it ships. And not when a target writes there, since an output
/// directory of that name is a build's result rather than its input.
fn public_dir(
    settings: &crate::settings::Settings,
    target: &crate::config::Target,
) -> Option<PathBuf> {
    let inside = |path: &str| {
        Path::new(path)
            .components()
            .find(|part| !matches!(part, std::path::Component::CurDir))
            .is_some_and(|part| part.as_os_str() == PUBLIC_DIR)
    };
    let written = settings.targets.iter().any(|target| match &target.output {
        crate::config::Output::File(path) | crate::config::Output::Dir(path) => inside(path),
    });
    if written || target.assets.iter().any(|asset| inside(asset)) {
        return None;
    }
    let dir = settings.source.root.join(PUBLIC_DIR);
    dir.is_dir().then_some(dir)
}

/// Whether `target` already holds this version of `source`, by size and time:
/// what spares a dev loop from copying every image on every save.
fn is_current(source: &Path, target: &Path) -> bool {
    let (Ok(source), Ok(target)) = (std::fs::metadata(source), std::fs::metadata(target)) else {
        return false;
    };
    source.len() == target.len()
        && matches!((source.modified(), target.modified()), (Ok(from), Ok(to)) if to >= from)
}

/// Copies the contents of `from` into `into`, recursively; reports the file
/// count. `only_changed` leaves a file that is already there as it is.
fn copy_tree(from: &Path, into: &Path, only_changed: bool) -> Result<usize, String> {
    std::fs::create_dir_all(into).map_err(|e| format!("cannot create {}: {e}", into.display()))?;
    let mut copied = 0usize;
    let entries =
        std::fs::read_dir(from).map_err(|e| format!("cannot read {}: {e}", from.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let target = into.join(entry.file_name());
        if path.is_dir() {
            copied += copy_tree(&path, &target, only_changed)?;
        } else {
            if !(only_changed && is_current(&path, &target)) {
                std::fs::copy(&path, &target)
                    .map_err(|e| format!("cannot copy {}: {e}", path.display()))?;
            }
            copied += 1;
        }
    }
    Ok(copied)
}

/// A build report line: stderr in the dev loop, where stdout stays the
/// program's — stdout for a one-shot build, where the report is the
/// command's result (Vite and Parcel print theirs there too).
macro_rules! report {
    ($dev_loop:expr, $($arg:tt)*) => {
        if $dev_loop {
            eprintln!($($arg)*)
        } else {
            println!($($arg)*)
        }
    };
}

/// What `esdev build` was asked to build: one entry named on the command line,
/// or the targets a project describes.
pub enum BuildRequest {
    /// `esdev build <entry>` — one bundle, configured by flags, reading the
    /// project's `jsx`, `alias` and `plugins` when there is one.
    Single(Box<EntryBuild>),
    /// `esdev build` — every target in `esdev.json`, or the one `--target` named.
    Project(Box<ProjectBuild>),
}

/// `esdev build <entry>`: the bundle the flags describe, in the project the
/// working directory is.
pub struct EntryBuild {
    pub settings: std::sync::Arc<crate::settings::Settings>,
    /// Everything but the plugins, which start when the build does.
    pub config: BuildConfig,
}

/// A build of the targets in a project's config.
pub struct ProjectBuild {
    /// The project, with the build flags already applied to its targets.
    ///
    /// Shared rather than owned because `esdev start` builds the same project
    /// once a keystroke, and re-reading the file each time would mean a build
    /// that quietly changed shape under an edit the developer had not finished.
    pub settings: std::sync::Arc<crate::settings::Settings>,
    /// The targets to build; `None` is all of them.
    pub targets: Option<Vec<String>>,
    /// Set when this build is feeding the dev loop rather than a deployment.
    pub dev: Option<Dev>,
}

/// What a dev-loop build needs to know that a release build does not.
pub struct Dev {
    /// The port esdev's own endpoint is on, so a document can be given the few
    /// lines that reload it.
    pub reload_port: u16,
    /// Whether that endpoint is also what serves the page (a `web` entry). The
    /// page then connects back to the address it was loaded from, which is the
    /// only one that is right behind a mapped port or a reverse proxy.
    pub serves_page: bool,
    /// Whether to build the browser bundle in rolldown's dev mode — modules
    /// registered with a runtime instead of scope-hoisted into one another, and
    /// `import.meta.hot` on each.
    ///
    /// On by default, and `--no-hot` turns it off. It is not free — rolldown's
    /// dev mode forces treeshaking off, so the react template's dev bundle goes
    /// from 870 KB to 1.45 MB and a rebuild costs about 20 ms more — but what it
    /// buys is the state in the page surviving a save, which is the difference
    /// between editing a form and refilling it. Both numbers are development
    /// only; nothing shipped is affected either way.
    pub hot: bool,
    /// Where this build writes, relative to the project: the dev loop's own
    /// directory (`Start::devdir`), mirroring the project's layout
    /// (`dist/server.js` becomes `.dev/dist/server.js`).
    ///
    /// A release build has no such directory — its outputs *are* the
    /// deployment — which is the whole of the difference this field makes: a
    /// save rebuilds under here, and never overwrites what `esdev build` wrote.
    pub out_dir: PathBuf,
}

/// Where a target's bundle lands.
pub fn output_path(target: &crate::config::Target) -> PathBuf {
    match &target.output {
        crate::config::Output::File(out) => PathBuf::from(out),
        crate::config::Output::Dir(dir) => {
            let stem = Path::new(&target.entry)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("bundle");
            PathBuf::from(dir).join(format!("{stem}.js"))
        }
    }
}

/// Builds what was asked for, reporting each artifact as it lands.
///
/// A project build prints per target rather than returning one summary: a build
/// of four entries takes long enough that silence until the end is silence
/// about which of them is slow, and the first failure should name the target it
/// happened in while the others are still visibly pending.
/// The files a server target wrote, where they finally are: what the dev loop
/// leaves out when it asks whether the page's own output changed (D219).
#[derive(Debug, Clone, Default)]
pub struct ServerOutput {
    /// Every file, project-root-relative as the build placed it.
    pub files: Vec<PathBuf>,
}

pub async fn run(request: BuildRequest) -> Result<Vec<ServerOutput>, String> {
    let project = match request {
        BuildRequest::Single(entry) => {
            let EntryBuild {
                settings,
                mut config,
            } = *entry;
            let verb = if config.lib { "built" } else { "bundled" };
            // The project's own plugins: an entry named on the command line is
            // still source in this project.
            let host = crate::plugins::host(&settings.source).await?;
            let site = crate::contract::Site {
                command: Some("build"),
                platform: Some(config.platform.name()),
                sourcemap: writes_maps(config.sourcemap.as_deref()),
                ..crate::contract::Site::default()
            };
            config.plugins = host
                .as_ref()
                .map(|host| host.passes(&site))
                .unwrap_or_default();
            let written = build_single(config).await?;
            let paint = crate::style::Palette::stdout();
            println!("{} {} {written}", paint.green(verb), paint.dim("→"));
            return Ok(Vec::new());
        }
        BuildRequest::Project(project) => project,
    };

    // `dev.targets` are the dev loop's: built by it, and never by a release
    // build (D224).
    let dev_loop = project.dev.is_some();
    let buildable = || {
        project
            .settings
            .targets
            .iter()
            .filter(move |t| dev_loop || !t.dev_only)
    };
    let names: Vec<&str> = buildable().map(|t| t.name.as_str()).collect();
    let selected: Vec<&crate::config::Target> = match &project.targets {
        None => buildable().collect(),
        Some(wanted) => wanted
            .iter()
            .map(|name| {
                let found = project
                    .settings
                    .targets
                    .iter()
                    .find(|target| &target.name == name);
                match found {
                    Some(target) if target.dev_only && !dev_loop => Err(format!(
                        "--target={name} is in `dev.targets`: `esdev start` builds it, and `esdev build` never does, \
                         so nothing it writes reaches a deployment.\n\n\
                         Targets: {}.",
                        names.join(", ")
                    )),
                    Some(target) => Ok(target),
                    None => Err(format!(
                        "--target={name} is not a target in this project.\n\n\
                         Targets: {}.",
                        names.join(", ")
                    )),
                }
            })
            .collect::<Result<Vec<_>, _>>()?,
    };

    // A config that configures only tests or JSX is a valid config and builds
    // nothing, so say that rather than exiting successfully having done nothing.
    if selected.is_empty() {
        return Err(format!(
            "{} names no targets, so there is nothing to build.\n\n\
             A config may carry only `test` or `jsx` — which `esdev test` reads — and \
             a project that is bundled says so with a target:\n\n  \
             \"targets\": {{ \"server\": {{ \"entry\": \"src/server.ts\", \"out\": \"dist/server.js\" }} }}",
            project.settings.source.root.join("esdev.json").display()
        ));
    }

    // Nothing is written where it is deployed until every target — and every
    // step that runs after them — has succeeded. See [`crate::staging`].
    let mut staging =
        crate::staging::Staging::new(&project.settings.source.root, project.dev.is_none())?;
    for dir in owned_dirs(&project, &selected)? {
        staging.own(dir);
    }

    match build_targets(&project, &selected, &staging).await {
        // Everything worked, so everything moves. Until this line the output on
        // disk is the last build that worked.
        Ok(servers) => staging.commit().map(|()| servers),
        // A staged build drops its temporary output here; a dev build writes
        // to its separate dev directory as it goes. Say which happened so a
        // developer knows whether that output can contain partial results.
        Err(err) => {
            let note = if project.dev.is_some() {
                "The dev output directory may contain files written before this \
                 failure. It is separate from the deployment output, which was \
                 not changed."
            } else {
                "Nothing was written: a build stages its output and moves it into \
                 place only once every target and every step has succeeded, so what \
                 is deployed is still the last build that worked."
            };
            Err(format!("{err}\n\n{note}"))
        }
    }
}

/// Builds every selected target into `staging`, then runs the steps that run
/// after a build — the order the whole file is about.
async fn build_targets(
    project: &ProjectBuild,
    selected: &[&crate::config::Target],
    staging: &crate::staging::Staging,
) -> Result<Vec<ServerOutput>, String> {
    // Started once, on the first build that needs it, and kept for the run:
    // a dev loop rebuilds on every save, and evaluating a plugin's module —
    // and whatever it initialises — per keystroke would be paying a startup
    // cost forty times a minute. A project with no `plugins` starts nothing.
    let settings = &project.settings;
    let host = crate::plugins::host(&settings.source).await?;

    // Where a target writes. A release build writes its outputs — the
    // deployment. A dev-loop build writes them mirrored under its own
    // directory, so a save never overwrites the deployment.
    let devdir: Option<&Path> = project.dev.as_ref().map(|dev| dev.out_dir.as_path());
    let place = |path: &Path| match devdir {
        Some(dev) => dev.join(path),
        None => path.to_path_buf(),
    };

    // What each target produced, for the plugins' `finish` (D153).
    let mut finished = Vec::with_capacity(selected.len());
    // And what each server target wrote, for the dev loop (D219).
    let mut servers = Vec::new();
    // And what each `"then": "run"` step wrote, relative to the project: a
    // step is part of making the build, not part of what it made.
    let mut steps: Vec<PathBuf> = Vec::new();
    for target in selected {
        // Where this build is, for the plugins to read (D148). Hot only for a
        // browser build in a hot loop: that is the one a page is running and
        // can have modules replaced in. A server bundle is restarted, and a
        // refresh scheme's per-module wrapper is pure weight in anything
        // shipped — so a plugin implementing one is told when to install it
        // rather than having to guess.
        let platform = target.runs_in();
        let site = crate::contract::Site {
            command: Some(if project.dev.is_some() {
                "start"
            } else {
                "build"
            }),
            platform: Some(platform.name()),
            target: Some(target.name.clone()),
            hot: project.dev.as_ref().is_some_and(|dev| dev.hot)
                && platform == crate::config::Platform::Browser,
            sourcemap: writes_maps(sourcemap_for(target, project.dev.is_some()).as_deref()),
        };
        let plugins = host
            .as_ref()
            .map(|host| host.passes(&site))
            .unwrap_or_default();
        // The project's `.env` and the environment first, so a `define` in the
        // file or on the command line overrides one rather than fighting it.
        // The target's own already carry the command line's, after its own.
        let mut defines = env_defines(&settings.source.root, project.dev.is_some())?;
        defines.extend(target.define.clone());
        let conditions = target.conditions.clone();

        // A document is its own kind of build: what it references is what gets
        // built, and what is written is the document pointing at the results.
        if target.is_html() {
            let crate::config::Output::Dir(dir) = &target.output else {
                return Err(format!(
                    "target \"{}\": an HTML target writes a directory",
                    target.name
                ));
            };
            let out_dir = staging.path(place(Path::new(dir)));
            // Before the build, so that a file the build also writes — the
            // document itself — is the built one.
            let mut assets = target.assets.clone();
            if let Some(public) = &public_dir(settings, target) {
                assets.push(PUBLIC_DIR.to_string());
                copy_tree(public, &out_dir, project.dev.is_some())
                    .map_err(|e| format!("target \"{}\": {e}", target.name))?;
            }
            let (written, files) = crate::html::build(
                target,
                &assets,
                &settings.source.root,
                &out_dir,
                project.dev.as_ref(),
                target.minify,
                defines,
                conditions,
                settings.alias(target.lib),
                sourcemap_for(target, project.dev.is_some()),
                &plugins,
                host.as_ref().map(|host| host.jsx()).unwrap_or_default(),
                settings.source.jsx.clone(),
                settings.source.tsconfig.clone(),
                settings.source.import_policy.as_deref(),
                settings.source.subresource_integrity,
            )
            .await
            .map_err(|e| format!("target \"{}\": {e}", target.name))?;
            copy_assets(&target.assets, &settings.source.root, &out_dir)
                .map_err(|e| format!("target \"{}\": {e}", target.name))?;
            finished.push(crate::contract::Finished {
                name: target.name.clone(),
                platform: platform.name(),
                out_dir,
                files,
            });
            let dev_loop = project.dev.is_some();
            let paint = if dev_loop {
                crate::style::Palette::stderr()
            } else {
                crate::style::Palette::stdout()
            };
            report!(
                dev_loop,
                "{} {} {}",
                paint.green("built"),
                paint.dim("→"),
                staging.reveal(&written)
            );
            continue;
        }

        // The directory the bundler writes into, which is what the listing's
        // names are relative to: an `out` file's own directory, or `outDir`.
        let placed_dir = match &target.output {
            crate::config::Output::File(out) => place(Path::new(out))
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default(),
            crate::config::Output::Dir(dir) => place(Path::new(dir)),
        };
        let (out, out_dir, written_into) = match &target.output {
            crate::config::Output::File(out) => {
                let out = staging.path(place(Path::new(out)));
                let dir = out.parent().map(Path::to_path_buf).unwrap_or_default();
                (Some(out.to_string_lossy().into_owned()), None, dir)
            }
            crate::config::Output::Dir(dir) => {
                let dir = staging.path(place(Path::new(dir)));
                (None, Some(dir.to_string_lossy().into_owned()), dir)
            }
        };
        let built = build(BuildConfig {
            jsx: settings.source.jsx.clone(),
            tsconfig: settings.source.tsconfig.clone(),
            import_policy: settings.source.import_policy.clone(),
            source: target.entry.clone(),
            out,
            out_dir,
            platform: target.platform,
            assets: target.assets.clone(),
            root: Some(settings.source.root.clone()),
            dev: project.dev.is_some(),
            // `--minify` is already on the target: a flag beats the file.
            minify: target.minify,
            conditions,
            defines,
            alias: settings.alias(target.lib),
            // A dev build maps itself, always: the whole point of the loop is
            // that what breaks is findable, and an unmapped bundle is a stack
            // trace pointing into generated code. A release build says whether
            // it wants them, since a `.map` beside a deployed bundle is a
            // decision (about size, and about what the file discloses).
            sourcemap: sourcemap_for(target, project.dev.is_some()),
            // A library target builds exactly as `--lib` does — the flags and
            // the file are two spellings of one build, and a project that can
            // be described in `esdev.json` is one whose `assets` a library
            // build can finally copy.
            lib: target.lib,
            // The names were validated when the file was parsed — anything
            // but `esm`/`cjs` is refused there, with the spellings — so this
            // cannot silently drop one.
            formats: target
                .formats
                .iter()
                .filter_map(|name| Format::parse(name))
                .collect(),
            types: target.lib && target.types,
            dts_bundle: target.dts_bundle.clone(),
            css_urls: target.css_urls,
            plugins,
        })
        .await
        .map_err(|e| format!("target \"{}\": {}", target.name, staging.reveal(&e)))?;
        if target.run_after_build {
            for output in &built.produced {
                let (crate::contract::Output::Chunk { file_name, .. }
                | crate::contract::Output::Asset { file_name }) = output;
                steps.push(placed_dir.join(file_name));
                steps.push(placed_dir.join(format!("{file_name}.map")));
            }
        }
        if platform.name() == "server" {
            // A chunk's map is written beside it whether or not the bundler
            // lists it, and it changes whenever the chunk does.
            let files = built
                .produced
                .iter()
                .flat_map(|output| {
                    let name = match output {
                        crate::contract::Output::Chunk { file_name, .. }
                        | crate::contract::Output::Asset { file_name } => file_name,
                    };
                    [
                        placed_dir.join(name),
                        placed_dir.join(format!("{name}.map")),
                    ]
                })
                .collect();
            servers.push(ServerOutput { files });
        }
        finished.push(crate::contract::Finished {
            name: target.name.clone(),
            platform: platform.name(),
            out_dir: written_into,
            files: built.produced,
        });
        let written = built.report;
        let dev_loop = project.dev.is_some();
        let paint = if dev_loop {
            crate::style::Palette::stderr()
        } else {
            crate::style::Palette::stdout()
        };
        // The same word the flags produce for the same build: a library is
        // *built*, an application is *bundled*, and a project that says which it
        // is should not read differently from the command line that says it.
        let verb = if target.lib { "built" } else { "bundled" };
        report!(
            dev_loop,
            "{} {} {}",
            paint.green(verb),
            paint.dim("→"),
            staging.reveal(&written)
        );
        // The release build, where the package is: a dev loop's output is
        // mirrored elsewhere and published by nobody.
        if target.lib
            && !dev_loop
            && let crate::config::Output::Dir(dir) = &target.output
        {
            warn_unexported_styles(&settings.source.root, Path::new(dir), &built.styles);
        }
    }

    // Every bundle exists before any of them runs. A prerender step renders the
    // pages of a site that the *browser* bundle is referenced from, so ordering
    // it after the whole build is the difference between generating HTML that
    // points at a file and HTML that points at one that does not exist yet.
    for target in selected.iter().filter(|target| target.run_after_build) {
        let output = staging.path(place(&output_path(target)));
        run_output(&settings.source.root, &output)
            .await
            .map_err(|e| format!("target \"{}\": {}", target.name, staging.reveal(&e)))?;
        let dev_loop = project.dev.is_some();
        let paint = if dev_loop {
            crate::style::Palette::stderr()
        } else {
            crate::style::Palette::stdout()
        };
        report!(
            dev_loop,
            "{} {} {}",
            paint.green("ran"),
            paint.dim("→"),
            paint.cyan(staging.reveal(&output.to_string_lossy()))
        );
    }

    // Last, with everything in staging and nothing yet in place (D153). A
    // release build only: the dev loop's output is not the deployment.
    if project.dev.is_none()
        && let Some(host) = &host
    {
        let site = crate::contract::Site {
            command: Some("build"),
            sourcemap: selected
                .iter()
                .any(|target| writes_maps(sourcemap_for(target, false).as_deref())),
            ..crate::contract::Site::default()
        };
        finish(&host.passes(&site), &finished, &settings.source.root)
            .await
            .map_err(|e| staging.reveal(&e))?;
    }
    // A step's own bundle is a tool the build ran, not a file it made: a
    // prerender script written into `dist` would be deployed beside the pages
    // it rendered — the whole server-side render, source maps and all, on a
    // public static host. What the step wrote stays; the step goes, once
    // `finish` has seen the build whole. A release build only: the dev loop's
    // output is not deployed, and `dev.run` may be running it.
    if project.dev.is_none() {
        remove_steps(&steps, staging, &settings.source.root)?;
    }
    Ok(servers)
}

/// Removes the bundles of the build's `"then": "run"` steps from `staging`,
/// and the copy a build before this one left in place, and any directory of
/// staging that held nothing else.
fn remove_steps(
    steps: &[PathBuf],
    staging: &crate::staging::Staging,
    root: &Path,
) -> Result<(), String> {
    for step in steps {
        for base in [staging.path(""), root.to_path_buf()] {
            let path = base.join(step);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("cannot remove {}: {e}", path.display())),
            }
            // Empty now, a directory only the step wrote into goes with it —
            // up to, never including, the base. `remove_dir` refuses one that
            // still holds anything.
            let mut dir = path.parent().map(Path::to_path_buf);
            while let Some(at) = dir {
                if at == base || !at.starts_with(&base) || std::fs::remove_dir(&at).is_err() {
                    break;
                }
                dir = at.parent().map(Path::to_path_buf);
            }
        }
    }
    Ok(())
}

/// Calls every plugin's `finish`: `pre`, then unordered, then `post`, each
/// after the one before it has written what it writes.
async fn finish(
    passes: &[std::sync::Arc<dyn crate::contract::Pass>],
    targets: &[crate::contract::Finished],
    root: &Path,
) -> Result<(), String> {
    use crate::contract::{Hook, Order};
    let mut declared: Vec<_> = passes
        .iter()
        .filter_map(|pass| Some((pass, pass.hooks().get(Hook::Finish)?.order)))
        .collect();
    declared.sort_by_key(|(_, order)| match order {
        Order::Pre => 0,
        Order::Normal => 1,
        Order::Post => 2,
    });
    let ctx = crate::unbundled::finish_context(root);
    for (pass, _) in declared {
        pass.finish(targets, &ctx)
            .await
            .map_err(|e| format!("[plugin {}] finish\n{e}", pass.name()))?;
    }
    Ok(())
}

/// Builds one entry — or one library — named on the command line.
///
/// Staged like a project build, for the same reason and with one difference:
/// what it writes is one file (plus whatever chunks that file's dynamic imports
/// produce) in a directory the build does not own, so the staged output is moved
/// *into* that directory rather than replacing it. `--lib` is the exception —
/// a library's output tree is the build's, and a stale module left in it is a
/// module the package publishes.
async fn build_single(mut config: BuildConfig) -> Result<String, String> {
    let root = match &config.root {
        Some(root) => root.clone(),
        None => {
            std::env::current_dir().map_err(|e| format!("cannot read working directory: {e}"))?
        }
    };
    // Before anything is staged: a missing entry is missing, whatever its
    // suffix — and a document is not a module. An HTML entry is built from an
    // esdev.json target, where the output directory it needs is described, so
    // naming one here is refused with where it belongs rather than fed to the
    // module bundler, whose JSX parse error is three steps from the cause.
    if !root.join(&config.source).exists() {
        return Err(format!("cannot read {}", config.source));
    }
    if crate::config::is_html_entry(&config.source) {
        return Err(format!(
            "{} is a document, and `esdev build <entry>` bundles a module.\n\n\
             An HTML entry is built from an {file} target, where the output \
             directory it needs is described:\n\n\
             \x20   {{ \"targets\": {{ \"web\": {{ \"entry\": \"index.html\", \"outDir\": \"dist\" }} }} }}\n\n\
             `esdev build` with no entry builds what the project describes.",
            config.source,
            file = crate::config::FILE_NAME,
        ));
    }
    let mut staging = crate::staging::Staging::new(&root, true)?;
    // Where a library lands once staging commits, for the `exports` check.
    let mut library = None;

    if config.lib {
        let out = PathBuf::from(config.out.clone().unwrap_or_else(|| "dist".to_string()));
        library = Some(out.clone());
        // Against the real directory: what the refusals are about is the
        // directory that is going to be replaced, not the one being written now.
        guard_replacement(&root.join(&out), &root.join(&config.source))?;
        staging.own(out.clone());
        config.out = Some(staging.path(&out).to_string_lossy().into_owned());
    } else if let Some(dir) = config.out_dir.clone() {
        config.out_dir = Some(staging.path(dir).to_string_lossy().into_owned());
    } else {
        let out = config.out.as_ref().map_or_else(
            || {
                if Path::new(&config.source)
                    .extension()
                    .is_some_and(|extension| extension == CSS_EXTENSION)
                {
                    default_stylesheet_out(&config.source)
                } else {
                    default_out(&config.source)
                }
            },
            PathBuf::from,
        );
        config.out = Some(staging.path(out).to_string_lossy().into_owned());
    }

    let built = build(config).await.map_err(|e| staging.reveal(&e))?;
    let written = staging.reveal(&built.report);
    staging.commit()?;
    if let Some(out) = library {
        warn_unexported_styles(&root, &out, &built.styles);
    }
    Ok(written)
}

/// Runs a built artifact as the next step of the build.
///
/// **In a child process, not in this one.** The same call `esdev test` makes and
/// for the same reason: the step is somebody's program, and a program that
/// wedges, exhausts its heap or calls `exit()` should take only itself down —
/// not the build, and not the three artifacts already written. It runs under
/// `esdev` with the ordinary developer-machine grant, because writing a
/// directory of HTML is the entire point of the step.
async fn run_output(root: &Path, output: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find the esdev binary: {e}"))?;
    let status = tokio::process::Command::new(exe)
        .arg(output)
        .current_dir(root)
        .status()
        .await
        .map_err(|e| format!("cannot run {}: {e}", output.display()))?;
    if status.success() {
        return Ok(());
    }
    Err(format!(
        "{} exited {}",
        output.display(),
        status
            .code()
            .map_or_else(|| "on a signal".to_string(), |code| code.to_string())
    ))
}

/// Links every declaration reachable from `entry` into one file, and reports
/// where it went.
///
/// The output is named after the entry, so `src/index.ts` becomes
/// `dist/index.d.ts` — the path a package's `types` field already points at,
/// and the same one the per-module build would have written for that module.
fn bundle_declarations(
    entry: &str,
    modules: &[PathBuf],
    out_dir: &Path,
    root: &Path,
    formats: &[Format],
) -> Result<Vec<String>, String> {
    let entry_path = Path::new(entry);
    if !entry_path.is_file() {
        return Err(format!(
            "--dts-bundle={entry} does not name a file.\n\n\
             One declaration file is built from one entry — the module a consumer \
             importing your package arrives at."
        ));
    }
    let stem = entry_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("index");

    let mut written = Vec::new();
    for format in formats {
        // Generated per format for the same reason the per-module declarations
        // are: a linked declaration still imports the packages it did not
        // inline, and the `.d.cts` has to point at the CommonJS half of them.
        // Every *local* specifier is gone by then — that is what linking is —
        // so the two files usually differ in nothing, and where they differ it
        // is the difference that matters.
        let generated = crate::declarations::generate(modules, root, *format)?;
        let text = crate::dts::bundle(entry_path, &generated)?;
        let target = out_dir.join(format!("{stem}.{}", format.declaration_extension()));
        std::fs::write(&target, text)
            .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
        written.push(target.display().to_string());
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stylesheet_url_naming_a_local_file_is_rewritten_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("esdev-css-urls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("img")).unwrap();
        std::fs::write(dir.join("img/bg.png"), "png").unwrap();
        std::fs::write(dir.join("font.woff2"), "woff").unwrap();
        let css = "@import url(\"./theme.css\");\n\
                   .a{background:url(./img/bg.png)}\n\
                   .b{background:URL( 'img/bg.png' )}\n\
                   .c{background:url(data:image/gif;base64,R0)}\n\
                   .d{background:url(https://x.test/y.png) url(/r.png) url(#f) url(./none.png)}\n\
                   @font-face{src:url(\"font.woff2?#iefix\")}\n";
        let copied = rewrite_urls(css, &dir, |file| {
            Ok(format!(
                "NEW/{}",
                file.file_name().unwrap().to_string_lossy()
            ))
        })
        .unwrap();
        assert_eq!(
            copied,
            "@import url(\"./theme.css\");\n\
             .a{background:url(\"NEW/bg.png\")}\n\
             .b{background:url(\"NEW/bg.png\")}\n\
             .c{background:url(data:image/gif;base64,R0)}\n\
             .d{background:url(https://x.test/y.png) url(/r.png) url(#f) url(./none.png)}\n\
             @font-face{src:url(\"NEW/font.woff2?#iefix\")}\n"
        );
        // An inlined URL has no file to put a query to.
        let inlined = rewrite_urls(".f{src:url(font.woff2?#iefix)}", &dir, |_| {
            Ok("data:font/woff2;base64,AA".to_string())
        })
        .unwrap();
        assert_eq!(inlined, ".f{src:url(\"data:font/woff2;base64,AA\")}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_exports_target_reaches_a_file_exactly_by_pattern_or_by_folder() {
        assert!(exported("./dist/button.css", "./dist/button.css"));
        assert!(!exported("./dist/index.js", "./dist/button.css"));
        assert!(exported("./dist/*.css", "./dist/parts/card.css"));
        assert!(exported("./dist/*", "./dist/button.css"));
        assert!(!exported("./dist/*.js", "./dist/button.css"));
        assert!(exported("./dist/", "./dist/button.css"));
        assert!(!exported("./lib/", "./dist/button.css"));
    }

    #[test]
    fn every_shape_of_exports_yields_its_targets() {
        let exports = serde_json::json!({
            ".": { "import": "./dist/index.js", "require": "./dist/index.cjs" },
            "./styles": ["./dist/styles.css", "./fallback.css"],
            "./*.css": "./dist/*.css",
            "./private": null,
        });
        let mut targets = Vec::new();
        export_targets(&exports, &mut targets);
        targets.sort();
        assert_eq!(
            targets,
            [
                "./dist/*.css",
                "./dist/index.cjs",
                "./dist/index.js",
                "./dist/styles.css",
                "./fallback.css"
            ]
        );
        let mut sugar = Vec::new();
        export_targets(&serde_json::json!("./dist/index.js"), &mut sugar);
        assert_eq!(sugar, ["./dist/index.js"]);
    }

    #[test]
    fn the_output_defaults_to_dist_beside_the_entry_name() {
        assert_eq!(default_out("server.mjs"), PathBuf::from("dist/server.js"));
        assert_eq!(default_out("src/app.ts"), PathBuf::from("dist/app.js"));
    }

    /// A directory of its own per test: these write and delete things.
    fn clean_fixture(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("esdev_clean_{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).expect("create src");
        std::fs::create_dir_all(dir.join("dist")).expect("create dist");
        std::fs::write(dir.join("src/index.ts"), "export const x: number = 1;").expect("write");
        dir
    }

    /// An ordinary output directory is allowed, and — the half that changed
    /// when staging arrived — is still there when the guard returns. Nothing is
    /// deleted until the staged build is ready to take its place.
    #[test]
    fn guarding_an_output_directory_deletes_nothing() {
        let dir = clean_fixture("ok");
        std::fs::write(dir.join("dist/stale.js"), "still here for now").expect("write");

        guard_replacement(&dir.join("dist"), &dir.join("src")).expect("guard");
        assert!(dir.join("dist/stale.js").exists(), "the guard deleted it");
        assert!(dir.join("src/index.ts").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Nothing there is not an error — the first build of a project has no
    /// output directory yet.
    #[test]
    fn guarding_a_directory_that_is_not_there_is_fine() {
        let dir = clean_fixture("absent");
        guard_replacement(&dir.join("nowhere"), &dir.join("src")).expect("guard");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The refusal that matters: `--out=src` differs from `--out=dist` by one
    /// keystroke, and would replace the library rather than build it.
    #[test]
    fn guarding_refuses_anything_holding_the_source() {
        let dir = clean_fixture("source");

        let onto_itself =
            guard_replacement(&dir.join("src"), &dir.join("src")).expect_err("refused");
        assert!(onto_itself.contains("holds the source"), "{onto_itself}");

        // …and the parent of the source, which takes it with everything else.
        let onto_parent = guard_replacement(&dir, &dir.join("src")).expect_err("refused");
        assert!(onto_parent.contains("holds the source"), "{onto_parent}");

        assert!(dir.join("src/index.ts").exists(), "the source was deleted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn guarding_refuses_a_path_that_is_a_file() {
        let dir = clean_fixture("file");
        std::fs::write(dir.join("bundle.js"), "x").expect("write");

        let err = guard_replacement(&dir.join("bundle.js"), &dir.join("src")).expect_err("refused");
        assert!(err.contains("is a file"), "{err}");
        assert!(dir.join("bundle.js").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A document named on the command line is refused with where it belongs,
    /// not fed to the module bundler: its JSX parse error names the file and
    /// nothing more. Refused before anything is staged, so there is no output
    /// directory left behind to explain.
    #[tokio::test]
    async fn a_document_entry_is_refused_with_a_pointer_to_targets() {
        let dir = clean_fixture("html");
        std::fs::write(dir.join("index.html"), "<!DOCTYPE html>").expect("write");

        let config = BuildConfig {
            jsx: crate::transform::JsxSettings::default(),
            tsconfig: None,
            import_policy: None,
            source: "index.html".to_string(),
            out: None,
            out_dir: None,
            platform: crate::config::Platform::Server,
            assets: Vec::new(),
            root: Some(dir.clone()),
            dev: false,
            minify: false,
            conditions: Vec::new(),
            defines: Vec::new(),
            sourcemap: None,
            alias: Vec::new(),
            lib: false,
            formats: Vec::new(),
            types: true,
            dts_bundle: None,
            css_urls: crate::config::CssUrls::default(),
            plugins: Vec::new(),
        };
        let err = build_single(config).await.expect_err("refused");
        assert!(err.contains("is a document"), "{err}");
        assert!(err.contains(crate::config::FILE_NAME), "{err}");
        assert!(
            dir.read_dir().expect("read").count() == 3,
            "the refusal staged something: {:?}",
            dir.read_dir().expect("read").collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
