//! What a build says about a module nothing has.
//!
//! The bundler leaves such a module in the output and warns, which is right
//! where Node runs the bundle and wrong here. Two cases, and they are not alike:
//!
//! * **The bundle still imports it.** Nothing will serve it, so the bundle
//!   cannot load at all. That is a failed build.
//! * **A CommonJS `require` asks for it.** The call fails only if it is reached,
//!   and a working package can hold one that never is: `debug` carries a file
//!   for Node and one for browsers, and chooses when it runs. So this is a
//!   warning, one line for each package rather than a code frame for each call.
//!
//! The finished output is what tells them apart, so its `import` statements are
//! read. The bundler's own list of what a chunk loads names both.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use es_runtime_default_providers::path;

/// The bundler's own name for the diagnostic.
pub const KIND: &str = "UNRESOLVED_IMPORT";

/// Prints what a finished build warned about, and fails on a module its output
/// imports and nothing has: `Result<(), String>`. A macro for the reason
/// [`failures!`](crate::failures) is one: the diagnostic type is rolldown's.
#[macro_export]
macro_rules! settle_warnings {
    ($output:expr, $root:expr, $platform:expr) => {{
        let mut missing = Vec::new();
        for diagnostic in &$output.warnings {
            if diagnostic.kind().to_string() == $crate::unresolved::KIND
                && let (Some(importer), Some(specifier)) = (diagnostic.id(), diagnostic.exporter())
            {
                missing.push((importer, specifier));
            } else if $crate::unresolved::is_settled_jsx(
                &diagnostic.kind().to_string(),
                &diagnostic.to_string(),
            ) {
                // Said nowhere: see `is_settled_jsx`.
            } else {
                $crate::bundler::warn(diagnostic.to_diagnostic().convert_to_string(false));
            }
        }
        let chunks: Vec<&str> = $output
            .assets
            .iter()
            .filter_map(|output| match output {
                rolldown_common::Output::Chunk(chunk) => Some(chunk.code.as_str()),
                rolldown_common::Output::Asset(_) => None,
            })
            .collect();
        $crate::unresolved::settle(&missing, &chunks, $root, $platform)
    }};
}

/// Whether a warning is that `jsx` in `esdev.json` won over `tsconfig.json`.
///
/// It is meant to: esdev compiles by `esdev.json`, and `tsc` and the editor
/// read `tsconfig.json`, so a project with JSX states it in both.
pub fn is_settled_jsx(kind: &str, message: &str) -> bool {
    kind == "CONFIGURATION_FIELD_CONFLICT" && message.contains("`transform.jsx`")
}

/// `Err` for what the output imports; the rest is one warning.
pub fn settle(
    missing: &[(String, String)],
    chunks: &[&str],
    root: &Path,
    platform: &str,
) -> Result<(), String> {
    if missing.is_empty() {
        return Ok(());
    }
    let imported: BTreeSet<String> = chunks.iter().flat_map(|code| imports_of(code)).collect();
    let (fatal, asked): (Vec<_>, Vec<_>) = missing
        .iter()
        .partition(|(_, specifier)| imported.contains(specifier.as_str()));
    if !fatal.is_empty() {
        return Err(format!(
            "the bundle imports modules that were not found, so it cannot load.\n\n{}",
            describe(&fatal, root, platform)
        ));
    }
    if !asked.is_empty() {
        crate::bundler::warn(format!(
            "some packages `require` modules the bundle does not have. It fails \
             if it reaches one of them.\n\n{}\n",
            describe(&asked, root, platform)
        ));
    }
    Ok(())
}

/// The modules `code` imports by a statement, which are the ones that must be
/// there for it to load at all.
fn imports_of(code: &str) -> Vec<String> {
    use oxc::ast::ast::Statement;
    let allocator = oxc::allocator::Allocator::default();
    let parsed = oxc::parser::Parser::new(&allocator, code, oxc::span::SourceType::mjs()).parse();
    parsed
        .program
        .body
        .iter()
        .filter_map(|statement| match statement {
            Statement::ImportDeclaration(import) => Some(&import.source),
            Statement::ExportFromDeclaration(export) => Some(&export.source),
            Statement::ExportAllDeclaration(export) => Some(&export.source),
            _ => None,
        })
        .filter_map(|source| source.value.as_str().map(str::to_string))
        .collect()
}

/// What was asked for, one line for each package that asked, and what to do.
fn describe(missing: &[&(String, String)], root: &Path, platform: &str) -> String {
    let mut asked: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for (importer, specifier) in missing {
        asked
            .entry(who(importer, root))
            .or_default()
            .insert(specifier);
    }
    let node = |specifier: &str| es_runtime_default_providers::is_node_builtin(specifier);
    let (mut any_node, mut any_other) = (false, false);
    let mut lines = String::new();
    for (importer, specifiers) in &asked {
        let (builtin, other): (Vec<&str>, Vec<&str>) =
            specifiers.iter().partition(|specifier| node(specifier));
        for (names, why, seen) in [
            (builtin, "built into Node", &mut any_node),
            (other, "not found", &mut any_other),
        ] {
            if !names.is_empty() {
                *seen = true;
                lines.push_str(&format!("  {importer}: {} ({why})\n", names.join(", ")));
            }
        }
    }
    let place = if platform == "browser" {
        "a browser"
    } else {
        "this runtime"
    };
    let mut advice = Vec::new();
    if any_node {
        advice.push(format!(
            "Node's own modules are not part of {place}: use a package that does not need them."
        ));
    }
    if any_other {
        advice.push("Install what was not found.".to_string());
    }
    advice.push(
        "Or map a module to one of your own under `resolve.alias` in esdev.json.".to_string(),
    );
    format!("{lines}\n{}", advice.join("\n"))
}

/// The package an importer belongs to, or the project's own file.
fn who(importer: &str, root: &Path) -> String {
    let slashed = path::to_slash(Path::new(importer));
    if let Some((_, inside)) = slashed.rsplit_once("node_modules/") {
        let mut parts = inside.split('/');
        let first = parts.next().unwrap_or(inside);
        return match parts.next() {
            Some(second) if first.starts_with('@') => format!("{first}/{second}"),
            _ => first.to_string(),
        };
    }
    let root = path::to_slash(root);
    slashed
        .strip_prefix(root.trim_end_matches('/'))
        .map_or(slashed.as_str(), |rest| rest.trim_start_matches('/'))
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn missing(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(importer, specifier)| (importer.to_string(), specifier.to_string()))
            .collect()
    }

    fn described(pairs: &[(&str, &str)], platform: &str) -> String {
        let missing = missing(pairs);
        describe(
            &missing.iter().collect::<Vec<_>>(),
            Path::new("/app"),
            platform,
        )
    }

    /// Only what the output still imports stops it loading: a `require` may
    /// never be reached, and an import may have been shaken out.
    #[test]
    fn only_what_the_output_imports_is_fatal() {
        let missing = missing(&[
            ("/app/a.js", "gone"),
            ("/app/node_modules/debug/n.js", "tty"),
        ]);
        let root = Path::new("/app");
        let requires = "var t = __require(\"tty\"); import(\"gone\").catch(() => {});";
        assert_eq!(settle(&[], &["import \"gone\";"], root, "server"), Ok(()));
        assert_eq!(settle(&missing, &[requires], root, "server"), Ok(()));
        for code in [
            "import x from \"gone\";",
            "import \"gone\";",
            "export { x } from \"gone\";",
            "export * from \"gone\";",
        ] {
            let error = settle(&missing, &[requires, code], root, "server");
            assert!(error.is_err(), "{code}");
        }
        let error = settle(&missing, &["import \"gone\";"], root, "server").expect_err("fatal");
        assert!(error.contains("  a.js: gone (not found)\n"), "{error}");
        assert!(!error.contains("debug"), "{error}");
    }

    #[test]
    fn each_package_is_named_once_with_everything_it_asked_for() {
        let text = described(
            &[
                ("/app/node_modules/express/lib/view.js", "fs"),
                ("/app/node_modules/express/lib/app.js", "node:http"),
                ("/app/node_modules/express/lib/utils.js", "fs"),
                (
                    "node_modules/.pnpm/x@1/node_modules/@scope/x/i.js",
                    "fs/promises",
                ),
                ("/app/node_modules/@scope/x/i.js", "left-pad"),
                ("/app/src/old.js", "./gone.js"),
            ],
            "server",
        );
        for line in [
            "  express: fs, node:http (built into Node)\n",
            "  @scope/x: fs/promises (built into Node)\n",
            "  @scope/x: left-pad (not found)\n",
            "  src/old.js: ./gone.js (not found)\n",
        ] {
            assert!(text.contains(line), "{line}: {text}");
        }
        assert!(text.contains("resolve.alias"), "{text}");
    }

    #[test]
    fn the_advice_fits_what_is_missing() {
        let node = described(&[("/app/a.js", "fs")], "browser");
        assert!(node.contains("not part of a browser"), "{node}");
        assert!(!node.contains("Install"), "{node}");
        let other = described(&[("/app/a.js", "x")], "server");
        assert!(other.contains("Install"), "{other}");
        assert!(!other.contains("Node"), "{other}");
    }
}
