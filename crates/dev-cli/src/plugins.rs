//! A project's configured plugins, loaded into an isolate of their own.
//!
//! `esdev.json` names plugin modules ([`crate::config::PluginSpec`]); this is
//! what turns those names into [`Pass`](crate::contract::Pass)es the `build`
//! subcommand can install beside its own.
//!
//! # Why a whole isolate
//!
//! Because a plugin is JavaScript, and the only thing in this binary that runs
//! JavaScript is a V8 isolate. There is no smaller unit: a hook is a closure
//! over module state, so the module has to be *evaluated*, and evaluating it
//! means a runtime with a module loader, a filesystem view and a capability
//! set — which is a run.
//!
//! So esdev starts one. Its program is generated ([`driver`]): it imports the
//! modules the config names, calls each factory with the options the config
//! carries, and hands the results to `runtime:build`'s `host()`, which does not
//! return until the build is over. That pending call is what keeps the isolate
//! alive to answer hooks.
//!
//! ```text
//!   esdev's thread                     the plugin isolate's thread
//!   ──────────────────────             ───────────────────────────
//!   PluginHost::start()  ─ spawn ─▶    run(driver program)
//!                                        import ./plugins/mdx.js
//!                        ◀─ declared ─   host([mdx()])
//!   build() with GuestPasses                (pumping hooks)
//!     transform(code, id) ─ Bridge ─▶      mdx.transform(...)
//!                        ◀───────────
//!   drop(PluginHost)     ─ shutdown ─▶   host() resolves, program exits
//! ```
//!
//! The [`Bridge`](crate::guest::build::plugin::Bridge) doing the crossing is
//! the one `runtime:build` already uses. Nothing about a hook call is different
//! here; what differs is only *who* started the build — the subcommand rather
//! than the program.
//!
//! # Why it is started once and kept
//!
//! `esdev start` rebuilds on every save. Evaluating a plugin's module — and
//! whatever it initialises: a compiler, a template cache, a Tailwind context —
//! forty times a minute would be paying a startup cost per keystroke, and a
//! plugin that holds state across builds (every incremental compiler does)
//! could not exist at all. So the host is process-wide and lives from the first
//! build to the last.
//!
//! # What a plugin may do
//!
//! Whatever a program may do. It runs under `esdev`'s own grant, in the project
//! directory, with the same `runtime:` namespace any other program gets — which
//! is the honest position: a plugin you configured is code you chose to run,
//! exactly like the dev server that used to have to call `build()` itself.

use std::sync::{Arc, Mutex, OnceLock};

use crate::config::PluginSpec;
use crate::contract;
use crate::guest::build::plugin::{Bridge, GuestPass};

/// The plugins one project loaded, and the run holding them open.
pub struct PluginHost {
    bridge: Arc<Bridge>,
    /// In the order the [`PluginSpec`]s were declared, an entry that gave
    /// several plugins (or none) taking its place with all of them.
    plugins: Vec<Arc<contract::Plugin>>,
    /// Dropped to tell the driver its work is done. The isolate's `host()` call
    /// resolves, its program finishes, and the thread ends.
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Every file the plugin isolate loaded: the plugin modules and whatever
    /// they import. An edit to one means the plugins in memory are not the
    /// ones on disk any more ([`invalidate_if_changed`]).
    files: Arc<Mutex<std::collections::HashSet<std::path::PathBuf>>>,
}

impl PluginHost {
    /// What the **compiler** has to do for the project's plugins.
    ///
    /// Read from the declarations rather than from a hook, because it decides
    /// how the bundler is built and the bundler is built before any hook runs.
    pub fn jsx(&self) -> contract::Jsx {
        self.plugins
            .iter()
            .fold(contract::Jsx::default(), |wanted, plugin| contract::Jsx {
                refresh: wanted.refresh || plugin.jsx.refresh,
            })
    }

    /// Every plugin, as passes for one build or run, in the order they were
    /// declared.
    ///
    /// `site` is where that build runs, which the plugins read as
    /// `ctx.command`, `ctx.platform`, `ctx.target`, `ctx.hot`, `ctx.sourcemap` and `ctx.base`. It is passed
    /// per build rather than held per plugin because one plugin object serves
    /// every target, and a browser target can be hot while the server target
    /// beside it is not.
    pub fn passes(&self, site: &contract::Site) -> Vec<Arc<dyn contract::Pass>> {
        self.plugins
            .iter()
            .map(|plugin| {
                Arc::new(GuestPass::new(
                    self.bridge.clone(),
                    Arc::clone(plugin),
                    site.clone(),
                )) as Arc<dyn contract::Pass>
            })
            .collect()
    }
}

impl PluginHost {
    /// Calls one hook of the `index`th plugin directly, with no build around
    /// it — for a pass this binary ships as JavaScript and drives itself.
    ///
    /// `meta` lands on the hook's context, beside the methods every context
    /// has. There is no bundler behind the call, so a hook that reaches for
    /// `ctx.resolve()` or `ctx.emit()` is told its context has expired.
    pub(crate) async fn call(
        &self,
        index: usize,
        hook: &'static str,
        args: Vec<es_runtime_cli_common::Value>,
        meta: Vec<(String, es_runtime_cli_common::Value)>,
    ) -> Result<es_runtime_cli_common::Value, String> {
        let plugin = self
            .plugins
            .get(index)
            .ok_or_else(|| format!("no plugin {index} is loaded"))?;
        self.bridge
            .call(plugin.id, hook, args, meta, None)
            .await
            .map_err(|e| e.to_string())
    }
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        drop(self.shutdown.take());
        // Joined rather than detached: the isolate is holding a bridge this
        // process still owns, and a thread tearing V8 down while the process
        // exits underneath it is the kind of race that shows up once in a
        // hundred CI runs.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The one host a run has, started on the first build that needs it.
static HOST: OnceLock<Mutex<Option<Arc<PluginHost>>>> = OnceLock::new();

/// Drops the loaded plugins when one of `changed` is a file they were loaded
/// from, so the next build loads them again; reports whether it did.
///
/// Kept across ordinary saves on purpose: a plugin's state (an incremental
/// compiler, a cache) is why the host outlives a build. An edit to the plugin
/// itself is the one change that state cannot survive — the old code would go
/// on answering hooks, and the rebuild would apply the transform that was
/// just replaced.
pub fn invalidate_if_changed(changed: &[std::path::PathBuf]) -> bool {
    let Some(cell) = HOST.get() else {
        return false;
    };
    let mut held = cell.lock().expect("plugin host");
    let Some(host) = held.as_ref() else {
        return false;
    };
    let edited = host.files.lock().is_ok_and(|files| {
        changed.iter().any(|path| {
            files.contains(path)
                || es_runtime_default_providers::path::canonicalize(path)
                    .is_ok_and(|canonical| files.contains(&canonical))
        })
    });
    if !edited {
        return false;
    }
    // Stopped off this thread: stopping joins the isolate's thread, and the
    // dev loop that asked has a page waiting on it.
    if let Some(host) = held.take() {
        std::thread::spawn(move || drop(host));
    }
    true
}

/// The plugins for this project, starting the host if this is the first build.
///
/// `Ok(None)` is a project with no plugins, which is most of them: nothing is
/// started, no isolate exists, and a build costs exactly what it always did.
///
/// What it loads is the project's `plugins`, the one list every command uses
/// (D148). `source` is also where their paths are relative to, and how the
/// modules they import resolve.
pub async fn host(source: &crate::settings::Source) -> Result<Option<Arc<PluginHost>>, String> {
    let specs = source.plugins.as_slice();
    if specs.is_empty() {
        return Ok(None);
    }
    let cell = HOST.get_or_init(|| Mutex::new(None));
    if let Some(existing) = cell.lock().expect("plugin host").clone() {
        return Ok(Some(existing));
    }
    let started = Arc::new(start(source, specs).await?);
    let mut held = cell.lock().expect("plugin host");
    // Another build got there first while this one was starting. Keep theirs —
    // one isolate is the whole point — and let this one's drop.
    Ok(Some(held.get_or_insert(started).clone()))
}

/// Starts the isolate and waits for it to declare what it loaded.
async fn start(
    project: &crate::settings::Source,
    specs: &[PluginSpec],
) -> Result<PluginHost, String> {
    let source = driver(&project.root, specs)?;
    // The project's resolution, without its plugin transform: a plugin module
    // is compiled by the stripper alone, since the transform is this isolate.
    let host = launch(project.resolution(&[]), source, "the project's plugins")
        .await
        .map_err(|reason| match reason {
            Some(reason) => format!(
                "the project's plugins could not be loaded.\n\n{}",
                plugin_failure(&reason)
            ),
            None => "the project's plugins could not be loaded — the run that loads them \
                     ended before it declared any"
                .to_string(),
        })?;
    Ok(host)
}

/// Why the plugins did not load, without what is esdev's own: the program that
/// loads them is generated, and its name and frames point at nothing a project
/// has.
fn plugin_failure(reason: &str) -> String {
    let reason = reason
        .strip_prefix("uncaught exception in <eval>\n")
        .unwrap_or(reason);
    reason
        .lines()
        .filter(|line| {
            let line = line.trim_start();
            !(line.starts_with("at ")
                && (line.contains("[eval]:") || line.contains("runtime:build:")))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Runs `source` in an isolate of its own and waits for it to hand its
/// plugins to `runtime:build`'s `host()`.
///
/// The half of starting a host that does not care where the program came
/// from: the project's configured plugins are one program, and a pass this
/// binary ships in JavaScript ([`crate::tailwind`]) is another.
///
/// `Err(None)` is a run that ended without saying why.
pub(crate) async fn launch(
    resolution: crate::settings::Resolution,
    source: String,
    what: &'static str,
) -> Result<PluginHost, Option<String>> {
    let (bridge, hooks) = Bridge::new();
    let (declared, told) = tokio::sync::oneshot::channel();
    let (shutdown, ended) = tokio::sync::oneshot::channel();
    let linked = resolution.linked.clone();
    // Where the host thread leaves the reason its run failed. A program that
    // fails *before* declaring — a plugin module with no default export — closes
    // the declaration channel by ending, and then the only thing the waiting
    // side knows is that nothing arrived. Printing the cause from the thread
    // races the process exiting, so it is handed over instead.
    let failure: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
    let reported = Arc::clone(&failure);
    let files = Arc::new(Mutex::new(std::collections::HashSet::new()));
    let recorded = Arc::clone(&files);

    let hosted = crate::guest::build::Hosted {
        bridge: bridge.clone(),
        hooks,
        declared,
        shutdown: ended,
    };

    // A thread of its own with a current-thread runtime, because a V8 isolate
    // belongs to the thread that made it and this one has to keep running while
    // the bundler works on other threads entirely.
    let thread = std::thread::Builder::new()
        .name("esdev-plugins".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                // Nothing will ever declare anything; the caller is waiting on
                // a channel whose sender goes out of scope with `hosted`, and
                // reads that as "the plugin host stopped".
                Err(_) => return,
            };
            let config = es_runtime_cli_common::Config {
                source: es_runtime_cli_common::Source::Inline(source),
                args: Vec::new(),
                capabilities: es_runtime_common::CapabilitySet::all(),
                scopes: std::collections::HashMap::new(),
                // Granted everything above, so every socket path too (D140),
                // and every path on the filesystem (D233).
                permissive: true,
                paths_everywhere: true,
                // A plugin a project links from outside it loads as an
                // installed one would.
                linked_packages: linked,
                // As the runtime resolves: a plugin is not something a build
                // ships, so there is no build for it to agree with.
                conditions: &[],
                // D205: esdev's programs follow the developer's proxy.
                options: es_runtime_cli_common::args::RunOptions {
                    proxy_from_env: true,
                    ..es_runtime_cli_common::args::RunOptions::default()
                },
                transform: Some(Arc::new(Recording {
                    inner: crate::transform::TypeStripper::new()
                        .configured_by(Arc::clone(&resolution.alias)),
                    files: Arc::clone(&recorded),
                })),
                // A plugin is source somebody is editing, like everything else
                // this binary runs.
                bundler_style_resolution: true,
                package_converter: Some(resolution.converter),
                specifier_alias: Some(resolution.alias),
                // The plugins themselves are not put through the plugins; what
                // compiling one calls is all it needs.
                module_hooks: Some(Arc::new(crate::helpers::Helpers)),
                extensions: crate::guest::extensions_hosting(hosted),
                observer: None,
                inspector: None,
                console: None,
                on_start: None,
            };
            if let Err(err) = runtime.block_on(es_runtime_cli_common::run("esdev", config)) {
                let message = err.to_string();
                // Recorded for the waiting side, which reports it if the run
                // failed before declaring anything. If it failed afterwards
                // nobody is waiting any more, so say it here.
                match reported.lock() {
                    Ok(mut slot) if slot.is_none() => *slot = Some(message),
                    _ => eprintln!("esdev: {what} stopped: {message}"),
                }
            }
        })
        .map_err(|e| Some(format!("cannot start the plugin host: {e}")))?;

    let plugins = match told.await {
        Ok(result) => result.map_err(Some)?,
        Err(_) => {
            // The thread is ending or has ended; wait for it so the reason it
            // failed is there to report rather than racing this message.
            let _ = thread.join();
            return Err(failure.lock().ok().and_then(|mut slot| slot.take()));
        }
    };
    // A run that failed after declaring reports itself from the thread, so the
    // host keeps the handle for shutdown as before.
    Ok(PluginHost {
        bridge,
        plugins,
        shutdown: Some(shutdown),
        thread: Some(thread),
        files,
    })
}

/// The plugin isolate's compiler, noting each file it compiles: what the
/// plugins were loaded from.
struct Recording {
    inner: crate::transform::TypeStripper,
    files: Arc<Mutex<std::collections::HashSet<std::path::PathBuf>>>,
}

impl es_runtime_cli_common::run::SourceTransform for Recording {
    fn transform(&self, specifier: &str, source: String) -> Result<String, String> {
        if let Some(path) = url::Url::parse(specifier)
            .ok()
            .filter(|url| url.scheme() == "file")
            .and_then(|mut url| {
                url.set_query(None);
                es_runtime_default_providers::path::file_path(&url)
            })
            && let Ok(mut files) = self.files.lock()
        {
            files.insert(path);
        }
        self.inner.transform(specifier, source)
    }

    fn reserved_query(&self) -> Option<&'static str> {
        self.inner.reserved_query()
    }

    /// A plugin written in TypeScript loads because the compiler claims it.
    fn makes_module(&self, specifier: &str) -> bool {
        self.inner.makes_module(specifier)
    }
}

/// The program the plugin isolate runs.
///
/// Generated rather than written, because what it imports is what the config
/// said. Dynamic `import()` for every entry, so a named export needs no
/// identifier to be minted for it and a module that is missing is reported
/// against the specifier the file wrote rather than as a syntax error in a
/// program nobody typed.
fn driver(dir: &std::path::Path, specs: &[PluginSpec]) -> Result<String, String> {
    let mut described = Vec::with_capacity(specs.len());
    for spec in specs {
        described.push(serde_json::json!({
            "module": specifier(dir, &spec.module)?,
            "named": spec.export,
            "options": spec.options,
            "wrote": spec.module,
        }));
    }
    let specs = serde_json::Value::Array(described);
    Ok(format!(
        r#"// esdev: the project's plugins, held open for the build.
import {{ host }} from "runtime:build";

const specs = {specs};
const plugins = [];

// Says which plugin an error came from, ahead of what it says.
const during = async (spec, step) => {{
  try {{
    return await step();
  }} catch (error) {{
    if (error instanceof Error) {{
      const stack = `${{error.stack ?? error}}`;
      error.message = `${{spec.wrote}}: ${{error.message}}`;
      const said = `${{error.name}}: ${{error.message}}`;
      const frames = stack.indexOf("\n    at ");
      error.stack = frames === -1 ? said : said + stack.slice(frames);
    }}
    throw error;
  }}
}};

for (const spec of specs) {{
  const module = await during(spec, () => import(spec.module));
  const name = spec.named ?? "default";
  if (!(name in module)) {{
    throw new Error(
      name === "default"
        ? `${{spec.wrote}} has no default export — name the one the plugin is with "export"`
        : `${{spec.wrote}} has no export named "${{name}}"`,
    );
  }}
  let plugin = module[name];
  if (typeof plugin === "function") {{
    // A plugin that takes options is a factory, and this is the call a JSON
    // config cannot make for itself.
    const factory = plugin;
    plugin = await during(spec, () => factory(spec.options ?? undefined));
  }} else if (spec.options != null) {{
    throw new TypeError(
      `${{spec.wrote}}: options were given, but its ${{name}} export is a plugin already, ` +
        `not a function to call with them`,
    );
  }} else {{
    plugin = await plugin;
  }}
  // One plugin, a list of them, or nothing: `host()` flattens a list into
  // this entry's place. Anything else is named against the entry that gave it.
  if (plugin !== null && plugin !== undefined && plugin !== false && typeof plugin !== "object") {{
    throw new TypeError(
      `${{spec.wrote}}: its ${{name}} export gave ${{typeof plugin}}, ` +
        `not a plugin or a list of plugins`,
    );
  }}
  plugins.push(plugin);
}}

await host(plugins);
"#
    ))
}

/// How the driver names one plugin module.
///
/// A relative or absolute path is resolved against the **project** and handed
/// over as a `file:` URL, because the driver has no file of its own for a
/// relative specifier to be relative to. A bare specifier is left alone: it is
/// a package, and finding a package is the loader's `node_modules` walk.
fn specifier(dir: &std::path::Path, module: &str) -> Result<String, String> {
    if !(module.starts_with("./") || module.starts_with("../") || module.starts_with('/')) {
        return Ok(module.to_string());
    }
    let path = dir.join(module);
    let path = es_runtime_default_providers::path::canonicalize(&path).map_err(|e| {
        format!(
            "cannot read the plugin {module}: {e}\n\n\
             Plugin paths are relative to the project, like every other path in \
             esdev.json."
        )
    })?;
    es_runtime_default_providers::path::file_url(&path)
        .map(|url| url.to_string())
        .ok_or_else(|| format!("cannot name the plugin {module} as a module"))
}

/// Drives a hook's answer to completion on this thread.
///
/// Not a nested async runtime: the caller is already inside one, which refuses
/// to be entered twice. The future only ever waits on the plugin isolate's
/// reply, so parking until it is woken is all this needs to do.
pub(crate) fn wait<F: std::future::Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = std::task::Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = std::task::Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let std::task::Poll::Ready(answer) = future.as_mut().poll(&mut cx) {
            return answer;
        }
        std::thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(module: &str) -> PluginSpec {
        PluginSpec {
            module: module.to_string(),
            export: None,
            options: None,
        }
    }

    /// A package is left as it was written — finding it is the loader's walk,
    /// not this module's business.
    #[test]
    fn a_bare_specifier_is_not_rewritten() {
        let dir = std::path::Path::new(".");
        assert_eq!(specifier(dir, "@afw/compiler").unwrap(), "@afw/compiler");
    }

    /// A relative path is resolved against the project, because the generated
    /// program has no file of its own to be relative to.
    #[test]
    fn a_relative_path_becomes_a_file_url_under_the_project() {
        let dir = std::env::temp_dir().join(format!("esdev-plugins-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("p.js"), "export default {};").unwrap();
        let named = specifier(&dir, "./p.js").unwrap();
        assert!(named.starts_with("file://"), "{named}");
        assert!(named.ends_with("/p.js"), "{named}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A path that is not there is refused where it was written, rather than
    /// becoming a module-not-found in a program nobody typed.
    #[test]
    fn a_missing_plugin_is_named() {
        let dir = std::env::temp_dir();
        let refused = specifier(&dir, "./nothing-here-at-all.js").unwrap_err();
        assert!(refused.contains("cannot read the plugin"), "{refused}");
    }

    /// The driver carries the options through as JSON, since that is the call
    /// the config file cannot make.
    #[test]
    fn the_driver_carries_the_options_it_was_given() {
        let dir = std::path::Path::new(".");
        let source = driver(
            dir,
            &[PluginSpec {
                module: "@afw/compiler".to_string(),
                export: Some("compiler".to_string()),
                options: Some(serde_json::json!({ "jsx": "automatic" })),
            }],
        )
        .unwrap();
        assert!(source.contains("@afw/compiler"), "{source}");
        assert!(source.contains("\"compiler\""), "{source}");
        assert!(source.contains("automatic"), "{source}");
    }

    /// Nothing is loaded for a project with no plugins — no isolate, no thread,
    /// and a build that costs what it always did.
    #[tokio::test]
    async fn a_project_with_no_plugins_starts_nothing() {
        let none = host(&crate::settings::Source::default()).await.unwrap();
        assert!(none.is_none());
    }

    /// A hook's answer arrives from another thread; waiting for it parks
    /// this one rather than needing a runtime of its own.
    #[test]
    fn waiting_on_an_answer_from_another_thread() {
        let (tx, rx) = tokio::sync::oneshot::channel::<u32>();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let _ = tx.send(7);
        });
        let answer: contract::Answer<'_, u32> =
            Box::pin(async move { rx.await.map_err(|e| e.to_string()) });
        assert_eq!(wait(answer).unwrap(), 7);
    }

    #[test]
    fn a_spec_is_a_module_and_what_to_call_it_with() {
        assert_eq!(spec("./a.js").module, "./a.js");
        assert!(spec("./a.js").options.is_none());
    }
}
