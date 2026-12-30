//! The standalone embedding: wire the default tokio providers, build a
//! [`Runtime`], load the entry as an ES module, and drive it to completion.
//!
//! This is the part of a binary that is not about *its* command line. `esrun`
//! and `esdev` differ in what they offer around a run — subcommands, watching,
//! building — but a program must behave identically under both, so the run
//! itself lives here once.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use es_runtime::{HostProviders, ModuleEvalState, ModuleLoader, Process, Runtime};
use es_runtime_common::{Capability, CapabilitySet};
use es_runtime_default_providers::{DriveFailure, Driver};
use es_runtime_default_providers::{
    HttpTransport, IsolatePool, IsolateProcess, Jail, NoNetTransport, NodeModuleLoader, OsEntropy,
    OtlpHttpSink, ProcessBroadcastHub, ProcessPortHub, SystemClock, SystemCommands,
    SystemEmbeddedDb, SystemFileSystem, SystemHttpServer, SystemNet, SystemProcess, SystemSignals,
    SystemSyncFileSystem, SystemWebSocket, ThreadWorkerHost, TokioTaskSpawner, TokioTimers,
    TrustStore, WorkerProcess, path,
};
use es_runtime_providers::{ModuleSource, ProviderError, WorkerScope, WorkerSpec};

use crate::SNAPSHOT;
use crate::args::RunOptions;
use crate::console::StdoutConsole;
use crate::diagnostics::{Failure, RunError, flush_failures};
use crate::dotenv;
use crate::extension::{ExtensionContext, HostExtension};
use crate::permissions::{Scopes, address_scope, path_scope, signal_scope};
use crate::shutdown::{SHUTDOWN_CODE, spawn_shutdown_watcher};

/// The synthetic module name an inline `-e` snippet runs under, in the working
/// directory: `file://<cwd>/[eval]`. Named here so the transform that compiles a
/// snippet can recognize it — a snippet has no extension for a transform to read
/// a language from.
pub const INLINE_MODULE: &str = "[eval]";

/// What to run, parsed from argv.
pub enum Source {
    /// A module file at this path.
    File(String),
    /// An inline module snippet, from `-e`.
    Inline(String),
}

/// `service.name` when the command line did not give one: the entry's file
/// stem.
///
/// Better than a constant, because two services both exporting as `esrun` are
/// indistinguishable in a collector, which is the one thing `service.name`
/// exists to prevent.
fn default_service_name(source: &Source) -> String {
    match source {
        Source::File(path) => std::path::Path::new(path)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .filter(|stem| !stem.is_empty())
            .unwrap_or_else(|| "esrun".to_string()),
        Source::Inline(_) => "esrun".to_string(),
    }
}

/// Everything a run needs, once a binary's own command line has been parsed.
pub struct Config {
    /// The entry module.
    pub source: Source,
    /// User arguments after the script/`-e` code, exposed as `runtime:process`
    /// `args` (the runtime binary and the script/code are excluded).
    pub args: Vec<String>,
    /// What the script may reach, from `--deny-all` / `--deny-<name>` (D38).
    /// [`CapabilitySet::all`] unless denials were asked for.
    pub capabilities: CapabilitySet,
    /// The scope lists from `--allow-<name>=a,b`, keyed by capability (D38).
    /// A capability that is granted but absent here is granted **unnarrowed**;
    /// the narrowing itself is enforced provider-side, not by the capability
    /// bit — the bit only says whether the door exists.
    pub scopes: Scopes,
    /// Whether the run started from everything — `--allow-all`, or a binary
    /// whose baseline is everything (esdev) — rather than from nothing.
    ///
    /// Only Unix socket paths read it (D140): a bare `--allow-net` grants every
    /// network address but no path, and a path must be named. A run that
    /// started from everything cannot name one, so there it covers them all.
    pub permissive: bool,
    /// Whether an **unscoped** read or write grant reaches the whole filesystem
    /// rather than the project root (D233). `esdev` sets it when the run
    /// started from everything — its development default, or `-A` — because a
    /// default that refuses what `--allow-write=<dir>` grants is backwards on
    /// the machine it is for. `esrun` never sets it: there a bare grant stays
    /// the project, and reaching further is a path typed on its command line.
    pub paths_everywhere: bool,
    /// What the project loads from outside its root: the packages it links
    /// (D234), and what a workspace installs for it (D303). `esdev` names them;
    /// `esrun` names none, since what it runs is a bundle.
    pub linked_packages: Arc<es_runtime_default_providers::LinkedPackages>,
    /// What a package's `exports` and `imports` are matched against besides
    /// `import` and `default` (D311). `esrun` names none (D40); `esdev` names
    /// what its build asserts for the same module.
    pub conditions: es_runtime_default_providers::ExtraConditions,
    /// The shared flags that shape the run.
    pub options: RunOptions,
    /// An optional rewrite applied to every module's source before the engine
    /// sees it — how `esdev` strips TypeScript and compiles JSX.
    ///
    /// `esrun` passes `None` and therefore carries neither the dependency nor
    /// the behaviour: the code that turns a `.ts` into JavaScript belongs on the
    /// developer's machine, not in the binary that serves production. The seam
    /// is here rather than in each binary because the **entry** file is read
    /// directly (before a loader exists), so a transform that only wrapped the
    /// loader would silently miss the one file the user named.
    pub transform: Option<Arc<dyn SourceTransform>>,
    /// Whether a specifier that names no file is retried the way a bundler
    /// resolves one — `./util` and `./util.js` finding `util.ts`.
    ///
    /// `esdev` sets it and `esrun` does not. See [`BundlerStyleLoader`] for why
    /// the two binaries differ here, and why they still agree about every
    /// specifier that resolves under both.
    pub bundler_style_resolution: bool,
    /// What loads a package the runtime refuses — how `esdev` runs a
    /// CommonJS dependency unbundled.
    ///
    /// `esrun` passes `None`, and loads ES module packages only (D22): the
    /// conversion is a bundler's, and the bundler lives in `esdev`. See
    /// [`PackageConverter`].
    pub package_converter: Option<Arc<dyn PackageConverter>>,
    /// Rewrites a specifier before it is resolved — how `esdev` applies a
    /// project's `alias` and `tsconfig.json` `paths` to a module it runs
    /// unbundled, as its build does.
    ///
    /// `esrun` passes `None`: what it runs is a bundle whose specifiers the
    /// build already settled. See [`SpecifierAlias`].
    pub specifier_alias: Option<Arc<dyn SpecifierAlias>>,
    /// A build's `resolve` and `load` hooks, asked before the runtime's own
    /// resolution and file read — how `esdev` runs a project's plugins, and
    /// its own passes, on a module it runs unbundled.
    ///
    /// `esrun` passes `None`: what it runs is a bundle, which the hooks already
    /// shaped. See [`ModuleHooks`].
    pub module_hooks: Option<Arc<dyn ModuleHooks>>,
    /// Watches what the run actually reaches for — how `esdev` serves
    /// `--trace-permissions` (D59).
    ///
    /// `esrun` passes `None`. Unlike the inspector this can only observe, so
    /// what is kept out of the production binary is not the hook (a single
    /// `Option` read per op dispatch) but the report: turning a set of
    /// capabilities into the `esrun` command line that would grant exactly them
    /// is `esdev`'s job, and lives there.
    pub observer: Option<es_runtime::SharedObserver>,
    /// `runtime:` modules and ops this binary adds to the namespace — how
    /// `esdev` serves `runtime:build` and `runtime:watch`
    /// ([`HostExtension`](crate::HostExtension)).
    ///
    /// `esrun` passes none, and that is the whole point of the field: a
    /// production binary carries neither a bundler nor a file watcher, so a
    /// program that imports one fails at load there rather than behaving
    /// differently. Registered on the main agent only — a worker gets the
    /// standard namespace.
    pub extensions: Vec<Box<dyn HostExtension>>,
    /// A debugger to attach before the entry module is loaded — how `esdev`
    /// serves `--inspect` (D59).
    ///
    /// `esrun` passes `None` and could not pass anything else: an inspector port
    /// is a total bypass of the capability model, so the code that speaks the
    /// protocol is compiled only into a build that asked for it, and the server
    /// that carries it lives in `esdev`. What crosses this seam is a transport
    /// and a flag — the same shape, and for the same reason, as `transform`
    /// above.
    pub inspector: Option<Inspector>,
    /// Where `console.*` goes, instead of stdout/stderr — how esdev's link
    /// also hears an unhandled error as data (D207). `esrun` passes `None`.
    pub console: Option<Arc<dyn es_runtime_providers::Console>>,
    /// Called once the run's servers and shutdown are in place, before the
    /// entry module runs — how esdev's link watches for a bound port and asks
    /// for a drain (D207). `esrun` passes `None`.
    pub on_start: Option<Box<dyn FnOnce(Started) + Send>>,
}

/// What [`Config::on_start`] is handed: enough to watch the run and to stop it
/// the way `SIGTERM` would.
pub struct Started {
    /// The binary's name, for the drain notice.
    pub bin: &'static str,
    /// Every `runtime:http` server this run binds.
    pub http: Arc<SystemHttpServer>,
    /// Stops the engine, as the drain's backstop does.
    pub interrupt: es_runtime::InterruptHandle,
    /// `--shutdown-grace`.
    pub grace: std::time::Duration,
}

/// A debugger session waiting for the runtime it will be attached to.
pub struct Inspector {
    /// The channel the Chrome DevTools Protocol is spoken over. Not `Send`
    /// because it never leaves this thread: the isolate's thread is the one that
    /// answers a debugger, and blocks on it while paused.
    pub transport: std::rc::Rc<dyn es_runtime::InspectorTransport>,
    /// Hold the program before its first statement until a client attaches and
    /// releases it (`--inspect-brk`).
    pub wait: bool,
}

/// Rewrites a module's source before it reaches the engine.
///
/// Implementations must be pure and deterministic: the same specifier and text
/// produce the same output, because a module is loaded once per realm and the
/// result is what `import.meta.url` and every stack frame will refer to.
pub trait SourceTransform: Send + Sync {
    /// Rewrites `source` for the module at `specifier` (a `file:` URL), or
    /// reports why it could not. Returning `source` unchanged is the correct
    /// answer for a file this transform has nothing to do with.
    fn transform(&self, specifier: &str, source: String) -> Result<String, String>;

    /// Whether this transform turns the file at `specifier` (a `file:` URL)
    /// into a module, when its name is not a module file's (D209) — a
    /// TypeScript stripper claiming `.ts`, a plugin compiling `.vue`.
    ///
    /// The loader refuses any other file before reading it, so an `import` is
    /// never a way to read `config.yaml`. The default claims nothing, which is
    /// right for a transform that only rewrites JavaScript.
    fn makes_module(&self, specifier: &str) -> bool {
        let _ = specifier;
        false
    }

    /// The same, for a module an earlier step says is `module_type` (`"js"`,
    /// `"jsx"`, `"ts"`, `"tsx"`) whatever its name says: a build plugin that
    /// compiled `widget.component` to JSX, or served a virtual module. The
    /// default ignores it and goes by the name.
    fn transform_as(
        &self,
        specifier: &str,
        source: String,
        module_type: &str,
    ) -> Result<String, String> {
        let _ = module_type;
        self.transform(specifier, source)
    }

    /// A query this transform reserves on module ids: an import of
    /// `file:///a.ts?<query>` loads the same file as a **separate module**,
    /// and the transform sees the query in the specifier it is handed.
    ///
    /// For loading a module twice on purpose — esdev's module mocks load the
    /// real module beside its mock. `None`, the default, keeps no query: the
    /// loader's own resolution decides what a query means, as without a
    /// transform.
    fn reserved_query(&self) -> Option<&'static str> {
        None
    }
}

/// Loads a package the runtime's resolver refuses, as a module of its own.
///
/// The runtime loads ES module packages only (D22), and `esdev build` converts
/// CommonJS on the way in. A module run *unbundled* — a test file, `esdev
/// app.ts` — had neither, so the same project built and could not be tested.
/// This is the seam that lets `esdev` convert such a package when it is asked
/// for, without teaching the runtime `require`.
///
/// **Resolving is synchronous and builds nothing.** `import.meta.resolve` and
/// `mock.module` resolve with no await available, and must reach the same id an
/// `import` does. So [`resolve`](Self::resolve) only *names* where the
/// converted module will be, and [`prepare`](Self::prepare) makes it before
/// it is read.
pub trait PackageConverter: Send + Sync {
    /// The id to load `specifier` by instead, when it names a package this
    /// converts. Asked only after the runtime's own resolution failed, so it
    /// can never replace a module that resolves.
    fn resolve(&self, specifier: &str, referrer: &str) -> Option<String>;

    /// The id to load in place of `id`, which `specifier` resolved to, when it
    /// is a CommonJS file of the installed package that imports it. A package
    /// that offers `import` as a thin module over its CommonJS half
    /// (`import pkg from "../lib/index.js"`) resolves all the way down, so
    /// nothing is refused and [`resolve`](Self::resolve) is never asked.
    fn replace(&self, _specifier: &str, _id: &str) -> Option<String> {
        None
    }

    /// Makes `id` ready to read, if it is one [`resolve`](Self::resolve)
    /// named. `None` is an id that is not this converter's.
    fn prepare(&self, id: &str) -> Option<es_runtime_providers::BoxFuture<Result<(), String>>>;
}

/// Maps a specifier to the one to resolve instead, before anything else sees
/// it.
///
/// `@/lib` meaning `src/lib` is a rule of the project, written in its
/// `esdev.json` or its `tsconfig.json`, and a bundler applies it. A module run
/// unbundled — a test file — went to the runtime's resolver, which has never
/// heard of it, so the same import built and failed under `esdev test`.
///
/// Applied **first**, as a bundler applies an alias before looking in
/// `node_modules`, and synchronously, so `import.meta.resolve` and
/// `mock.module` agree with `import` (D41).
pub trait SpecifierAlias: Send + Sync {
    /// What to resolve in place of `specifier`, written in `referrer`, or
    /// `None` to resolve it as written.
    fn alias(&self, specifier: &str, referrer: &str) -> Option<String>;
}

/// A build's `resolve` and `load` hooks, for a module run unbundled.
///
/// A bundler asks its plugins where a specifier points and what a module
/// contains before it looks for itself; that is how a virtual module (a route
/// map, a generated manifest) or a file type the runtime cannot read (an image,
/// a stylesheet) exists at all. A module run unbundled — a test file — went
/// straight to the runtime's resolver and read the file, so the same import
/// built and failed under test.
///
/// Synchronous, as [`SourceTransform`] is: `import.meta.resolve` has nowhere to
/// await, and it must reach the id an `import` does.
pub trait ModuleHooks: Send + Sync {
    /// The id `specifier`, written in `referrer`, resolves to when a hook
    /// claims it. `Ok(None)` resolves it as written.
    fn resolve(&self, specifier: &str, referrer: &str) -> Result<Option<String>, String>;

    /// What the runtime's own resolver should resolve against in place of
    /// `referrer`, when `referrer` is an id [`resolve`](Self::resolve) invented
    /// and names no file: a virtual module has no directory to be relative to.
    fn referrer(&self, referrer: &str) -> Option<String>;

    /// The source of `id` when a hook supplies it. `Ok(None)` reads the file,
    /// which an id with no file behind it has to refuse.
    fn load(&self, id: &str) -> Result<Option<String>, String>;
}

/// Wraps a [`ModuleLoader`] so [`ModuleHooks`] are asked first.
struct HookedLoader {
    inner: Arc<dyn ModuleLoader>,
    hooks: Arc<dyn ModuleHooks>,
}

impl HookedLoader {
    /// The hooks' answer, or where the runtime's own resolver should start.
    fn claim(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> Result<Result<String, String>, ProviderError> {
        match self.hooks.resolve(specifier, referrer) {
            Ok(Some(id)) => Ok(Ok(id)),
            Ok(None) => Ok(Err(self
                .hooks
                .referrer(referrer)
                .unwrap_or_else(|| referrer.to_string()))),
            Err(e) => Err(ProviderError::Other(e)),
        }
    }
}

impl ModuleLoader for HookedLoader {
    fn resolve(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> es_runtime_providers::BoxFuture<Result<String, ProviderError>> {
        match self.claim(specifier, referrer) {
            Ok(Ok(id)) => Box::pin(async move { Ok(id) }),
            Ok(Err(referrer)) => self.inner.resolve(specifier, &referrer),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn resolve_sync(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> Option<Result<String, ProviderError>> {
        match self.claim(specifier, referrer) {
            Ok(Ok(id)) => Some(Ok(id)),
            Ok(Err(referrer)) => self.inner.resolve_sync(specifier, &referrer),
            Err(e) => Some(Err(e)),
        }
    }

    fn load(
        &self,
        specifier: &str,
    ) -> es_runtime_providers::BoxFuture<Result<ModuleSource, ProviderError>> {
        match self.hooks.load(specifier) {
            Ok(Some(code)) => Box::pin(async move { Ok(ModuleSource::Text(code)) }),
            Ok(None) => self.inner.load(specifier),
            Err(e) => Box::pin(async move { Err(ProviderError::Other(e)) }),
        }
    }
}

/// Wraps a [`ModuleLoader`] so every specifier passes a [`SpecifierAlias`]
/// first.
struct AliasingLoader {
    inner: Arc<dyn ModuleLoader>,
    alias: Arc<dyn SpecifierAlias>,
}

impl ModuleLoader for AliasingLoader {
    fn resolve(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> es_runtime_providers::BoxFuture<Result<String, ProviderError>> {
        match self.alias.alias(specifier, referrer) {
            Some(aliased) => self.inner.resolve(&aliased, referrer),
            None => self.inner.resolve(specifier, referrer),
        }
    }

    fn resolve_sync(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> Option<Result<String, ProviderError>> {
        match self.alias.alias(specifier, referrer) {
            Some(aliased) => self.inner.resolve_sync(&aliased, referrer),
            None => self.inner.resolve_sync(specifier, referrer),
        }
    }

    fn load(
        &self,
        specifier: &str,
    ) -> es_runtime_providers::BoxFuture<Result<ModuleSource, ProviderError>> {
        self.inner.load(specifier)
    }
}

/// Wraps a [`ModuleLoader`] so a package it refuses is offered to a
/// [`PackageConverter`] before the refusal stands.
struct ConvertingLoader {
    inner: Arc<dyn ModuleLoader>,
    converter: Arc<dyn PackageConverter>,
}

impl ModuleLoader for ConvertingLoader {
    fn resolve(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> es_runtime_providers::BoxFuture<Result<String, ProviderError>> {
        let resolving = self.inner.resolve(specifier, referrer);
        let converter = self.converter.clone();
        let specifier = specifier.to_string();
        let referrer = referrer.to_string();
        Box::pin(async move {
            match resolving.await {
                Ok(id) => Ok(converter.replace(&specifier, &id).unwrap_or(id)),
                // The runtime's refusal, not one about the conversion: when
                // nothing converts it, what was written is what failed.
                Err(refused) => converter.resolve(&specifier, &referrer).ok_or(refused),
            }
        })
    }

    fn resolve_sync(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> Option<Result<String, ProviderError>> {
        match self.inner.resolve_sync(specifier, referrer)? {
            Ok(id) => Some(Ok(self.converter.replace(specifier, &id).unwrap_or(id))),
            Err(refused) => Some(self.converter.resolve(specifier, referrer).ok_or(refused)),
        }
    }

    fn load(
        &self,
        specifier: &str,
    ) -> es_runtime_providers::BoxFuture<Result<ModuleSource, ProviderError>> {
        let inner = self.inner.clone();
        let preparing = self.converter.prepare(specifier);
        let specifier = specifier.to_string();
        Box::pin(async move {
            if let Some(preparing) = preparing {
                preparing.await.map_err(ProviderError::Other)?;
            }
            inner.load(&specifier).await
        })
    }
}

/// `specifier` without the reserved `?query`, and whether it had it.
fn without_query<'a>(specifier: &'a str, query: Option<&str>) -> (&'a str, bool) {
    match query.and_then(|query| specifier.strip_suffix(&format!("?{query}"))) {
        Some(bare) => (bare, true),
        None => (specifier, false),
    }
}

/// Wraps a [`ModuleLoader`] so a specifier that names no file is retried the
/// way a bundler would resolve it.
///
/// # Why a development binary resolves differently from a production one
///
/// `esrun` resolves strictly: a specifier names the file that exists, extension
/// and all. That is right for a deployment — it is unambiguous, it does no
/// filesystem probing per import, and what it runs is a bundle whose specifiers
/// the build already settled.
///
/// It is wrong for the file a developer is editing. Source written for *any*
/// bundler — which is most of the ecosystem, and every project with
/// `"moduleResolution": "bundler"` — spells a sibling `./util`, and TypeScript's
/// own `node16` convention spells `./util.ts` as `./util.js`, a file that does
/// not exist until a build makes it. `esdev build` resolves both, because the
/// bundler does. So without this the same project *builds* and cannot be *run*,
/// and `esdev test` cannot run a test that imports its own source tree — which
/// is the whole of what a development binary is for.
///
/// **Strict resolution is tried first and always wins**, so this can only ever
/// answer a specifier that would otherwise have been an error. What it does with
/// one is what `esdev build` does with it:
///
/// * `./util` → `./util.ts`, `.tsx`, `.mts`, `.js`, `.jsx`, `.mjs`
/// * `./util` → `./util/index.*`, for a directory
/// * `./util.js` → `./util.ts`, `.tsx`, `.mts` — TypeScript's rewrite, in
///   reverse, for source that has not been through a build yet
///
/// A bare specifier is untouched: `node_modules` resolution is the loader's own
/// and already answers those.
struct BundlerStyleLoader {
    inner: Arc<dyn ModuleLoader>,
}

impl BundlerStyleLoader {
    /// Whether a resolved id names a directory rather than a module.
    ///
    /// The strict resolver confines a path and checks that it is *there*, and a
    /// directory is there — so `./src` resolves, and then fails at load with
    /// "is a directory". That answer is a miss, not a hit: what the specifier
    /// means is the directory's index, which is what the candidates below find.
    fn is_a_directory(id: &str) -> bool {
        es_runtime_default_providers::path::specifier_path(id).is_some_and(|path| path.is_dir())
    }

    /// The spellings to try for a specifier that named nothing, in order.
    ///
    /// Empty for anything this must not guess at — a bare name, a URL, a
    /// specifier that already carries an extension this runtime loads.
    fn candidates(specifier: &str) -> Vec<String> {
        // A query or fragment belongs to the module, not the file: each
        // spelling is tried on the path, with it put back after (a module is
        // its URL, query included).
        let split = specifier.find(['?', '#']).unwrap_or(specifier.len());
        let (path, suffix) = specifier.split_at(split);
        Self::path_candidates(path)
            .into_iter()
            .map(|candidate| format!("{candidate}{suffix}"))
            .collect()
    }

    fn path_candidates(specifier: &str) -> Vec<String> {
        const SOURCE: &[&str] = &["ts", "tsx", "mts", "js", "jsx", "mjs"];
        const TYPESCRIPT: &[&str] = &["ts", "tsx", "mts"];

        if !(specifier.starts_with("./")
            || specifier.starts_with("../")
            || specifier.starts_with('/'))
        {
            return Vec::new();
        }
        let last = specifier.rsplit('/').next().unwrap_or_default();
        // `./util.js` is what TypeScript tells you to write for `util.ts`, and
        // it is also a real file in a built tree. The strict attempt covered the
        // second; this is the first.
        for extension in ["js", "mjs", "jsx"] {
            if let Some(stem) = specifier.strip_suffix(&format!(".{extension}")) {
                return TYPESCRIPT
                    .iter()
                    .map(|typescript| format!("{stem}.{typescript}"))
                    .collect();
            }
        }
        if last.contains('.') {
            // An extension this runtime knows and did not find, or a name with a
            // dot in it. Either way, guessing would be inventing a file.
            return Vec::new();
        }
        let directory = specifier.trim_end_matches('/');
        SOURCE
            .iter()
            .map(|extension| format!("{specifier}.{extension}"))
            .chain(
                SOURCE
                    .iter()
                    .map(|extension| format!("{directory}/index.{extension}")),
            )
            .collect()
    }
}

/// A specifier that resolved to a directory and to no index inside it. Named as
/// written: the id it resolved to is an absolute URL (D141).
fn names_a_directory(specifier: &str) -> ProviderError {
    ProviderError::Coded {
        code: es_runtime_common::ErrorCode::IsDirectory,
        message: format!(
            "cannot import {specifier:?}: it names a directory, with no index module in it"
        ),
    }
}

impl ModuleLoader for BundlerStyleLoader {
    fn resolve(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> es_runtime_providers::BoxFuture<Result<String, ProviderError>> {
        let inner = self.inner.clone();
        let specifier = specifier.to_string();
        let referrer = referrer.to_string();
        Box::pin(async move {
            let strict = match inner.resolve(&specifier, &referrer).await {
                Ok(id) if !Self::is_a_directory(&id) => return Ok(id),
                Ok(_) => names_a_directory(&specifier),
                Err(strict) => strict,
            };
            for candidate in Self::candidates(&specifier) {
                if let Ok(id) = inner.resolve(&candidate, &referrer).await
                    && !Self::is_a_directory(&id)
                {
                    return Ok(id);
                }
            }
            // The strict error, not one about the last thing tried: what the
            // developer wrote is what they want to read about.
            Err(strict)
        })
    }

    /// The same answer, synchronously — `import.meta.resolve` has nowhere to
    /// await, and a loader whose two resolutions disagree is worse than one that
    /// refuses (D41).
    fn resolve_sync(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> Option<Result<String, ProviderError>> {
        let strict = match self.inner.resolve_sync(specifier, referrer)? {
            Ok(id) if !Self::is_a_directory(&id) => return Some(Ok(id)),
            Ok(_) => names_a_directory(specifier),
            Err(strict) => strict,
        };
        for candidate in Self::candidates(specifier) {
            if let Some(Ok(id)) = self.inner.resolve_sync(&candidate, referrer)
                && !Self::is_a_directory(&id)
            {
                return Some(Ok(id));
            }
        }
        Some(Err(strict))
    }

    fn load(
        &self,
        specifier: &str,
    ) -> es_runtime_providers::BoxFuture<Result<ModuleSource, ProviderError>> {
        self.inner.load(specifier)
    }
}

/// Wraps a [`ModuleLoader`] so every module it returns passes through a
/// [`SourceTransform`] on the way out.
///
/// Resolution is delegated untouched — including `resolve_sync`, so
/// `import.meta.resolve` and `import()` cannot disagree (D41). Only
/// [`ModuleSource::Text`] is rewritten; a `.wasm` module is bytes and has no
/// source to strip.
struct TransformingLoader {
    inner: Arc<dyn ModuleLoader>,
    transform: Arc<dyn SourceTransform>,
}

impl ModuleLoader for TransformingLoader {
    fn resolve(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> es_runtime_providers::BoxFuture<Result<String, ProviderError>> {
        let query = self.transform.reserved_query();
        let (bare, reserved) = without_query(specifier, query);
        // A module loaded under the reserved query imports its own
        // dependencies as any module would: its id's query is not theirs.
        let (referrer, _) = without_query(referrer, query);
        let resolving = self.inner.resolve(bare, referrer);
        Box::pin(async move {
            let id = resolving.await?;
            Ok(match (reserved, query) {
                (true, Some(query)) => format!("{id}?{query}"),
                _ => id,
            })
        })
    }

    fn resolve_sync(
        &self,
        specifier: &str,
        referrer: &str,
    ) -> Option<Result<String, ProviderError>> {
        let query = self.transform.reserved_query();
        let (bare, reserved) = without_query(specifier, query);
        let (referrer, _) = without_query(referrer, query);
        let resolved = self.inner.resolve_sync(bare, referrer)?;
        Some(resolved.map(|id| match (reserved, query) {
            (true, Some(query)) => format!("{id}?{query}"),
            _ => id,
        }))
    }

    fn load(
        &self,
        specifier: &str,
    ) -> es_runtime_providers::BoxFuture<Result<ModuleSource, ProviderError>> {
        let inner = self.inner.clone();
        let transform = self.transform.clone();
        let specifier = specifier.to_string();
        Box::pin(async move {
            let (bare, _) = without_query(&specifier, transform.reserved_query());
            match inner.load(bare).await? {
                ModuleSource::Text(text) => transform
                    .transform(&specifier, text)
                    .map(ModuleSource::Text)
                    .map_err(ProviderError::Other),
                wasm => Ok(wasm),
            }
        })
    }
}

/// The JavaScript runtimes' CA variables esrun does not read (D197). Named
/// once at startup, so a deployment migrated from Node or Deno learns why its
/// CA is not trusted rather than meeting a handshake failure. `SSL_CERT_FILE`
/// and `SSL_CERT_DIR` are left out: base images set them for other tools.
const IGNORED_CA_VARIABLES: [&str; 4] = [
    "NODE_EXTRA_CA_CERTS",
    "NODE_USE_SYSTEM_CA",
    "DENO_CERT",
    "DENO_TLS_CA_STORE",
];

/// The outbound proxy the command line (and, for esdev, the environment)
/// names (D205). Parsed before anything runs, so a malformed URL stops the
/// process rather than its first request.
pub fn resolve_proxies(
    options: &RunOptions,
) -> Result<Option<Arc<es_runtime_default_providers::Proxies>>, String> {
    use es_runtime_default_providers::Proxies;
    if options.proxy_from_env {
        return Ok(Proxies::from_flags_or_env(
            options.proxy.as_deref(),
            options.no_proxy.as_deref(),
            |name| std::env::var(name).ok(),
        )?
        .map(Proxies::shared));
    }
    match (&options.proxy, &options.no_proxy) {
        (Some(url), no_proxy) => Ok(Some(
            Proxies::from_flags(url, no_proxy.as_deref().unwrap_or_default())?.shared(),
        )),
        (None, Some(_)) => Err(
            "--no-proxy needs --proxy=<url>: there is no proxy to except \
                                anything from"
                .to_string(),
        ),
        (None, None) => Ok(None),
    }
}

/// The proxy variables esrun does not read (D205).
const IGNORED_PROXY_VARIABLES: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

/// Says once that a proxy variable is set and not used — the same courtesy
/// as [`warn_ignored_ca_variables`]: someone who exported `HTTPS_PROXY` is
/// owed an answer before their first request fails to connect.
fn warn_ignored_proxy_variables(bin: &str, options: &RunOptions) {
    if options.proxy_from_env || options.proxy.is_some() {
        return;
    }
    let set = distinct_names(
        IGNORED_PROXY_VARIABLES
            .into_iter()
            .filter(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty())),
        cfg!(windows),
    );
    if !set.is_empty() {
        eprintln!(
            "{bin}: warning: {} is ignored; {bin} reads no proxy from the environment. \
             Name it with --proxy=<url>.",
            set.join(", ")
        );
    }
}

/// `names` without a name that is the same variable as one before it. On
/// Windows that is a name differing only in case (D195): `HTTP_PROXY` and
/// `http_proxy` are one variable there, and a warning listing both would name
/// it twice.
fn distinct_names<'a>(
    names: impl Iterator<Item = &'a str>,
    case_insensitive: bool,
) -> Vec<&'a str> {
    let mut out: Vec<&str> = Vec::new();
    for name in names {
        let seen = out.iter().any(|kept| {
            if case_insensitive {
                kept.eq_ignore_ascii_case(name)
            } else {
                *kept == name
            }
        });
        if !seen {
            out.push(name);
        }
    }
    out
}

fn warn_ignored_ca_variables(bin: &str) {
    let set: Vec<&str> = IGNORED_CA_VARIABLES
        .into_iter()
        .filter(|name| std::env::var_os(name).is_some())
        .collect();
    if !set.is_empty() {
        eprintln!(
            "{bin}: warning: {} is ignored; {bin} reads no CA settings from the environment. \
             Name the certificates to trust with --tls-ca=<file> (add --tls-ca=bundled to keep \
             the public roots).",
            set.join(", ")
        );
    }
}

/// The most a finished run waits for its last telemetry to be accepted
/// (D249) — esdev's bound on its runtime's shutdown, for the same reason: work
/// that ends does so well within it, and work that cannot must not hold the
/// process open.
const TELEMETRY_FLUSH_BOUND: std::time::Duration = std::time::Duration::from_secs(2);

/// Runs `config` to completion. `bin` names the calling binary in the messages
/// only it can be responsible for (the shutdown drain notice).
pub async fn run(bin: &'static str, config: Config) -> Result<(), RunError> {
    // The capability trace is summarised however the run ends, which is why this
    // wrapper exists rather than a call at the bottom of the function below: the
    // run a developer most wants a report from is the one that *failed* for want
    // of a permission, and that one leaves through an early `return Err`.
    let observer = config.observer.clone();
    // Held for the whole run, so an ordinary return, an error and a panic all
    // give the terminal back; the exits that bypass destructors go through
    // [`leave`] instead.
    let _terminal = TerminalGuard;
    let result = execute(bin, config).await;
    finish_trace(observer.as_ref());
    result
}

/// Gives the terminal back when the run ends, if the program put it into raw
/// mode (D143). A shell left raw echoes nothing, and nobody at it knows why.
struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        es_runtime_default_providers::restore_terminal();
    }
}

/// Ends the process with `code` — the one way a run leaves without returning.
///
/// `std::process::exit` runs no destructors, so everything a run has to put
/// back on its way out is put back here, rather than at each of the places that
/// exit: the terminal a program put into raw mode (D143), and the children it
/// left running — which every other way out ends through their destructors.
pub(crate) fn leave(code: i32) -> ! {
    es_runtime_default_providers::restore_terminal();
    es_runtime_default_providers::kill_children();
    std::process::exit(code)
}

/// The run itself. Everything that can end it early lives in here, so its one
/// caller above can be the single place that reports afterwards.
async fn execute(bin: &'static str, config: Config) -> Result<(), RunError> {
    // Read before `config.source` is consumed below: telemetry's default
    // `service.name` is the entry's own name.
    let service_name = default_service_name(&config.source);
    // Returns the module's canonical specifier (a file: URL — also
    // import.meta.url and the referrer its imports resolve against), its source,
    // a short diagnostic label, and the **base directory** (the entry's own
    // directory, or cwd for `-e`) from which the loader detects the sandbox root.
    let (specifier, source, label, base_dir) = match config.source {
        Source::File(path) => {
            let code =
                std::fs::read_to_string(&path).map_err(|e| format!("cannot read {path}: {e}"))?;
            // Canonicalize the entry path (resolving relative components and
            // symlinks, and normalizing the Windows verbatim prefix) into a
            // file: URL via the shared cross-OS path layer (D25). This is a
            // filesystem path, not a module specifier, so it bypasses the
            // loader's specifier rules.
            let abs =
                path::canonicalize(&path).map_err(|e| format!("cannot resolve {path}: {e}"))?;
            let dir = abs
                .parent()
                .map(std::path::Path::to_path_buf)
                .ok_or_else(|| format!("entry path has no parent directory: {path}"))?;
            let url = path::to_file_url(&abs).map_err(|e| e.to_string())?;
            (url, code, path, dir)
        }
        Source::Inline(code) => {
            // A synthetic file: id in the working directory, so the snippet's
            // relative imports resolve against the cwd.
            //
            // Canonicalized, because `within_root` below compares this against
            // a canonicalized root and says both sides must be in one normal
            // form. `current_dir()` is not: it reports the working directory in
            // whatever spelling the parent set it with, and on Windows a `TEMP`
            // holding an 8.3 short name — `C:\\Users\\RUNNER~1\\…`, which is what
            // a CI runner has — makes this the same directory as the root and
            // not a prefix of it. The `Source::File` arm below has always
            // canonicalized; only `-e` was comparing raw against normal.
            let cwd = std::env::current_dir()
                .map_err(|e| format!("cannot read working directory: {e}"))?;
            let cwd = path::canonicalize(&cwd).unwrap_or(cwd);
            let base = es_runtime_default_providers::path::directory_url(&cwd)
                .ok_or_else(|| "working directory is not absolute".to_string())?;
            let url = base
                .join(INLINE_MODULE)
                .map_err(|e| format!("cannot derive eval specifier: {e}"))?;
            (url.to_string(), code, "<eval>".to_string(), cwd)
        }
    };

    // The entry is read directly rather than through the loader, so it needs the
    // transform applied here — otherwise `esdev app.ts` would strip every file
    // the program imports and choke on the one the user actually named.
    let source = match &config.transform {
        Some(transform) => transform
            .transform(&specifier, source)
            .map_err(|e| format!("{label}: {e}"))?,
        None => source,
    };

    let options = config.options;

    // Default providers — the standalone embedding's host surface.
    let clock = Arc::new(SystemClock::new());
    let timers = Arc::new(TokioTimers);
    // `--allow-net=<hosts>` / `--allow-listen=<addresses>` narrow the addresses
    // the guest may reach and bind (D38). Every provider that opens a socket
    // consults the same list for its half of the pair — `net` and `listen` are
    // one capability each, and which API the guest used to get there is not
    // something the policy should care about.
    let allow_net = address_scope(&config.scopes, Capability::Net)?;
    let allow_listen = address_scope(&config.scopes, Capability::NetListen)?;
    // One trust store for every TLS client the program can reach (D197): the
    // bundled Mozilla roots, or exactly what `--tls-ca` lists. Loaded before
    // anything runs, so a CA file that cannot be trusted stops the process
    // rather than a handshake in production.
    // Which algorithms TLS offers (D271), set once before any connection.
    es_runtime_default_providers::set_tls_profile(options.tls_profile)
        .map_err(|e| e.to_string())?;
    let trust = TrustStore::load(&options.tls_ca)?.with_crl_files(&options.tls_crl)?;
    warn_ignored_ca_variables(bin);
    // Where outbound HTTP goes (D205): `fetch`, the WebSocket client and the
    // exporter, one setting.
    let proxies = resolve_proxies(&options)?;
    warn_ignored_proxy_variables(bin, &options);
    let transport = HttpTransport::new()
        .map_err(|e| format!("http transport: {e}"))?
        .with_trust(trust.clone())
        .with_proxy(proxies.clone());
    let net = Arc::new(match allow_net.clone() {
        Some(allow) => transport.with_allowlist(allow),
        None => transport,
    });
    // Host process view for runtime:process (env/cwd/platform from the OS; args
    // are the user's, after the script/-e). A concrete handle is kept to read
    // the exit code a guest `process.exit()` may request. The `.env` file is
    // loaded only via explicit --env-file (never auto-discovered, D30); its
    // values override the OS env only with --env-override.
    let env_overlay = match &options.env_file {
        Some(file) => dotenv::load(std::path::Path::new(file))?,
        None => Vec::new(),
    };
    // `--allow-env=<names>` narrows the environment snapshot to those names
    // (D38): the capability bit opens the door, the provider decides what is
    // behind it. Unlisted variables are absent rather than unreadable, so the
    // guest cannot even enumerate the names of the host's secrets.
    // Read before `config` is taken apart below, and used for every agent this
    // process builds: the main one here, and each worker through `spec.limits`.
    let max_heap_bytes = options.max_heap_bytes;
    let mut system_process = SystemProcess::new(config.args)
        .with_env(env_overlay, options.env_override)
        .with_env_defaults(options.env_defaults.clone());
    if let Some(names) = config.scopes.get(&Capability::Env) {
        // A withheld variable reads as `undefined`, which looks like one nobody
        // set. The operator, who did set it, is told (D308); the program is not.
        system_process = system_process
            .with_env_allowlist(names.clone())
            .on_withheld_env(move |name| {
                let name = name.escape_debug();
                eprintln!(
                    "{bin}: warning: the program read the environment variable {name}, which is \
                     set but not granted, so it is undefined there. Add {name} to --allow-env \
                     to grant it."
                );
            });
    }
    let process = Arc::new(system_process);
    // Filesystem view for runtime:fs: relative paths resolve under the entry's
    // directory, jailed to the **working directory** (D79). One computation,
    // shared with the module loader below, so the jail and the `node_modules`
    // walk cannot disagree about where the project begins. Nothing on the
    // command line moves it: a sandbox whose boundary is an argument is a
    // boundary the deployment line can widen by accident.
    let fs_root = project_root()?;
    // The program belongs to the directory it is run from. Checked here, once,
    // because left to the loader it surfaces as *every* import escaping the
    // root — one mistake reported a hundred times, in a message about the
    // wrong thing.
    if !path::within_root(&base_dir, &fs_root) {
        return Err(RunError::from(format!(
            "{} is outside the project root {} — run it from its own directory \
             (the sandbox is the working directory, never an argument)",
            base_dir.display(),
            fs_root.display()
        )));
    }
    // `--allow-read=<paths>` / `--allow-write=<paths>` narrow the jail (D38).
    // Entries are resolved against the *working directory*, because that is
    // where the user typed them; the jail's own base is the entry file's
    // directory, which is not what `./data` means on a command line.
    // Canonical for the same reason `base_dir` is: what a `--allow-read` entry
    // resolves to is compared against the jail root, so it has to be spelled the
    // way the root is.
    let flag_dir = std::env::current_dir()
        .map(|cwd| path::canonicalize(&cwd).unwrap_or(cwd))
        .unwrap_or_else(|_| base_dir.clone());
    let allow_read = path_scope(&config.scopes, Capability::FileRead, &flag_dir)?;
    let allow_write = path_scope(&config.scopes, Capability::FileWrite, &flag_dir)?;
    // An unscoped grant under esdev's development default is the whole
    // filesystem (D233); everywhere else it is the jail. A scoped one is what
    // its list says, in both binaries.
    let everywhere = |scope: Option<es_runtime_default_providers::PathAllowlist>| match scope {
        None if config.paths_everywhere => {
            Some(es_runtime_default_providers::PathAllowlist::everywhere())
        }
        scope => scope,
    };
    let allow_read = everywhere(allow_read);
    let allow_write = everywhere(allow_write);
    // An entry outside the jail is not an error: it *adds* that subtree (D54).
    // The jail is still the default boundary and guest code can never move it —
    // only a path typed here can, which is the deployment operator naming a
    // location the project does not contain. A TLS certificate under
    // /etc/letsencrypt is the case this exists for.
    // One jail for every door onto the filesystem (D180): `runtime:fs`,
    // `runtime:wasi` and the embedded database's files resolve through the same
    // `Jail` value, so there is one policy to get right rather than three kept
    // in step by hand.
    let mut jail = Jail::new(&base_dir, &fs_root);
    if let Some(allow) = &allow_read {
        jail = jail.with_read_allowlist(allow.clone());
    }
    if let Some(allow) = &allow_write {
        jail = jail.with_write_allowlist(allow.clone());
    }
    let jail = Arc::new(jail);
    let file_system = Arc::new(SystemFileSystem::with_jail(jail.clone()));
    // The same view, synchronously, for `runtime:wasi` — WASI's syscalls cannot
    // await.
    let sync_file_system = Arc::new(SystemSyncFileSystem::with_jail(jail.clone()));
    // Held here as well as in the providers: the interrupt watcher below needs
    // to ask the signal registry what the guest is watching, and to tell the
    // HTTP servers to stop accepting.
    // `--allow-signals=<names>` narrows which signals may be watched. A watch
    // suppresses the default action, so this is the privilege to decline to die
    // on request, granted one signal at a time.
    let signals = Arc::new(match signal_scope(&config.scopes) {
        Some(names) => SystemSignals::new().with_allowlist(names),
        None => SystemSignals::new(),
    });
    let http_server = Arc::new(match allow_listen.clone() {
        Some(allow) => SystemHttpServer::new().with_listen_allowlist(allow),
        None => SystemHttpServer::new(),
    });
    let mut system_net = SystemNet::new().with_trust(trust.clone());
    if let Some(allow) = allow_net.clone() {
        system_net = system_net.with_allowlist(allow);
    }
    if let Some(allow) = allow_listen.clone() {
        system_net = system_net.with_listen_allowlist(allow);
    }
    if config.permissive {
        system_net = system_net.with_any_socket_path();
    }
    let mut web_socket = match allow_net {
        Some(allow) => SystemWebSocket::new().with_allowlist(allow),
        None => SystemWebSocket::new(),
    };
    if let Some(allow) = allow_listen {
        web_socket = web_socket.with_listen_allowlist(allow);
    }
    let web_socket = web_socket
        .with_trust(trust.clone())
        .with_proxy(proxies.clone());
    let mut commands = match config.scopes.get(&Capability::Run) {
        Some(programs) => SystemCommands::new().with_allowlist(programs.clone()),
        None => SystemCommands::new(),
    };
    // An allowed program the program could rewrite, or re-link, between the
    // check and the exec is not a boundary (D277): refused here, by name,
    // rather than at its first spawn. Not under esdev's whole-filesystem
    // default (D233): a program that may write anywhere the user can is not
    // kept from its own tools by this, and every program would be refused.
    let writes_everywhere =
        config.paths_everywhere && !config.scopes.contains_key(&Capability::FileWrite);
    if config.capabilities.contains(Capability::FileWrite) && !writes_everywhere {
        commands = commands.with_guest_writable(jail.clone());
        if let Some((program, place)) = commands.writable_programs().into_iter().next() {
            return Err(RunError::from(format!(
                "--allow-run admits {}, but --allow-write reaches {} — a program this one can \
                 change is not one it should be allowed to run; keep allowed programs out of \
                 writable directories",
                program.display(),
                place.display()
            )));
        }
    }
    let console: Arc<dyn es_runtime_providers::Console> = config
        .console
        .clone()
        .unwrap_or_else(|| Arc::new(StdoutConsole));
    let providers = HostProviders::new(clock.clone(), console.clone(), net, Arc::new(OsEntropy))
        .with_process(process.clone())
        .with_signals(signals.clone())
        .with_file_system(file_system.clone())
        // `runtime:db`'s embedded engine resolves through the *same* filesystem
        // view, so a database is scoped by `--allow-read`/`--allow-write` exactly
        // as a file is — and the write-ahead log the engine opens beside it is
        // judged by the same list, rather than by nothing.
        .with_embedded_db(Arc::new(SystemEmbeddedDb::new(jail.clone())))
        .with_sync_file_system(sync_file_system)
        .with_net_provider(Arc::new(system_net))
        .with_http_server(http_server.clone())
        .with_web_socket(Arc::new(web_socket))
        // Child processes for runtime:system. Unrestricted unless
        // `--allow-run=<programs>` named the ones that may be spawned (D38) — the
        // same provider seam an embedder uses to grant Run without granting a shell.
        .with_commands(Arc::new(commands))
        // BroadcastChannel's agent cluster is this process: every worker the binary
        // starts shares the hub, so a channel opened in one reaches the rest.
        .with_broadcast(Arc::new(ProcessBroadcastHub::new()))
        // MessagePort queues, so a port transferred into a worker keeps working.
        .with_ports(Arc::new(ProcessPortHub::new()))
        // CPU-bound work off the event loop — `runtime:images` pipelines (D159) —
        // on tokio's blocking pool, which every worker shares.
        .with_task_spawner(Arc::new(TokioTaskSpawner));
    // OpenTelemetry export, when the command line asked for it. Installed as a
    // *provider*, so the spans leave the process without the program holding
    // `net` to reach the collector or `diagnostics` to read its own traces
    // (D89).
    let mut providers = providers;
    if let Some(endpoint) = &options.otel_endpoint {
        let filter = es_runtime::diagnostics::Filter {
            min_duration: options.otel_min_duration_ms.unwrap_or(0.0),
            sample: match options.otel_sample {
                Some(fraction) => (fraction * u64::MAX as f64) as u64,
                None => u64::MAX,
            },
            ..es_runtime::diagnostics::Filter::default()
        };
        providers = providers.with_telemetry(
            Arc::new(
                OtlpHttpSink::new(endpoint.clone())
                    .with_proxy(proxies.clone())
                    .with_trust(&trust),
            ),
            es_runtime::TelemetryConfig {
                sink: None,
                // The entry's file name is a better default than a constant:
                // two services exporting as "esrun" are indistinguishable in a
                // collector, which is the one thing service.name exists to fix.
                service_name: options.otel_service.clone().unwrap_or(service_name),
                filter,
            },
        );
    }
    // Module loader: relative/absolute/file: specifiers resolve as local files,
    // bare specifiers through node_modules (ESM packages only). Based at the
    // entry's directory and rooted at the same project root the filesystem is
    // jailed to — the working directory's project (D25, D79) — so resolution is
    // confined under it and the node_modules walk stops there. Held behind an
    // Arc so dynamic import() can reach it.
    let mut loader_impl = NodeModuleLoader::with_base_and_root(&base_dir, &fs_root)
        .map_err(|e| format!("module loader: {e}"))?
        .with_linked_packages(config.linked_packages.clone())
        .with_conditions(config.conditions);
    // Module files load; anything else only if the transform turns it into a
    // module (D209). Asked of the transform itself, so what it compiles and
    // what the loader admits cannot disagree.
    if let Some(transform) = &config.transform {
        let transform = transform.clone();
        loader_impl = loader_impl.with_module_files(Arc::new(move |specifier: &str| {
            transform.makes_module(specifier)
        }));
    }
    let resolved: Arc<dyn ModuleLoader> = if config.bundler_style_resolution {
        Arc::new(BundlerStyleLoader {
            inner: Arc::new(loader_impl),
        })
    } else {
        Arc::new(loader_impl)
    };
    let resolved: Arc<dyn ModuleLoader> = match &config.package_converter {
        Some(converter) => Arc::new(ConvertingLoader {
            inner: resolved,
            converter: converter.clone(),
        }),
        None => resolved,
    };
    // Outside the converter, so a package an alias names — `react` written,
    // `preact/compat` meant — is the one converted.
    let resolved: Arc<dyn ModuleLoader> = match &config.specifier_alias {
        Some(alias) => Arc::new(AliasingLoader {
            inner: resolved,
            alias: alias.clone(),
        }),
        None => resolved,
    };
    // Outside the alias, as a bundler asks its plugins before applying its own
    // `resolve.alias`; inside the transform, so what a hook loads is compiled
    // like a file.
    let resolved: Arc<dyn ModuleLoader> = match &config.module_hooks {
        Some(hooks) => Arc::new(HookedLoader {
            inner: resolved,
            hooks: hooks.clone(),
        }),
        None => resolved,
    };
    let loader: Arc<dyn ModuleLoader> = match &config.transform {
        Some(transform) => Arc::new(TransformingLoader {
            inner: resolved,
            transform: transform.clone(),
        }),
        None => resolved,
    };

    // Workers. Each gets its own thread and its own isolate, built by this
    // factory *on that thread* — `V8Engine` is `!Send`, so it cannot be built
    // here and moved. Passing the factory rather than reaching for the engine
    // inside the provider is what keeps the worker path engine-agnostic.
    //
    // The snapshot is shared, not copied: `&'static [u8]` from `include_bytes!`,
    // so a worker restores the same blob the main agent did and starts as
    // cheaply.
    let worker_providers = providers.clone();
    let worker_process = process.clone();
    let worker_loader = loader.clone();
    let worker_observer = config.observer.clone();
    // Late-bound, because the host and the runtimes it builds each need the
    // other: a worker must itself be able to start workers (the spec allows
    // nesting, and the capability chain is what bounds it), so the bundle its
    // runtime gets has to name the very host that is being constructed here.
    // Filled in immediately below, and only read on a worker thread — long
    // after.
    let worker_host_slot: Arc<std::sync::OnceLock<Arc<dyn es_runtime_providers::WorkerHost>>> =
        Arc::new(std::sync::OnceLock::new());
    let factory_slot = worker_host_slot.clone();
    let workers = Arc::new(ThreadWorkerHost::new(Arc::new(
        move |spec: &WorkerSpec, scope: Arc<dyn WorkerScope>| {
            let mut providers = worker_providers
                .clone()
                .with_worker_scope(scope)
                // `exit()` inside a worker stops that worker, not the program:
                // halting is already per-agent, but the exit *code* is recorded
                // on a shared provider, so a worker would otherwise decide what
                // the process exits with.
                .with_process(Arc::new(
                    WorkerProcess::new(worker_process.clone()).with_env(spec.env.clone()),
                ));
            if let Some(host) = factory_slot.get() {
                providers = providers.with_workers(host.clone());
            }
            let mut runtime = Runtime::with_snapshot_and_limits(SNAPSHOT, spec.limits, providers)
                .map_err(|e| ProviderError::Other(e.to_string()))?;
            // A worker is traced too, into the same report. Its grants are set
            // at the spawn rather than on the command line, which is exactly
            // where they are hardest to get right — leaving them out would make
            // the trace confidently wrong about a program that uses workers.
            if let Some(observer) = &worker_observer {
                runtime.set_capability_observer(observer.clone());
            }
            Ok((runtime, worker_loader.clone()))
        },
    )));
    let _ = worker_host_slot.set(workers.clone());
    let providers = providers.with_workers(workers.clone());

    // Isolates (D227): many small agents on a pool of threads, computation
    // only. Built from a bundle of their own rather than the program's — a
    // clock, the console, entropy and their channel, and no filesystem,
    // database, sockets, commands, process or workers — so an isolate holds
    // nothing to reach out with even before its empty capability set refuses
    // it. The pool's threads start with the first isolate.
    let isolate_clock = clock.clone();
    let isolate_console = console.clone();
    let isolate_loader = loader.clone();
    let isolates = Arc::new(ThreadWorkerHost::on_pool(
        Arc::new(move |spec: &WorkerSpec, scope: Arc<dyn WorkerScope>| {
            let providers = HostProviders::new(
                isolate_clock.clone(),
                isolate_console.clone(),
                Arc::new(NoNetTransport),
                Arc::new(OsEntropy),
            )
            .with_worker_scope(scope)
            .with_process(Arc::new(IsolateProcess));
            let runtime = Runtime::with_snapshot_and_limits(SNAPSHOT, spec.limits, providers)
                .map_err(|e| ProviderError::Other(e.to_string()))?;
            Ok((runtime, isolate_loader.clone()))
        }),
        Arc::new(IsolatePool::sized_to_cores()),
    ));
    let providers = providers.with_isolates(isolates);

    // Restore the prelude from the snapshot baked in at build time (build.rs)
    // instead of compiling + evaluating it — the bulk of construction cost.
    let mut runtime =
        Runtime::with_snapshot_and_limits(SNAPSHOT, heap_limits(max_heap_bytes), providers)
            .map_err(|e| e.to_string())?;
    // The set the binary resolved from its baseline (D65) and the command line
    // (D38): `esdev` starts from every capability, `esrun` from none.
    // `--allow-all` / `--allow-<name>` widen that start, `--deny-*` narrow it,
    // and here it is simply applied. The entry file has already been read by
    // this point, so a fully denied run still executes what the user named.
    runtime.set_capabilities(config.capabilities);
    if let Some(observer) = &config.observer {
        runtime.set_capability_observer(observer.clone());
    }

    // The binary's own additions to the `runtime:` namespace (`esdev`'s bundler
    // and watcher). After the capability set, so an op that asks what it is
    // allowed to do at registration reads the real answer; before the entry
    // module, because the entry is free to import one on its first line.
    let extension_ctx = ExtensionContext {
        file_system: file_system.clone(),
        base_dir: &base_dir,
        loader: loader.clone(),
    };
    for extension in &config.extensions {
        for op in extension.ops(&extension_ctx) {
            runtime.register_op(op).map_err(|e| e.to_string())?;
        }
        for module in extension.modules() {
            runtime
                .register_module(module.specifier, module.source)
                .map_err(|e| e.to_string())?;
        }
    }

    // Attach the debugger before the entry module is loaded: V8 announces each
    // script to a session as it is compiled, so a debugger that arrives later
    // sees an empty Sources pane. With `--inspect-brk` this blocks here, which
    // is the point — the program has not run a statement yet.
    if let Some(inspector) = config.inspector {
        runtime
            .attach_inspector(
                inspector.transport,
                &es_runtime::InspectorOptions {
                    wait_for_debugger: inspector.wait,
                    context_name: label.clone(),
                },
            )
            .map_err(|e| e.to_string())?;
    }

    // What keeps the loop alive, recorded from the first statement on.
    if options.track_pending_work {
        runtime.track_pending_work();
    }

    // Graceful shutdown on ^C / SIGTERM. Installed before the module runs, so a
    // server that binds immediately is covered from its first request.
    spawn_shutdown_watcher(
        bin,
        signals,
        http_server.clone(),
        runtime.interrupt_handle(),
        options.shutdown_grace,
    );
    if let Some(on_start) = config.on_start {
        on_start(Started {
            bin,
            http: http_server.clone(),
            interrupt: runtime.interrupt_handle(),
            grace: options.shutdown_grace,
        });
    }

    // Execution-time watchdog (SPEC §4): a separate thread terminates the engine
    // after the deadline. Cross-thread V8 termination means even a synchronous
    // infinite loop in a module's top level is stopped. `timed_out` lets us
    // report a timeout distinctly from an ordinary error.
    let timed_out = Arc::new(AtomicBool::new(false));
    if let Some(deadline) = options.timeout {
        let handle = runtime.interrupt_handle();
        let flag = timed_out.clone();
        std::thread::spawn(move || {
            std::thread::sleep(deadline);
            flag.store(true, Ordering::SeqCst);
            handle.terminate();
        });
    }

    // Load the module graph (resolving + reading any imports) and begin
    // evaluating it. Top-level await is native to modules, so no wrapper is
    // needed. A compile/instantiation error or a missing import surfaces here;
    // a top-level throw rejects the evaluation, observed after the drive below.
    let load = runtime.load_module_source(&specifier, &source, loader);
    let loaded = match options.timeout {
        Some(deadline) => match tokio::time::timeout(deadline, load).await {
            Ok(result) => result,
            Err(_) => {
                runtime.interrupt_handle().terminate();
                return Err(RunError::timed_out(options.timeout));
            }
        },
        None => load.await,
    };
    // A guest `process.exit(code)` during the synchronous top level halts the
    // load via the interrupt; exit with that code (not as an error).
    if let Some(code) = process.requested_exit_code() {
        finish_trace(config.observer.as_ref());
        leave(
            options
                .on_exit
                .as_ref()
                .map_or(code, |hook| hook.call(code)),
        );
    }
    if let Err(err) = loaded {
        if timed_out.load(Ordering::SeqCst) {
            return Err(RunError::timed_out(options.timeout));
        }
        return Err(format!("{label}: {err}").into());
    }

    // Drive async work (top-level await, fetch, setTimeout, promise reactions)
    // to quiescence. The timeout is a backstop for runaways that live in async
    // callbacks, which yield to the executor (where a blocking watchdog can't
    // preempt them).
    // Failures are handed over *as they happen* rather than collected for a
    // quiescence that a server never reaches: an unhandled rejection or a throw
    // out of a timer in a long-running program was only printed when the
    // process finally exited, which for a listening server is never. They are
    // still counted, so the exit status is unchanged.
    // Buffered for one tick rather than printed from the sink directly, because
    // the entry module's *own* top-level throw also arrives here as an unhandled
    // rejection — and that failure is reported once, below, as an uncaught
    // exception naming the file. Each batch is flushed after the tick that
    // produced it, against the evaluation state as it stands then: the state is
    // read live off the module's promise, so a tick that rejected it already
    // reads `Failed` and that one failure is dropped. Nothing waits for the
    // module to settle — a program parked on a top-level `await` (a promise that
    // never settles, an awaited signal) may never settle, and its failures were
    // held unreported for as long as it ran (D239).
    let pending = Arc::new(Mutex::new(Vec::<Failure>::new()));
    let sink = pending.clone();
    let ending = Ending::new(options.on_end.clone(), clock.clone());
    let driver = Driver::new(clock, timers).reporting_failures_to(move |failure| {
        let (headline, error) = match failure {
            // From a timer callback, a signal handler, an event listener or
            // `reportError()` alike (D240): the stack below says where.
            DriveFailure::UncaughtError(e) => ("uncaught exception", e),
            DriveFailure::UnhandledRejection(e) => ("unhandled promise rejection", e),
            // The enum is non-exhaustive; anything added later is still reported
            // rather than silently dropped.
            other => {
                sink.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(Failure {
                        text: format!("error: {other:?}"),
                        body: String::new(),
                    });
                return;
            }
        };
        let body = error.to_string();
        sink.lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Failure {
                text: format!("error: {headline}\n{body}"),
                body,
            });
    });
    let reported = Arc::new(AtomicI32::new(0));
    // Stopped as soon as the entry module's evaluation *fails*, rather than at
    // quiescence. A program whose top-level code threw has already failed, and
    // anything it started before throwing — a server holding a listener is the
    // ordinary case — keeps the loop alive forever, so waiting for the drive to
    // return meant the exception was never reported and the process never
    // exited. It ran on, serving, with the error discarded.
    //
    // Reported below by the existing `ModuleEvalState::Failed` check, which
    // until now could only be reached by programs that happened to quiesce.
    let flush_pending = pending.clone();
    let flush_count = reported.clone();
    let still = &ending;
    let drive = driver.drive_while(&mut runtime, move |rt| {
        let state = rt.module_eval_state();
        flush_failures(&flush_pending, &flush_count, &state);
        // A top-level `await` nothing can settle would park the loop for ever,
        // with nothing to wake it (D248): stop, and report it below.
        !matches!(state, ModuleEvalState::Failed(_))
            && !rt.module_eval_stalled()
            && still.keep_going(rt, &state)
    });
    // An idle loop asks nothing, so the end of the grace is waited for here.
    let drive = async {
        tokio::select! {
            outcome = drive => Some(outcome),
            () = ending.overdue() => None,
        }
    };
    let outcome = match options.timeout {
        Some(deadline) => match tokio::time::timeout(deadline, drive).await {
            Ok(outcome) => outcome,
            // An idle loop is parked where the watchdog's interrupt cannot
            // reach it, so this deadline is what ends that case.
            Err(_) => {
                runtime.interrupt_handle().terminate();
                return Err(RunError::timed_out(options.timeout));
            }
        },
        None => drive.await,
    };

    // Ship whatever telemetry the last turn recorded, and wait for it. Export
    // hands the payload over and returns so the loop is never blocked on a
    // collector, which means there is normally something still in flight here —
    // and a run that finishes quickly is often the one worth having a trace of.
    //
    // Bounded (D249): the exporter's own timeout is 10 s, so a collector that
    // never answers held a finished run open for all of it. A reachable one
    // answers in milliseconds; an unreachable one loses the batch either way.
    let _ = tokio::time::timeout(TELEMETRY_FLUSH_BOUND, runtime.flush_telemetry()).await;

    // A guest `process.exit(code)` from async code halts the drive via the
    // interrupt; exit with that code rather than reporting the termination.
    if let Some(code) = process.requested_exit_code() {
        finish_trace(config.observer.as_ref());
        leave(
            options
                .on_exit
                .as_ref()
                .map_or(code, |hook| hook.call(code)),
        );
    }

    // The drive also returns, `Ok`, when the engine was terminated under it —
    // which is how both the watchdog and the heap guard stop a program. Each
    // records why; the reason is read here rather than inferred from which of
    // the two deadlines above happened to fire first, so a timeout is always a
    // timeout and running out of heap is never a quiet success.
    if timed_out.load(Ordering::SeqCst) {
        return Err(RunError::timed_out(options.timeout));
    }
    if runtime.heap_limit_exceeded() {
        return Err(format!("{label}: execution terminated: heap limit exceeded").into());
    }

    // The drive returned because a graceful shutdown drained the servers. The
    // guest is done, but its last responses have only been *handed* to the HTTP
    // transport — exiting now would turn them into empty replies, which is the
    // very failure the drain exists to prevent. Wait for the connections to
    // close, then report the interruption in the status an orchestrator reads.
    let shutdown_code = SHUTDOWN_CODE.load(Ordering::SeqCst);
    if shutdown_code != 0 {
        if !http_server.wait_for_idle(options.shutdown_grace).await {
            eprintln!("{bin}: shutdown grace expired with requests still in flight");
        }
        finish_trace(config.observer.as_ref());
        leave(shutdown_code);
    }

    // A top-level throw (or a rejected top-level await) fails the module's
    // evaluation. Report it as the primary error — its rejection also shows up
    // in `rejections`, so it is the one uncaught-rejection we don't re-report.
    if let ModuleEvalState::Failed(message) = runtime.module_eval_state() {
        return Err(format!("uncaught exception in {label}\n{message}").into());
    }
    // Still waiting at a top-level `await` that nothing left can settle — Deno
    // reports the same, and Node exits 13 with a warning (D248).
    if runtime.module_eval_stalled() {
        return Err(format!(
            "top-level await in {label} never settled: it waits on a promise that nothing \
             left in the program can resolve (no timer, I/O or other work is pending)"
        )
        .into());
    }

    ending.report(&runtime);

    // Anything the drive stopped before flushing, on the same terms.
    flush_failures(&pending, &reported, &runtime.module_eval_state());

    // Everything was printed the moment it happened, so this is only the exit
    // status: repeating the messages would report each failure twice.
    let count = reported.load(Ordering::SeqCst);
    if count > 0 {
        let plural = if count == 1 { "" } else { "s" };
        return Err(format!("{count} unhandled failure{plural} — reported above").into());
    }
    let _ = &outcome;
    Ok(())
}

/// Decides when a run with an [`EndHook`](crate::args::EndHook) is over.
struct Ending {
    hook: Option<crate::args::EndHook>,
    clock: Arc<dyn es_runtime_providers::Clock>,
    /// When it was first seen to be finished, and has been since.
    since: std::cell::Cell<Option<tokio::time::Instant>>,
    seen: tokio::sync::Notify,
}

impl Ending {
    fn new(
        hook: Option<crate::args::EndHook>,
        clock: Arc<dyn es_runtime_providers::Clock>,
    ) -> Self {
        Self {
            hook,
            clock,
            since: std::cell::Cell::new(None),
            seen: tokio::sync::Notify::new(),
        }
    }

    /// Whether the loop should take another turn.
    fn keep_going(&self, runtime: &Runtime, state: &ModuleEvalState) -> bool {
        let Some(hook) = &self.hook else {
            return true;
        };
        // A module still at a top-level `await` has more to do, whatever its
        // tests so far have done; and a finished run can start again.
        if !matches!(state, ModuleEvalState::Completed) || !(hook.finished)() {
            self.since.set(None);
            return true;
        }
        let since = self.since.get().unwrap_or_else(|| {
            let now = tokio::time::Instant::now();
            self.since.set(Some(now));
            self.seen.notify_one();
            now
        });
        let left = hook.grace.saturating_sub(since.elapsed());
        let left_ms = u64::try_from(left.as_millis()).unwrap_or(u64::MAX);
        !left.is_zero()
            && runtime.has_work_due_by(self.clock.monotonic_ms().saturating_add(left_ms))
    }

    /// Resolves once the run has been finished for the whole of the grace.
    async fn overdue(&self) {
        let Some(hook) = &self.hook else {
            return std::future::pending().await;
        };
        loop {
            self.seen.notified().await;
            while let Some(since) = self.since.get() {
                if since.elapsed() >= hook.grace {
                    return;
                }
                tokio::time::sleep_until(since + hook.grace).await;
            }
        }
    }

    /// Tells the hook what a finished run left pending, if anything.
    fn report(&self, runtime: &Runtime) {
        if let (Some(hook), Some(since)) = (&self.hook, self.since.get()) {
            let work = runtime.pending_work();
            if !work.is_empty() {
                (hook.left)(work, since.elapsed() >= hook.grace);
            }
        }
    }
}

/// Resolves import specifiers as a run's module loader does — the same
/// node_modules walk and bundler-style fallbacks, confined to `root` — without
/// running anything. For tools that map which modules import which.
pub struct SourceResolver {
    loader: Arc<dyn ModuleLoader>,
}

impl SourceResolver {
    /// A resolver for the project at `root`.
    pub fn new(root: &std::path::Path) -> Result<Self, String> {
        Self::with_linked(root, Arc::default(), &[])
    }

    /// The same resolver, with `alias` applied first — as a run that has one
    /// applies it, so a tool mapping imports agrees with the run about what
    /// `@/db` is.
    #[must_use]
    pub fn with_alias(self, alias: Arc<dyn SpecifierAlias>) -> Self {
        Self {
            loader: Arc::new(AliasingLoader {
                inner: self.loader,
                alias,
            }),
        }
    }

    /// A resolver for the project at `root` that also admits the packages it
    /// links from outside itself, and asserts `conditions`, as a run given the
    /// same ones does.
    pub fn with_linked(
        root: &std::path::Path,
        linked: Arc<es_runtime_default_providers::LinkedPackages>,
        conditions: es_runtime_default_providers::ExtraConditions,
    ) -> Result<Self, String> {
        let inner = NodeModuleLoader::with_base_and_root(root, root)
            .map_err(|e| format!("module loader: {e}"))?
            .with_linked_packages(linked)
            .with_conditions(conditions);
        Ok(Self {
            loader: Arc::new(BundlerStyleLoader {
                inner: Arc::new(inner),
            }),
        })
    }

    /// The URL `specifier` names when imported from the module at `referrer`
    /// (a URL), or `None` when it names nothing that resolves.
    pub fn resolve(&self, specifier: &str, referrer: &str) -> Option<String> {
        self.loader.resolve_sync(specifier, referrer)?.ok()
    }
}

/// The one root a run has: **the working directory**, exactly (D79).
///
/// No walk and no marker file. The cwd rather than the entry file, because an
/// entry is a path someone typed and a root derived from one moves when the
/// argument moves; and the cwd *itself* rather than the project detected around
/// it, because not walking is what makes the boundary safe — a `package.json`
/// two directories up is not a permission, and looking for one only means the
/// jail can silently be wider than the directory the operator is standing in.
///
/// A missing manifest is therefore not an error: an image holding `dist/` and
/// `node_modules/` and no `package.json` is a perfectly ordinary deployment,
/// and its jail is that directory either way.
///
/// Two working directories are refused instead, because they are enormous by
/// nature and being in one is always an accident:
/// - a **filesystem root** — an unset `WORKDIR` / missing `WorkingDirectory=`,
///   where the jail would be every file on the machine;
/// - the **home directory** — cron's default, where it would be every key,
///   credential and profile the user owns.
fn project_root() -> Result<std::path::PathBuf, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("cannot read working directory: {e}"))?;
    let root = path::canonicalize(&cwd).unwrap_or(cwd);
    if root.parent().is_none() {
        return Err(format!(
            "refusing to run with {} as the project root — the sandbox is the \
             working directory, and this one is the whole filesystem.\n\n\
             Set the application directory: WORKDIR in a container, \
             WorkingDirectory= in a systemd unit, or cd there first.",
            root.display()
        ));
    }
    if home_dir().is_some_and(|home| home == root) {
        return Err(format!(
            "refusing to run with your home directory ({}) as the project root — \
             the sandbox is the working directory, and that one holds every key \
             and credential you own.\n\n\
             Run from the application's own directory (cron starts in $HOME; \
             give the job a cd, or the unit a WorkingDirectory=).",
            root.display()
        ));
    }
    Ok(root)
}

/// The user's home directory, canonicalized, from the environment the process
/// was started in. `None` when it is unset or unreadable — one fewer directory
/// refused, never a run blocked by a variable that was not there.
fn home_dir() -> Option<std::path::PathBuf> {
    let raw = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|value| !value.is_empty())?;
    path::canonicalize(std::path::PathBuf::from(raw)).ok()
}

/// Tells the capability observer, if there is one, that the run is over.
///
/// Called once by [`run`] for every ordinary way out, and explicitly at the
/// three that leave through `process::exit` — which no wrapper can catch, and
/// which for a server stopped with ^C is *every* run of the thing this exists to
/// help with. Implementations report at most once, so both paths firing is safe.
fn finish_trace(observer: Option<&es_runtime::SharedObserver>) {
    if let Some(observer) = observer {
        observer.run_finished();
    }
}

/// The ceilings this run's agents are built with.
///
/// A standalone binary is not the embeddable library: it *is* the process, so it
/// takes the machine's answer rather than the library's conservative 256 MiB —
/// which on a 16 GiB host is a sixteenth of what Node and Deno would give the
/// same script, and does not move when the host does. `--max-heap=<mb>` pins it
/// instead.
///
/// It applies to workers as well, because a worker derives its limits from the
/// agent that started it: one number bounds the process, however many agents it
/// ends up with.
fn heap_limits(max_heap_bytes: Option<usize>) -> es_runtime_common::Limits {
    let limits = es_runtime_common::Limits::default();
    match max_heap_bytes {
        Some(bytes) => limits.with_heap_limit_bytes(bytes),
        None => limits.with_system_heap_limit(),
    }
}

#[cfg(test)]
mod bundler_style {
    use super::BundlerStyleLoader as Loader;

    /// A directory with no index is refused by the specifier the program
    /// wrote, not by the absolute URL it resolved to (D141).
    #[test]
    fn a_directory_without_an_index_is_named_as_written() {
        let err = super::names_a_directory("./src");
        assert_eq!(
            err.code(),
            Some(es_runtime_common::ErrorCode::IsDirectory),
            "{err}"
        );
        let message = err.to_string();
        assert!(message.contains("\"./src\""), "{message}");
        assert!(!message.contains("file://"), "{message}");
    }

    /// A relative specifier with no extension is the whole reason this exists.
    #[test]
    fn an_extensionless_relative_specifier_gets_the_source_spellings() {
        let tried = Loader::candidates("./util");
        assert_eq!(tried.first().map(String::as_str), Some("./util.ts"));
        assert!(tried.contains(&"./util.tsx".to_string()));
        assert!(tried.contains(&"./util.js".to_string()));
        // …and then the directory it might be.
        assert!(tried.contains(&"./util/index.ts".to_string()));
        // TypeScript first: a project mid-migration has both, and the source
        // is the file being edited.
        let ts = tried.iter().position(|c| c == "./util.ts");
        let js = tried.iter().position(|c| c == "./util.js");
        assert!(ts < js, "{tried:?}");
    }

    /// `../../src` — a directory, which the strict resolver *finds* and then
    /// fails to read. Its index is what the specifier meant.
    #[test]
    fn a_directory_is_tried_as_its_index() {
        let tried = Loader::candidates("../../src");
        assert!(
            tried.contains(&"../../src/index.ts".to_string()),
            "{tried:?}"
        );
        assert!(
            Loader::candidates("./src/").contains(&"./src/index.ts".to_string()),
            "a trailing slash must not double up"
        );
    }

    /// TypeScript's own advice is to import `./util.js` for `util.ts`, so
    /// source that has not been built yet says `.js` and means `.ts`.
    #[test]
    fn a_js_specifier_falls_back_to_the_typescript_that_will_become_it() {
        assert_eq!(
            Loader::candidates("./util.js"),
            vec!["./util.ts", "./util.tsx", "./util.mts"]
        );
        assert_eq!(
            Loader::candidates("./util.mjs"),
            vec!["./util.ts", "./util.tsx", "./util.mts"]
        );
    }

    /// What it must **not** answer. A bare name is the loader's own business,
    /// and a typo with an extension is an error rather than an invitation to
    /// invent a file.
    #[test]
    fn nothing_else_is_guessed_at() {
        assert!(Loader::candidates("lodash").is_empty());
        assert!(Loader::candidates("runtime:fs").is_empty());
        assert!(Loader::candidates("https://example.com/m.js").is_empty());
        // `./util.tsx` was tried strictly and was not there.
        assert!(Loader::candidates("./util.tsx").is_empty());
        // A name with a dot in it is a name, not an extension to strip.
        assert!(Loader::candidates("./v1.2/thing.css").is_empty());
    }

    /// A query belongs to the module, not the file: the spellings are tried on
    /// the path, and the query is put back on each.
    #[test]
    fn a_query_is_kept_through_the_spellings() {
        let tried = Loader::candidates("./util?v=2");
        assert_eq!(tried.first().map(String::as_str), Some("./util.ts?v=2"));
        assert!(tried.contains(&"./util/index.ts?v=2".to_string()));
        assert_eq!(
            Loader::candidates("./util.js?v=2#x"),
            vec!["./util.ts?v=2#x", "./util.tsx?v=2#x", "./util.mts?v=2#x"]
        );
    }

    /// An absolute path is as relative as a relative one, for this purpose.
    #[test]
    fn an_absolute_path_is_answered_too() {
        assert!(Loader::candidates("/p/src/util").contains(&"/p/src/util.ts".to_string()));
    }
}

#[cfg(test)]
mod proxy_variables {
    use super::distinct_names;

    #[test]
    fn a_variable_spelled_twice_is_named_once_where_names_ignore_case() {
        let both = ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY"];
        assert_eq!(
            distinct_names(both.into_iter(), true),
            ["HTTP_PROXY", "HTTPS_PROXY"]
        );
        assert_eq!(
            distinct_names(both.into_iter(), false),
            ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY"]
        );
    }
}
