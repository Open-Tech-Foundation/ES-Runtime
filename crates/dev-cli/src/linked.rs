//! The packages a project links from outside itself (D234).
//!
//! Developing a package against the app that uses it is `"my-lib":
//! "link:../my-lib"` (pnpm, Yarn), `"file:../my-lib"` (npm) or
//! `"workspace:*"` (a workspace member): an install puts a symbolic link in
//! `node_modules` that leads out of the project. The module loader confines
//! every module to the project root (D25), so the link was followed, found to
//! lead outside, and refused — `esdev build` bundled the app and `esdev test`
//! could not load it.
//!
//! A package the project's own `package.json` declares with one of those
//! protocols is a root of its own: what it holds loads, its own `node_modules`
//! included. Nothing else outside the project does. A link a dependency's
//! install made, or one nobody declared, is not the project saying "this is
//! mine too".

use std::path::{Path, PathBuf};

/// The protocols that name a package by its place on disk rather than by a
/// version — what a project writes to develop against a local copy.
const LOCAL_PROTOCOLS: &[&str] = &["link:", "file:", "workspace:", "portal:"];

/// The sections of `package.json` a dependency is declared in.
const SECTIONS: &[&str] = &[
    "dependencies",
    "devDependencies",
    "optionalDependencies",
    "peerDependencies",
];

/// The real directories of the packages `root`'s `package.json` declares with
/// a local protocol, that are installed in its `node_modules` and lie outside
/// it. A missing or unreadable manifest, or a package not installed, is
/// nothing to admit rather than an error: the loader's own refusal says what
/// is wrong when something imports it.
pub fn linked_packages(root: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(root.join("package.json")) else {
        return Vec::new();
    };
    let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let real_root = es_runtime_default_providers::path::canonicalize(root)
        .unwrap_or_else(|_| root.to_path_buf());
    let mut linked = Vec::new();
    for section in SECTIONS {
        let Some(deps) = manifest
            .get(*section)
            .and_then(serde_json::Value::as_object)
        else {
            continue;
        };
        for (name, spec) in deps {
            if !spec.as_str().is_some_and(is_local) {
                continue;
            }
            // `@scope/name` is two components; joined one at a time so neither
            // carries a separator.
            let installed = name
                .split('/')
                .fold(root.join("node_modules"), |dir, part| dir.join(part));
            let Ok(real) = es_runtime_default_providers::path::canonicalize(&installed) else {
                continue;
            };
            if real.is_dir() && !real.starts_with(&real_root) && !linked.contains(&real) {
                linked.push(real);
            }
        }
    }
    linked
}

/// Whether a dependency's spec names a package by its place on disk.
fn is_local(spec: &str) -> bool {
    LOCAL_PROTOCOLS
        .iter()
        .any(|protocol| spec.starts_with(protocol))
}

/// The packages outside the project whose source a developer edits: the ones it
/// links, and the workspace members those link in turn. What a dev loop
/// watches; a store's packages change by being reinstalled.
pub fn linked_sources(root: &Path) -> Vec<PathBuf> {
    linked_roots(root)
        .into_iter()
        .filter(|root| !is_store_entry(root))
        .collect()
}

/// The sections of a linked package's `package.json` its *runtime* needs: what
/// the app's code reaches when it imports the package. Its `devDependencies`
/// are for working on the package itself.
const RUNTIME_SECTIONS: &[&str] = &["dependencies", "optionalDependencies", "peerDependencies"];

/// At most this many packages are admitted behind the linked ones — a bound on
/// the walk, far past any real dependency tree.
const MAX_BEHIND: usize = 10_000;

/// The roots a project's modules may load from outside it: each linked
/// package (D234), and what those packages depend on where a pnpm workspace
/// keeps it — `<repo>/node_modules/.pnpm/<id>/node_modules/<name>`, outside
/// both the project and the linked package (D266). A package the linked one
/// declares by its place on disk — a sibling, `"workspace:*"` — is a root as
/// the linked one is (D302).
///
/// A store package's root is its `.pnpm/<id>` directory: it holds the package
/// and links to the packages it depends on, so a bare import from inside it is
/// found there, and the walk is bounded by it as by any root. Followed only
/// from the linked packages, through their runtime dependencies: nothing the
/// project did not declare, and nothing those declared packages do not need.
pub fn linked_roots(root: &Path) -> Vec<PathBuf> {
    let direct = linked_packages(root);
    let real_root = es_runtime_default_providers::path::canonicalize(root)
        .unwrap_or_else(|_| root.to_path_buf());
    let mut roots = direct.clone();
    // Each package to read, with the root its own walk is bounded by.
    let mut queue: Vec<(PathBuf, PathBuf)> =
        direct.iter().map(|d| (d.clone(), d.clone())).collect();
    let mut seen = std::collections::HashSet::new();
    while let Some((package, bound)) = queue.pop() {
        if !seen.insert(package.clone()) || seen.len() > MAX_BEHIND {
            continue;
        }
        let is_source = !is_store_entry(&bound);
        for (name, local) in runtime_dependencies(&package) {
            let Some(found) = installed(&name, &package, &bound) else {
                continue;
            };
            if found.starts_with(&real_root) {
                continue;
            }
            let store = match store_root(&found) {
                Some(store) => store,
                // A sibling in the same workspace, which only source declares:
                // a published manifest names versions. Never a directory the
                // project itself is in, which would be the whole workspace.
                None if local
                    && is_source
                    && !real_root.starts_with(&found)
                    && !found.starts_with(&bound) =>
                {
                    found.clone()
                }
                // Either inside a root already, or nothing this rule admits.
                None => continue,
            };
            if !roots.contains(&store) {
                roots.push(store.clone());
            }
            queue.push((found, store));
        }
    }
    roots
}

/// The names `package`'s manifest lists in its runtime sections, and whether
/// each is named by its place on disk.
fn runtime_dependencies(package: &Path) -> Vec<(String, bool)> {
    let Ok(text) = std::fs::read_to_string(package.join("package.json")) else {
        return Vec::new();
    };
    let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for section in RUNTIME_SECTIONS {
        if let Some(deps) = manifest
            .get(*section)
            .and_then(serde_json::Value::as_object)
        {
            names.extend(
                deps.iter()
                    .map(|(name, spec)| (name.clone(), spec.as_str().is_some_and(is_local))),
            );
        }
    }
    names
}

/// Where `name` is installed for `package`: the first `node_modules/<name>`
/// from its directory up to `bound`, as the loader's walk finds it, real.
fn installed(name: &str, package: &Path, bound: &Path) -> Option<PathBuf> {
    let mut dir = Some(package);
    while let Some(here) = dir {
        let candidate = name
            .split('/')
            .fold(here.join("node_modules"), |dir, part| dir.join(part));
        if let Ok(real) = es_runtime_default_providers::path::canonicalize(&candidate)
            && real.is_dir()
        {
            return Some(real);
        }
        if here == bound {
            break;
        }
        dir = here.parent();
    }
    None
}

/// The `.pnpm/<id>` directory a store package is installed under, or `None`
/// when `package` is not in a pnpm store.
fn store_root(package: &Path) -> Option<PathBuf> {
    let mut dir = package.parent();
    while let Some(here) = dir {
        if here.file_name().is_some_and(|name| name == "node_modules") {
            let id = here.parent()?;
            let store = id.parent()?;
            return (store.file_name().is_some_and(|name| name == ".pnpm"))
                .then(|| id.to_path_buf());
        }
        dir = here.parent();
    }
    None
}

/// Whether a root is a store's `.pnpm/<id>` directory.
fn is_store_entry(root: &Path) -> bool {
    root.parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == ".pnpm")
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
        let mut found = linked_packages(&app);
        found.sort();
        let mut wanted = vec![real("lib"), real("scoped")];
        wanted.sort();
        assert_eq!(found, wanted);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn no_manifest_links_nothing() {
        assert!(linked_packages(Path::new("/nonexistent/esdev-project")).is_empty());
    }
}
