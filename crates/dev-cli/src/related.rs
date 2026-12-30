//! Which test files a change affects: `--changed` and `--related`
//! (DECISIONS D107).
//!
//! A test file is affected when it, or anything it imports — followed through
//! static imports, re-exports and `import()` of a literal, as the runtime
//! would resolve them — is one of the files. In a project with plugins they are
//! asked too, so an import a plugin answers, a module it makes up and a file it
//! read are followed as the run follows them (D301). A few files change what every
//! test means (the project's config, its dependencies, a setup module, a
//! plugin), and a change to one of them affects every test file.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use es_runtime_cli_common::SourceResolver;
use es_runtime_cli_common::run::ModuleHooks;
use oxc::allocator::Allocator;
use oxc::ast::ast::{Expression, Statement};
use oxc::ast_visit::Visit;
use oxc::parser::Parser;
use oxc::span::SourceType;

use crate::plugins::wait;
use crate::unbundled::Pipeline;

/// Files whose change affects every test: what configures the run, and what
/// decides which dependency is installed.
const EVERYTHING: &[&str] = &[
    "esdev.json",
    "package.json",
    "tsconfig.json",
    "jsconfig.json",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "bun.lockb",
];

/// Whether a file of this name decides what every test means. A tsconfig
/// another one `extends` — `tsconfig.base.json` — carries the `paths` an
/// import resolves through as surely as `tsconfig.json` does.
fn configures_every_test(name: &str) -> bool {
    EVERYTHING.contains(&name)
        || ((name.starts_with("tsconfig.") || name.starts_with("jsconfig."))
            && name.ends_with(".json"))
}

/// The files git reports changed: uncommitted ones, or — given `since`, a
/// commit or branch — everything that differs from where this branch left it,
/// uncommitted changes included. Untracked files count: a new test is a change.
pub fn changed_files(root: &Path, since: Option<&str>) -> Result<Vec<PathBuf>, String> {
    let git = |args: &[&str]| -> Result<String, String> {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .map_err(|err| format!("--changed reads git, and git could not be run: {err}"))?;
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!(
                "--changed reads git, and `git {}` failed: {why}",
                args.join(" ")
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let top = PathBuf::from(git(&["rev-parse", "--show-toplevel"])?.trim());
    let mut names = String::new();
    match since {
        Some(since) => names.push_str(&git(&["diff", "--name-only", "--merge-base", since])?),
        // Against HEAD: staged and unstaged at once. A repository with no
        // commit yet has no HEAD; everything in it is staged or untracked.
        None => match git(&["diff", "--name-only", "HEAD"]) {
            Ok(text) => names.push_str(&text),
            Err(_) => names.push_str(&git(&["diff", "--name-only", "--cached"])?),
        },
    }
    names.push_str(&git(&[
        "ls-files",
        "--others",
        "--exclude-standard",
        "--full-name",
    ])?);
    let mut files: Vec<PathBuf> = names
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| canonical(&top.join(line)))
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

/// `path`, with symlinks resolved when it exists — the form resolved imports
/// come back in — and as given when it was deleted.
pub fn canonical(path: &Path) -> PathBuf {
    es_runtime_default_providers::path::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Which test files a set of changed files affects, asked once or many times
/// of the project as it is now.
pub struct Related<'a> {
    root: &'a Path,
    source: &'a crate::settings::Source,
    /// The modules every test file runs with, whose imports affect every file.
    setup: &'a [PathBuf],
    /// Whether a test file runs against a document: a plugin may answer
    /// differently for one, so each kind has a graph of its own.
    dom_for: &'a dyn Fn(&Path) -> bool,
    /// The graphs of the files without a document and with one.
    graphs: [Option<Graph>; 2],
}

/// What to do with a test whose imports could not all be read, because a
/// plugin failed on one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Doubt {
    /// Take it: a test run for nothing costs a moment, one skipped in error
    /// hides a failure.
    Take,
    /// Leave it: the question is whether the file is used at all.
    Leave,
}

/// Which of `tests` the `changed` files affect, asked once ([`Related`]).
pub fn affected(
    root: &Path,
    source: &crate::settings::Source,
    tests: &[PathBuf],
    setup: &[PathBuf],
    changed: &[PathBuf],
    dom_for: &dyn Fn(&Path) -> bool,
) -> Result<Vec<PathBuf>, String> {
    Related::new(root, source, setup, dom_for).affected(tests, changed, Doubt::Take)
}

impl<'a> Related<'a> {
    pub fn new(
        root: &'a Path,
        source: &'a crate::settings::Source,
        setup: &'a [PathBuf],
        dom_for: &'a dyn Fn(&Path) -> bool,
    ) -> Self {
        Self {
            root,
            source,
            setup,
            dom_for,
            graphs: [None, None],
        }
    }

    /// Which of `tests` the `changed` files affect.
    pub fn affected(
        &mut self,
        tests: &[PathBuf],
        changed: &[PathBuf],
        doubt: Doubt,
    ) -> Result<Vec<PathBuf>, String> {
        if changed.is_empty() {
            return Ok(Vec::new());
        }
        let changed: HashSet<PathBuf> = changed.iter().map(|path| canonical(path)).collect();
        if changed.iter().any(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(configures_every_test)
        }) {
            forget();
            return Ok(tests.to_vec());
        }
        // A deleted file cannot be resolved to: a test that imports something
        // that no longer resolves is affected when a file was deleted.
        let change = Change {
            deleted: changed.iter().any(|path| !path.exists()),
            files: changed,
            doubt,
        };
        // A plugin decides what the modules a test imports compile to: a
        // changed plugin, or anything it imports, affects every test (D148).
        // Read without the plugins, which are not put through themselves.
        if !self.source.plugins.is_empty() {
            let mut plain = Graph::new(self.root, self.source, None, &[])?;
            if plain
                .plugin_modules(self.source)
                .iter()
                .any(|module| plain.reaches(module, &change))
            {
                forget();
                let files: Vec<PathBuf> = change.files.into_iter().collect();
                crate::plugins::invalidate_if_changed(&files);
                self.graphs = [None, None];
                return Ok(tests.to_vec());
            }
        }
        let mut taken = Vec::new();
        let mut asked = [false, false];
        for test in tests {
            let dom = (self.dom_for)(test);
            let slot = &mut self.graphs[usize::from(dom)];
            let graph = match slot {
                Some(graph) => graph,
                None => {
                    let pipeline = if self.source.plugins.is_empty() {
                        None
                    } else {
                        let site = crate::test::site(dom);
                        match wait(crate::unbundled::silent(self.source, &site)) {
                            Ok(pipeline) => Some(pipeline),
                            // Plugins that do not load are the run's to
                            // report, and it does so for every file.
                            Err(_) => return Ok(tests.to_vec()),
                        }
                    };
                    slot.insert(Graph::new(
                        self.root,
                        self.source,
                        pipeline,
                        crate::resolve::unbundled(&crate::test::site(dom)),
                    )?)
                }
            };
            if !std::mem::replace(&mut asked[usize::from(dom)], true)
                && graph.reaches_every_test(self.setup, &change)
            {
                return Ok(tests.to_vec());
            }
            if graph.reaches(&canonical(test), &change) {
                taken.push(test.clone());
            }
        }
        Ok(taken)
    }
}

/// The changed files, and how to read them.
struct Change {
    files: HashSet<PathBuf>,
    /// Whether one of them is gone.
    deleted: bool,
    doubt: Doubt,
}

/// A module, as the graph names it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Module {
    File(PathBuf),
    /// One a plugin made up, by the specifier the run loads it under.
    Virtual(String),
}

impl Module {
    fn specifier(&self) -> Option<String> {
        match self {
            Module::File(path) => {
                es_runtime_default_providers::path::file_url(path).map(|url| url.to_string())
            }
            Module::Virtual(specifier) => Some(specifier.clone()),
        }
    }

    /// The module a resolved specifier names; `None` for one in no file of
    /// this machine's, which nothing here can change.
    fn at(specifier: &str) -> Option<Module> {
        if specifier.starts_with(crate::unbundled::VIRTUAL) {
            return Some(Module::Virtual(specifier.to_string()));
        }
        let mut url = url::Url::parse(specifier).ok()?;
        url.set_query(None);
        url.set_fragment(None);
        es_runtime_default_providers::path::file_path(&url)
            .map(|path| Module::File(canonical(&path)))
    }
}

/// What a plugin's passes left of a file: what it imports, by name, and what
/// else it was made from. Kept between questions, because compiling a project
/// again on every save is what a watch is there to avoid.
#[derive(Clone)]
struct Compiled {
    specifiers: Vec<String>,
    depends_on: Vec<PathBuf>,
}

/// A file's time and size when it was read, or that it was not there.
type Stamp = Option<(std::time::SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

struct Kept {
    /// The file and everything it was made from, as they were.
    stamps: Vec<(PathBuf, Stamp)>,
    compiled: Compiled,
}

/// By whether it was compiled for a document, and by path. A virtual module is
/// never here: what it is made from can grow without any file of it changing.
static COMPILED: LazyLock<Mutex<HashMap<(bool, PathBuf), Kept>>> = LazyLock::new(Mutex::default);

/// Drops what was compiled: the settings or the plugins it came from changed.
fn forget() {
    if let Ok(mut kept) = COMPILED.lock() {
        kept.clear();
    }
}

/// The modules each module imports, read on demand and remembered.
struct Graph {
    resolver: SourceResolver,
    /// The project's plugins, asked what the run asks them (D301). `None` for
    /// a project with none, whose files are read as they are.
    pipeline: Option<Arc<Pipeline>>,
    imports: HashMap<Module, Imports>,
}

#[derive(Default, Clone)]
struct Imports {
    modules: Vec<Module>,
    /// What the module was made from besides its own file.
    depends_on: Vec<PathBuf>,
    /// Whether an import names something that did not resolve.
    unresolved: bool,
    /// Whether a plugin failed on it, so what it imports is not known.
    unread: bool,
}

impl Graph {
    /// The graph as a run of the project resolves it: its aliases included,
    /// or a test that imports `@/db` would never be reached by a change to it.
    fn new(
        root: &Path,
        source: &crate::settings::Source,
        pipeline: Option<Arc<Pipeline>>,
        conditions: es_runtime_default_providers::ExtraConditions,
    ) -> Result<Self, String> {
        let resolution = source.resolution(conditions);
        Ok(Self {
            resolver: SourceResolver::with_linked(root, resolution.linked, conditions)?
                .with_alias(resolution.alias),
            pipeline,
            imports: HashMap::new(),
        })
    }

    /// The project's plugin modules, as files: `plugins` entries resolve from
    /// the project, as the plugin host resolves them. One that resolves to
    /// nothing is the host's to report.
    fn plugin_modules(&self, source: &crate::settings::Source) -> Vec<PathBuf> {
        let Some(referrer) = es_runtime_default_providers::path::file_url(
            source.root.join(crate::config::FILE_NAME),
        ) else {
            return Vec::new();
        };
        source
            .plugins
            .iter()
            .filter_map(|spec| {
                self.resolver
                    .resolve(&spec.module, referrer.as_str())
                    .and_then(|url| url::Url::parse(&url).ok())
                    .and_then(|url| es_runtime_default_providers::path::file_path(&url))
                    .map(|path| canonical(&path))
            })
            .collect()
    }

    /// Whether the change reaches every test: through a setup module, or a
    /// file the plugins' `start` read for the whole run.
    fn reaches_every_test(&mut self, setup: &[PathBuf], change: &Change) -> bool {
        let whole_run = self.pipeline.as_ref().is_some_and(|pipeline| {
            pipeline
                .depends_on
                .iter()
                .any(|file| change.files.contains(&canonical(file)))
        });
        whole_run
            || setup
                .iter()
                .any(|module| self.reaches(&canonical(module), change))
    }

    /// Whether `from`, or anything it imports, is one of the changed files.
    fn reaches(&mut self, from: &Path, change: &Change) -> bool {
        let mut seen = HashSet::new();
        let mut stack = vec![Module::File(from.to_path_buf())];
        while let Some(module) = stack.pop() {
            if !seen.insert(module.clone()) {
                continue;
            }
            match &module {
                Module::File(path) if change.files.contains(path) => return true,
                // What is gone is no longer in what a plugin generates, and
                // nothing says whether it was.
                Module::Virtual(_) if change.deleted => return true,
                _ => {}
            }
            let imports = self.imports_of(&module);
            if (change.deleted && imports.unresolved)
                || (imports.unread && change.doubt == Doubt::Take)
                || imports
                    .depends_on
                    .iter()
                    .any(|file| change.files.contains(file))
            {
                return true;
            }
            stack.extend(imports.modules);
        }
        false
    }

    fn imports_of(&mut self, module: &Module) -> Imports {
        if let Some(known) = self.imports.get(module) {
            return known.clone();
        }
        let found = self.read(module);
        self.imports.insert(module.clone(), found.clone());
        found
    }

    /// What `module` imports.
    fn read(&self, module: &Module) -> Imports {
        let mut imports = Imports::default();
        let compiled = match (&self.pipeline, module) {
            (Some(pipeline), _) => compiled(pipeline, module),
            (None, Module::File(path)) => Ok(as_written(path)),
            (None, Module::Virtual(_)) => return imports,
        };
        let Ok(compiled) = compiled else {
            imports.unread = true;
            return imports;
        };
        let Some(compiled) = compiled else {
            return imports;
        };
        imports.depends_on = compiled
            .depends_on
            .iter()
            .map(|file| canonical(file))
            .collect();
        let Some(referrer) = module.specifier() else {
            return imports;
        };
        for specifier in compiled.specifiers {
            match self.resolve(&specifier, &referrer) {
                Ok(Some(module)) => imports.modules.push(module),
                Ok(None) => {}
                Err(Unresolved::Missing) => imports.unresolved = true,
                Err(Unresolved::Failed) => imports.unread = true,
            }
        }
        imports
    }

    /// The module `specifier` names, as the run would find it: the plugins
    /// first, then the loader. `Ok(None)` is what the runtime provides.
    fn resolve(&self, specifier: &str, referrer: &str) -> Result<Option<Module>, Unresolved> {
        let mut from = referrer.to_string();
        if let Some(pipeline) = &self.pipeline {
            match pipeline.resolve(specifier, referrer) {
                Ok(Some(found)) => return Ok(Module::at(&found)),
                Ok(None) => {}
                Err(_) => return Err(Unresolved::Failed),
            }
            if let Some(instead) = pipeline.referrer(referrer) {
                from = instead;
            }
        }
        if ["runtime:", "node:", "esdev:", "http:", "https:", "data:"]
            .iter()
            .any(|scheme| specifier.starts_with(scheme))
        {
            return Ok(None);
        }
        self.resolver
            .resolve(specifier, &from)
            .and_then(|url| Module::at(&url))
            .map(Some)
            .ok_or(Unresolved::Missing)
    }
}

/// Why a specifier names no module.
enum Unresolved {
    /// Nothing is there.
    Missing,
    /// A plugin failed on it.
    Failed,
}

/// What a file imports as its author wrote it. A dependency in node_modules is
/// where the walk stops: it changes by being reinstalled, which a lockfile says.
fn as_written(path: &Path) -> Option<Compiled> {
    if path
        .components()
        .any(|part| part.as_os_str() == "node_modules")
    {
        return None;
    }
    let source_type = SourceType::from_path(path).ok()?;
    let text = std::fs::read_to_string(path).ok()?;
    Some(Compiled {
        specifiers: specifiers(&text, source_type),
        depends_on: Vec::new(),
    })
}

/// What `module` imports once the plugins are done with it. A package's modules
/// are read too: one may import what a plugin generates from the project's own
/// files, as a framework's does its route table.
fn compiled(pipeline: &Pipeline, module: &Module) -> Result<Option<Compiled>, String> {
    let Some(specifier) = module.specifier() else {
        return Ok(None);
    };
    let key = match module {
        Module::File(path) => Some((pipeline.dom, path.clone())),
        Module::Virtual(_) => None,
    };
    if let Some(key) = &key
        && let Ok(kept) = COMPILED.lock()
        && let Some(known) = kept.get(key)
        && known.stamps.iter().all(|(file, was)| stamp(file) == *was)
    {
        return Ok(Some(known.compiled.clone()));
    }
    // Before it is read: a save landing in between must look like a change.
    let before = key.as_ref().map(|(_, path)| (path.clone(), stamp(path)));
    let Some(read) = pipeline.read(&specifier)? else {
        return Ok(None);
    };
    let compiled = Compiled {
        specifiers: SourceType::from_path(format!("module.{}", read.kind))
            .map(|kind| specifiers(&read.code, kind))
            .unwrap_or_default(),
        depends_on: read.depends_on,
    };
    if let (Some(key), Some(before)) = (key, before)
        && let Ok(mut kept) = COMPILED.lock()
    {
        let stamps = std::iter::once(before)
            .chain(
                compiled
                    .depends_on
                    .iter()
                    .map(|file| (file.clone(), stamp(file))),
            )
            .collect();
        kept.insert(
            key,
            Kept {
                stamps,
                compiled: compiled.clone(),
            },
        );
    }
    Ok(Some(compiled))
}

/// The specifiers `text` loads at run time.
fn specifiers(text: &str, source_type: SourceType) -> Vec<String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, text, source_type.with_module(true)).parse();
    let mut specifiers = Specifiers::default();
    specifiers.visit_program(&parsed.program);
    specifiers.found
}

/// The specifiers a module loads at run time: `import` and `export … from`
/// declarations that are not type-only, and `import()` of a string.
#[derive(Default)]
struct Specifiers {
    found: Vec<String>,
}

impl<'a> Visit<'a> for Specifiers {
    fn visit_statement(&mut self, statement: &Statement<'a>) {
        match statement {
            Statement::ImportDeclaration(import) if !import.import_kind.is_type() => {
                self.found.push(import.source.value.display().to_string());
            }
            Statement::ExportFromDeclaration(export) if !export.export_kind.is_type() => {
                self.found.push(export.source.value.display().to_string());
            }
            Statement::ExportAllDeclaration(export) if !export.export_kind.is_type() => {
                self.found.push(export.source.value.display().to_string());
            }
            _ => {}
        }
        oxc::ast_visit::walk::walk_statement(self, statement);
    }

    fn visit_expression(&mut self, expression: &Expression<'a>) {
        if let Expression::ImportExpression(import) = expression
            && let Expression::StringLiteral(literal) = &import.source
        {
            self.found.push(literal.value.display().to_string());
        }
        oxc::ast_visit::walk::walk_expression(self, expression);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Source;

    /// A project on disk: `a.test.ts → lib/a.ts → lib/shared.ts`,
    /// `b.test.ts → lib/b.ts`, `types.test.ts` importing only a type.
    fn project(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("esdev-related-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        let write = |file: &str, text: &str| std::fs::write(dir.join(file), text).unwrap();
        write("lib/shared.ts", "export const shared = 1;\n");
        write(
            "lib/a.ts",
            "export { shared } from \"./shared\";\nexport const a = 1;\n",
        );
        write(
            "lib/b.ts",
            "export const b = () => import(\"./lazy.ts\");\n",
        );
        write("lib/lazy.ts", "export default 1;\n");
        write("lib/typed.ts", "export type T = number;\n");
        write(
            "a.test.ts",
            "import { test } from \"runtime:test\";\nimport { a } from \"./lib/a\";\n",
        );
        write("b.test.ts", "import { b } from \"./lib/b.ts\";\n");
        write("types.test.ts", "import type { T } from \"./lib/typed\";\n");
        canonical(&dir)
    }

    fn names(root: &Path, files: &[PathBuf]) -> Vec<String> {
        files
            .iter()
            .map(|file| file.strip_prefix(root).unwrap().display().to_string())
            .collect()
    }

    fn tests(root: &Path) -> Vec<PathBuf> {
        ["a.test.ts", "b.test.ts", "types.test.ts"]
            .map(|file| root.join(file))
            .to_vec()
    }

    #[test]
    fn a_change_affects_every_test_that_reaches_it() {
        let root = project("reach");
        let hit = |changed: &str| {
            names(
                &root,
                &affected(
                    &root,
                    &Source::default(),
                    &tests(&root),
                    &[],
                    &[root.join(changed)],
                    &|_| false,
                )
                .unwrap(),
            )
        };
        // Through a re-export, two levels down.
        assert_eq!(hit("lib/shared.ts"), ["a.test.ts"]);
        // Through `import()` of a literal.
        assert_eq!(hit("lib/lazy.ts"), ["b.test.ts"]);
        // The test file itself.
        assert_eq!(hit("b.test.ts"), ["b.test.ts"]);
        // A type-only import is not loaded, so it is no dependency.
        assert!(hit("lib/typed.ts").is_empty());
        // Nothing imports it.
        assert!(hit("README.md").is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn config_lockfiles_and_setup_modules_affect_every_test() {
        let root = project("everything");
        for file in ["package.json", "esdev.json", "pnpm-lock.yaml"] {
            let hit = affected(
                &root,
                &Source::default(),
                &tests(&root),
                &[],
                &[root.join(file)],
                &|_| false,
            )
            .unwrap();
            assert_eq!(hit.len(), 3, "{file}");
        }
        let setup = [root.join("lib/a.ts")];
        let hit = affected(
            &root,
            &Source::default(),
            &tests(&root),
            &setup,
            &[root.join("lib/shared.ts")],
            &|_| false,
        )
        .unwrap();
        assert_eq!(hit.len(), 3);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A test that imports a module through the project's alias is reached
    /// by a change to it — the graph resolves as the run does.
    #[test]
    fn a_change_reaches_a_test_through_an_alias() {
        let root = project("alias");
        std::fs::write(
            root.join("aliased.test.ts"),
            "import { shared } from \"@lib/shared\";\n",
        )
        .unwrap();
        let source = Source {
            root: root.clone(),
            alias: vec![("@lib".to_string(), root.join("lib").display().to_string())],
            ..Source::default()
        };
        let tests = [root.join("aliased.test.ts")];
        let hit = affected(
            &root,
            &source,
            &tests,
            &[],
            &[root.join("lib/shared.ts")],
            &|_| false,
        )
        .unwrap();
        assert_eq!(names(&root, &hit), ["aliased.test.ts"]);
        let unaliased = affected(
            &root,
            &Source::default(),
            &tests,
            &[],
            &[root.join("lib/shared.ts")],
            &|_| false,
        )
        .unwrap();
        assert!(unaliased.is_empty(), "the alias is what connects them");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_tsconfig_that_is_extended_affects_every_test() {
        assert!(configures_every_test("tsconfig.base.json"));
        assert!(configures_every_test("jsconfig.json"));
        assert!(!configures_every_test("tsconfig.ts"));
    }

    #[test]
    fn a_deleted_import_affects_the_test_that_still_imports_it() {
        let root = project("deleted");
        std::fs::remove_file(root.join("lib/shared.ts")).unwrap();
        let hit = affected(
            &root,
            &Source::default(),
            &tests(&root),
            &[],
            &[root.join("lib/shared.ts")],
            &|_| false,
        )
        .unwrap();
        assert_eq!(names(&root, &hit), ["a.test.ts"]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
