//! The helpers compiled decorators call, for a module run unbundled (D313).
//!
//! A decorated class compiles to calls into `@oxc-project/runtime`, which no
//! project installs. A bundle gets the helpers from the copy the bundler
//! carries; a module run unbundled asks that same copy here, so both run the
//! same code and neither depends on what is in `node_modules`.

use std::sync::{Arc, LazyLock};

use es_runtime_cli_common::run::ModuleHooks;
use rolldown::plugin::{HookLoadArgs, HookResolveIdArgs, LoadPluginContext, Plugin, PluginContext};
use rolldown_common::{ImportKind, ModuleIdx};
use rolldown_plugin_oxc_runtime::OxcRuntimePlugin;

use crate::plugins::wait;
use crate::unbundled::VIRTUAL;

/// What a compiled module imports a helper as.
const PACKAGE: &str = "@oxc-project/runtime/helpers/";

/// Where a helper is loaded from, after [`VIRTUAL`].
const SPACE: &str = "helper:";

/// The id `specifier` is loaded by, when it names a helper: from a compiled
/// module, or from another helper beside it.
pub fn resolve(specifier: &str, referrer: &str) -> Option<String> {
    let importer = id_of(referrer);
    if !specifier.starts_with(PACKAGE) && importer.is_none() {
        return None;
    }
    static ATTRIBUTES: LazyLock<rolldown_common::ImportAttributes> =
        LazyLock::new(Default::default);
    let found = wait(OxcRuntimePlugin.resolve_id(
        &PluginContext::new_napi_context(),
        &HookResolveIdArgs {
            importer: importer.as_deref(),
            specifier,
            is_entry: false,
            kind: ImportKind::Import,
            custom: Arc::default(),
            attributes: &ATTRIBUTES,
            importer_raw_id: importer.as_deref(),
            importer_attributes: &ATTRIBUTES,
            importer_source_phase: false,
        },
    ));
    let id = found.ok()??.id;
    let id = id.strip_prefix('\0')?;
    let id = format!("{VIRTUAL}{SPACE}{id}");
    // The bundler's copy names any helper asked for, one it lacks included.
    load(&id).is_some().then_some(id)
}

/// The source of a helper [`resolve`] named.
pub fn load(specifier: &str) -> Option<String> {
    let id = id_of(specifier)?;
    static ATTRIBUTES: LazyLock<rolldown_common::ImportAttributes> =
        LazyLock::new(Default::default);
    let loaded = wait(OxcRuntimePlugin.load(
        Arc::new(LoadPluginContext::new(
            PluginContext::new_napi_context(),
            ModuleIdx::from_usize(0),
        )),
        &HookLoadArgs {
            id: &id,
            raw_id: &id,
            attributes: &ATTRIBUTES,
            source_phase: false,
            module_idx: ModuleIdx::from_usize(0),
        },
    ));
    Some(loaded.ok()??.code.to_string())
}

/// Whether `specifier` is a helper, which nothing compiles or rewrites.
pub fn is_helper(specifier: &str) -> bool {
    id_of(specifier).is_some()
}

/// The bundler's own id for a helper [`resolve`] named.
fn id_of(specifier: &str) -> Option<String> {
    specifier
        .strip_prefix(VIRTUAL)?
        .strip_prefix(SPACE)
        .map(|id| format!("\0{id}"))
}

/// The helpers alone, for a run no build pass applies to: the project's
/// plugins themselves.
pub struct Helpers;

impl ModuleHooks for Helpers {
    fn resolve(&self, specifier: &str, referrer: &str) -> Result<Option<String>, String> {
        Ok(resolve(specifier, referrer))
    }

    fn referrer(&self, _referrer: &str) -> Option<String> {
        None
    }

    fn load(&self, id: &str) -> Result<Option<String>, String> {
        Ok(load(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every helper the compiler can call is one a run can load, with what
    /// that helper imports in turn.
    #[test]
    fn every_helper_the_compiler_calls_loads_with_its_imports() {
        for helper in oxc::transformer::Helper::ALL {
            let mut left = vec![resolve(&format!("{PACKAGE}{}", helper.name()), "").unwrap()];
            while let Some(id) = left.pop() {
                let source = load(&id).unwrap_or_else(|| panic!("{id} has no source"));
                assert!(source.contains("export"), "{id}: {source}");
                for import in source.lines().filter(|line| line.starts_with("import ")) {
                    let from = import.split('"').nth(1).expect("a specifier");
                    left.push(resolve(from, &id).unwrap_or_else(|| panic!("{id} → {from}")));
                }
            }
        }
    }

    #[test]
    fn nothing_else_is_a_helper() {
        assert_eq!(resolve("./local.js", "file:///p/app.ts"), None);
        assert_eq!(resolve("@oxc-project/runtime", "file:///p/app.ts"), None);
        assert_eq!(resolve(&format!("{PACKAGE}nonesuch"), ""), None);
        assert_eq!(load("file:///p/app.ts"), None);
        assert!(!is_helper("esdev-virtual:routes"));
    }
}
