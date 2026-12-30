//! A build's options, and the one place they become the bundler's.
//!
//! Everything in this binary that bundles — the `build` subcommand, the client
//! bundle it emits for a browser, and `runtime:build` in guest JS — describes
//! its build in the types here, and this module is the only thing that turns
//! that description into rolldown's. That is not tidiness: it is the fix for a
//! specific class of bug this project has now shipped twice.
//!
//! Both times, two paths that were supposed to be the same bundler translated
//! their own options and disagreed. `runtime:build` did not install the CSS
//! Modules pass the subcommand installs, so one project produced scoped class
//! names one way and unscoped ones the other. Then it asserted no `exports`
//! conditions and no main fields, so the same entry resolved to a package's
//! `node:` build one way and its Web build the other, and a package predating
//! `exports` did not resolve at all.
//!
//! Neither failed at build time. Both were found by reading the two
//! translations side by side and noticing they had drifted — which is not a way
//! of finding bugs, it is a way of finding the ones you happen to look for. A
//! second translation cannot drift from the first if there is no second
//! translation.
//!
//! What stays out of here is **policy**: which conditions a target asserts
//! lives in [`crate::resolve`], and what a `--lib` build externalises is the
//! subcommand's business. This module knows how to say things, not what to say.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use rolldown::{
    BundlerOptions, InputItem, IsExternal, OutputExports, OutputFormat, Platform, RawMinifyOptions,
    ResolveOptions, SourceMapType, TreeshakeOptions,
};
use rolldown_common::CodeSplittingMode;

use crate::resolve::Target;

/// A predicate deciding what to leave unbundled, one specifier at a time.
///
/// Async because one implementation of it lives in the guest isolate and
/// answering means a round trip; the subcommand's own is a string comparison
/// that happens to be spelled as a future.
pub type ExternalFn = Arc<
    dyn Fn(&str, Option<&str>, bool) -> Pin<Box<dyn Future<Output = anyhow::Result<bool>> + Send>>
        + Send
        + Sync,
>;

/// Where a warning ends up. The subcommand prints; `runtime:build` collects
/// them into the result it hands back to the program that asked for the build.
pub type LogSink = Arc<dyn Fn(String) + Send + Sync>;

/// The subcommand's sink: each warning printed to stderr as the build runs,
/// once per run — a dev loop's held bundler reports the same warning every
/// rebuild, and a warning repeated forty times a minute is one nobody reads.
///
/// Not an unresolved import, which fails the build ([`crate::unresolved`]).
pub fn printed() -> LogSink {
    Arc::new(warn)
}

/// Prints one warning, unless this run has printed it already. What a plugin
/// says (the bundler's log) and what the bundler found (its output's warnings)
/// arrive by two routes, and may say the same thing.
pub fn warn(message: String) {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    let first = SEEN
        .get_or_init(Default::default)
        .lock()
        .map_or(true, |mut seen| seen.insert(message.clone()));
    if first {
        eprintln!(
            "{} {}",
            crate::style::Palette::stderr().bold("warning:"),
            message.trim_end()
        );
    }
}

/// What a plugin says through `ctx.warn()`, `ctx.info()` and `ctx.debug()`,
/// printed the same way whichever command ran it.
///
/// **Warn and info are shown; debug is not** — rollup's default level. A
/// warning is a warning, deduplicated like the bundler's own. An info line is
/// something the plugin chose to say, and dropping it in one command while
/// printing it in another made the same plugin look different under
/// `esdev build` and `esdev test`.
pub fn plugin_log(level: &str, plugin: Option<&str>, message: &str) {
    let line = match plugin {
        Some(plugin) if !plugin.is_empty() => format!("{plugin}: {message}"),
        _ => message.to_string(),
    };
    match level {
        "debug" => {}
        "info" => eprintln!(
            "{} {}",
            crate::style::Palette::stderr().bold("info:"),
            line.trim_end()
        ),
        _ => warn(line),
    }
}

/// One thing that went wrong in a build, **with where it went wrong**.
///
/// A build error used to be a string: the module id, a colon, and the summary.
/// That is enough to open the right file and nothing more — an editor overlay
/// could name the file and then had to stop, and the reader went looking for
/// "Unexpected token" by eye in a bundle of four hundred modules.
///
/// The bundler knows the rest and always did: it renders a code frame for its
/// own terminal output and computes the line and column for its napi bindings.
/// Both are read here and carried through, so an overlay can point at the
/// character and a terminal can print the excerpt.
#[derive(Clone, Debug)]
pub struct Failure {
    /// The summary — what went wrong, without the module or the excerpt.
    pub message: String,
    /// The module it happened in, when the diagnostic names one.
    pub id: Option<String>,
    /// The plugin that reported it, for a failure that came from one.
    pub plugin: Option<String>,
    /// The bundler's own classification (`PARSE_ERROR`, `UNRESOLVED_IMPORT`, …).
    pub kind: String,
    /// 1-based.
    pub line: Option<u32>,
    /// 0-based, in UTF-16 code units — the unit an editor counts in.
    pub column: Option<u32>,
    /// The rendered excerpt: the offending line, with the span underlined.
    /// Uncoloured, because it travels to a browser overlay as often as to a
    /// terminal.
    pub frame: Option<String>,
}

impl Failure {
    /// The one-line form: the module, then the summary. What a build error has
    /// always printed as, kept so a caller that only wants a line still has one.
    pub fn line_summary(&self) -> String {
        match &self.id {
            Some(id) => format!("{id}: {}", self.message),
            None => self.message.clone(),
        }
    }

    /// The whole of it, for a terminal: the summary line, then the frame under
    /// it. The frame already names the file and the position, which is why it
    /// replaces the summary line rather than following it.
    ///
    /// A failure with no frame and a plugin behind it is prefixed with the
    /// plugin's name. Which one refused is the first thing a reader wants when
    /// a build stops on something no compiler of ours wrote, and a diagnostic
    /// with a frame does not need it — the frame names the file already.
    pub fn report(&self) -> String {
        match (&self.frame, &self.plugin) {
            (Some(frame), _) if !frame.trim().is_empty() => {
                // **The frame does not always carry the message.** For a
                // diagnostic the backend raised itself it does — the summary
                // line is the first line of the frame — but when a *plugin*
                // refused a module, what the backend renders is "plugin `x`
                // threw an error" and the plugin's own explanation is only in
                // the message. Printing the frame alone there loses the half
                // that says what to do about it.
                let message = self.message.trim();
                if message.is_empty() || frame.contains(message) {
                    frame.clone()
                } else {
                    format!("{}\n{message}", frame.trim_end())
                }
            }
            (_, Some(plugin)) => format!("[{plugin}] {}", self.line_summary()),
            _ => self.line_summary(),
        }
    }
}

/// Every failure in one of the bundler's batches, with its location.
///
/// A macro rather than a function because the diagnostic type belongs to a
/// crate this one does not depend on directly — it arrives through rolldown,
/// and naming it would mean declaring a dependency to write one signature. The
/// same reason, and the same shape, as the `reported!` this replaces.
#[macro_export]
macro_rules! failures {
    ($error:expr) => {{
        {
            $error
                .into_vec()
                .into_iter()
                .map(|diagnostic| {
                    let id = diagnostic.id();
                    let plugin = diagnostic.plugin();
                    let kind = diagnostic.kind().to_string();
                    let message = diagnostic.to_string();
                    // `to_diagnostic` is what the bundler renders its own
                    // terminal output from: the labelled span, the source line
                    // it points into, and the help text under it.
                    let rendered = diagnostic.to_diagnostic();
                    let at = rendered.get_primary_location();
                    let frame = rendered.convert_to_string(false);
                    let mut failure = $crate::bundler::Failure {
                        message,
                        id,
                        plugin,
                        kind,
                        line: at
                            .as_ref()
                            .and_then(|(_, line, _, _)| u32::try_from(*line).ok()),
                        column: at
                            .as_ref()
                            .and_then(|(_, _, column, _)| u32::try_from(*column).ok()),
                        frame: (!frame.trim().is_empty()).then_some(frame),
                    };
                    // A failure a *pass* reported arrives with the plugin and
                    // the module wrapped into its message, because the backend
                    // carries neither. This is where they come back off.
                    $crate::adapter::attribute(&mut failure);
                    failure
                })
                .collect::<Vec<$crate::bundler::Failure>>()
        }
    }};
}

/// Every failure in a batch, as the one string a caller that wants one prints.
pub fn report(failures: &[Failure]) -> String {
    failures
        .iter()
        .map(Failure::report)
        .collect::<Vec<_>>()
        .join("\n")
}

/// What `external` was.
#[derive(Clone)]
pub enum External {
    /// Exactly these specifiers.
    List(Vec<String>),
    /// A predicate rather than a list, which is not a nicety: a dev server
    /// externalises `/__route/*` — a shape, not a set.
    Predicate(ExternalFn),
}

impl External {
    /// A predicate that answers without waiting for anything, which is what
    /// every caller inside this binary has.
    pub fn when(
        decide: impl Fn(&str, Option<&str>, bool) -> bool + Send + Sync + 'static,
    ) -> External {
        External::Predicate(Arc::new(move |specifier, importer, resolved| {
            let answer = decide(specifier, importer, resolved);
            Box::pin(async move { Ok(answer) })
        }))
    }
}

/// Everything a build was asked for, in a form that can cross a thread.
#[derive(Default)]
pub struct Options {
    pub cwd: Option<PathBuf>,
    /// Entries, as `(name, import)`. A name is what the chunk is called; most
    /// callers pass one nameless entry.
    pub input: Vec<(Option<String>, String)>,
    pub external: Option<External>,
    /// Where the output runs. Decides the `exports` conditions and main fields
    /// asserted, through [`crate::resolve`].
    pub platform: Target,
    /// Conditions **added** to the ones the target asserts.
    pub conditions: Vec<String>,
    /// Main fields **replacing** the target's, when non-empty.
    pub main_fields: Vec<String>,
    /// `find` → the replacements tried in order.
    pub alias: Vec<(String, Vec<String>)>,
    pub extensions: Vec<String>,
    pub define: Vec<(String, String)>,
    pub minify: bool,
    pub treeshake: Option<bool>,
    /// The dev-mode transport to compile in, when this build is feeding a hot
    /// dev loop. `Some` turns rolldown's HMR codegen on: modules are registered
    /// with a runtime instead of being scope-hoisted into one another, and
    /// `import.meta.hot` exists. The string is the *transport half* of the
    /// client runtime — rolldown injects the graph walk and expects a Rust
    /// consumer to supply the part that talks to a server.
    ///
    /// It costs a bundle that is not the one a release build produces, which is
    /// why it is `None` everywhere except the dev loop.
    pub hmr_runtime: Option<String>,
    /// What the compiler's JSX pass is asked to do, by the plugins on this
    /// build ([`crate::contract::Jsx`]).
    ///
    /// The one thing a plugin cannot do for itself: the JSX pass runs inside
    /// the bundler, and finding the components a refresh scheme has to register
    /// needs the syntax tree the compiler already has. What the registrations
    /// *mean* is the plugin's own business — the per-module wrapper it writes,
    /// and the runtime the app boots.
    pub jsx: crate::contract::Jsx,
    /// How the project's JSX compiles, so a bundle and a test agree about what
    /// `<div/>` means.
    pub jsx_settings: crate::transform::JsxSettings,
    /// The tsconfig to read `paths` from, when the resolver's own search would
    /// find none: a JavaScript project's `jsconfig.json`
    /// ([`crate::settings::Source::tsconfig`]).
    pub tsconfig: Option<PathBuf>,
    /// One file out per module in, rather than one chunk per entry — what a
    /// published library needs, so that a subpath in an `exports` map names a
    /// real file.
    pub preserve_modules: Option<bool>,
    pub preserve_modules_root: Option<String>,
    pub output: OutputOptions,
}

/// The half of the options that describes what comes *out*, which
/// `generate()`/`write()` may override per call.
#[derive(Clone, Default)]
pub struct OutputOptions {
    pub format: Option<String>,
    /// How a non-ESM format assigns what a module exports: `named`, `default`,
    /// `none`, or the bundler's own `auto`.
    ///
    /// Only `cjs` and `iife` have anything to decide here — an ES module states
    /// its exports and there is no object to put them on. `auto` picks per
    /// chunk, and a module with a default export *and* named ones is the case
    /// it cannot pick: it assigns both and warns, because `require(…)` then
    /// hands back the namespace rather than the default. `named` is that same
    /// output without the warning, and it is what a `.d.cts` describes.
    pub exports: Option<String>,
    pub dir: Option<String>,
    pub file: Option<String>,
    pub entry_filenames: Option<String>,
    pub chunk_filenames: Option<String>,
    pub asset_filenames: Option<String>,
    /// `false` puts everything reachable in one chunk, dynamic `import()`
    /// included — the setting a dev server that serves chunks from memory needs
    /// when it is building one route at a time.
    pub code_splitting: Option<bool>,
    pub sourcemap: Option<String>,
    pub banner: Option<String>,
    pub footer: Option<String>,
}

impl OutputOptions {
    /// Fields the caller set here win; the rest stay as `build()` left them.
    pub fn over(self, base: &OutputOptions) -> OutputOptions {
        OutputOptions {
            format: self.format.or_else(|| base.format.clone()),
            exports: self.exports.or_else(|| base.exports.clone()),
            dir: self.dir.or_else(|| base.dir.clone()),
            file: self.file.or_else(|| base.file.clone()),
            entry_filenames: self
                .entry_filenames
                .or_else(|| base.entry_filenames.clone()),
            chunk_filenames: self
                .chunk_filenames
                .or_else(|| base.chunk_filenames.clone()),
            asset_filenames: self
                .asset_filenames
                .or_else(|| base.asset_filenames.clone()),
            code_splitting: self.code_splitting.or(base.code_splitting),
            sourcemap: self.sourcemap.or_else(|| base.sourcemap.clone()),
            banner: self.banner.or_else(|| base.banner.clone()),
            footer: self.footer.or_else(|| base.footer.clone()),
        }
    }
}

/// The bundler's JSX options: the project's settings, plus the registrations a
/// refresh scheme asked for. `None` when neither has anything to say, which
/// leaves the default path exactly as it was.
fn jsx_transform(
    settings: &crate::transform::JsxSettings,
    refresh: bool,
) -> Option<rolldown_common::BundlerTransformOptions> {
    if settings == &crate::transform::JsxSettings::default() && !refresh {
        return None;
    }
    let mut jsx = rolldown_common::JsxOptions {
        development: settings.development.then_some(true),
        refresh: refresh.then_some(rolldown_common::Either::Left(true)),
        ..rolldown_common::JsxOptions::default()
    };
    match settings.function.as_ref() {
        Some(crate::transform::JsxFunction::Imported { source }) => {
            jsx.runtime = Some("automatic".to_string());
            jsx.import_source = Some(source.clone());
        }
        Some(crate::transform::JsxFunction::InScope { factory, fragment }) => {
            jsx.runtime = Some("classic".to_string());
            jsx.pragma = Some(factory.clone());
            jsx.pragma_frag = fragment.clone();
        }
        // Nothing has said, so nothing is configured here either: a module that
        // contains JSX is refused before the bundler compiles it.
        None => {}
    }
    Some(rolldown_common::BundlerTransformOptions {
        jsx: Some(rolldown_common::Either::Right(jsx)),
        ..rolldown_common::BundlerTransformOptions::default()
    })
}

/// One `sources` entry, resolved against the map that carries it.
///
/// `.` and `..` are folded rather than left in the path: `dist/../src/app.ts`
/// is the same file as `src/app.ts` and only one of them is a name a person
/// wants to read in a stack trace. Nothing is canonicalized — a symlinked source
/// directory should keep the name the developer knows it by, and the file may
/// not even be there any more when the map is read.
fn absolute_source(source: &str, map: &str) -> String {
    let source = PathBuf::from(source);
    if source.is_absolute() {
        return source.to_string_lossy().into_owned();
    }
    let mut resolved = PathBuf::from(map)
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf);
    for part in source.components() {
        match part {
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            std::path::Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    resolved.to_string_lossy().into_owned()
}

/// One `sources` entry as it is published: **relative to where the map will
/// finally sit**, `/`-separated.
///
/// Relative because that is what the source map format resolves against, and
/// because an absolute path names the machine the build ran on: every deployed
/// `.map`, and every stack trace remapped through one, would carry the CI
/// runner's home directory (D141). Relative to the *final* location because a
/// build writes into a staging directory and moves out of it (D78): the map is
/// written inside `.esdev-build-*`, and the one component with that prefix is
/// dropped to find where it is going. A path relative to the staging directory
/// would be wrong a moment after it was written.
///
/// A source that cannot be reached relatively — another drive on Windows —
/// stays absolute rather than being made up.
fn published_source(source: &str, map: &str) -> String {
    let absolute = PathBuf::from(absolute_source(source, map));
    let home: PathBuf = Path::new(map)
        .parent()
        .map(|dir| {
            dir.components()
                .filter(|part| {
                    !part
                        .as_os_str()
                        .to_string_lossy()
                        .starts_with(crate::staging::PREFIX)
                })
                .collect()
        })
        .unwrap_or_default();
    es_runtime_default_providers::path::to_slash(relative_to(&home, &absolute).unwrap_or(absolute))
}

/// `to` as a path from the directory `from`, or `None` when the two share no
/// root to climb to.
pub(crate) fn relative_to(from: &Path, to: &Path) -> Option<PathBuf> {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    if common == 0 {
        return None;
    }
    let mut out = PathBuf::new();
    for _ in common..from.len() {
        out.push("..");
    }
    for part in &to[common..] {
        out.push(part);
    }
    Some(out)
}

/// A bundler for `options`, running `plugins` — the one way this binary makes
/// one, so every bundle resolves a specifier by the same rules (D196). Ahead
/// of `plugins` is the build's alias ([`crate::alias::Rewrite`]).
pub fn builder(
    options: &Options,
    output: OutputOptions,
    on_log: Option<LogSink>,
    plugins: Vec<rolldown::plugin::__inner::SharedPluginable>,
) -> Result<rolldown::BundlerBuilder, String> {
    let translated = translate(options, output, on_log)?;
    let mut all: Vec<rolldown::plugin::__inner::SharedPluginable> =
        Vec::with_capacity(plugins.len() + 1);
    if !options.alias.is_empty() {
        all.push(rolldown::plugin::Pluginable::new_shared(
            crate::alias::Rewrite::new(options.alias.clone()),
        ));
    }
    all.extend(plugins);
    Ok(rolldown::BundlerBuilder::default()
        .with_options(translated)
        .with_plugins(all))
}

/// Which `tsconfig.json` decides `paths` and `baseUrl` for a build.
///
/// A named one (a JavaScript project's `jsconfig.json`) is used as named. A
/// project with a `tsconfig.json` at its root has its files find their own,
/// as TypeScript does — the root's, or one nested inside the project, both
/// found before anything above it. A project with none at its root has none
/// searched for: the next `tsconfig.json` up the tree belongs to whatever
/// encloses the project — a monorepo's, mapping its packages to their source —
/// and applying its `paths` reroutes the project's imports to code it never
/// installed, so one package loads twice (DECISIONS D222).
fn project_tsconfig(
    named: Option<&Path>,
    root: Option<&Path>,
) -> Option<rolldown_common::TsConfig> {
    match (named, root) {
        (Some(path), _) => Some(rolldown_common::TsConfig::Manual(path.to_path_buf())),
        (None, Some(root)) if !root.join("tsconfig.json").is_file() => {
            Some(rolldown_common::TsConfig::Auto(false))
        }
        (None, _) => None,
    }
}

/// An entry as the bundler reads it. A path into a folder whose name starts with
/// a dot (`.dev/app.js`) is one it takes for a relative specifier and cannot
/// find; no package name starts with a dot, so nothing else can be meant.
pub fn entry(import: &str) -> String {
    let relative = import.starts_with("./") || import.starts_with("../");
    if import.starts_with('.') && !relative && import != "." && import != ".." {
        format!("./{import}")
    } else {
        import.to_string()
    }
}

/// Translates a build into the bundler's own options. The only such
/// translation in this binary, deliberately; [`builder`] is what uses it.
pub fn translate(
    options: &Options,
    output: OutputOptions,
    on_log: Option<LogSink>,
) -> Result<BundlerOptions, String> {
    let input: Vec<InputItem> = options
        .input
        .iter()
        .map(|(name, import)| InputItem {
            name: name.clone(),
            import: entry(import),
        })
        .collect();
    if input.is_empty() {
        return Err("build: input is required".to_string());
    }

    let target = options.platform;
    let resolve = ResolveOptions {
        condition_names: Some(crate::resolve::conditions(
            target,
            options.conditions.clone(),
        )),
        // Naming them replaces ours; there is one ordered list and a caller who
        // wrote one means it.
        main_fields: if options.main_fields.is_empty() {
            crate::resolve::main_fields(target)
        } else {
            Some(options.main_fields.clone())
        },
        extensions: (!options.extensions.is_empty()).then(|| options.extensions.clone()),
        // Not the bundler's: it applies `paths` before an alias, and the alias
        // comes first. [`builder`] installs it as a plugin ahead of the rest.
        ..ResolveOptions::default()
    };

    Ok(BundlerOptions {
        input: Some(input),
        cwd: options.cwd.clone(),
        // One hash format for everything a build names: a chunk's `[hash]`
        // spelled as the hex esdev's own asset names use (`html::hashed_name`),
        // so `assets/` reads one way, and a reader — or `esdev preview`
        // deciding what may be cached for ever — needs one pattern.
        hash_characters: Some(rolldown_common::HashCharacters::Hex),
        external: match &options.external {
            None => None,
            Some(External::List(list)) => Some(IsExternal::from(list.clone())),
            Some(External::Predicate(f)) => Some(IsExternal::Fn(Some(f.clone()))),
        },
        platform: Some(match target {
            Target::Browser => Platform::Browser,
            Target::Node => Platform::Node,
            // Neither a browser nor Node, which is what this runtime is: saying
            // either would pull in that platform's main fields and aliases. The
            // conditions above are how a package's Web-API build is picked
            // instead.
            // A library is neutral too: it is not being aimed anywhere, it is
            // being handed to a build that will aim it.
            Target::Server | Target::Library => Platform::Neutral,
        }),
        format: match output.format.as_deref() {
            Some("cjs") => Some(OutputFormat::Cjs),
            Some("iife") => Some(OutputFormat::Iife),
            Some("umd") => Some(OutputFormat::Umd),
            _ => Some(OutputFormat::Esm),
        },
        exports: match output.exports.as_deref() {
            Some("named") => Some(OutputExports::Named),
            Some("default") => Some(OutputExports::Default),
            Some("none") => Some(OutputExports::None),
            Some("auto") => Some(OutputExports::Auto),
            _ => None,
        },
        dir: output.dir,
        file: output.file,
        entry_filenames: output.entry_filenames.map(Into::into),
        chunk_filenames: output.chunk_filenames.map(Into::into),
        asset_filenames: output.asset_filenames.map(Into::into),
        code_splitting: output.code_splitting.map(CodeSplittingMode::Bool),
        preserve_modules: options.preserve_modules,
        preserve_modules_root: options.preserve_modules_root.clone(),
        sourcemap: match output.sourcemap.as_deref() {
            Some("inline") => Some(SourceMapType::Inline),
            Some("hidden") => Some(SourceMapType::Hidden),
            Some("external" | "true") => Some(SourceMapType::File),
            _ => None,
        },
        // Relative to where the map will be once the build is committed, not
        // to the staging directory it is written in: see `published_source`.
        sourcemap_path_transform: output.sourcemap.as_deref().and_then(|kind| {
            (kind != "none").then(|| {
                rolldown_common::SourceMapPathTransform::new(std::sync::Arc::new(
                    |sources: Vec<String>, map: &str| {
                        let published: Vec<String> = sources
                            .iter()
                            .map(|source| published_source(source, map))
                            .collect();
                        Box::pin(async move { Ok(published) })
                            as Pin<Box<dyn Future<Output = anyhow::Result<Vec<String>>> + Send>>
                    },
                ))
            })
        }),
        banner: output
            .banner
            .map(|text| rolldown_common::AddonOutputOption::String(Some(text))),
        footer: output
            .footer
            .map(|text| rolldown_common::AddonOutputOption::String(Some(text))),
        define: (!options.define.is_empty()).then(|| options.define.iter().cloned().collect()),
        minify: options.minify.then_some(RawMinifyOptions::Bool(true)),
        // Minified output carries no annotation comments. rolldown dropped them
        // under minification until 1.3, when `@__PURE__` and its kin began to
        // survive it — 30,000 of them, a quarter of the bytes, in the
        // 10,000-component benchmark app. A minified build is the end of the
        // line, so the annotations there have no reader left; legal comments
        // keep rolldown's default (inline), and JSDoc goes with the whitespace
        // as it always has. Unminified output keeps every annotation, for the
        // bundler that may read it next.
        comments: options.minify.then_some(rolldown_common::CommentsOptions {
            legal: true,
            annotation: false,
            jsdoc: true,
        }),
        treeshake: match options.treeshake {
            Some(false) => TreeshakeOptions::Boolean(false),
            _ => TreeshakeOptions::default(),
        },
        transform: Some(rolldown_common::BundlerTransformOptions {
            // Left as written. The bundler would compile standard decorators
            // when the project's tsconfig.json names a target, and a module run
            // unbundled refuses them, so what a file means would depend on how
            // it was run and on a setting that is TypeScript's.
            decorator: Some(rolldown_common::DecoratorOptions {
                lower: Some(false),
                ..rolldown_common::DecoratorOptions::default()
            }),
            ..jsx_transform(&options.jsx_settings, options.jsx.refresh).unwrap_or_default()
        }),
        tsconfig: project_tsconfig(options.tsconfig.as_deref(), options.cwd.as_deref()),
        experimental: options.hmr_runtime.as_ref().map(|implement| {
            rolldown_common::ExperimentalOptions {
                dev_mode: Some(rolldown_common::DevModeOptions {
                    implement: Some(implement.clone()),
                    ..rolldown_common::DevModeOptions::default()
                }),
                ..rolldown_common::ExperimentalOptions::default()
            }
        }),
        resolve: Some(resolve),
        // Where `ctx.warn()` ends up: the sink, which prints or collects.
        // `ctx.info()` is printed wherever the build runs, as
        // [`plugin_log`] prints it for every other context; `ctx.debug()` is
        // not shown, so a plugin can leave it in.
        on_log: on_log.map(|sink| {
            rolldown_common::OnLog::new(Arc::new(move |level, log: rolldown_common::Log| {
                match level {
                    rolldown_common::LogLevel::Warn => sink(match &log.plugin {
                        Some(plugin) => format!("{plugin}: {}", log.message),
                        None => log.message.clone(),
                    }),
                    rolldown_common::LogLevel::Info => {
                        plugin_log("info", log.plugin.as_deref(), &log.message);
                    }
                    _ => {}
                }
                Box::pin(async { Ok(()) })
            }))
        }),
        ..BundlerOptions::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A map's sources are published relative to where the map ends up: the
    /// staging directory it was written in is not part of the answer, and
    /// nothing about the build machine is (D141).
    #[cfg(unix)]
    #[test]
    fn map_sources_are_relative_to_the_committed_map() {
        let staged = "/work/app/.esdev-build-41-0/dist/app.js.map";
        // Absolute, as the bundler hands them over.
        assert_eq!(
            published_source("/work/app/src/util.ts", staged),
            "../src/util.ts"
        );
        // Relative to the staged map, as it may also hand them over.
        assert_eq!(
            published_source("../../src/util.ts", staged),
            "../src/util.ts"
        );
        // A dev build writes in place, and gets the same answer.
        assert_eq!(
            published_source("/work/app/src/util.ts", "/work/app/dist/app.js.map"),
            "../src/util.ts"
        );
        // A dependency is found the same way.
        assert_eq!(
            published_source("/work/app/node_modules/x/index.js", staged),
            "../node_modules/x/index.js"
        );
    }

    fn one(target: Target) -> Options {
        Options {
            input: vec![(None, "app.js".to_string())],
            platform: target,
            ..Options::default()
        }
    }

    /// The invariant this module exists for: a build described the same way
    /// comes out the same way, whoever described it. Both divergences this
    /// project shipped were two translations disagreeing, so the test is that
    /// the defaults are attached here rather than by the caller.
    #[test]
    fn a_server_build_asserts_worker_and_the_main_fields() {
        let out = translate(&one(Target::Server), OutputOptions::default(), None).expect("built");
        let resolve = out.resolve.expect("resolve options");
        assert_eq!(resolve.condition_names, Some(vec!["worker".to_string()]));
        assert_eq!(
            resolve.main_fields.as_deref(),
            Some(&["module".to_string(), "main".to_string()][..])
        );
        assert!(matches!(out.platform, Some(Platform::Neutral)));
    }

    #[test]
    fn a_browser_build_asserts_browser_and_takes_the_browser_platform() {
        let out = translate(&one(Target::Browser), OutputOptions::default(), None).expect("built");
        let resolve = out.resolve.expect("resolve options");
        assert_eq!(resolve.condition_names, Some(vec!["browser".to_string()]));
        assert!(matches!(out.platform, Some(Platform::Browser)));
    }

    /// A library is an input to somebody else's build, so it asserts nothing —
    /// and is still neutral, because it is not being aimed anywhere.
    #[test]
    fn a_library_asserts_no_condition() {
        let out = translate(&one(Target::Library), OutputOptions::default(), None).expect("built");
        let resolve = out.resolve.expect("resolve options");
        assert_eq!(resolve.condition_names, Some(Vec::new()));
        assert!(matches!(out.platform, Some(Platform::Neutral)));
    }

    /// Named fields replace, named conditions append. The asymmetry is
    /// deliberate and is the one thing about this that has to be remembered.
    #[test]
    fn named_conditions_append_and_named_fields_replace() {
        let mut options = one(Target::Server);
        options.conditions = vec!["development".to_string()];
        options.main_fields = vec!["jsnext:main".to_string()];
        let out = translate(&options, OutputOptions::default(), None).expect("built");
        let resolve = out.resolve.expect("resolve options");
        assert_eq!(
            resolve.condition_names.as_deref(),
            Some(&["worker".to_string(), "development".to_string()][..])
        );
        assert_eq!(
            resolve.main_fields.as_deref(),
            Some(&["jsnext:main".to_string()][..])
        );
    }

    /// A build with no entry is a mistake worth naming rather than an empty
    /// bundle.
    #[test]
    fn an_input_is_required() {
        let err =
            translate(&Options::default(), OutputOptions::default(), None).expect_err("refused");
        assert!(err.contains("input is required"), "{err}");
    }

    /// `generate()` may override what `build()` said, and only what it names.
    #[test]
    fn per_call_output_wins_over_the_builds_own() {
        let base = OutputOptions {
            dir: Some("dist".to_string()),
            format: Some("esm".to_string()),
            ..OutputOptions::default()
        };
        let merged = OutputOptions {
            format: Some("cjs".to_string()),
            ..OutputOptions::default()
        }
        .over(&base);
        assert_eq!(merged.format.as_deref(), Some("cjs"));
        assert_eq!(merged.dir.as_deref(), Some("dist"));
    }
}

#[cfg(test)]
mod hmr_api {
    /// The HMR engine we build on, pinned as a compile check.
    ///
    /// `compute_hmr_update_for_file_changes` is rolldown's, is gated behind its
    /// `experimental` feature, and is the whole reason that feature is enabled
    /// (workspace manifest). A pin rather than a comment because the failure it
    /// guards is silent: the method disappears with the feature flag, and
    /// nothing else in a build would notice until the dev loop stopped hot
    /// updating and started reloading the page instead.
    #[test]
    fn the_module_swap_engine_is_reachable() {
        // Named, not called: constructing a Bundler needs a real project, and
        // what this asserts is that the API exists with the shape we drive.
        #[allow(unused)]
        type Update = rolldown_common::HmrUpdate;
        #[allow(unused)]
        type Have = rolldown_common::ClientHave;
        #[allow(unused)]
        type Answer = rolldown_common::HmrPullResponse<rolldown_common::HmrPatch>;
    }

    /// A warm bundler has to be *held* — across rebuilds, across tasks — and
    /// rolldown's HMR refuses to work without one ("HMR requires to run at
    /// least one bundle before invalidation"). Holding it in a `static` needs
    /// both bounds, so they are asserted rather than discovered halfway
    /// through the plumbing.
    #[test]
    fn a_bundler_can_be_held_across_tasks() {
        fn assert_send<T: Send>() {}
        assert_send::<rolldown::Bundler>();
    }
}
