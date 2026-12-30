//! The resolved state of one `esdev` invocation: `esdev.json` and the command
//! line, combined once (DECISIONS D125).
//!
//! # Why one place
//!
//! A project says things in two places — its `esdev.json` and the flags a
//! command was given — and every command has to act on the two combined. When
//! each command combined them itself, each did it differently, and a setting
//! reached some paths and not others: a flag a project build accepted and
//! ignored, a `jsx` section `esdev test` honoured and `esdev <file>` did not.
//! Nothing failed; the setting just was not there.
//!
//! So the file is read **here and nowhere else**, the flags are applied to it
//! **here and nowhere else**, and what the rest of `esdev` consumes is the
//! result, [`Settings`]. [`config::Project`](crate::config::Project) is the
//! file as written; nothing outside this module reads it.
//!
//! # What is resolved
//!
//! - [`Source`]: what source means in this project — how JSX compiles, the
//!   aliases, the project's plugins. The same for every command, because a
//!   module means one thing whether it is built, tested or run.
//! - The targets, with the build flags applied, and the start and test
//!   sections, which [`crate::start`] and [`crate::test`] consume.
//!
//! # How a flag meets its setting
//!
//! One rule each: it **replaces** the file's value (`--sourcemap`, `--port`),
//! **adds** to it (`--define`, `--conditions`, `--allow-read`, and `--alias`
//! by name, the flag winning), or is **refused** in a mode it cannot mean
//! anything in. The rules are the methods below; the table test in
//! `tests/cli/alias_env.rs` runs every flag against a project and fails on one that is
//! neither applied nor refused.

use es_runtime_default_providers::ExtraConditions;
use std::path::PathBuf;
use std::sync::Arc;

use es_runtime_cli_common::run::SourceTransform;

use crate::config::{PluginSpec, Project, Start, Target, TestSettings};
use crate::transform::{JsxSettings, TypeStripper};

/// What source means in a project: the settings every command that compiles or
/// resolves a module applies the same way.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Source {
    /// The project's directory, or the working directory when there is no
    /// `esdev.json`. What plugin paths and aliases were resolved against.
    pub root: PathBuf,
    /// How JSX compiles, which a file's own pragma may still override.
    pub jsx: JsxSettings,
    /// Specifier rewrites: the file's `alias` with the flags' applied, longest
    /// name first, a path already absolute.
    pub alias: Vec<(String, String)>,
    /// The project's `plugins`, which every command loads (D148).
    pub plugins: Vec<PluginSpec>,
    /// The tsconfig whose `paths` and `baseUrl` resolution reads when it
    /// cannot be found by looking: a JavaScript project's `jsconfig.json`, at
    /// the root, when there is no `tsconfig.json` beside it. `None` is the
    /// resolver's own search for the `tsconfig.json` that owns each file.
    pub tsconfig: Option<PathBuf>,
    /// The import policy each build applies to what it ships (D193).
    pub import_policy: Option<PathBuf>,
    /// Whether a release HTML build writes `integrity` attributes (D193).
    pub subresource_integrity: bool,
    /// The path a release build is served under (D300).
    #[serde(default = "root_base")]
    pub base: String,
}

fn root_base() -> String {
    "/".to_string()
}

/// A root `jsconfig.json` with no `tsconfig.json` beside it: what TypeScript's
/// own tools read for a JavaScript project, and so what its `paths` mean.
fn jsconfig(root: &std::path::Path) -> Option<PathBuf> {
    let jsconfig = root.join("jsconfig.json");
    (jsconfig.is_file() && !root.join("tsconfig.json").is_file()).then_some(jsconfig)
}

/// One `esdev` invocation's settings.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Whether an `esdev.json` was read. Without one every section is empty,
    /// and a command that needs one says so.
    pub has_project: bool,
    pub source: Source,
    /// The targets, in name order, with the build flags applied.
    pub targets: Vec<Target>,
    pub start: Start,
    /// Extra paths the dev loop watches, plus any paths supplied by
    /// `--allow-read`. Config paths are plain paths; CLI values retain their
    /// flag spelling until the watcher resolves them.
    pub watch_paths: Vec<String>,
    /// The file's `test` section. [`crate::test`] resolves it against the
    /// test flags, which are the one command whose flags outnumber the file.
    pub test: TestSettings,
}

impl Settings {
    /// The settings of the project in the working directory — or the one
    /// `--config` named — before any flag.
    ///
    /// A missing `./esdev.json` is an empty project rooted here; a `--config`
    /// naming a file that is not there is an error, never a silent fallback.
    pub fn load(named: Option<&str>) -> Result<Settings, String> {
        Ok(match crate::config::load(named)? {
            Some(project) => Settings::from_project(project),
            None => Settings::empty(
                std::env::current_dir()
                    .map_err(|e| format!("cannot read working directory: {e}"))?,
            ),
        })
    }

    /// A parsed project, before any flag.
    pub fn from_project(project: Project) -> Settings {
        Settings {
            has_project: true,
            source: Source {
                tsconfig: jsconfig(&project.dir),
                import_policy: project.import_policy,
                subresource_integrity: project.subresource_integrity,
                base: project.base,
                root: project.dir.clone(),
                jsx: project.jsx,
                alias: project.alias,
                plugins: project.plugins,
            },
            targets: project.targets,
            start: project.start,
            watch_paths: project.watch_paths,
            test: project.test,
        }
    }

    fn empty(root: PathBuf) -> Settings {
        Settings {
            has_project: false,
            source: Source {
                tsconfig: jsconfig(&root),
                root,
                base: root_base(),
                ..Source::default()
            },
            targets: Vec::new(),
            start: Start::default(),
            watch_paths: Vec::new(),
            test: TestSettings::default(),
        }
    }

    /// `--alias`: each replaces the file's alias of the same name, or adds one.
    pub fn with_alias(mut self, flags: &[(String, String)]) -> Settings {
        for (find, to) in flags {
            self.source.alias.retain(|(existing, _)| existing != find);
            self.source.alias.push((find.clone(), to.clone()));
        }
        // Longest first, so `@/ui` wins over `@`: a resolver takes the first
        // match, and neither the file nor the command line is in that order.
        self.source
            .alias
            .sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
        self
    }

    /// `esdev start`'s flags: `--port` replaces the file's, and each
    /// `--allow-read` adds paths for the dev loop to watch.
    pub fn with_start(mut self, port: Option<u16>, watch_paths: Vec<String>) -> Settings {
        if let Some(port) = port {
            self.start.pinned_port = Some(port);
        }
        self.watch_paths.extend(watch_paths);
        self
    }

    /// The build flags, applied to every target.
    pub fn with_build(mut self, flags: &TargetFlags) -> Settings {
        for target in &mut self.targets {
            flags.apply(target);
        }
        self
    }

    /// Resolve the test command's file settings against its flags. This is the
    /// only place the project test section is combined with a test invocation.
    pub fn resolve_test(&self, config: &mut crate::test::TestConfig) -> Result<(), String> {
        let here = std::env::current_dir().unwrap_or_default();
        config.global_setup = config
            .global_setup
            .iter()
            .map(|module| module_url(&here, module))
            .collect::<Result<_, _>>()?;
        config.run.source = self.source.clone();
        let root = &self.source.root;
        let TestSettings {
            setup,
            dom_setup,
            global_setup,
            timeout,
            jobs,
            isolation,
            reporter,
            browser,
            coverage,
            max_concurrency,
            tags,
            strict_tags,
            dom,
        } = &self.test;
        config.run.dom_files.clone_from(dom);
        config.run.import_meta_env = Some(test_import_meta_env(root)?);
        // `--setup` and the project's `setup` name the same kind of module, so
        // they resolve the same way: against the project root, whichever was
        // given (the flag wins when both name one). A relative path left as it
        // was written would be imported by each file and so resolve against
        // *that file's* directory — a path that works in `esdev.json` would
        // fail on the command line, and only for tests outside the root.
        if config.run.setup.is_empty() {
            config.run.setup.clone_from(setup);
        }
        config.run.setup = config
            .run
            .setup
            .iter()
            .map(|module| module_url(root, module))
            .collect::<Result<_, _>>()?;
        config.run.dom_setup = dom_setup
            .iter()
            .map(|module| module_url(root, module))
            .collect::<Result<_, _>>()?;
        config.run.tag_definitions.clone_from(tags);
        if config.run.max_concurrency.is_none() {
            config.run.max_concurrency = *max_concurrency;
        }
        config.run.strict_tags = strict_tags.unwrap_or(true);
        if config.global_setup.is_empty() {
            config.global_setup = global_setup
                .iter()
                .map(|module| module_url(root, module))
                .collect::<Result<_, _>>()?;
        }
        if let Some(section) = coverage
            && (config.coverage.is_some() || section.enabled)
        {
            config.coverage = Some(section.settings.clone());
        }
        if config.timeout.is_none() {
            config.timeout = *timeout;
        }
        if config.jobs.is_none() {
            config.jobs = *jobs;
        }
        if config.isolation.is_none() {
            config.isolation = *isolation;
        }
        if config.reporter.is_none() {
            config.reporter.clone_from(reporter);
        }
        if config.browser.is_none() {
            config.browser.clone_from(browser);
        }
        if let Some(outfile) = &config.reporter_outfile {
            check_reporter_outfile(&here, outfile, config.reporter.as_deref())?;
        }
        Ok(())
    }

    /// The aliases a build resolves with — the project's, or none for a
    /// library.
    ///
    /// None for a library: a published module keeps the specifier its source
    /// wrote, and the build that consumes it resolves that. Rewriting one here
    /// would ship a package whose imports work under this toolchain only.
    pub fn alias(&self, lib: bool) -> Vec<(String, String)> {
        if lib {
            Vec::new()
        } else {
            self.source.alias.clone()
        }
    }
}

/// `--reporter-outfile`, checked before anything runs rather than after every
/// test has: it holds a machine report, so the run needs one, and it is
/// written inside the project (D265) as a file, not over a directory.
fn check_reporter_outfile(
    cwd: &std::path::Path,
    outfile: &std::path::Path,
    reporter: Option<&str>,
) -> Result<(), String> {
    let shown = outfile.display();
    if matches!(reporter, None | Some("human")) {
        return Err(format!(
            "--reporter-outfile={shown} writes a machine report, and this run's reporter is \
             the human one, which stays on the terminal.\n\n\
             Name the format to write: --reporter=json (or junit, tap, dots)."
        ));
    }
    if crate::config::within_dir(cwd, outfile).is_none() {
        return Err(format!(
            "--reporter-outfile={shown} is outside the project ({}) — a test run writes \
             inside the directory it runs in.\n\n\
             Name a path under it: --reporter-outfile=reports/tests.json.",
            cwd.display()
        ));
    }
    if cwd.join(outfile).is_dir() {
        return Err(format!(
            "--reporter-outfile={shown} is a directory. Name the file to write: \
             --reporter-outfile={}/tests.json.",
            shown.to_string().trim_end_matches('/')
        ));
    }
    Ok(())
}

/// Resolve a module path as a file URL when it names a local file; bare
/// specifiers stay bare for the project's resolver.
fn module_url(dir: &std::path::Path, module: &str) -> Result<String, String> {
    let path = dir.join(module);
    if path.exists() {
        es_runtime_default_providers::path::file_url(&path)
            .map(|url| url.to_string())
            .ok_or_else(|| format!("cannot name module {module} as a file URL"))
    } else {
        Ok(module.to_string())
    }
}

/// The flags that shape a build, and the one way each meets a target.
#[derive(Clone, Debug, Default)]
pub struct TargetFlags {
    /// `--minify`: on for every target, whatever the file says.
    pub minify: bool,
    /// `--sourcemap[=<kind>]`: replaces every target's.
    pub sourcemap: Option<String>,
    /// `--define`s: after each target's own, so a flag wins a name both set.
    pub defines: Vec<(String, String)>,
    /// `--conditions`: added to each target's own.
    pub conditions: Vec<String>,
}

impl TargetFlags {
    pub fn apply(&self, target: &mut Target) {
        target.minify |= self.minify;
        if let Some(kind) = &self.sourcemap {
            target.sourcemap = Some(kind.clone());
        }
        target.define.extend(self.defines.iter().cloned());
        target.conditions.extend(self.conditions.iter().cloned());
    }
}

/// The `RUNTIME_ENV` esdev gives a program it runs, for when the environment
/// sets none (D192): `"development"` for `esdev <file>` and the server
/// `esdev start` runs, `"test"` for `esdev test`, as Jest sets `NODE_ENV`
/// to `test` when it is unset. The shell or an `--env-file` always wins.
pub fn runtime_env(mode: &str) -> Vec<(String, String)> {
    vec![("RUNTIME_ENV".to_string(), mode.to_string())]
}

/// A module run, before the project's settings are applied to it: what the
/// caller decides — what runs, under what grant — as opposed to what the
/// project decides, which is how its source is read.
pub struct Run {
    pub source: es_runtime_cli_common::Source,
    pub args: Vec<String>,
    pub capabilities: es_runtime_common::CapabilitySet,
    pub scopes: es_runtime_cli_common::permissions::Scopes,
    /// Whether the grant started from everything (D140); see
    /// [`es_runtime_cli_common::Config::permissive`].
    pub permissive: bool,
    pub options: es_runtime_cli_common::args::RunOptions,
    /// The transform, with anything the caller adds — a test's setup prelude.
    /// How it compiles JSX is the project's, and is set from [`Source`].
    pub stripper: TypeStripper,
    pub extensions: Vec<Box<dyn es_runtime_cli_common::HostExtension>>,
    pub observer: Option<es_runtime_cli_common::SharedObserver>,
    /// Where the run is, as the project's plugins read it (`ctx.command`,
    /// `ctx.platform`): `esdev test` or `esdev <file>`, against a DOM or not.
    pub site: crate::contract::Site,
}

/// Where `esdev <file>` runs, as the project's plugins read it: a program, on
/// this runtime.
pub fn run_site() -> crate::contract::Site {
    crate::contract::Site {
        command: Some("run"),
        platform: Some("server"),
        sourcemap: true,
        ..crate::contract::Site::default()
    }
}

/// `import.meta.env` under `esdev test` (D226): what `esdev start` compiles
/// into a bundle — `PUBLIC_*` from `.env`, then the environment — with `MODE`
/// `"test"`, `DEV` and not `PROD`, as Vitest gives a test.
fn test_import_meta_env(root: &std::path::Path) -> Result<String, String> {
    let mut object: serde_json::Map<String, serde_json::Value> = crate::build::public_env(root)?
        .into_iter()
        .map(|(name, value)| (name, serde_json::Value::String(value)))
        .collect();
    object.insert("MODE".to_string(), "test".into());
    object.insert("DEV".to_string(), true.into());
    object.insert("PROD".to_string(), false.into());
    object.insert("BASE_URL".to_string(), "/".into());
    Ok(serde_json::Value::Object(object).to_string())
}

impl Source {
    /// How a module `esdev` runs unbundled finds what it imports: the
    /// project's aliases, CommonJS packages converted as they load, and the
    /// conditions `esdev build` asserts where the module would ship (D311).
    pub fn resolution(&self, conditions: ExtraConditions) -> Resolution {
        let linked = crate::linked::linked_packages(&self.root);
        Resolution {
            alias: Arc::new(crate::alias::Aliases::new(
                self.alias.clone(),
                self.tsconfig.clone(),
                Some(self.root.clone()),
            )),
            converter: crate::commonjs::converter(&self.root, &linked, conditions),
            linked,
            conditions,
        }
    }

    /// The `cli_common::Config` for a module run unbundled in this project —
    /// the one way `esdev` assembles one, so a setting the project states
    /// reaches every run or none.
    pub async fn run_config(&self, run: Run) -> Result<es_runtime_cli_common::Config, String> {
        let resolution = self.resolution(crate::resolve::unbundled(&run.site));
        let stripper = run
            .stripper
            .compiling_jsx(self.jsx.clone())
            .configured_by(Arc::clone(&resolution.alias));
        // The passes a build would run, so a module means the same thing
        // unbundled (D148): the plugins' and esdev's own `resolve`, `load` and
        // `transform`, then the compiler.
        let pipeline = crate::unbundled::pipeline(self, &run.site, Arc::new(stripper)).await?;
        let transform: Arc<dyn SourceTransform> = pipeline.clone();
        Ok(es_runtime_cli_common::Config {
            source: run.source,
            args: run.args,
            capabilities: run.capabilities,
            scopes: run.scopes,
            permissive: run.permissive,
            // Started from everything, an unscoped path grant is every path:
            // this is the developer's machine (D233).
            paths_everywhere: run.permissive,
            // Developing a package against the app that uses it (D234).
            linked_packages: resolution.linked.clone(),
            conditions: resolution.conditions,
            options: run.options,
            transform: Some(transform),
            // The file being edited resolves the way the build that bundles
            // it does.
            bundler_style_resolution: true,
            package_converter: Some(resolution.converter),
            specifier_alias: Some(resolution.alias),
            module_hooks: Some(pipeline),
            extensions: run.extensions,
            observer: run.observer,
            inspector: None,
            console: None,
            on_start: None,
        })
    }
}

/// The loader hooks a project's unbundled runs share.
pub struct Resolution {
    pub alias: Arc<crate::alias::Aliases>,
    pub converter: Arc<dyn es_runtime_cli_common::run::PackageConverter>,
    /// The packages the project loads from outside it, as its own modules load
    /// (D234, D303).
    pub linked: Arc<es_runtime_default_providers::LinkedPackages>,
    pub conditions: ExtraConditions,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(name: &str, lib: bool) -> Target {
        let mut project = crate::config::tests_support::read(&format!(
            r#"{{ "build": {{ "targets": {{ "{name}": {{ "entry": "src/a.ts", "{key}": "dist", "lib": {lib},
                  "define": {{ "A": "1" }}, "conditions": ["c"] }} }} }} }}"#,
            key = "outDir",
        ))
        .expect("parsed");
        project.targets.remove(0)
    }

    /// A flag's alias replaces the file's of the same name and keeps the
    /// rest, longest name first.
    #[test]
    fn a_flag_alias_replaces_the_files_by_name() {
        let mut settings = Settings::empty(PathBuf::from("/p"));
        settings.source.alias = vec![
            ("@".to_string(), "/p/src".to_string()),
            ("~".to_string(), "/p/lib".to_string()),
        ];
        let settings = settings.with_alias(&[
            ("@".to_string(), "/p/other".to_string()),
            ("@/ui".to_string(), "/p/ui".to_string()),
        ]);
        assert_eq!(
            settings.source.alias,
            [
                ("@/ui".to_string(), "/p/ui".to_string()),
                ("@".to_string(), "/p/other".to_string()),
                ("~".to_string(), "/p/lib".to_string()),
            ]
        );
    }

    /// Every build flag has one rule against a target's setting.
    #[test]
    fn build_flags_replace_or_add_to_a_targets_settings() {
        let mut target = target("web", false);
        TargetFlags {
            minify: true,
            sourcemap: Some("inline".to_string()),
            defines: vec![("B".to_string(), "2".to_string())],
            conditions: vec!["d".to_string()],
        }
        .apply(&mut target);
        assert!(target.minify);
        assert_eq!(target.sourcemap.as_deref(), Some("inline"));
        assert_eq!(
            target.define,
            [
                // The file's value is JSON, as a `define` replacement is.
                ("A".to_string(), "\"1\"".to_string()),
                ("B".to_string(), "2".to_string())
            ]
        );
        assert_eq!(target.conditions, ["c", "d"]);
    }

    /// `--port` replaces the file's; `--allow-read` adds to its watch paths.
    #[test]
    fn start_flags_replace_the_port_and_add_watch_paths() {
        let mut settings = Settings::empty(PathBuf::from("/p"));
        settings.start.pinned_port = Some(3000);
        settings.watch_paths = vec!["--allow-read=./assets".to_string()];
        let settings = settings.with_start(Some(4000), vec!["--allow-read=./data".to_string()]);
        assert_eq!(settings.start.pinned_port, Some(4000));
        assert_eq!(
            settings.watch_paths,
            ["--allow-read=./assets", "--allow-read=./data"]
        );
        let kept = Settings::empty(PathBuf::from("/p")).with_start(None, Vec::new());
        assert_eq!(kept.start.pinned_port, None);
    }

    /// A library target is built with no alias, whatever the project says.
    #[test]
    fn a_library_target_takes_no_alias() {
        let mut settings = Settings::empty(PathBuf::from("/p"));
        settings.source.alias = vec![("@".to_string(), "/p/src".to_string())];
        assert!(settings.alias(target("lib", true).lib).is_empty());
        assert_eq!(settings.alias(target("app", false).lib).len(), 1);
    }
}
