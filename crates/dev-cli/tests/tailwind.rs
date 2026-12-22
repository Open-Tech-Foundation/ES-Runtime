//! End-to-end tests for Tailwind CSS in `esdev build`.
//!
//! CI installs no npm packages, so the project each test writes carries a
//! **stand-in `tailwindcss`**: a package with the real one's manifest shape
//! (`exports["."]` with `style` and `import`) and its `compile()` contract —
//! `loadStylesheet`, `loadModule`, `sources`, `root`, `features` and
//! `build(candidates)`. What is under test is esdev's half: finding the
//! package, loading what the compiler asks for, scanning the project, and
//! putting the result through the CSS pipeline. The real compiler's behaviour
//! is the real compiler's.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Templates from the repository's own package, read as `--from` reads it:
/// the tests never reach a registry for them (DECISIONS D220).
const TEMPLATES: &str = concat!(
    "--from=",
    env!("CARGO_MANIFEST_DIR"),
    "/../../packages/esdev-templates"
);

fn project(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("tailwind-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create project");
    dir
}

fn write(dir: &Path, name: &str, contents: &str) {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
    std::fs::write(path, contents).expect("write file");
}

fn esdev(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_esdev"));
    command.current_dir(dir);
    command
}

fn output(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The one stylesheet a build wrote under `dir`'s `assets/`.
fn built_css(dir: &Path) -> String {
    let assets = dir.join("assets");
    let entry = std::fs::read_dir(&assets)
        .unwrap_or_else(|e| panic!("{}: {e}", assets.display()))
        .flatten()
        .find(|entry| entry.path().extension().is_some_and(|ext| ext == "css"))
        .expect("a stylesheet was written");
    std::fs::read_to_string(entry.path()).expect("read the stylesheet")
}

/// The stand-in compiler.
///
/// It resolves `@import "tailwindcss…"` through `loadStylesheet` (so the
/// output shows which file the package's `style` export named), loads each
/// `@plugin` through `loadModule`, reports `@source` lines as the real one
/// does, and generates one rule per candidate starting `tw-` — so a test can
/// read off exactly which candidates reached `build()`.
const STAND_IN: &str = r#"
// A package stylesheet's own package `@import`s are loaded against the `base`
// it came back with, as the real compiler loads them.
const PACKAGE_IMPORT = /@import "([^./"][^"]*)"[^;]*;/g;
async function inline(css, base, loadStylesheet) {
  let out = "";
  for (const match of css.matchAll(PACKAGE_IMPORT)) {
    const sheet = await loadStylesheet(match[1], base);
    out += await inline(sheet.content, sheet.base, loadStylesheet);
    out += sheet.content.replace(PACKAGE_IMPORT, "");
  }
  return out;
}

export async function compile(css, { base, loadStylesheet, loadModule }) {
  const imported = await inline(css, base, loadStylesheet);
  const plugins = [];
  for (const match of css.matchAll(/@plugin "([^"]+)";/g)) {
    plugins.push((await loadModule(match[1], base, "plugin")).module);
  }
  if (css.includes("@apply broken")) {
    throw new Error("Cannot apply unknown utility class `broken`");
  }
  const sources = [...css.matchAll(/@source (not )?"([^"]+)";/g)].map((match) => ({
    base,
    pattern: match[2],
    negated: match[1] !== undefined,
  }));
  const rest = css
    .replace(PACKAGE_IMPORT, "")
    .replace(/@(source|plugin)[^;]*;/g, "");
  return {
    sources,
    root: css.includes("source(none)") ? "none" : null,
    features: css.includes("@import \"tailwindcss") ? 16 : 1,
    build(candidates) {
      const generated = candidates
        .filter((name) => name.startsWith("tw-"))
        .map((name) => `.${name} { --generated: 1 }`);
      for (const plugin of plugins) generated.push(plugin());
      return [imported, rest, ...generated].join("\n");
    },
  };
}
"#;

/// Installs the stand-in as `node_modules/tailwindcss`.
fn install_tailwind(dir: &Path, version: &str) {
    write(
        dir,
        "node_modules/tailwindcss/package.json",
        &format!(
            r#"{{
  "name": "tailwindcss",
  "version": "{version}",
  "exports": {{
    ".": {{ "types": "./lib.d.mts", "style": "./index.css", "import": "./lib.mjs" }},
    "./theme.css": "./theme.css"
  }}
}}"#
        ),
    );
    write(dir, "node_modules/tailwindcss/lib.mjs", STAND_IN);
    write(
        dir,
        "node_modules/tailwindcss/index.css",
        "/* the package's style export */\n",
    );
}

/// A document target over `index.html`, which links `app.css`.
fn html_project(dir: &Path, css: &str) {
    write(dir, "package.json", r#"{ "name": "app", "private": true }"#);
    write(
        dir,
        "esdev.json",
        r#"{"build": {"targets": {"web": {"entry": "index.html", "outDir": "dist"}}}, "dev": {"servers": {"web": {}}}}"#,
    );
    write(
        dir,
        "index.html",
        "<!doctype html><html><head><link rel=\"stylesheet\" href=\"./app.css\"></head>\
         <body class=\"tw-from-html\"><script type=\"module\" src=\"./src/main.js\"></script>\
         </body></html>\n",
    );
    write(
        dir,
        "src/main.js",
        "document.body.className = [\"tw-from-js\", \"tw-in-array\"].join(\" \");\n",
    );
    write(dir, "app.css", css);
}

/// The whole path: the package found, its `style` export loaded for
/// `@import "tailwindcss"`, the project scanned (skipping what `.gitignore`
/// skips), and the result through the CSS pipeline — `url()` included.
#[test]
fn a_linked_stylesheet_is_compiled_with_the_projects_tailwind() {
    let dir = project("linked");
    install_tailwind(&dir, "4.3.3");
    html_project(
        &dir,
        "@import \"tailwindcss\";\n.card { background: url(\"./bg.png\") }\n",
    );
    write(&dir, "bg.png", "png");
    write(&dir, ".gitignore", "generated/\n");
    write(&dir, "generated/out.js", "\"tw-from-ignored\"");

    let out = esdev(&dir).arg("build").output().expect("spawn esdev");
    assert!(out.status.success(), "{}", output(&out));
    let css = built_css(&dir.join("dist"));

    assert!(css.contains("the package's style export"), "{css}");
    for used in ["tw-from-html", "tw-from-js", "tw-in-array"] {
        assert!(css.contains(&format!(".{used} ")), "{used} missing:\n{css}");
    }
    assert!(!css.contains("tw-from-ignored"), "{css}");
    assert!(css.contains(".card"), "{css}");
    assert!(css.contains("url(\"/assets/bg-"), "{css}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `@source` reaches a path detection skips — a library in `node_modules` —
/// and `@source not` takes one away. Both are written in an `@import`ed file,
/// and resolve against *that* file.
#[test]
fn source_directives_add_and_remove_paths() {
    let dir = project("sources");
    install_tailwind(&dir, "4.3.3");
    html_project(
        &dir,
        "@import \"tailwindcss\";\n@import \"./styles/sources.css\";\n",
    );
    write(
        &dir,
        "styles/sources.css",
        "@source \"../node_modules/ui-kit\";\n@source not \"../src/legacy\";\n",
    );
    write(&dir, "node_modules/ui-kit/button.js", "\"tw-from-library\"");
    write(&dir, "src/legacy/old.js", "\"tw-from-legacy\"");

    let out = esdev(&dir).arg("build").output().expect("spawn esdev");
    assert!(out.status.success(), "{}", output(&out));
    let css = built_css(&dir.join("dist"));
    assert!(css.contains(".tw-from-library "), "{css}");
    assert!(!css.contains("tw-from-legacy"), "{css}");
    assert!(css.contains(".tw-from-js "), "{css}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `source(none)` turns detection off: only what `@source` names is read.
#[test]
fn source_none_scans_only_what_is_named() {
    let dir = project("source-none");
    install_tailwind(&dir, "4.3.3");
    html_project(
        &dir,
        "@import \"tailwindcss\" source(none);\n@source \"./src/only\";\n",
    );
    write(&dir, "src/only/a.js", "\"tw-named\"");

    let out = esdev(&dir).arg("build").output().expect("spawn esdev");
    assert!(out.status.success(), "{}", output(&out));
    let css = built_css(&dir.join("dist"));
    assert!(css.contains(".tw-named "), "{css}");
    assert!(!css.contains("tw-from-js"), "{css}");
    assert!(!css.contains("tw-from-html"), "{css}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A stylesheet a module imports goes through the same compiler, and a
/// `@plugin` beside it is loaded relative to the file that named it.
#[test]
fn an_imported_stylesheet_and_its_plugin_are_compiled() {
    let dir = project("imported");
    install_tailwind(&dir, "4.3.3");
    write(
        &dir,
        "package.json",
        r#"{ "name": "app", "private": true }"#,
    );
    write(
        &dir,
        "esdev.json",
        r#"{"build": {"targets": {"web": {"entry": "web/index.html", "outDir": "dist"}}}}"#,
    );
    write(
        &dir,
        "web/index.html",
        "<!doctype html><html><head></head><body>\
         <script type=\"module\" src=\"./main.js\"></script></body></html>\n",
    );
    write(
        &dir,
        "web/main.js",
        "import \"./styles/global.css\";\ndocument.body.className = \"tw-imported\";\n",
    );
    write(
        &dir,
        "web/styles/global.css",
        "@import \"tailwindcss\";\n@plugin \"./tab.js\";\n",
    );
    write(
        &dir,
        "web/styles/tab.js",
        "export default () => \".tab-4 { tab-size: 4 }\";\n",
    );

    let out = esdev(&dir).arg("build").output().expect("spawn esdev");
    assert!(out.status.success(), "{}", output(&out));
    let css = built_css(&dir.join("dist"));
    assert!(css.contains(".tw-imported "), "{css}");
    assert!(css.contains(".tab-4 { tab-size: 4 }"), "{css}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A stylesheet named on the command line is an entry, and Tailwind's too.
#[test]
fn a_stylesheet_entry_is_compiled() {
    let dir = project("entry");
    install_tailwind(&dir, "4.3.3");
    html_project(&dir, "@import \"tailwindcss\";\n");

    let out = esdev(&dir)
        .args(["build", "app.css", "--out=out/app.css"])
        .output()
        .expect("spawn esdev");
    assert!(out.status.success(), "{}", output(&out));
    let css = std::fs::read_to_string(dir.join("out/app.css")).expect("the entry's output");
    assert!(css.contains(".tw-from-js "), "{css}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A compile error is the compiler's message against the stylesheet, and the
/// build writes nothing.
#[test]
fn a_compile_error_fails_the_build_with_the_compilers_message() {
    let dir = project("error");
    install_tailwind(&dir, "4.3.3");
    html_project(&dir, "@import \"tailwindcss\";\n.x { @apply broken; }\n");

    let out = esdev(&dir).arg("build").output().expect("spawn esdev");
    let text = output(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("cannot compile app.css with Tailwind"),
        "{text}"
    );
    assert!(
        text.contains("Cannot apply unknown utility class `broken`"),
        "{text}"
    );
    // Only the message: no stack through esdev's plumbing.
    assert!(!text.contains("host.js"), "{text}");
    assert!(!dir.join("dist").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A stylesheet that uses Tailwind in a project that has not installed it is
/// told what to install, rather than shipping `@import "tailwindcss"` to a
/// browser that would fetch it as a URL.
#[test]
fn a_project_without_tailwind_is_told_to_install_it() {
    let dir = project("missing");
    html_project(&dir, "@import \"tailwindcss\";\n");

    let out = esdev(&dir).arg("build").output().expect("spawn esdev");
    let text = output(&out);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("`tailwindcss` is not installed"), "{text}");
    assert!(text.contains("npm install -D tailwindcss"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Tailwind v3 is refused by name: its configuration is a JavaScript file run
/// through PostCSS, which esdev does not run.
#[test]
fn tailwind_v3_is_refused() {
    let dir = project("v3");
    install_tailwind(&dir, "3.4.17");
    html_project(&dir, "@tailwind utilities;\n");

    let out = esdev(&dir).arg("build").output().expect("spawn esdev");
    let text = output(&out);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("3.4.17"), "{text}");
    assert!(text.contains("tailwindcss@4"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A plain stylesheet does not start the compiler, and does not need
/// `tailwindcss` to be installed.
#[test]
fn plain_css_needs_no_tailwind() {
    let dir = project("plain");
    html_project(&dir, "body { color: red }\n");

    let out = esdev(&dir).arg("build").output().expect("spawn esdev");
    assert!(out.status.success(), "{}", output(&out));
    let css = built_css(&dir.join("dist"));
    assert!(css.contains("color: red"), "{css}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `esdev create --styling=tailwind` writes a project this binary builds as
/// it stands: the stylesheet, its `<link>` and the dependency — installed
/// here by hand, since a test installs nothing from a registry.
#[test]
fn a_created_tailwind_project_builds() {
    let parent = project("created");
    for template in ["vanilla", "micro-ui", "react"] {
        let out = esdev(&parent)
            .args([
                "create",
                TEMPLATES,
                template,
                &format!("--template={template}"),
                "--styling=tailwind",
                "--no-install",
                "-y",
            ])
            .stdin(std::process::Stdio::null())
            .output()
            .expect("spawn esdev create");
        assert!(out.status.success(), "{template}: {}", output(&out));
        let dir = parent.join(template);
        let manifest = std::fs::read_to_string(dir.join("package.json")).expect("package.json");
        assert!(
            manifest.contains("\"tailwindcss\""),
            "{template}: {manifest}"
        );
        let html = std::fs::read_to_string(dir.join("index.html")).expect("index.html");
        assert!(
            html.contains("href=\"./src/styles.css\""),
            "{template}: {html}"
        );

        // `react` needs its own dependencies to build, which a test does not
        // install; the files are what is under test for it.
        if template == "react" {
            continue;
        }
        install_tailwind(&dir, "4.3.3");
        if template == "micro-ui" {
            write(
                &dir,
                "node_modules/@opentf/micro-ui/package.json",
                r#"{"name": "@opentf/micro-ui", "type": "module", "exports": "./index.js"}"#,
            );
            write(
                &dir,
                "node_modules/@opentf/micro-ui/index.js",
                "export const define = () => {}, html = () => {}, mount = () => {};\n",
            );
        }
        let out = esdev(&dir)
            .arg("build")
            .output()
            .expect("spawn esdev build");
        assert!(out.status.success(), "{template}: {}", output(&out));
        let css = built_css(&dir.join("dist"));
        assert!(
            css.contains("the package's style export"),
            "{template}: {css}"
        );
    }
    let _ = std::fs::remove_dir_all(&parent);
}

/// pnpm's layout: a package is a symlink into `node_modules/.pnpm`, and its
/// own dependencies sit beside its real location, not in the project's
/// `node_modules`. A stylesheet it imports from one of them is found from
/// where the package really is, as Node finds a module.
#[cfg(unix)]
#[test]
fn a_package_stylesheet_imports_its_own_dependency_under_pnpm() {
    use std::os::unix::fs::symlink;

    let dir = project("pnpm-nested");
    install_tailwind(&dir, "4.3.3");
    html_project(&dir, "@import \"tailwindcss\";\n@import \"theme\";\n");
    let store = "node_modules/.pnpm";
    write(
        &dir,
        &format!("{store}/theme@1.0.0/node_modules/theme/package.json"),
        r#"{ "name": "theme", "version": "1.0.0", "exports": { ".": { "style": "./index.css" } } }"#,
    );
    write(
        &dir,
        &format!("{store}/theme@1.0.0/node_modules/theme/index.css"),
        "@import \"tokens/shared.css\";\n.themed { --theme: 1 }\n",
    );
    write(
        &dir,
        &format!("{store}/tokens@1.0.0/node_modules/tokens/package.json"),
        r#"{ "name": "tokens", "version": "1.0.0", "exports": { "./shared.css": "./shared.css" } }"#,
    );
    write(
        &dir,
        &format!("{store}/tokens@1.0.0/node_modules/tokens/shared.css"),
        ".token { --token: 1 }\n",
    );
    symlink(
        "../../tokens@1.0.0/node_modules/tokens",
        dir.join(format!("{store}/theme@1.0.0/node_modules/tokens")),
    )
    .expect("link tokens beside theme");
    symlink(
        ".pnpm/theme@1.0.0/node_modules/theme",
        dir.join("node_modules/theme"),
    )
    .expect("link theme into the project");

    let out = esdev(&dir).arg("build").output().expect("spawn esdev");
    assert!(out.status.success(), "{}", output(&out));
    let css = built_css(&dir.join("dist"));
    assert!(css.contains(".themed"), "{css}");
    assert!(css.contains(".token"), "{css}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `@plugin` naming a package loads it through the module loader — a
/// CommonJS one included, which is what most Tailwind plugins on npm are.
#[test]
fn a_plugin_from_a_commonjs_package_is_loaded() {
    let dir = project("package-plugin");
    install_tailwind(&dir, "4.3.3");
    html_project(&dir, "@import \"tailwindcss\";\n@plugin \"tw-tab\";\n");
    write(
        &dir,
        "node_modules/tw-tab/package.json",
        r#"{ "name": "tw-tab", "version": "1.0.0", "main": "index.js" }"#,
    );
    write(
        &dir,
        "node_modules/tw-tab/index.js",
        "module.exports = function () { return \".tab-8 { tab-size: 8 }\"; };\n",
    );

    let out = esdev(&dir).arg("build").output().expect("spawn esdev");
    assert!(out.status.success(), "{}", output(&out));
    let css = built_css(&dir.join("dist"));
    assert!(css.contains(".tab-8 { tab-size: 8 }"), "{css}");
    let _ = std::fs::remove_dir_all(&dir);
}
