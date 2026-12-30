//! The stylesheets an `index.html` target references.
//!
//! For four increments a stylesheet was *copied*: read the bytes, hash them,
//! write them to `assets/`, point the `<link>` at the result. [`crate::html`]
//! said so in as many words, and said why it was a placeholder — a copied
//! stylesheet silently loses its `@import`s, because the browser resolves them
//! against wherever the file ended up rather than where it was written.
//!
//! This is that gap closed, on a real parser rather than around one.
//!
//! # The layers
//!
//! * [`token`] — [CSS Syntax Level 3 §4][tok]. The spec's full token set;
//!   every token carries its verbatim text.
//! * [`ast`] — the tree. The spec's *generic* grammar and nothing beyond it:
//!   rules, blocks, declarations, component values. No selector type, no media
//!   query type, because those belong to layers that grow without limit while
//!   this one is closed and already complete.
//! * [`parse`] — [§5][parse]. Does not fail; malformed input is represented.
//! * [`print`] — the tree back to text, losslessly or minified.
//! * [`bundle`] — the two passes that exist today: `@import` and `url()`.
//!
//! A new pass — syntax lowering, prefixing, CSS modules — is a module beside
//! `bundle`, over the same tree. None of them is blocked by anything here, and
//! none of them requires touching the layers below.
//!
//! # Lossless by construction
//!
//! `print(parse(x)) == x`, for **any** input, valid CSS or not. Every token is
//! kept — whitespace, comments, unclosed blocks, bad strings — and printing is
//! concatenation.
//!
//! This is the property that makes the rest safe to build on. The frightening
//! failure mode in CSS tooling is a printer that meets a construct it has no
//! representation for and emits something else instead: silently, in a build,
//! in a file nobody reads. Here a pass that does not touch something cannot
//! change it, and the round trip is asserted below over a corpus of the exotic
//! constructs that would otherwise be where it happened.
//!
//! # Written here rather than taken from a crate
//!
//! lightningcss was tried first and works. It is **MPL-2.0**, as is the
//! `cssparser` subtree beneath it — seven copyleft crates in a project whose
//! `deny.toml` opens by saying copyleft fails the gate, and a standing
//! exception to re-explain to every downstream user who scans `esdev`
//! (maintainer, 2026-08-14: no licensing complexity at any layer). swc's CSS
//! crates are Apache-2.0 and carry no copyleft at all, but cost 121 crates to
//! buy the features listed below as out of scope.
//!
//! What is left, once those features are not wanted, is the spec's generic
//! grammar — which is small enough to own.
//!
//! # Deliberately not done
//!
//! **Syntax lowering** (nesting, `color-mix()`, logical properties) and
//! **vendor prefixing** — every one is supported by every browser in the range
//! this targets, so lowering them today produces a larger file and changes
//! nothing. **CSS modules** and `import "./x.css"` from JavaScript — one
//! feature, and it needs a stylesheet to be a *module*, which is a bundler
//! change rather than a CSS one.
//!
//! [tok]: https://www.w3.org/TR/css-syntax-3/#tokenization
//! [parse]: https://www.w3.org/TR/css-syntax-3/#parsing

pub mod ast;
pub mod bundle;
pub mod minify;
pub mod modules;
pub mod parse;
pub mod print;
pub mod token;

use std::path::Path;

pub use bundle::Referenced;

/// One stylesheet, bundled and printed.
#[derive(Debug)]
pub struct Stylesheet {
    /// The CSS, with a placeholder at every local `url()`.
    pub code: String,
    /// The files those placeholders stand for.
    pub referenced: Vec<Referenced>,
    /// How many files were merged into it, the entry included.
    pub sources: usize,
    /// Which files those were, entry first: what a watcher rebuilds it for.
    pub read_files: Vec<std::path::PathBuf>,
}

/// Reads `entry` and everything it imports, and compiles the result with
/// Tailwind when it uses Tailwind ([`crate::tailwind`]).
///
/// What every reader of a stylesheet starts from — a linked one, an imported
/// one, an entry — so a sheet means the same thing whichever way it arrived.
pub fn load(entry: &Path) -> Result<bundle::Bundled, String> {
    load_source(entry, None)
}

/// The same, starting from `source` as the entry's text when a plugin produced
/// it (D149).
pub fn load_source(entry: &Path, source: Option<String>) -> Result<bundle::Bundled, String> {
    let mut bundled = bundle::bundle(entry, source)?;
    crate::tailwind::apply(entry, &mut bundled)?;
    Ok(bundled)
}

/// Bundles `entry` and everything it imports, minified or not.
///
/// The one entry point [`crate::html`] uses. The layers behind it are public so
/// that a new pass can be added without routing it through here.
pub fn build(entry: &Path, minify: bool) -> Result<Stylesheet, String> {
    build_source(entry, None, minify)
}

/// The same, starting from `source` as the entry's text when a plugin produced
/// it (D149).
pub fn build_source(
    entry: &Path,
    source: Option<String>,
    minify: bool,
) -> Result<Stylesheet, String> {
    let mut bundled = load_source(entry, source)?;
    if minify {
        minify::apply(&mut bundled.sheet);
    }
    let code = if minify {
        print::print_minified(&bundled.sheet)
    } else {
        print::print(&bundled.sheet)
    };
    Ok(Stylesheet {
        code,
        referenced: bundled.referenced,
        sources: bundled.sources,
        read_files: bundled.read_files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Writes a stylesheet tree under a fresh directory and returns the entry.
    fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("esdev-css-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, contents) in files {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().expect("a parent")).expect("mkdir");
            std::fs::write(&file, contents).expect("write");
        }
        dir.join(files[0].0)
    }

    /// **The** property of this design: anything the passes do not touch comes
    /// out as it went in. Asserted over the constructs that would otherwise be
    /// where a printer quietly rewrote something.
    #[test]
    fn parsing_and_printing_is_lossless() {
        for source in [
            "@supports (display: grid) and (not (display: inline-grid)) {\n  .a { grid-template-areas: \"a b\" \"c d\"; }\n}\n",
            "@font-face { unicode-range: U+0025-00FF, U+4??; }\n",
            "@property --x { syntax: '<length>'; inherits: false; }\n",
            ".b { background: image-set(\"a.png\" 1x) }\n",
            "@layer base, components;\n",
            "@media (400px <= width <= 700px) { a { b: c } }\n",
            "a[href^='x' i] ~ b > c + d { e: f }\n",
            ".x { --raw: { still tokens }; }\n",
            "@container card (min-width: 20em) { a { b: c } }\n",
            "a { transition: color 120ms ease, transform 120ms ease }\n",
            "/* leading */\n\n\nbody{color:red}\n\n/* trailing */\n",
            "<!-- a{b:c} -->",
            "a { color: RED; BACKGROUND: Blue }",
            ":root { --Brand: #FFF }",
            "@charset \"utf-8\";\n@import url(a.css) layer(base);\n",
            "",
            "   ",
            "}}}{{{",
            "a { color: rgb(1, 2",
        ] {
            let printed = print::print(&parse::parse(source));
            assert_eq!(printed, source, "round trip changed {source:?}");
        }
    }

    /// The round trip over every short string on the alphabet that drives the
    /// tokenizer and the parser. Exhaustive rather than sampled: the states
    /// that break a parser are the interleavings nobody thinks to write down,
    /// and at this length there are few enough to simply try them all.
    #[test]
    fn parsing_and_printing_is_lossless_for_every_short_input() {
        let alphabet: Vec<char> = r#"{}();:@"'\/*a1 "#.chars().collect();
        for len in 1..=4usize {
            let mut indices = vec![0usize; len];
            loop {
                let source: String = indices.iter().map(|&i| alphabet[i]).collect();
                assert_eq!(
                    print::print(&parse::parse(&source)),
                    source,
                    "round trip changed {source:?}"
                );

                let mut place = len;
                let mut carried = true;
                while carried && place > 0 {
                    place -= 1;
                    indices[place] += 1;
                    carried = indices[place] == alphabet.len();
                    if carried {
                        indices[place] = 0;
                    }
                }
                if carried {
                    break;
                }
            }
        }
    }

    /// The same property over two real application stylesheets — custom
    /// properties, nesting, media queries — the realistic input a regression
    /// would actually reach.
    #[test]
    fn real_stylesheets_round_trip() {
        for name in ["app.css", "theme.css"] {
            let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/css/fixtures/");
            let source = std::fs::read_to_string(format!("{path}{name}"))
                .unwrap_or_else(|e| panic!("read {name}: {e}"));
            assert_eq!(
                print::print(&parse::parse(&source)),
                source,
                "{name} did not round-trip"
            );
        }
    }

    /// The whole reason this module exists: a copied stylesheet loses these.
    #[test]
    fn an_import_becomes_part_of_the_file() {
        let entry = project(
            "import",
            &[
                (
                    "styles.css",
                    "@import \"./theme.css\";\nbody { color: var(--ink) }",
                ),
                ("theme.css", ":root { --ink: #111 }"),
            ],
        );

        let built = build(&entry, true).expect("bundles");
        assert!(built.code.contains("--ink"), "{}", built.code);
        assert!(
            !built.code.contains("@import"),
            "the import survived: {}",
            built.code
        );
        assert_eq!(built.sources, 2);
    }

    fn minified(css: &str) -> String {
        let mut sheet = parse::parse(css);
        minify::apply(&mut sheet);
        print::print_minified(&sheet)
    }

    /// A zero needs no unit when it is a length, and needs it for everything
    /// else: a browser drops a declaration that says `0` for a time or an angle.
    #[test]
    fn a_zero_keeps_a_unit_that_is_not_a_length() {
        for value in [
            "transition:opacity 0s",
            "transition:all .15s ease 0ms",
            "animation-delay:0s,1s",
            "rotate:0deg",
            "transform:rotate(0turn)",
            "image-resolution:0dppx",
            "grid-template-rows:0fr",
            "pitch:0hz",
        ] {
            let css = format!("a{{{value}}}");
            assert_eq!(minified(&css), css);
        }
    }

    /// The length goes without its unit only where a bare `0` is that length.
    #[test]
    fn a_zero_length_loses_its_unit_only_where_nothing_changes() {
        for (value, expected) in [
            ("margin:0px 1px", "margin:0 1px"),
            ("inset:0REM", "inset:0"),
            ("width:0cqi", "width:0"),
            ("transform:translate(0px,1px)", "transform:translate(0,1px)"),
            (
                "grid-template-columns:minmax(0px,1fr)",
                "grid-template-columns:minmax(0,1fr)",
            ),
            // The basis, not the grow factor.
            ("flex:0px", "flex:0px"),
            ("flex:1 0px", "flex:1 0px"),
            ("columns:0px", "columns:0px"),
            // Math is typed, and what reads a fallback is not known here.
            ("width:calc(0px + 1em)", "width:calc(0px + 1em)"),
            ("width:max(0px,1em)", "width:max(0px,1em)"),
            ("width:hypot(0px,1em)", "width:hypot(0px,1em)"),
            ("width:calc(1em*(0px + 1px))", "width:calc(1em*(0px + 1px))"),
            ("flex-basis:var(--x,0px)", "flex-basis:var(--x,0px)"),
            ("--gap:0px", "--gap:0px"),
        ] {
            assert_eq!(
                minified(&format!("a{{{value}}}")),
                format!("a{{{expected}}}")
            );
        }
        let property = "@property --x{syntax:\"<length>\";inherits:false;initial-value:0px}";
        assert_eq!(minified(property), property);
    }

    /// An earlier value is what a browser falls back to when it does not know
    /// the later one; only a copy of it says nothing.
    #[test]
    fn a_fallback_declaration_is_kept_and_a_repeated_one_is_not() {
        for (css, expected) in [
            (
                "a{height:100vh;height:100dvh}",
                "a{height:100vh;height:100dvh}",
            ),
            (
                "a{color:red!important;color:red}",
                "a{color:red!important;color:red}",
            ),
            (
                "a{color:red;color:blue;color:red}",
                "a{color:red;color:blue;color:red}",
            ),
            ("a{color:red;top:0;color: red }", "a{top:0;color:red}"),
            // Two pairs whose copies end in the other order.
            (
                "a{top:1px;left:2px;left:2px;top:1px}",
                "a{left:2px;top:1px}",
            ),
            // The same length, however it is written.
            ("a{top:0px;top:0}", "a{top:0}"),
            (
                "a{color:red;all:unset;color:red}",
                "a{color:red;all:unset;color:red}",
            ),
        ] {
            assert_eq!(minified(css), expected, "{css}");
        }
    }

    /// `5px+ 1px` is not an expression, and a browser drops the declaration.
    #[test]
    fn math_keeps_the_spaces_around_its_signs() {
        for value in [
            "width:calc(1px + 2px)",
            "width:mod(5px + 1px,2px)",
            "width:round(up,1px - 2px,3px)",
            "width:calc-size(auto,size + 1px)",
            "width:calc(var(--x,1px + 2px)*2)",
            "width:calc((1px + 2px)*2)",
        ] {
            let css = format!("a{{{value}}}");
            assert_eq!(minified(&css), css);
        }
        assert_eq!(
            minified("a{width:mod(5px  +  1px , 2px )}"),
            "a{width:mod(5px + 1px,2px)}"
        );
    }

    #[test]
    fn minifying_rewrites_safe_values_and_declarations() {
        let entry = project(
            "values",
            &[(
                "styles.css",
                "a { color: #ffffff; margin: 0px 0px 0px 0px; padding: 1px 2px 1px 2px; color: #ff0000 }",
            )],
        );
        let built = build(&entry, true).expect("minifies");
        assert_eq!(
            built.code,
            "a{color:#fff;margin:0;padding:1px 2px;color:#f00}"
        );
    }

    /// An `@import` one directory down naming a sibling of *its own*, which is
    /// the case a resolver anchored to the entry gets wrong.
    #[test]
    fn an_import_resolves_against_the_file_that_wrote_it() {
        let entry = project(
            "nested",
            &[
                ("styles.css", "@import \"./theme/dark.css\";"),
                ("theme/dark.css", "@import \"./vars.css\";"),
                ("theme/vars.css", ":root { --bg: #000 }"),
            ],
        );

        let built = build(&entry, true).expect("bundles");
        assert!(built.code.contains("--bg"), "{}", built.code);
        assert_eq!(built.sources, 3);
    }

    #[test]
    fn an_import_is_recognised_in_every_spelling() {
        for spelling in [
            "@import \"./a.css\";",
            "@import url(./a.css);",
            "@import url(\"./a.css\");",
            "@import  './a.css' ;",
            "@IMPORT \"./a.css\";",
        ] {
            let entry = project(
                "spelling",
                &[("styles.css", spelling), ("a.css", "a{color:red}")],
            );
            let built = build(&entry, true).expect("bundles");
            assert!(
                built.code.contains("color:red") && !built.code.contains("@import"),
                "{spelling} produced {}",
                built.code
            );
        }
    }

    /// The condition applied to the whole imported sheet, so it has to apply to
    /// the whole of what replaces it.
    #[test]
    fn a_conditional_import_keeps_its_condition() {
        let entry = project(
            "conditional",
            &[
                ("styles.css", "@import \"./print.css\" print;"),
                ("print.css", "body { color: #000 }"),
            ],
        );

        let built = build(&entry, true).expect("bundles");
        assert_eq!(built.code, "@media print{body{color:#000}}");
    }

    /// Every condition an `@import` may carry, wrapped as CSS Cascade 5 says it
    /// applies: the media list outermost, then `supports()`, then the layer.
    #[test]
    fn an_import_with_a_layer_or_supports_is_inlined_inside_them() {
        for (import, expected) in [
            ("layer(base)", "@layer base{a{color:blue}}"),
            ("layer", "@layer{a{color:blue}}"),
            ("LAYER(base.theme)", "@layer base.theme{a{color:blue}}"),
            (
                "supports(display: grid)",
                "@supports (display:grid){a{color:blue}}",
            ),
            (
                "supports(not (display: grid))",
                "@supports not (display:grid){a{color:blue}}",
            ),
            (
                "layer(base) supports(display: grid) screen and (min-width: 40em)",
                "@layer base;@media screen and (min-width:40em){@supports (display:grid){@layer base{a{color:blue}}}}",
            ),
            (
                "layer(base) print",
                "@layer base;@media print{@layer base{a{color:blue}}}",
            ),
            ("layer print", "@media print{@layer{a{color:blue}}}"),
        ] {
            let entry = project(
                "layered",
                &[
                    ("styles.css", &format!("@import \"./a.css\" {import};")),
                    ("a.css", "a{color:blue}"),
                ],
            );
            let built = build(&entry, true).expect("bundles");
            assert_eq!(built.code, expected, "@import … {import}");
            assert_eq!(built.sources, 2, "@import … {import}");
        }
    }

    /// The AFW docs starter's code highlighting: a package's stylesheet in a
    /// layer, which a stylesheet in `assets/` cannot fetch by that name.
    #[test]
    fn a_package_import_in_a_layer_is_inlined() {
        let entry = project(
            "layered-package",
            &[
                (
                    "styles.css",
                    "@import \"pkg/x.css\" layer(lib);\nbody{color:red}",
                ),
                (
                    "node_modules/pkg/package.json",
                    r#"{"name":"pkg","version":"1.0.0"}"#,
                ),
                ("node_modules/pkg/x.css", ".x{color:blue}"),
            ],
        );
        let built = build(&entry, true).expect("bundles");
        assert_eq!(built.code, "@layer lib{.x{color:blue}}body{color:red}");
    }

    /// The layers keep the order the imports gave them: the earlier import's
    /// layer is declared first, whatever the sheets inside them say.
    #[test]
    fn layered_imports_keep_their_order() {
        let entry = project(
            "layer-order",
            &[
                (
                    "styles.css",
                    "@import \"./reset.css\" layer(reset);\n@import \"./theme.css\" layer(theme) print;",
                ),
                ("reset.css", "*{margin:0}"),
                ("theme.css", "@layer reset{a{b:c}}body{color:red}"),
            ],
        );
        let built = build(&entry, true).expect("bundles");
        let reset = built.code.find("@layer reset{*").expect("the reset layer");
        let theme = built
            .code
            .find("@layer theme;")
            .expect("the theme declaration");
        assert!(reset < theme, "{}", built.code);
    }

    /// A URL the build does not control is the escape hatch, condition or not.
    #[test]
    fn a_remote_import_in_a_layer_is_left_for_the_browser() {
        let entry = project(
            "layered-remote",
            &[(
                "styles.css",
                "@import \"https://example.com/a.css\" layer(base);\nbody{color:red}",
            )],
        );
        let built = build(&entry, false).expect("bundles");
        assert!(
            built
                .code
                .contains("@import \"https://example.com/a.css\" layer(base);"),
            "{}",
            built.code
        );
    }

    #[test]
    fn a_url_is_reported_against_the_file_that_named_it() {
        let entry = project(
            "url",
            &[
                ("styles.css", "@import \"./theme/dark.css\";"),
                ("theme/dark.css", "body { background: url(./bg.png) }"),
                ("theme/bg.png", "not really a png"),
            ],
        );

        let built = build(&entry, true).expect("bundles");
        assert_eq!(built.referenced.len(), 1);
        assert!(
            built.referenced[0].path.ends_with("theme/bg.png"),
            "{:?}",
            built.referenced[0].path
        );
        assert!(
            built.code.contains(&built.referenced[0].placeholder),
            "{}",
            built.code
        );
    }

    #[test]
    fn a_quoted_url_is_rewritten_inside_its_quotes() {
        let entry = project(
            "quoted-url",
            &[
                ("styles.css", "body { background: url(\"./bg.png\") }"),
                ("bg.png", "png"),
            ],
        );

        let built = build(&entry, false).expect("bundles");
        assert_eq!(built.referenced.len(), 1);
        assert!(
            built
                .code
                .contains(&format!("\"{}\"", built.referenced[0].placeholder)),
            "{}",
            built.code
        );
    }

    /// A `url()` nested inside another function — `image-set()`, which is where
    /// a pass that only looked at the top level would miss it.
    #[test]
    fn a_url_nested_inside_a_function_is_still_found() {
        let entry = project(
            "nested-url",
            &[
                (
                    "styles.css",
                    "a { background: image-set(url(./a.png) 1x, url(\"./b.png\") 2x) }",
                ),
                ("a.png", "png"),
                ("b.png", "png"),
            ],
        );

        let built = build(&entry, false).expect("bundles");
        assert_eq!(built.referenced.len(), 2);
    }

    /// Two references get two slots, and no placeholder is a prefix of another
    /// — the substitution above is a plain string replace.
    #[test]
    fn many_urls_get_placeholders_that_cannot_collide() {
        let mut css = String::new();
        for i in 0..12 {
            css.push_str(&format!(".a{i} {{ background: url(./{i}.png) }}\n"));
        }
        let owned: Vec<(String, String)> = std::iter::once(("styles.css".to_string(), css))
            .chain((0..12).map(|i| (format!("{i}.png"), "png".to_string())))
            .collect();
        let borrowed: Vec<(&str, &str)> = owned
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let entry = project("many-urls", &borrowed);

        let built = build(&entry, false).expect("bundles");
        assert_eq!(built.referenced.len(), 12);

        let mut code = built.code.clone();
        for (i, referenced) in built.referenced.iter().enumerate() {
            code = code.replace(&referenced.placeholder, &format!("/assets/{i}.png"));
        }
        assert!(
            !code.contains("__esdev_url"),
            "a placeholder survived: {code}"
        );
        for i in 0..12 {
            assert!(
                code.contains(&format!("/assets/{i}.png")),
                "{i} missing: {code}"
            );
        }
    }

    #[test]
    fn a_url_this_build_does_not_control_is_left_alone() {
        let entry = project(
            "external",
            &[(
                "styles.css",
                "body { background: url(/logo.svg) }\n\
                 div { background: url(https://cdn.example/x.png) }\n\
                 span { background: url(data:image/gif;base64,R0lGOD) }\n\
                 @import url(https://cdn.example/f.css);",
            )],
        );

        let built = build(&entry, false).expect("bundles");
        assert!(built.referenced.is_empty(), "something was resolved");
        assert!(
            built
                .code
                .contains("@import url(https://cdn.example/f.css);")
        );
    }

    #[test]
    fn a_query_survives_the_rewrite_without_being_part_of_the_path() {
        let entry = project(
            "query",
            &[
                ("styles.css", "@font-face { src: url(./f.woff2?v=2) }"),
                ("f.woff2", "font"),
            ],
        );

        let built = build(&entry, false).expect("bundles");
        assert_eq!(built.referenced.len(), 1);
        assert!(built.referenced[0].path.ends_with("f.woff2"));
        let substituted = built
            .code
            .replace(&built.referenced[0].placeholder, "/assets/f-abc.woff2");
        assert!(
            substituted.contains("/assets/f-abc.woff2?v=2"),
            "{substituted}"
        );
    }

    #[test]
    fn a_url_naming_nothing_is_an_error_that_says_where() {
        let entry = project(
            "missing",
            &[("styles.css", "body { background: url(./nope.png) }")],
        );

        let message = build(&entry, true).expect_err("no such file");
        assert!(message.contains("nope.png"), "{message}");
        assert!(message.contains("not there"), "{message}");
    }

    #[test]
    fn an_import_cycle_is_reported_rather_than_followed() {
        let entry = project(
            "cycle",
            &[
                ("a.css", "@import \"./b.css\";"),
                ("b.css", "@import \"./a.css\";"),
            ],
        );

        let message = build(&entry, false).expect_err("a cycle");
        assert!(message.contains("imports itself"), "{message}");
    }

    /// A package `@import` that no package answers is the error it always
    /// was, word for word.
    #[test]
    fn a_package_import_naming_no_package_is_an_error() {
        let entry = project("package-plain", &[("app.css", "@import \"some-kit\";\n")]);
        let message = build(&entry, false).expect_err("nothing resolves a package");
        assert!(
            message.contains("imports some-kit, which is not there"),
            "{message}"
        );
    }

    /// In a sheet no compiler claims, a package `@import` is found through the
    /// package's `exports` (the `style` condition, else `default`), from the
    /// package's real location — so a stylesheet a pnpm-linked package
    /// imports from its own dependency is found too.
    #[cfg(unix)]
    #[test]
    fn a_package_import_resolves_through_exports_and_symlinks() {
        let entry = project(
            "package-exports",
            &[
                ("app.css", "@import \"theme/dark\";\n.app { color: red }\n"),
                (
                    "node_modules/.pnpm/theme/node_modules/theme/package.json",
                    r#"{ "exports": { "./dark": { "style": "./dark.css", "default": "./dark.js" } } }"#,
                ),
                (
                    "node_modules/.pnpm/theme/node_modules/theme/dark.css",
                    "@import \"tokens\";\n.dark { color: black }\n",
                ),
                (
                    "node_modules/.pnpm/tokens/node_modules/tokens/package.json",
                    r#"{ "style": "./tokens.css" }"#,
                ),
                (
                    "node_modules/.pnpm/tokens/node_modules/tokens/tokens.css",
                    ".token { color: blue }\n",
                ),
            ],
        );
        let root = entry.parent().unwrap();
        std::os::unix::fs::symlink(
            "../../tokens/node_modules/tokens",
            root.join("node_modules/.pnpm/theme/node_modules/tokens"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            ".pnpm/theme/node_modules/theme",
            root.join("node_modules/theme"),
        )
        .unwrap();
        let css = build(&entry, false)
            .expect("the package's stylesheet is found")
            .code;
        assert!(css.contains(".dark"), "{css}");
        assert!(css.contains(".token"), "{css}");
        assert!(css.contains(".app"), "{css}");
    }

    /// A package whose export leaves the package is not followed.
    #[test]
    fn a_package_export_outside_the_package_is_refused() {
        let entry = project(
            "package-escape",
            &[
                ("app.css", "@import \"kit\";\n"),
                (
                    "node_modules/kit/package.json",
                    r#"{ "exports": { ".": "../../secret.css" } }"#,
                ),
                ("secret.css", ".secret {}\n"),
            ],
        );
        let message = build(&entry, false).expect_err("not inside the package");
        assert!(
            message.contains("imports kit, which is not there"),
            "{message}"
        );
    }

    /// A relative `@import` naming no file is a mistake whoever reads the sheet
    /// — Tailwind included — so it fails before anything is claimed.
    #[test]
    fn a_missing_relative_import_fails_even_in_a_tailwind_sheet() {
        let entry = project(
            "package-relative",
            &[(
                "app.css",
                "@import \"tailwindcss\";\n@import \"./gone.css\";\n",
            )],
        );
        let message = bundle::bundle(&entry, None).expect_err("./gone.css is not there");
        assert!(message.contains("imports ./gone.css"), "{message}");
    }

    /// In a Tailwind sheet the package import is kept where it was for the
    /// compiler, and every path a directive names is made absolute against the
    /// file that wrote it — including one inlined from another directory.
    #[test]
    fn a_tailwind_sheet_keeps_its_import_and_absolutizes_its_paths() {
        let entry = project(
            "tailwind-paths",
            &[
                (
                    "styles/app.css",
                    "@import \"tailwindcss\" source(\"../src\");\n@import \"./parts/extra.css\";\n@plugin \"./plugin.js\";\n@plugin \"@tailwindcss/typography\";\n@config \"../tailwind.config.js\";\n",
                ),
                (
                    "styles/parts/extra.css",
                    "@source \"../../lib\";\n@source not \"./legacy\";\n@source inline(\"p-4\");\n@reference \"./base.css\";\n",
                ),
            ],
        );
        let bundled = bundle::bundle(&entry, None).expect("a Tailwind sheet bundles");
        let text = print::print(&bundled.sheet);
        let root = entry
            .parent()
            .and_then(Path::parent)
            .map(|root| es_runtime_default_providers::path::canonicalize(root).expect("canonical"))
            .map(es_runtime_default_providers::path::to_slash)
            .expect("a root");
        for expected in [
            format!("@import \"tailwindcss\" source(\"{root}/styles/../src\")"),
            format!("@plugin \"{root}/styles/plugin.js\""),
            // A package is not a path.
            "@plugin \"@tailwindcss/typography\"".to_string(),
            format!("@config \"{root}/styles/../tailwind.config.js\""),
            // Relative to the file that wrote it, not the one it landed in.
            format!("@source \"{root}/styles/parts/../../lib\""),
            format!("@source not \"{root}/styles/parts/legacy\""),
            // A list of class names, not a path.
            "@source inline(\"p-4\")".to_string(),
            format!("@reference \"{root}/styles/parts/base.css\""),
        ] {
            assert!(text.contains(&expected), "{expected}\nnot in:\n{text}");
        }
    }

    /// A path is written into a CSS string, so a `"` in a directory name must
    /// not end the string. (Unix only: Windows refuses the directory name.)
    #[cfg(unix)]
    #[test]
    fn an_absolutized_path_cannot_break_out_of_its_string() {
        let entry = project(
            "tailwind-quote\"dir",
            &[("app.css", "@import \"tailwindcss\";\n@source \"./src\";\n")],
        );
        let bundled = bundle::bundle(&entry, None).expect("bundles");
        let text = print::print(&bundled.sheet);
        assert!(text.contains("tailwind-quote\\\"dir/src\""), "{text}");
        let reparsed = parse::parse(&text);
        assert_eq!(print::print(&reparsed), text);
    }
}
