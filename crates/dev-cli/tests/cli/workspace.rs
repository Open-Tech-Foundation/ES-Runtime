//! A project that is a member of a workspace (DECISIONS D303): its install is
//! the workspace's, at the workspace's root, laid out as each package manager
//! does it. The layouts here are made by hand, as each manager was seen to make
//! them, so nothing is installed.
#![cfg(unix)]

use super::*;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

/// Where a manager keeps an installed package.
#[derive(Clone, Copy, Debug)]
enum Layout {
    /// npm, Yarn's `node-modules`, Bun's `hoisted`: `<ws>/node_modules/<name>`.
    Hoisted,
    /// pnpm's and Bun's `isolated`: `<store>/<id>/node_modules/<name>`.
    Entries(&'static str),
    /// Yarn's `pnpm`: `<store>/<id>/package`, its links in `node_modules`
    /// beside it.
    Packages,
}

const LAYOUTS: &[(&str, Layout)] = &[
    ("hoisted", Layout::Hoisted),
    ("pnpm", Layout::Entries(".pnpm")),
    ("bun", Layout::Entries(".bun")),
    ("yarn_store", Layout::Packages),
];

struct Repo {
    root: PathBuf,
    layout: Layout,
}

impl Repo {
    /// `root` has a workspace of `packages/*`, declared as pnpm reads it when
    /// the layout is pnpm's and as everything else does otherwise.
    fn new(name: &str, layout: Layout) -> Repo {
        let root = build_dir(name);
        let pnpm = matches!(layout, Layout::Entries(".pnpm"));
        let workspaces = if pnpm {
            write_in(
                &root,
                "pnpm-workspace.yaml",
                "packages:\n  - 'packages/*'\n",
            );
            ""
        } else {
            r#","workspaces":["packages/*"]"#
        };
        write_in(
            &root,
            "package.json",
            &format!(r#"{{"name":"repo","devDependencies":{{"tool":"1.0.0"}}{workspaces}}}"#),
        );
        Repo { root, layout }
    }

    fn app(&self) -> PathBuf {
        self.root.join("packages/app")
    }

    fn write(dir: &Path, name: &str, sections: &str, index: &str) {
        std::fs::create_dir_all(dir).expect("mkdir");
        write_in(
            dir,
            "package.json",
            &format!(r#"{{"name":"{name}","version":"1.0.0","exports":"./index.js"{sections}}}"#),
        );
        write_in(dir, "index.js", index);
    }

    fn package_dir(&self, name: &str) -> PathBuf {
        let modules = self.root.join("node_modules");
        match self.layout {
            Layout::Hoisted => modules.join(name),
            Layout::Entries(store) => modules
                .join(store)
                .join(format!("{name}@1.0.0/node_modules/{name}")),
            Layout::Packages => modules
                .join(".store")
                .join(format!("{name}-npm-1.0.0/package")),
        }
    }

    /// Installs a package, linked to the ones it depends on where the layout
    /// links them.
    fn install(&self, name: &str, sections: &str, needs: &[&str], index: &str) {
        let dir = self.package_dir(name);
        Self::write(&dir, name, sections, index);
        let beside = match self.layout {
            Layout::Hoisted => return,
            Layout::Entries(_) => dir.parent().expect("a parent").to_path_buf(),
            Layout::Packages => dir.with_file_name("node_modules"),
        };
        for need in needs {
            self.link(&beside, need, &self.package_dir(need));
        }
    }

    fn link(&self, modules: &Path, name: &str, to: &Path) {
        std::fs::create_dir_all(modules).expect("mkdir");
        symlink(to, modules.join(name)).expect("link");
    }

    /// Adds the member `name`, with what the layout puts in reach of it.
    fn member(&self, name: &str, sections: &str, needs: &[&str], index: &str) {
        let dir = self.root.join("packages").join(name);
        Self::write(&dir, name, sections, index);
        match self.layout {
            Layout::Hoisted => self.link(&self.root.join("node_modules"), name, &dir),
            _ => {
                for need in needs {
                    let member = self.root.join("packages").join(need);
                    let to = if member.exists() {
                        member
                    } else {
                        self.package_dir(need)
                    };
                    self.link(&dir.join("node_modules"), need, &to);
                }
            }
        }
    }

    /// The workspace every test uses: `app` depends on an ES module, a CommonJS
    /// package and the member `lib`; `other` is a member nothing depends on.
    fn filled(name: &str, layout: Layout) -> Repo {
        let repo = Repo::new(name, layout);
        repo.install(
            "deep",
            r#","type":"module""#,
            &[],
            "export default 'deep';\n",
        );
        repo.install(
            "esm",
            r#","type":"module","dependencies":{"deep":"1.0.0"}"#,
            &["deep"],
            "export { default } from 'deep';\n",
        );
        repo.install("inner", "", &[], "exports.inner = 'inner';\n");
        // Requires a CommonJS package and an ES module one.
        repo.install(
            "cjs",
            r#","dependencies":{"inner":"1.0.0","deep":"1.0.0"}"#,
            &["inner", "deep"],
            "exports.value = require('inner').inner + '+' + require('deep').default;\n",
        );
        repo.install(
            "tool",
            r#","type":"module""#,
            &[],
            "export default 'tool';\n",
        );
        repo.install(
            "unused",
            r#","type":"module""#,
            &[],
            "export default 'unused';\n",
        );
        if !matches!(layout, Layout::Hoisted) {
            repo.link(
                &repo.root.join("node_modules"),
                "tool",
                &repo.package_dir("tool"),
            );
        }
        repo.member(
            "other",
            r#","type":"module""#,
            &[],
            "export default 'other';\n",
        );
        repo.member(
            "lib",
            r#","type":"module","dependencies":{"esm":"1.0.0"}"#,
            &["esm"],
            "import esm from 'esm';\nexport const lib = `lib(${esm})`;\n",
        );
        repo.member(
            "app",
            r#","type":"module","dependencies":{"esm":"1.0.0","cjs":"1.0.0","lib":"1.0.0"}"#,
            &["esm", "cjs", "lib"],
            "import esm from 'esm';\nimport { value } from 'cjs';\nimport { lib } from 'lib';\n\
             import tool from 'tool';\nconsole.log('GOT', esm, value, lib, tool);\n",
        );
        repo
    }
}

/// Run from a member's own directory, what it depends on loads — an ES module,
/// a CommonJS package, another member, and a tool the workspace's root
/// declares — in every layout.
#[test]
fn a_workspace_member_runs_with_what_the_workspace_installed() {
    for (name, layout) in LAYOUTS {
        let repo = Repo::filled(&format!("ws_run_{name}"), *layout);
        let out = esdev_in(&repo.app()).arg("index.js").output().expect("run");
        assert!(
            stdout(&out).contains("GOT deep inner+deep lib(deep) tool"),
            "{name}: {}{}",
            stdout(&out),
            stderr(&out)
        );
        // What esdev converted is the member's, not written into the install.
        assert!(
            repo.app().join("node_modules/.esdev/deps").is_dir(),
            "{name}"
        );
        assert!(!repo.root.join("node_modules/.esdev").exists(), "{name}");

        write_in(
            &repo.app(),
            "a.test.js",
            "import { test, expect } from 'runtime:test';\nimport { value } from 'cjs';\n\
             import { lib } from 'lib';\n\
             test('t', () => expect([value, lib]).toEqual(['inner+deep', 'lib(deep)']));\n",
        );
        let out = esdev_in(&repo.app()).arg("test").output().expect("test");
        assert!(
            out.status.success(),
            "{name}: {}{}",
            stdout(&out),
            stderr(&out)
        );
        let _ = std::fs::remove_dir_all(&repo.root);
    }
}

/// Being in one install does not make everything in it loadable: a member the
/// project does not depend on, and a package nothing it depends on needs, are
/// refused, by name and through a path.
#[test]
fn a_workspace_member_does_not_load_what_nothing_declares() {
    for (name, layout) in LAYOUTS {
        let repo = Repo::filled(&format!("ws_refuse_{name}"), *layout);
        for specifier in ["other", "unused", "../other/index.js"] {
            write_in(&repo.app(), "stray.js", &format!("import '{specifier}';\n"));
            let out = esdev_in(&repo.app()).arg("stray.js").output().expect("run");
            assert!(!out.status.success(), "{name}: {specifier} loaded");
            let said = stderr(&out);
            let expected = match (specifier, layout) {
                ("../other/index.js", _) => "outside the project root",
                (_, Layout::Hoisted) => "does not list it in its package.json",
                _ => "cannot find package",
            };
            assert!(said.contains(expected), "{name}: {specifier}: {said}");
        }
        let _ = std::fs::remove_dir_all(&repo.root);
    }
}

/// A directory below a workspace that the workspace does not name is a project
/// of its own, and does not reach the install above it.
#[test]
fn a_directory_that_is_not_a_member_does_not_look_up() {
    let repo = Repo::filled("ws_not_member", Layout::Hoisted);
    let demo = repo.root.join("examples/demo");
    Repo::write(
        &demo,
        "demo",
        r#","type":"module","dependencies":{"esm":"1.0.0"}"#,
        "import 'esm';\n",
    );
    let out = esdev_in(&demo).arg("index.js").output().expect("run");
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("no node_modules/esm under the project root"),
        "{}",
        stderr(&out)
    );
    let _ = std::fs::remove_dir_all(&repo.root);
}

/// A plugin the workspace installs at its root loads for a member's build and
/// tests (what D234 left out), with what the plugin itself depends on.
#[test]
fn a_plugin_installed_at_the_workspace_root_loads() {
    let repo = Repo::filled("ws_plugin", Layout::Hoisted);
    repo.install(
        "tool",
        r#","type":"module","dependencies":{"inner":"1.0.0"}"#,
        &[],
        "import { inner } from 'inner';\n\
         export default () => ({ name: 'tool',\n\
           resolve: { filter: { id: /^virtual:x$/ }, handler: () => ({ id: 'virtual:x' }) },\n\
           load: { filter: { id: /^virtual:x$/ }, handler: () => ({ code: `export default '${inner}'` }) } });\n",
    );
    let app = repo.app();
    write_in(
        &app,
        "esdev.json",
        r#"{"plugins":["tool"],"build":{"targets":{"s":{"entry":"s.js","out":"dist/s.js"}}}}"#,
    );
    write_in(
        &app,
        "s.js",
        "import x from 'virtual:x';\nconsole.log('X', x);\n",
    );
    write_in(
        &app,
        "a.test.js",
        "import { test, expect } from 'runtime:test';\nimport x from 'virtual:x';\n\
         test('t', () => expect(x).toBe('inner'));\n",
    );
    for args in [&["build"][..], &["test"]] {
        let out = esdev_in(&app).args(args).output().expect("run");
        assert!(
            out.status.success(),
            "{args:?}: {}{}",
            stdout(&out),
            stderr(&out)
        );
    }
    let out = esdev_in(&app).arg("dist/s.js").output().expect("run");
    assert!(stdout(&out).contains("X inner"), "{}", stderr(&out));
    let _ = std::fs::remove_dir_all(&repo.root);
}

/// `esdev typecheck` finds the TypeScript the workspace installed, and the
/// package manager its one lockfile names.
#[test]
fn typecheck_looks_in_the_workspace() {
    let repo = Repo::filled("ws_typecheck", Layout::Hoisted);
    let missing = esdev_in(&repo.app())
        .arg("typecheck")
        .output()
        .expect("run");
    assert!(
        stderr(&missing).contains("does not depend on TypeScript"),
        "{}",
        stderr(&missing)
    );
    write_in(&repo.root, "bun.lock", "{}");
    write_in(
        &repo.app(),
        "package.json",
        r#"{"name":"app","devDependencies":{"typescript":"^5"}}"#,
    );
    let named = esdev_in(&repo.app())
        .arg("typecheck")
        .output()
        .expect("run");
    assert!(stderr(&named).contains("bun install"), "{}", stderr(&named));
    let _ = std::fs::remove_dir_all(&repo.root);
}
