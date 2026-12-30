//! A module `esdev` runs unbundled, put through the passes a build installs.
//!
//! `esdev test`, `--dom`, `esdev <file>` and global setup load modules one at
//! a time through the runtime's loader rather than through a bundler. What a
//! module *is* has to be the same either way (D148): a component whose `.jsx`
//! is compiled by a framework's plugin, a route map a plugin generates, a
//! stylesheet a component imports, an image. So the loader asks the same passes
//! the bundler would, in the same order:
//!
//! ```text
//!   import "./page.jsx"
//!     resolve   esdev's passes, then the project's plugins — pre, normal, post
//!               first answer wins; none → the runtime's own resolution
//!     load      the same, first answer wins; none → the file is read
//!     transform every pass whose filter admits the module, in order
//!     compile   types stripped, JSX the project's way (crate::transform)
//! ```
//!
//! # What does not cross
//!
//! `end` and `bundle` describe a bundle, and there is none. A hook's
//! `ctx.emit()` fails, because nothing is written. What a plugin prepares in
//! `start` is what its other hooks answer from, so that one does run: once,
//! before the first module loads (D301).
//!
//! # Why it blocks
//!
//! The runtime asks for a module's resolution and source synchronously
//! (`import.meta.resolve` has nowhere to await), and a hook's answer comes from
//! another thread — the plugin isolate. Waiting on it here is what every module
//! load already does for the file read; the isolate never waits on this thread,
//! so there is nothing for the two to deadlock over.
//!
//! # A module with no file
//!
//! A hook may answer `resolve` with an id that names no file (`virtual: true`,
//! or anything that is not an absolute path). It is loaded under
//! [`VIRTUAL`], a scheme of esdev's own, so it cannot be mistaken for a file
//! and the runtime's file read never sees it. What it imports resolves against
//! the project root, since it has no directory of its own.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use es_runtime_cli_common::SourceResolver;
use es_runtime_cli_common::run::{ModuleHooks, SourceTransform};

use crate::contract::{self, Hook};
use crate::plugins::wait;

/// The scheme a module with no file behind it is loaded under.
pub const VIRTUAL: &str = "esdev-virtual:";

/// The passes for a module run unbundled, and the compiler after them.
pub struct Pipeline {
    /// esdev's own passes first, then the project's plugins, as a build
    /// installs them. Each hook orders them by its own `order`.
    passes: Passes,
    /// Each pass's context, in the order of `passes`: `ctx.resolve()` has to
    /// know who is asking, for `skipSelf`.
    contexts: Vec<Arc<dyn contract::Context>>,
    /// What compiles the module once the passes are done with it.
    then: Arc<dyn SourceTransform>,
    root: PathBuf,
    /// Whether the modules run against a document.
    pub dom: bool,
    /// What the plugins' `start` said the whole run is read from.
    pub depends_on: Vec<PathBuf>,
    /// What a `load` answered, for the `transform` of the same module: the
    /// type it said the code is, and the map that starts the chain.
    loaded: Mutex<HashMap<String, Loaded>>,
}

struct Loaded {
    module_type: Option<String>,
    map: Option<String>,
}

type Passes = Arc<[Arc<dyn contract::Pass>]>;

/// A module after every pass that wanted it.
struct Passed {
    code: String,
    kind: String,
    /// `None` when a pass changed the module without a map.
    maps: Option<Vec<String>>,
    depends_on: Vec<String>,
}

/// A module as the passes leave it, for a reader that runs nothing.
pub struct Read {
    pub code: String,
    /// What the code is now: `"js"`, `"tsx"`, `"css"`, …
    pub kind: String,
    /// The files the passes read for it that nothing imports.
    pub depends_on: Vec<PathBuf>,
}

/// The pipeline every unbundled run in this project loads through: the
/// project's plugins behind esdev's own passes, and `then` after them.
///
/// `site` is what the plugins read as `ctx.command`, `ctx.platform`,
/// `ctx.target`, `ctx.hot`, `ctx.sourcemap` and `ctx.base`.
pub async fn pipeline(
    source: &crate::settings::Source,
    site: &contract::Site,
    then: Arc<dyn SourceTransform>,
) -> Result<Arc<Pipeline>, String> {
    assemble(source, site, then, false).await
}

/// The same pipeline for a question about the modules rather than a run of
/// them ([`crate::related`]): what a plugin logs is left for the run to say.
pub async fn silent(
    source: &crate::settings::Source,
    site: &contract::Site,
) -> Result<Arc<Pipeline>, String> {
    let then = Arc::new(crate::transform::TypeStripper::new());
    assemble(source, site, then, true).await
}

async fn assemble(
    source: &crate::settings::Source,
    site: &contract::Site,
    then: Arc<dyn SourceTransform>,
    quiet: bool,
) -> Result<Arc<Pipeline>, String> {
    let mut passes: Vec<Arc<dyn contract::Pass>> = vec![
        // What they collect is dropped: nothing is written by a run, and a
        // name or a URL is all an importing module sees.
        Arc::new(crate::cssmodules::CssModules::new(
            &source.root,
            crate::cssmodules::Collected::new(),
            false,
        )),
        Arc::new(crate::assets::Assets::new(crate::assets::Emitted::new())),
    ];
    if let Some(host) = crate::plugins::host(source).await? {
        passes.extend(host.passes(site));
    }
    let resolution = source.resolution(crate::resolve::unbundled(site));
    let resolver =
        SourceResolver::with_linked(&source.root, resolution.linked, resolution.conditions)
            .ok()
            .map(|resolver| resolver.with_alias(resolution.alias));
    let mut pipeline = Pipeline::new(passes, &source.root, then, resolver, quiet);
    pipeline.dom = site.platform == Some("browser");
    pipeline.start().await?;
    Ok(Arc::new(pipeline))
}

impl Pipeline {
    pub fn new(
        passes: Vec<Arc<dyn contract::Pass>>,
        root: &Path,
        then: Arc<dyn SourceTransform>,
        resolver: Option<SourceResolver>,
        quiet: bool,
    ) -> Pipeline {
        let passes: Passes = passes.into();
        let base = RunContext {
            quiet,
            resolver: resolver.map(Arc::new),
            passes: passes.clone(),
            ..RunContext::new(root, EMIT_IN_A_RUN)
        };
        let contexts = (0..passes.len())
            .map(|me| Arc::new(base.asked_by(me, None)) as Arc<dyn contract::Context>)
            .collect();
        Pipeline {
            passes,
            contexts,
            then,
            root: root.to_path_buf(),
            dom: false,
            depends_on: Vec::new(),
            loaded: Mutex::new(HashMap::new()),
        }
    }

    /// Tells the passes the run is starting.
    async fn start(&mut self) -> Result<(), String> {
        let mut files = Vec::new();
        for (pass, ctx) in self.ordered(Hook::Start) {
            files.extend(
                pass.start(ctx)
                    .await
                    .map_err(|e| format!("[plugin {}] start\n{e}", pass.name()))?,
            );
        }
        self.depends_on = self.absolute(files);
        Ok(())
    }

    fn absolute(&self, files: Vec<String>) -> Vec<PathBuf> {
        files.into_iter().map(|file| self.root.join(file)).collect()
    }

    fn ordered(
        &self,
        hook: Hook,
    ) -> impl Iterator<Item = (&Arc<dyn contract::Pass>, &Arc<dyn contract::Context>)> {
        order_of(&self.passes, hook)
            .into_iter()
            .map(|at| (&self.passes[at], &self.contexts[at]))
    }

    /// The first answer a `load` gives for the module `id`.
    fn ask_load(&self, id: &str) -> Result<Option<contract::ModuleResult>, String> {
        for (pass, ctx) in self.ordered(Hook::Load) {
            if !Self::admits(pass, Hook::Load, id, None) {
                continue;
            }
            let answer = wait(pass.load(id, ctx))
                .map_err(|e| format!("[plugin {}] {id}\n{e}", pass.name()))?;
            if answer.is_some() {
                return Ok(answer);
            }
        }
        Ok(None)
    }

    /// The module at `specifier` (a URL, or a virtual module's) as a run would
    /// hand it to the compiler. `None` for one that is not the passes' to see,
    /// and for a file that is not text.
    pub fn read(&self, specifier: &str) -> Result<Option<Read>, String> {
        let Some(id) = Self::pass_id(specifier) else {
            return Ok(None);
        };
        let (code, loaded, mut files) = match self.ask_load(&id)? {
            Some(answer) => (
                answer.code,
                Some(Loaded {
                    module_type: answer.module_type,
                    map: None,
                }),
                answer.depends_on,
            ),
            None if specifier.starts_with(VIRTUAL) => return Err(unanswered(&id)),
            None => match std::fs::read_to_string(&id) {
                Ok(text) => (text, None, Vec::new()),
                Err(_) => return Ok(None),
            },
        };
        let passed = self.through_passes(&id, code, loaded)?;
        files.extend(passed.depends_on);
        Ok(Some(Read {
            code: passed.code,
            kind: passed.kind,
            depends_on: self.absolute(files),
        }))
    }

    fn admits(pass: &Arc<dyn contract::Pass>, hook: Hook, id: &str, code: Option<&str>) -> bool {
        pass.hooks()
            .get(hook)
            .is_some_and(|spec| spec.filter.admits(id, code))
    }

    /// `source` after every pass whose filter admits `id`, and the maps of the
    /// passes that changed it, in the order they ran — starting with the map a
    /// `load` returned.
    ///
    /// The maps are `None` when a pass changed the module without one: the
    /// chain back to the file is broken, and a stack frame is better left on
    /// the compiled line than moved to a wrong one.
    fn through_passes(
        &self,
        id: &str,
        mut source: String,
        loaded: Option<Loaded>,
    ) -> Result<Passed, String> {
        let mut depends_on = Vec::new();
        let mut module_type = loaded
            .as_ref()
            .and_then(|loaded| loaded.module_type.clone())
            .unwrap_or_else(|| module_type(id));
        let mut maps: Option<Vec<String>> =
            Some(loaded.and_then(|loaded| loaded.map).into_iter().collect());
        for (pass, ctx) in self.ordered(Hook::Transform) {
            if !Self::admits(pass, Hook::Transform, id, Some(&source)) {
                continue;
            }
            let answer = wait(pass.transform(&source, id, &module_type, ctx))
                .map_err(|e| format!("[plugin {}] {id}\n{e}", pass.name()))?;
            if let Some(result) = answer {
                depends_on.extend(result.depends_on);
                if result.code != source {
                    match (&mut maps, result.map) {
                        (Some(maps), Some(map)) => maps.push(map),
                        _ => maps = None,
                    }
                }
                source = result.code;
                if let Some(changed) = result.module_type {
                    module_type = changed;
                }
            }
        }
        Ok(Passed {
            code: source,
            kind: module_type,
            maps,
            depends_on,
        })
    }

    /// The id a pass names a module by: a path for a file, the id a `resolve`
    /// invented for a virtual module. `None` for what is this binary's own, or
    /// anything else no pass has a say in.
    fn pass_id(specifier: &str) -> Option<String> {
        if let Some(id) = specifier.strip_prefix(VIRTUAL) {
            return Some(id.to_string());
        }
        url::Url::parse(specifier)
            .ok()
            .filter(|url| url.scheme() == "file")
            .and_then(|mut url| {
                url.set_query(None);
                url.set_fragment(None);
                es_runtime_default_providers::path::file_path(&url)
            })
            .map(|path| path.to_string_lossy().into_owned())
    }
}

impl ModuleHooks for Pipeline {
    fn resolve(&self, specifier: &str, referrer: &str) -> Result<Option<String>, String> {
        // `runtime:` is this binary's own namespace; nothing is resolved there
        // but the modules it ships.
        if specifier.starts_with("runtime:") {
            return Ok(None);
        }
        // What the compiler wrote into a module, not the module's own import.
        if let Some(helper) = crate::helpers::resolve(specifier, referrer) {
            return Ok(Some(helper));
        }
        let importer = Self::pass_id(referrer);
        for (pass, ctx) in self.ordered(Hook::Resolve) {
            if !Self::admits(pass, Hook::Resolve, specifier, None) {
                continue;
            }
            let answer =
                wait(pass.resolve(specifier, importer.as_deref(), referrer.is_empty(), ctx))
                    .map_err(|e| format!("[plugin {}] {specifier}\n{e}", pass.name()))?;
            let contract::Resolved::To {
                id,
                external,
                virtual_module,
            } = answer
            else {
                continue;
            };
            // External means "not part of the bundle"; unbundled, that is
            // every import, and the runtime resolves it as written.
            if external != contract::External::No {
                return Ok(None);
            }
            if virtual_module || !Path::new(&id).is_absolute() {
                return Ok(Some(format!("{VIRTUAL}{id}")));
            }
            return es_runtime_default_providers::path::file_url(&id)
                .map(|url| Some(url.to_string()))
                .ok_or_else(|| {
                    format!(
                        "[plugin {}] resolved {specifier} to {id}, which is not a path",
                        pass.name()
                    )
                });
        }
        // A generated module imports a file by its path, as a bundle allows.
        Ok(
            es_runtime_default_providers::path::absolute_specifier_url(specifier)
                .map(|url| url.to_string()),
        )
    }

    fn referrer(&self, referrer: &str) -> Option<String> {
        // A file in the project root that is not there: relative specifiers
        // resolve against the root, and packages from the project's own
        // `node_modules`.
        referrer.starts_with(VIRTUAL).then(|| {
            es_runtime_default_providers::path::file_url(self.root.join("[virtual]"))
                .map(|url| url.to_string())
                .unwrap_or_default()
        })
    }

    fn load(&self, specifier: &str) -> Result<Option<String>, String> {
        if let Some(helper) = crate::helpers::load(specifier) {
            return Ok(Some(helper));
        }
        let virtual_module = specifier.starts_with(VIRTUAL);
        let Some(id) = Self::pass_id(specifier) else {
            return Ok(None);
        };
        if let Some(result) = self.ask_load(&id)? {
            if let Ok(mut held) = self.loaded.lock() {
                held.insert(
                    id,
                    Loaded {
                        module_type: result.module_type,
                        map: result.map,
                    },
                );
            }
            return Ok(Some(result.code));
        }
        if virtual_module {
            return Err(unanswered(&id));
        }
        Ok(None)
    }
}

impl SourceTransform for Pipeline {
    fn reserved_query(&self) -> Option<&'static str> {
        self.then.reserved_query()
    }

    /// A file a pass turns into a module (each says what it takes — see
    /// [`contract::Pass::makes_module`]), or one the compiler after the passes
    /// claims (D209). A `load` that answers supplies the code itself and
    /// never reaches the loader.
    fn makes_module(&self, specifier: &str) -> bool {
        let claimed = Self::pass_id(specifier)
            .is_some_and(|id| self.passes.iter().any(|pass| pass.makes_module(&id)));
        claimed || self.then.makes_module(specifier)
    }

    fn transform(&self, specifier: &str, source: String) -> Result<String, String> {
        if crate::helpers::is_helper(specifier) {
            return Ok(source);
        }
        // A mocked module is not the file's source at all, and the compiler
        // after this replaces it whole; a pass has nothing to say about it.
        if crate::module_mocks::synthetic(specifier).is_some() {
            return self.then.transform(specifier, source);
        }
        let Some(id) = Self::pass_id(specifier) else {
            return self.then.transform(specifier, source);
        };
        let loaded = self
            .loaded
            .lock()
            .ok()
            .and_then(|mut held| held.remove(&id));
        let Passed {
            code: source,
            kind,
            maps,
            ..
        } = self.through_passes(&id, source, loaded)?;
        // What the passes say the code now is, when that is not what the name
        // says: a plugin that compiled `widget.component` to JSX, or turned a
        // `.jsx` into plain JavaScript. The compiler goes by it, as the
        // bundler does.
        let compile = |source: String| {
            if kind == module_type(&id) {
                self.then.transform(specifier, source)
            } else {
                self.then.transform_as(specifier, source, &kind)
            }
        };
        let path = Path::new(&id);
        let Some(mut chain) = maps
            .filter(|maps| !maps.is_empty())
            .filter(|_| !specifier.starts_with(VIRTUAL))
        else {
            return compile(source);
        };
        // What the compiler registers maps its output to the passes' output,
        // not to the file. Forgotten first, so a map registered by an earlier
        // load of this file is not mistaken for this one's.
        es_runtime_cli_common::sourcemap::forget(path);
        let compiled = compile(source)?;
        chain.extend(es_runtime_cli_common::sourcemap::registered(path));
        if let Some(whole) = collapse(&chain) {
            es_runtime_cli_common::sourcemap::register(path, &whole);
        }
        Ok(compiled)
    }
}

/// The passes that declared `hook`, in the order a build calls them: `pre`,
/// then unordered, then `post`, each in the order they were installed.
fn ordered(passes: &[Arc<dyn contract::Pass>], hook: Hook) -> Vec<&Arc<dyn contract::Pass>> {
    order_of(passes, hook)
        .into_iter()
        .map(|at| &passes[at])
        .collect()
}

/// [`ordered`], as places in `passes`.
fn order_of(passes: &[Arc<dyn contract::Pass>], hook: Hook) -> Vec<usize> {
    let mut places: Vec<usize> = (0..passes.len())
        .filter(|at| passes[*at].hooks().get(hook).is_some())
        .collect();
    places.sort_by_key(|at| match passes[*at].hooks().get(hook).map(|h| h.order) {
        Some(contract::Order::Pre) => 0,
        Some(contract::Order::Post) => 2,
        _ => 1,
    });
    places
}

/// What a virtual module nobody loads is reported as.
fn unanswered(id: &str) -> String {
    format!(
        "{id} was resolved by a plugin as a module with no file, and no plugin's \
         `load` answered for it"
    )
}

const EMIT_IN_A_RUN: &str = "ctx.emit() adds to a build's output, and a run unbundled writes none — \
     this hook cannot emit under esdev test or esdev <file>";

/// A hook context for a file esdev reads itself, outside any bundle: it can
/// find a file for `ctx.resolve()` and cannot emit.
pub fn run_context(root: &Path) -> Arc<dyn contract::Context> {
    Arc::new(RunContext::new(root, EMIT_IN_A_RUN))
}

/// A `finish` hook's context (D153): the bundles are written, so there is no
/// build left to emit into. The hook writes into a target's `outDir` instead.
pub fn finish_context(root: &Path) -> Arc<dyn contract::Context> {
    Arc::new(RunContext::new(
        root,
        "ctx.emit() adds to a build in flight, and every bundle is written \
             by the time `finish` runs — write the file into a target's outDir instead",
    ))
}

/// A file's code after the plugins' `load` and `transform`, and the type it
/// came out as — for a file esdev reads itself rather than through a bundler,
/// such as a stylesheet a document links (D149).
///
/// `None` when no plugin's filter admits the file, so a file no plugin is
/// interested in is never read as text: most linked files are images.
pub async fn through(
    passes: &[Arc<dyn contract::Pass>],
    path: &Path,
    ctx: &Arc<dyn contract::Context>,
) -> Result<Option<(String, String)>, String> {
    let id = path.to_string_lossy().into_owned();
    let admitted = |hook| {
        ordered(passes, hook)
            .into_iter()
            .filter(|pass| Pipeline::admits(pass, hook, &id, None))
            .collect::<Vec<_>>()
    };
    let loaders = admitted(Hook::Load);
    if loaders.is_empty() && admitted(Hook::Transform).is_empty() {
        return Ok(None);
    }
    let mut loaded = None;
    for pass in loaders {
        if let Some(result) = pass
            .load(&id, ctx)
            .await
            .map_err(|e| format!("[plugin {}] {id}\n{e}", pass.name()))?
        {
            loaded = Some(result);
            break;
        }
    }
    let (mut code, mut kind) = match loaded {
        Some(result) => (
            result.code,
            result.module_type.unwrap_or_else(|| module_type(&id)),
        ),
        None => (
            std::fs::read_to_string(path).map_err(|e| format!("cannot read {id}: {e}"))?,
            module_type(&id),
        ),
    };
    for pass in ordered(passes, Hook::Transform) {
        if !Pipeline::admits(pass, Hook::Transform, &id, Some(&code)) {
            continue;
        }
        if let Some(result) = pass
            .transform(&code, &id, &kind, ctx)
            .await
            .map_err(|e| format!("[plugin {}] {id}\n{e}", pass.name()))?
        {
            code = result.code;
            if let Some(changed) = result.module_type {
                kind = changed;
            }
        }
    }
    Ok(Some((code, kind)))
}

/// One map from the end of `chain` back to its start, as JSON: each map names
/// positions in the text the one before it produced.
fn collapse(chain: &[String]) -> Option<String> {
    let parsed = chain
        .iter()
        .map(|json| {
            rolldown_sourcemap::OwnedSourceMap::from_json_string(json)
                .ok()
                .map(rolldown_sourcemap::SourceMap::from)
        })
        .collect::<Option<Vec<_>>>()?;
    match parsed.as_slice() {
        [] => None,
        [one] => Some(one.to_json_string()),
        many => {
            let refs: Vec<_> = many.iter().collect();
            Some(rolldown_sourcemap::collapse_sourcemaps(&refs).to_json_string())
        }
    }
}

/// What a module is before any pass has changed it, spelled the way the
/// bundler would tell a hook: its extension, with the JavaScript and
/// TypeScript family names folded to the four the compiler knows.
fn module_type(id: &str) -> String {
    match Path::new(id).extension().and_then(|e| e.to_str()) {
        Some("js" | "mjs" | "cjs") => "js".to_string(),
        Some("ts" | "mts" | "cts") => "ts".to_string(),
        Some(other) => other.to_string(),
        None => "js".to_string(),
    }
}

/// What a hook's `ctx` can do in a run.
///
/// A run is not a build: nothing is bundled, so there is no graph to add an
/// entry to and no output to put an asset beside.
#[derive(Clone)]
struct RunContext {
    dir: PathBuf,
    /// Why `ctx.emit()` cannot work here.
    emit_refused: &'static str,
    /// How the run itself finds what is imported.
    resolver: Option<Arc<SourceResolver>>,
    /// Who else `ctx.resolve()` asks, before the run's own resolution.
    passes: Passes,
    /// The pass this context belongs to, as its place in `passes`.
    me: Option<usize>,
    /// The questions `skipSelf` was said of on the way here, each with the
    /// pass that said it: two plugins that both skip themselves would
    /// otherwise ask each other for ever.
    skipped: Vec<(usize, String, Option<String>)>,
    /// How many `ctx.resolve()` calls are waiting on this one.
    depth: usize,
    /// Whether what a plugin logs is dropped.
    quiet: bool,
}

/// How deep `ctx.resolve()` may nest before it is a plugin calling itself.
const RESOLVE_DEPTH: usize = 64;

impl RunContext {
    fn new(root: &Path, emit_refused: &'static str) -> RunContext {
        RunContext {
            dir: root.to_path_buf(),
            emit_refused,
            resolver: SourceResolver::new(root).ok().map(Arc::new),
            passes: Vec::new().into(),
            me: None,
            skipped: Vec::new(),
            depth: 0,
            quiet: false,
        }
    }

    /// This context for the pass at `me`: from the run, or `within` a
    /// question already being asked.
    fn asked_by(&self, me: usize, within: Option<Vec<(usize, String, Option<String>)>>) -> Self {
        RunContext {
            me: Some(me),
            depth: self.depth + usize::from(within.is_some()),
            skipped: within.unwrap_or_default(),
            ..self.clone()
        }
    }

    /// What the run's own loader finds, as a bundler would name it.
    fn find(&self, specifier: &str, importer: Option<&str>) -> Option<contract::ResolvedId> {
        // The runtime's own modules are in no file and in no bundle.
        if specifier.starts_with("runtime:") {
            return Some(contract::ResolvedId {
                id: specifier.to_string(),
                external: true,
            });
        }
        if let Some(found) = resolve_file(specifier, importer) {
            return Some(found);
        }
        // From the project's own directory when nothing on disk is asking.
        let referrer = importer
            .map(Path::new)
            .filter(|importer| importer.is_absolute())
            .map_or_else(|| self.dir.join("[virtual]"), Path::to_path_buf);
        let referrer = es_runtime_default_providers::path::file_url(referrer)?;
        let url = self
            .resolver
            .as_ref()?
            .resolve(specifier, referrer.as_str())?;
        let path = es_runtime_default_providers::path::file_path(&url::Url::parse(&url).ok()?)?;
        Some(contract::ResolvedId {
            id: path.to_string_lossy().into_owned(),
            external: false,
        })
    }
}

impl contract::Context for RunContext {
    fn resolve<'a>(
        &'a self,
        specifier: &'a str,
        importer: Option<&'a str>,
        skip_self: bool,
    ) -> contract::Answer<'a, Option<contract::ResolvedId>> {
        Box::pin(async move {
            if self.depth >= RESOLVE_DEPTH {
                return Err(format!(
                    "ctx.resolve({specifier:?}) keeps asking itself — pass \
                     {{ skipSelf: true }} when a resolve hook calls it"
                ));
            }
            let mut skipped = self.skipped.clone();
            if let (true, Some(me)) = (skip_self, self.me) {
                skipped.push((me, specifier.to_string(), importer.map(str::to_string)));
            }
            for at in order_of(&self.passes, Hook::Resolve) {
                let pass = &self.passes[at];
                let skip = skipped.iter().any(|(who, what, from)| {
                    *who == at && what == specifier && from.as_deref() == importer
                });
                if skip || !Pipeline::admits(pass, Hook::Resolve, specifier, None) {
                    continue;
                }
                let ctx: Arc<dyn contract::Context> =
                    Arc::new(self.asked_by(at, Some(skipped.clone())));
                if let contract::Resolved::To { id, external, .. } =
                    pass.resolve(specifier, importer, false, &ctx).await?
                {
                    return Ok(Some(contract::ResolvedId {
                        id,
                        external: external != contract::External::No,
                    }));
                }
            }
            Ok(self.find(specifier, importer))
        })
    }

    fn emit(&self, _emit: contract::Emit) -> Result<String, String> {
        Err(self.emit_refused.to_string())
    }

    fn log(&self, level: &str, plugin: &str, message: String) {
        if self.quiet {
            return;
        }
        crate::bundler::plugin_log(level, Some(plugin), &message);
    }

    fn depends_on(&self, _file: &str) {}

    fn cwd(&self) -> PathBuf {
        self.dir.clone()
    }
}

/// A relative or absolute specifier, as the file it names — with the
/// extensions and `index` files a bundler would try. A package is the
/// resolver's to find ([`RunContext::find`]).
fn resolve_file(specifier: &str, importer: Option<&str>) -> Option<contract::ResolvedId> {
    const EXTENSIONS: [&str; 6] = ["ts", "tsx", "mts", "js", "jsx", "mjs"];
    let base = if specifier.starts_with('/') || Path::new(specifier).is_absolute() {
        PathBuf::from(specifier)
    } else if specifier.starts_with("./") || specifier.starts_with("../") {
        Path::new(importer?).parent()?.join(specifier)
    } else {
        return None;
    };
    let candidates = std::iter::once(base.clone())
        .chain(EXTENSIONS.iter().map(|ext| {
            let mut name = base.clone().into_os_string();
            name.push(format!(".{ext}"));
            PathBuf::from(name)
        }))
        .chain(
            EXTENSIONS
                .iter()
                .map(|ext| base.join(format!("index.{ext}"))),
        );
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .and_then(|path| es_runtime_default_providers::path::canonicalize(path).ok())
        .map(|path| contract::ResolvedId {
            id: path.to_string_lossy().into_owned(),
            external: false,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hook is told what a module is in the bundler's vocabulary, so a
    /// plugin written against a build reads the same `ctx.type` in a test.
    #[test]
    fn a_modules_type_is_what_the_bundler_would_call_it() {
        assert_eq!(module_type("/a/b.mjs"), "js");
        assert_eq!(module_type("/a/b.mts"), "ts");
        assert_eq!(module_type("/a/b.jsx"), "jsx");
        assert_eq!(module_type("/a/b.mdx"), "mdx");
    }

    /// A path is found with the extensions a bundler would try; a package is
    /// not a path.
    #[test]
    fn a_run_resolves_files_the_way_a_bundler_would() {
        let dir =
            std::env::temp_dir().join(format!("esdev-unbundled-resolve-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("util.ts"), "").unwrap();
        std::fs::write(dir.join("lib/index.js"), "").unwrap();
        let importer = dir.join("main.ts").to_string_lossy().into_owned();
        let found = |specifier| resolve_file(specifier, Some(&importer)).map(|r| r.id);
        assert!(found("./util").unwrap().ends_with("util.ts"));
        assert!(found("./lib").unwrap().ends_with("index.js"));
        assert!(found("./missing").is_none());
        assert!(found("some-package").is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A pass names a file by its path and a virtual module by the id it was
    /// given; the binary's own modules are nobody's.
    #[test]
    fn a_pass_names_modules_by_path_or_by_their_own_id() {
        let file = es_runtime_default_providers::path::file_url(std::env::temp_dir().join("a.jsx"))
            .unwrap()
            .to_string();
        assert!(
            Pipeline::pass_id(&format!("{file}?actual"))
                .unwrap()
                .ends_with("a.jsx")
        );
        assert_eq!(
            Pipeline::pass_id(&format!("{VIRTUAL}@app/routes")).as_deref(),
            Some("@app/routes")
        );
        assert_eq!(Pipeline::pass_id("runtime:test"), None);
    }

    /// A chain of one map is that map; a broken map breaks the chain.
    #[test]
    fn a_chain_collapses_to_one_map() {
        let map = r#"{"version":3,"sources":["a.js"],"names":[],"mappings":";;;AAAA"}"#;
        let one = collapse(&[map.to_string()]).unwrap();
        assert!(one.contains("a.js"), "{one}");
        assert!(collapse(&[map.to_string(), "not json".to_string()]).is_none());
        assert!(collapse(&[]).is_none());
    }
}
