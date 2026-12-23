//! What a project loads from outside itself: the packages it links (D234), and
//! what the workspace it is a member of installs for it (D303).
//!
//! The module loader confines every module to the project root (D25). Two
//! ordinary layouts put a dependency outside it:
//!
//! - **A link.** `"my-lib": "link:../my-lib"` (pnpm, Yarn), `"file:../my-lib"`
//!   (npm) or `"workspace:*"` installs a symbolic link that leads out.
//! - **A workspace.** One install serves every member, and keeps what they
//!   depend on at the workspace's root: hoisted into `<ws>/node_modules` (npm,
//!   Yarn, Bun), or in a store there that members link to
//!   (`node_modules/.pnpm`, Bun's `node_modules/.bun`, Yarn's
//!   `node_modules/.store`).
//!
//! What is admitted is what a `package.json` declares, followed from the
//! project: its own dependencies, the workspace root's, and the runtime
//! dependencies of each package those reach. Nothing else outside the project
//! is — another member, a package only another member uses, or one the install
//! happened to hoist within reach.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use es_runtime_default_providers::LinkedPackages;
use es_runtime_default_providers::path::{canonicalize, to_slash};

/// The protocols that name a package by its place on disk rather than by a
/// version — what a project writes to develop against a local copy.
const LOCAL_PROTOCOLS: &[&str] = &["link:", "file:", "workspace:", "portal:"];

/// The directories inside a `node_modules` that keep each installed package in
/// an entry of its own, beside links to what it depends on.
const STORES: &[&str] = &[".pnpm", ".bun", ".store"];

/// At most this many packages are followed — a bound on the walk, far past any
/// real dependency tree.
const MAX_FOLLOWED: usize = 20_000;

/// A directory whose install serves several packages.
struct Workspace {
    root: PathBuf,
    members: globset::GlobSet,
    excluded: globset::GlobSet,
}

impl Workspace {
    /// The nearest workspace above `dir` that names it as a member. One that
    /// does not is passed over: being below a manifest is not belonging to it.
    fn containing(dir: &Path) -> Option<Workspace> {
        dir.ancestors().skip(1).find_map(|root| {
            let workspace = Workspace::at(root)?;
            workspace.has_member(dir).then_some(workspace)
        })
    }

    fn at(root: &Path) -> Option<Workspace> {
        let patterns = declared_members(root)?;
        let (excluded, members): (Vec<&str>, Vec<&str>) = patterns
            .iter()
            .map(String::as_str)
            .partition(|pattern| pattern.starts_with('!'));
        Some(Workspace {
            root: root.to_path_buf(),
            members: globs(&members),
            excluded: globs(&excluded),
        })
    }

    fn has_member(&self, dir: &Path) -> bool {
        dir.strip_prefix(&self.root).is_ok_and(|relative| {
            let relative = to_slash(relative);
            self.members.is_match(&relative) && !self.excluded.is_match(&relative)
        })
    }

    /// Whether `path` is where an install puts packages, not a member's source.
    fn installed(&self, path: &Path) -> bool {
        path.strip_prefix(&self.root).is_ok_and(|relative| {
            relative
                .components()
                .any(|part| part.as_os_str() == "node_modules")
        })
    }
}

/// The root of the workspace `dir` is a member of, if it is one.
pub fn workspace_root(dir: &Path) -> Option<PathBuf> {
    Workspace::containing(&canonicalize(dir).ok()?).map(|workspace| workspace.root)
}

/// The member patterns `root` declares: `workspaces` in its `package.json` —
/// a list, or an object holding one as `packages` — or `packages` in its
/// `pnpm-workspace.yaml`, which is what pnpm reads instead.
fn declared_members(root: &Path) -> Option<Vec<String>> {
    if let Ok(text) = std::fs::read_to_string(root.join("pnpm-workspace.yaml")) {
        return Some(yaml_list(&text, "packages"));
    }
    let manifest = manifest(root)?;
    let workspaces = manifest.get("workspaces")?;
    let list = workspaces
        .as_array()
        .or_else(|| workspaces.get("packages")?.as_array())?;
    Some(
        list.iter()
            .filter_map(|pattern| pattern.as_str().map(str::to_string))
            .collect(),
    )
}

/// The strings of the top-level list `key` in a YAML file: as a block, one
/// `- item` a line, or as a flow list, `[a, b]`. Only that much of YAML,
/// because only that much is asked of it; anything else reads as no items, and
/// a package that is then not a member is refused rather than admitted.
fn yaml_list(text: &str, key: &str) -> Vec<String> {
    let uncommented = |line: &str| -> String {
        let mut quote = None;
        let mut before = ' ';
        for (at, c) in line.char_indices() {
            match quote {
                Some(open) if c == open => quote = None,
                Some(_) => {}
                None if c == '"' || c == '\'' => quote = Some(c),
                None if c == '#' && before.is_whitespace() => return line[..at].to_string(),
                None => {}
            }
            before = c;
        }
        line.to_string()
    };
    let unquoted = |item: &str| {
        let item = item.trim();
        ['"', '\'']
            .iter()
            .find_map(|q| item.strip_prefix(*q)?.strip_suffix(*q))
            .unwrap_or(item)
            .to_string()
    };
    let mut lines = text
        .lines()
        .map(uncommented)
        .skip_while(|line| {
            line.strip_prefix(key)
                .is_none_or(|rest| !rest.trim_start().starts_with(':'))
        })
        .filter(|line| !line.trim().is_empty());
    let Some(first) = lines.next() else {
        return Vec::new();
    };
    let value = first
        .split_once(':')
        .map(|(_, value)| value.trim().to_string())
        .unwrap_or_default();
    let items: Vec<String> = if value.starts_with('[') {
        let mut flow = value;
        while !flow.contains(']') {
            let Some(line) = lines.next() else { break };
            flow.push_str(&line);
        }
        flow.trim_start_matches('[')
            .split(']')
            .next()
            .unwrap_or_default()
            .split(',')
            .map(unquoted)
            .collect()
    } else {
        lines
            .map_while(|line| line.trim_start().strip_prefix('-').map(unquoted))
            .collect()
    };
    items.into_iter().filter(|item| !item.is_empty()).collect()
}

/// Matchers for member patterns: `*` stays within a directory and `**` crosses
/// them. A pattern that is not a glob names nothing.
fn globs(patterns: &[&str]) -> globset::GlobSet {
    let mut set = globset::GlobSetBuilder::new();
    for pattern in patterns {
        let pattern = to_slash(pattern.trim_start_matches('!'));
        let pattern = pattern
            .strip_prefix("./")
            .unwrap_or(&pattern)
            .trim_end_matches('/');
        if let Ok(glob) = globset::GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
        {
            set.add(glob);
        }
    }
    set.build().unwrap_or_default()
}

/// Whose dependencies are being followed, which decides what they may be.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// The project, or the root of the workspace it is in: every section
    /// counts, and a package outside both is taken only when it is linked by
    /// its place on disk.
    Project,
    /// A linked package or a workspace member: source, edited like the project.
    Source,
    /// An installed package. Its manifest names versions, so it does not say
    /// that some directory is a package of the project's.
    Installed,
}

struct Visit {
    package: PathBuf,
    role: Role,
    /// Where the `node_modules` walk from it stops, as the loader's does.
    bound: PathBuf,
    workspace: Option<Rc<Workspace>>,
}

/// What a project's modules may load from outside it.
///
/// Followed from the project through what each manifest declares, where the
/// loader's own walk finds it. A missing or unreadable manifest, or a package
/// not installed, is nothing to admit rather than an error: the loader's own
/// refusal says what is wrong when something imports it.
pub fn linked_packages(root: &Path) -> Arc<LinkedPackages> {
    followed(root).linked.clone()
}

/// The packages outside the project whose source a developer edits: the ones it
/// links, and the workspace members it reaches. What a dev loop watches; an
/// installed package changes by being reinstalled.
pub fn linked_sources(root: &Path) -> Vec<PathBuf> {
    followed(root).sources.clone()
}

/// What following a project's dependencies found.
struct Followed {
    linked: Arc<LinkedPackages>,
    sources: Vec<PathBuf>,
    /// The files that decided it, as they were.
    stamps: Vec<(PathBuf, Option<Stamp>)>,
}

/// A file's modification time and length.
type Stamp = (std::time::SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// [`follow`], once for as long as nothing it depends on has changed: a run
/// asks several times, and a large workspace has thousands of dependencies to
/// follow. What decides it is the manifests of the project and of the source it
/// reaches, and each install, which rewrites its `node_modules`.
fn followed(root: &Path) -> Arc<Followed> {
    static LAST: Mutex<Option<(PathBuf, Arc<Followed>)>> = Mutex::new(None);
    let project = canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if let Ok(last) = LAST.lock()
        && let Some((of, kept)) = last.as_ref()
        && *of == project
        && kept.stamps.iter().all(|(path, was)| stamp(path) == *was)
    {
        return kept.clone();
    }
    let found = Arc::new(follow(&project));
    if let Ok(mut last) = LAST.lock() {
        *last = Some((project, found.clone()));
    }
    found
}

/// Follows the dependencies of the project at `project`, a real path.
fn follow(project: &Path) -> Followed {
    let project = project.to_path_buf();
    let mut files = Files::default();
    let workspace = Workspace::containing(&project).map(Rc::new);
    let project_workspace = workspace.as_ref().map(|workspace| workspace.root.clone());
    let mut queue = vec![Visit {
        package: project.clone(),
        role: Role::Project,
        bound: project_workspace.clone().unwrap_or_else(|| project.clone()),
        workspace: workspace.clone(),
    }];
    // Tools a workspace shares — a plugin, a test library — are declared once,
    // at its root.
    if let Some(workspace) = &workspace {
        queue.push(Visit {
            package: workspace.root.clone(),
            role: Role::Project,
            bound: workspace.root.clone(),
            workspace: Some(workspace.clone()),
        });
    }

    let mut linked = LinkedPackages::new(project_workspace.clone());
    let mut sources = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    while let Some(visit) = queue.pop() {
        if seen.len() >= MAX_FOLLOWED || !seen.insert(visit.package.clone()) {
            continue;
        }
        for (name, local) in dependencies(&visit) {
            let Some(found) = files.installed(&name, &visit) else {
                continue;
            };
            // Never a directory the project is in: that is everything beside it.
            if project.starts_with(&found) || seen.contains(&found) {
                continue;
            }
            let inside = found.starts_with(&project);
            let shared = visit
                .workspace
                .clone()
                .filter(|workspace| found.starts_with(&workspace.root));
            let store = store_entry(&found);
            let (dir, source, workspace) = if inside {
                (None, false, shared)
            } else if let Some(entry) = store {
                if visit.role == Role::Project && shared.is_none() && !local {
                    continue;
                }
                (Some(entry), false, shared)
            } else if shared.as_ref().is_some_and(|ws| ws.installed(&found)) {
                (Some(found.clone()), false, shared)
            } else if shared.as_ref().is_some_and(|ws| ws.has_member(&found)) {
                (Some(found.clone()), true, shared)
            } else if local && visit.role != Role::Installed {
                // A member of its own workspace, or a directory kept beside the
                // members of this one, which its install served too.
                let workspace = Workspace::containing(&found).map(Rc::new).or(shared);
                (Some(found.clone()), true, workspace)
            } else if linked.containing(&found).is_some() {
                // In a package already admitted, which kept it to itself.
                (None, false, None)
            } else {
                continue;
            };
            let workspace_root = workspace.as_ref().map(|workspace| workspace.root.clone());
            // Inside the project, or a package with an install of its own, a
            // walk that stops there finds everything there is.
            if dir.is_none() && workspace_root.is_none() {
                continue;
            }
            let own_bound = dir.clone().unwrap_or_else(|| found.clone());
            if let Some(dir) = dir {
                if source {
                    sources.push(dir.clone());
                }
                linked.admit(dir, workspace_root.clone());
            }
            queue.push(Visit {
                package: found,
                role: if source {
                    Role::Source
                } else {
                    Role::Installed
                },
                bound: workspace_root.unwrap_or(own_bound),
                workspace,
            });
        }
    }

    let installs: HashSet<&Path> = std::iter::once(project.as_path())
        .chain(linked.workspace())
        .chain(sources.iter().map(PathBuf::as_path))
        .chain(linked.packages().filter_map(|(_, workspace)| workspace))
        .collect();
    let stamps = installs
        .into_iter()
        .flat_map(|dir| {
            ["package.json", "pnpm-workspace.yaml", "node_modules"].map(|n| dir.join(n))
        })
        .map(|path| {
            let stamp = stamp(&path);
            (path, stamp)
        })
        .collect();
    Followed {
        linked: Arc::new(linked),
        sources,
        stamps,
    }
}

/// The sections of a manifest that name dependencies, and nothing else of it.
#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Declared {
    dependencies: Section,
    dev_dependencies: Section,
    optional_dependencies: Section,
    peer_dependencies: Section,
}

type Section = HashMap<String, serde_json::Value>;

/// Whether a dependency's spec names a package by its place on disk.
fn is_local(spec: &str) -> bool {
    LOCAL_PROTOCOLS
        .iter()
        .any(|protocol| spec.starts_with(protocol))
}

/// A directory's `package.json`.
fn manifest(dir: &Path) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// The names a visited package's manifest lists, and whether each is named by
/// its place on disk.
fn dependencies(visit: &Visit) -> Vec<(String, bool)> {
    let Ok(text) = std::fs::read(visit.package.join("package.json")) else {
        return Vec::new();
    };
    let Ok(declared) = serde_json::from_slice::<Declared>(&text) else {
        return Vec::new();
    };
    // Its `devDependencies` are for working on a package itself, not what the
    // app's code reaches when it imports the package.
    let development = match visit.role {
        Role::Project => declared.dev_dependencies,
        Role::Source | Role::Installed => Section::new(),
    };
    declared
        .dependencies
        .into_iter()
        .chain(development)
        .chain(declared.optional_dependencies)
        .chain(declared.peer_dependencies)
        .map(|(name, spec)| {
            let local = spec.as_str().is_some_and(is_local);
            (name, local)
        })
        .collect()
}

/// What is on disk, asked once: most packages have no `node_modules` of their
/// own, and most of what they depend on is one of the same few hundred.
#[derive(Default)]
struct Files {
    modules: HashMap<PathBuf, bool>,
    packages: HashMap<PathBuf, Option<PathBuf>>,
}

impl Files {
    /// Where `name` is installed for a visited package: the first
    /// `node_modules/<name>` from its directory up to its bound, as the
    /// loader's walk finds it, real.
    fn installed(&mut self, name: &str, visit: &Visit) -> Option<PathBuf> {
        for here in visit.package.ancestors() {
            let modules = here.join("node_modules");
            let there = *self
                .modules
                .entry(modules)
                .or_insert_with_key(|modules| modules.is_dir());
            if there {
                // `@scope/name` is two components; joined one at a time so
                // neither carries a separator.
                let candidate = name
                    .split('/')
                    .fold(here.join("node_modules"), |dir, part| dir.join(part));
                let found = self.packages.entry(candidate).or_insert_with_key(|path| {
                    canonicalize(path).ok().filter(|real| real.is_dir())
                });
                if let Some(real) = found {
                    return Some(real.clone());
                }
            }
            if here == visit.bound {
                break;
            }
        }
        None
    }
}

/// The entry a store keeps `package` in — `<store>/<id>`, which holds it and
/// the links to what it depends on — or `None` when it is in no store.
fn store_entry(package: &Path) -> Option<PathBuf> {
    package
        .ancestors()
        .find(|dir| {
            dir.parent().is_some_and(|store| {
                store
                    .file_name()
                    .is_some_and(|name| STORES.iter().any(|known| name == *known))
                    && store
                        .parent()
                        .and_then(Path::file_name)
                        .is_some_and(|name| name == "node_modules")
            })
        })
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_declared_local_package_outside_the_project_is_linked() {
        use std::os::unix::fs::symlink;
        let base = std::env::temp_dir().join(format!("esdev-linked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let app = base.join("app");
        for dir in [
            "lib",
            "scoped",
            "undeclared",
            "app/node_modules/@me",
            "app/vendored",
        ] {
            std::fs::create_dir_all(base.join(dir)).expect("mkdir");
        }
        symlink(base.join("lib"), app.join("node_modules/lib")).expect("link lib");
        symlink(base.join("scoped"), app.join("node_modules/@me/ui")).expect("link scoped");
        symlink(base.join("undeclared"), app.join("node_modules/undeclared")).expect("link");
        // A `file:` dependency inside the project is the project already.
        symlink(app.join("vendored"), app.join("node_modules/vendored")).expect("link");
        std::fs::write(
            app.join("package.json"),
            r#"{
              "dependencies": { "lib": "link:../lib", "vendored": "file:./vendored", "react": "^19" },
              "devDependencies": { "@me/ui": "workspace:*", "undeclared": "^1.0.0", "missing": "link:../missing" }
            }"#,
        )
        .expect("manifest");
        let real =
            |p: &str| es_runtime_default_providers::path::canonicalize(base.join(p)).unwrap();
        let mut found = linked_sources(&app);
        found.sort();
        let mut wanted = vec![real("lib"), real("scoped")];
        wanted.sort();
        assert_eq!(found, wanted);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn no_manifest_links_nothing() {
        let linked = linked_packages(Path::new("/nonexistent/esdev-project"));
        assert!(linked.packages().next().is_none() && linked.workspace().is_none());
    }

    #[test]
    fn member_patterns_are_read_from_a_pnpm_file() {
        let read = |text: &str| yaml_list(text, "packages");
        assert_eq!(
            read(
                "# ours\npackages:\n  # apps\n  - 'apps/*' # each\n\n  - \"libs/**\"\n  - '!libs/old'\n  - plain\ncatalog:\n  - no\n"
            ),
            ["apps/*", "libs/**", "!libs/old", "plain"]
        );
        assert_eq!(read("packages:\n- a\n- b\nother: 1\n"), ["a", "b"]);
        assert_eq!(read("packages: ['a/*', \"b\"]\n"), ["a/*", "b"]);
        assert_eq!(read("packages: [\n  a,\n  b,\n]\n"), ["a", "b"]);
        for none in [
            "",
            "catalog:\n  - a\n",
            "packages:\n",
            "  packages:\n    - a\n",
        ] {
            assert!(read(none).is_empty(), "{none:?}");
        }
    }

    #[test]
    fn a_workspace_has_the_members_it_names() {
        let base = std::env::temp_dir().join(format!("esdev-members-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("mkdir");
        for manifest in [
            r#"{"workspaces":["./packages/*/","tools","!packages/old"]}"#,
            r#"{"workspaces":{"packages":["packages/*","tools","!packages/old"]}}"#,
        ] {
            std::fs::write(base.join("package.json"), manifest).expect("manifest");
            let is_member = |dir: &str| Workspace::containing(&base.join(dir)).is_some();
            for (dir, expected) in [
                ("packages/app", true),
                ("tools", true),
                ("packages/old", false),
                ("packages/app/nested", false),
                ("examples/demo", false),
            ] {
                assert_eq!(is_member(dir), expected, "{dir} in {manifest}");
            }
        }
        std::fs::write(base.join("package.json"), "{}").expect("manifest");
        assert!(Workspace::containing(&base.join("tools")).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_store_entry_is_found_for_each_store() {
        for (package, entry) in [
            (
                "/r/node_modules/.pnpm/a@1/node_modules/@s/a",
                Some("/r/node_modules/.pnpm/a@1"),
            ),
            (
                "/r/node_modules/.bun/a@1/node_modules/a",
                Some("/r/node_modules/.bun/a@1"),
            ),
            (
                "/r/node_modules/.store/a-npm-1/package",
                Some("/r/node_modules/.store/a-npm-1"),
            ),
            ("/r/node_modules/a", None),
            ("/r/.store/a/package", None),
        ] {
            assert_eq!(
                store_entry(Path::new(package)).as_deref(),
                entry.map(Path::new),
                "{package}"
            );
        }
    }

    /// A dev loop asks again after an install, and hears what it added.
    #[test]
    fn an_install_is_noticed() {
        let base = std::env::temp_dir().join(format!("esdev-installs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let app = base.join("packages/app");
        std::fs::create_dir_all(&app).expect("mkdir");
        std::fs::write(
            base.join("package.json"),
            r#"{"workspaces":["packages/*"]}"#,
        )
        .expect("manifest");
        std::fs::write(app.join("package.json"), r#"{"dependencies":{"a":"1"}}"#)
            .expect("manifest");
        assert!(linked_packages(&app).packages().next().is_none());

        let a = base.join("node_modules/a");
        std::fs::create_dir_all(&a).expect("mkdir");
        std::fs::write(a.join("package.json"), "{}").expect("manifest");
        let linked = linked_packages(&app);
        let real = canonicalize(&a).expect("real");
        assert_eq!(linked.containing(&real).map(|(dir, _)| dir), Some(&*real));
        // An installed package is loaded, not watched.
        assert!(linked_sources(&app).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }
}
