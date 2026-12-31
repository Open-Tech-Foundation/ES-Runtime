//! What to say when a program failed because a file in it is CommonJS (D311).
//!
//! The engine reports the symptom: `require is not defined`, or that a module
//! "does not provide an export named" something its author can see being
//! exported. Neither says that the file is a kind of module this runtime does
//! not run, which is the whole of what has to change.

use std::path::{Path, PathBuf};

/// What CommonJS reads that no ES module has.
const GLOBALS: [&str; 3] = ["require", "module", "exports"];

/// The line to print under `error`, a failure as it is about to be printed, or
/// `None` when CommonJS is not what went wrong.
pub(crate) fn hint(error: &str) -> Option<String> {
    let place = error.lines().find_map(location);
    for name in GLOBALS {
        if error.contains(&format!("ReferenceError: {name} is not defined")) {
            let (file, line) = place?;
            return Some(explain(&format!("`{name}`"), &file, line));
        }
    }
    let (_, rest) = error.split_once("The requested module '")?;
    let (specifier, rest) = rest.split_once('\'')?;
    if !rest.starts_with(" does not provide an export named") {
        return None;
    }
    let (importer, _) = place?;
    let file = if specifier.starts_with("file:") {
        es_runtime_default_providers::path::specifier_path(specifier)?
    } else if specifier.starts_with("./") || specifier.starts_with("../") {
        importer.parent()?.join(specifier)
    } else {
        return None;
    };
    let source = std::fs::read_to_string(&file).ok()?;
    let (written, line) = commonjs_in(&source)?;
    let file = es_runtime_default_providers::path::canonicalize(&file).unwrap_or(file);
    Some(explain(&format!("`{written}`"), &file, line))
}

fn explain(written: &str, file: &Path, line: usize) -> String {
    let shown = es_runtime_default_providers::path::to_slash(file);
    if let Some(package) =
        es_runtime_providers::package_of(&shown).filter(|name| !name.starts_with('.'))
    {
        let instead = match es_runtime_providers::alternative_to(package) {
            Some(other) => format!("Use {other:?} in place of it."),
            None => "`esdev build` converts a CommonJS package that needs no Node.js built-in."
                .to_string(),
        };
        return format!("package {package:?} is CommonJS, which does not run here. {instead}");
    }
    let here = std::env::current_dir().unwrap_or_default();
    let shown = file
        .strip_prefix(&here)
        .map(es_runtime_default_providers::path::to_slash)
        .unwrap_or(shown);
    format!(
        "{written} at {shown}:{line} is CommonJS, which does not run here. Write the file as an \
         ES module: `import` in place of `require`, `export` in place of `module.exports`."
    )
}

/// The first CommonJS a source holds and the line it is on, or `None` when it
/// holds none or is an ES module. Read by line rather than parsed: this words
/// an error that has already happened and decides nothing.
fn commonjs_in(source: &str) -> Option<(&'static str, usize)> {
    let esm = |line: &str| {
        ["import", "export"].iter().any(|word| {
            line.strip_prefix(word)
                .is_some_and(|rest| rest.starts_with([' ', '{', '*', '"', '\'']))
        })
    };
    if source.lines().any(esm) {
        return None;
    }
    source.lines().enumerate().find_map(|(at, line)| {
        let code = line.trim_start();
        if code.starts_with("//") || code.starts_with('*') || code.starts_with("/*") {
            return None;
        }
        [
            ("module.exports", "module.exports"),
            ("exports.", "exports"),
            ("require(", "require"),
        ]
        .into_iter()
        .find(|(text, _)| code.contains(text))
        .map(|(_, name)| (name, at + 1))
    })
}

/// The file and line a stack frame names.
fn location(line: &str) -> Option<(PathBuf, usize)> {
    let url = &line[line.find("file://")?..];
    let end = url
        .find(|c: char| c == ')' || c.is_whitespace())
        .unwrap_or(url.len());
    let mut parts = url[..end].rsplitn(3, ':');
    let _column: usize = parts.next()?.parse().ok()?;
    let number = parts.next()?.parse().ok()?;
    let file = es_runtime_default_providers::path::specifier_path(parts.next()?)?;
    Some((file, number))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_commonjs_global_names_the_file_and_line() {
        let text = hint(
            "uncaught exception in app.js\nReferenceError: require is not defined\n    \
             at file:///p/app.js:3:12",
        )
        .expect("a hint");
        assert!(text.starts_with("`require` at "), "{text}");
        assert!(text.contains("app.js:3 is CommonJS"), "{text}");
    }

    #[test]
    fn a_package_names_what_serves_in_its_place() {
        let at = |package: &str| {
            hint(&format!(
                "ReferenceError: module is not defined\n    \
                 at file:///p/node_modules/{package}/lib/a.js:1:1"
            ))
            .expect("a hint")
        };
        assert!(at("pg").contains("\"runtime:db\""), "{}", at("pg"));
        assert!(
            at("@acme/x").contains("package \"@acme/x\" is CommonJS"),
            "{}",
            at("@acme/x")
        );
    }

    #[test]
    fn another_failure_gets_no_hint() {
        for text in [
            "ReferenceError: requires is not defined\n    at file:///p/app.js:1:1",
            "TypeError: x is not a function\n    at file:///p/app.js:1:1",
            "ReferenceError: require is not defined",
            "The requested module './gone.js' does not provide an export named 'a'\n    \
             at file:///p/app.js:1:1",
        ] {
            assert_eq!(hint(text), None, "{text}");
        }
    }

    #[test]
    fn commonjs_is_told_from_an_es_module_that_mentions_it() {
        assert_eq!(
            commonjs_in("'use strict';\nmodule.exports = 1;\n"),
            Some(("module.exports", 2))
        );
        assert_eq!(commonjs_in("exports.a = 1;\n"), Some(("exports", 1)));
        assert_eq!(commonjs_in("// module.exports = 1\nconst a = 1;\n"), None);
        assert_eq!(
            commonjs_in("const a = 1;\nexport { a };\n// require(1)\n"),
            None
        );
    }
}
