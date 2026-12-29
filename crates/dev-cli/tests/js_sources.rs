//! The JavaScript `es-runtime` embeds is the JavaScript in the repository
//! (DECISIONS.md D306).
//!
//! Its build script drops comments with a tokenizer of its own. This reads each
//! source and its compact form with a real parser and compares the programs. It
//! lives here because esdev is what already depends on one.

#[path = "../../runtime/build/js_source.rs"]
mod js_source;

use std::path::Path;

use oxc::allocator::Allocator;
use oxc::codegen::{Codegen, CodegenOptions};
use oxc::parser::Parser;
use oxc::span::SourceType;

/// `source` parsed and printed again, without comments or layout.
fn printed(name: &str, source: &str) -> String {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::mjs()).parse();
    assert!(
        parsed.diagnostics.is_empty(),
        "{name}: {:?}",
        parsed.diagnostics
    );
    let code = Codegen::new()
        .with_options(CodegenOptions::minify())
        .build(&parsed.program)
        .code;
    // A template's text is printed as it was written, so the one difference
    // there may be, an escape for a wide character, is made on both sides.
    js_source::compact(&code).unwrap_or_else(|error| panic!("{name}, printed: {error}"))
}

#[test]
fn a_compact_source_is_the_same_program_on_the_same_lines() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../runtime/src");
    let mut seen = 0;
    for directory in ["prelude", "runtime_modules"] {
        for entry in std::fs::read_dir(src.join(directory)).expect("sources") {
            let path = entry.expect("entry").path();
            if path.extension().is_none_or(|e| e != "js") {
                continue;
            }
            let name = path.display().to_string();
            let source = std::fs::read_to_string(&path).expect("read");
            let compact = js_source::compact(&source).expect("compact");
            assert_eq!(
                compact.matches('\n').count(),
                source.matches('\n').count(),
                "{name} changed its line count"
            );
            assert!(
                printed(&name, &compact) == printed(&name, &source),
                "{name} is another program once compact"
            );
            // Compacting again finds nothing: no comment was missed.
            assert_eq!(
                js_source::compact(&compact).as_ref(),
                Ok(&compact),
                "{name}"
            );
            seen += 1;
        }
    }
    assert!(seen > 40, "only {seen} sources found");
}
