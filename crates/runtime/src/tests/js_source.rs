//! What the build does to the embedded JavaScript, and what the snapshot holds
//! of it (DECISIONS.md D306).

use super::*;

#[path = "../../build/js_source.rs"]
mod compactor;

use compactor::compact;

#[test]
fn comments_go_and_code_keeps_its_place() {
    assert_eq!(compact("a; // one\nb;").unwrap(), "a;\nb;");
    assert_eq!(compact("  // one\n  b;").unwrap(), "\n  b;");
    assert_eq!(compact("a /* x */ + b").unwrap(), "a         + b");
    assert_eq!(compact("/**\n * doc\n */\nf();").unwrap(), "\n\n\nf();");
    assert_eq!(compact("/* a\n b */ f();").unwrap(), "\n      f();");
    // A line break in a comment still ends a statement.
    assert_eq!(compact("return /*\n*/ a").unwrap(), "return\n   a");
    // Two tokens a comment kept apart stay apart.
    assert_eq!(compact("a/**/b").unwrap(), "a    b");
    // Columns are counted in UTF-16 units, as V8 counts them.
    assert_eq!(compact("/*😀*/a").unwrap(), "      a");
}

#[test]
fn what_looks_like_a_comment_in_a_literal_stays() {
    for source in [
        r#"const a = "http://x/*y*/";"#,
        r"const a = 'it\'s // here';",
        "const a = `// ${b /* gone */} /* kept */`;",
        "const a = `${`// ${{ a: 1 }.a}`} // kept`;",
        r"const a = /[/*]\/\//g;",
        r"return /\/*x/.test(a);",
        "const a = b / c; const d = e / f;",
        "const a = (b) / c / d;",
        "x.return / 2; // gone",
    ] {
        let expected = source
            .replace("/* gone */", "          ")
            .replace(" // gone", "");
        assert_eq!(compact(source).unwrap(), expected);
    }
}

#[test]
fn wide_characters_become_escapes_that_mean_the_same() {
    assert_eq!(compact("'a—b'").unwrap(), r"'a\u2014b'");
    assert_eq!(compact("`→${a}│`").unwrap(), r"`\u2192${a}\u2502`");
    assert_eq!(compact("'😀'").unwrap(), r"'\ud83d\ude00'");
    // Latin-1 is one byte a character already.
    assert_eq!(compact("'é·'").unwrap(), "'é·'");

    let _g = v8_guard();
    let mut rt = runtime();
    let source = "['—→😀', `│${1}😀`, /^[—😀]$/u.test('😀'), /—/.test('—')].join()";
    let plain = rt.eval(source).unwrap();
    assert_eq!(rt.eval(&compact(source).unwrap()).unwrap(), plain);
    assert_eq!(plain, Value::String("—→😀,│1😀,true,true".into()));
}

#[test]
fn a_source_that_cannot_be_made_one_byte_is_refused() {
    for (source, line) in [
        ("a;\nconst → = 1;", "line 2"),
        ("const π = 1;", "line 1"),
        (r"'\—'", "line 1"),
        ("\n/* open", "line 2"),
        ("'open\n'", "line 1"),
        ("`open", "line 1"),
        ("a = /open\n", "line 1"),
    ] {
        let error = compact(source).unwrap_err();
        assert!(error.starts_with(line), "{source:?}: {error}");
    }
}

/// One wide character anywhere doubles what every isolate keeps of a file.
#[test]
fn everything_embedded_is_one_byte_a_character() {
    let one_byte = |name: &str, source: &str| {
        assert!(!source.is_empty(), "{name} is empty");
        let wide = source.chars().find(|c| u32::from(*c) > 0xff);
        assert_eq!(wide, None, "in {name}");
    };
    for (index, fragment) in prelude::source().iter().enumerate() {
        one_byte(&format!("prelude fragment {index}"), fragment);
    }
    one_byte("launch.js", prelude::launch_source());
    one_byte("warm-up.js", prelude::warm_up_source());
    for name in runtime_modules::NAMES {
        one_byte(name, runtime_modules::source(name).expect("a source"));
    }
    let light = runtime_modules::isolate_source("runtime:workers").expect("a source");
    one_byte("runtime:workers in an isolate", light);
}

/// A runtime built from nothing and one restored from the snapshot offer the
/// same globals: the warm-up leaves none behind, and the launch step ran.
#[test]
fn a_restored_runtime_has_the_globals_of_a_fresh_one() {
    let _g = v8_guard();
    let names = "Object.getOwnPropertyNames(globalThis).sort().join()";
    let fresh = runtime().eval(names).unwrap();
    let blob = Runtime::build_snapshot(&test_providers()).expect("build snapshot");
    let mut rt = Runtime::with_snapshot(blob, test_providers()).expect("restore");
    assert_eq!(rt.eval(names).unwrap(), fresh);
    assert_eq!(
        rt.eval("[typeof Worker, typeof WebAssembly.compileStreaming].join()")
            .unwrap(),
        Value::String("function,function".into())
    );
}

/// `__internal` is readable by any program, so the launch functions, which would
/// install a worker's scope or wrap `WebAssembly` again, must be gone from it.
#[test]
fn a_program_cannot_run_the_launch_step_again() {
    let _g = v8_guard();
    let blob = Runtime::build_snapshot(&test_providers()).expect("build snapshot");
    let restored = Runtime::with_snapshot(blob, test_providers()).expect("restore");
    for mut rt in [runtime(), restored] {
        assert_eq!(
            rt.eval(
                "const { launch } = __internal; \
                 [launch.wasm, launch.worker, Object.isFrozen(launch)].join()"
            )
            .unwrap(),
            Value::String(",,true".into())
        );
    }
}
