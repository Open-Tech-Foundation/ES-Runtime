//! TypeScript and JSX (D59).

use super::*;

#[test]
fn a_typescript_entry_runs() {
    let app = write(
        "ts_entry.ts",
        "interface U { id: number }\n\
         const u: U = { id: 7 };\n\
         function show(x: U): string { return `id=${x.id}`; }\n\
         console.log(show(u));\n",
    );
    let out = esdev().arg(&app).output().expect("spawn esdev");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "id=7");
}

/// The entry is read directly rather than through the loader, and imports come
/// through the loader — two different paths, and a transform wired into only
/// one of them passes a test like the one above while failing every real
/// program.
#[test]
fn an_imported_typescript_module_is_stripped_too() {
    write(
        "ts_dep.ts",
        "export interface P { n: number }\n\
         export const twice = (p: P): number => p.n * 2;\n",
    );
    let app = write(
        "ts_main.ts",
        "import type { P } from './ts_dep.ts';\n\
         import { twice } from './ts_dep.ts';\n\
         const p: P = { n: 21 };\n\
         console.log(twice(p));\n",
    );
    let out = esdev().arg(&app).output().expect("spawn esdev");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "42");
}

/// `enum` is the construct that panicked the transformer before the semantic
/// pass was told to evaluate enum members — a crash, not an error, and only a
/// real run surfaced it.
#[test]
fn an_enum_runs_rather_than_crashing() {
    let app = write(
        "ts_enum.ts",
        "enum Color { Red, Green, Blue }\nconsole.log(Color.Blue, Color[2]);\n",
    );
    let out = esdev().arg(&app).output().expect("spawn esdev");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "2 Blue");
}

#[test]
fn jsx_uses_the_pragma_to_choose_its_runtime() {
    // No JSX runtime is installed, so the proof is *which* module it went
    // looking for: the pragma decided, not a hardcoded default.
    let app = write(
        "jsx_pragma.tsx",
        "/** @jsxImportSource my-ui */\nexport const el = <div>hi</div>;\n",
    );
    let out = esdev().arg(&app).output().expect("spawn esdev");
    assert!(!out.status.success());
    assert!(stderr(&out).contains("my-ui"), "{}", stderr(&out));
}

#[test]
fn a_type_error_is_not_checked_and_does_not_stop_the_run() {
    // Types are erased, never checked — the same contract Node's strip-types
    // mode has. A typechecker on the critical path of every run would be a
    // different product.
    let app = write(
        "ts_unchecked.ts",
        "const n: number = 'actually a string' as unknown as number;\nconsole.log(typeof n);\n",
    );
    let out = esdev().arg(&app).output().expect("spawn esdev");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "string");
}

#[test]
fn a_typescript_syntax_error_names_the_file() {
    let app = write("ts_broken.ts", "const x: = ;\n");
    let out = esdev().arg(&app).output().expect("spawn esdev");
    assert!(!out.status.success());
    assert!(stderr(&out).contains("ts_broken.ts"), "{}", stderr(&out));
}

/// The boundary that makes the split worth having: `esdev` strips, `esrun` does
/// not. If this ever passes under `esrun`, TypeScript has leaked into the
/// production binary.
#[test]
fn esrun_still_refuses_the_typescript_that_esdev_runs() {
    let app = write("ts_boundary.ts", "const n: number = 1;\nconsole.log(n);\n");
    let dev = esdev().arg(&app).output().expect("spawn esdev");
    assert!(dev.status.success(), "{}", stderr(&dev));

    // `CARGO_BIN_EXE_*` only names binaries of this package, so esrun is found
    // beside esdev — they share a target directory. Under a `-p
    // es-runtime-dev-cli` run it may not have been built; the workspace test
    // job that CI runs always builds it.
    let Some(esrun) = sibling_binary("esrun") else {
        eprintln!("skipping: esrun is not built beside esdev");
        return;
    };
    let prod = Command::new(esrun)
        .current_dir(app.parent().expect("fixture dir"))
        .arg(app.file_name().expect("entry"))
        .output()
        .expect("spawn esrun");
    assert!(
        !prod.status.success(),
        "esrun ran TypeScript — the transform has leaked into production"
    );
}

/// The specifiers a bundler answers and a strict resolver does not: no
/// extension, a directory, and TypeScript's own `./x.js`-means-`./x.ts`.
///
/// This is what lets `esdev` be pointed at a source tree that was written for a
/// build step, which is most of them — and every one of these is a *miss* under
/// the strict rules, so the file could not be loaded at all before.
#[test]
fn esdev_resolves_the_specifiers_a_bundler_would() {
    let dir = build_dir("t_resolve");
    write_in(&dir, "util.ts", "export const two = 2;\n");
    std::fs::create_dir_all(dir.join("nested")).expect("mkdir");
    write_in(&dir, "nested/index.ts", "export const three = 3;\n");
    write_in(&dir, "helper.ts", "export const four = 4;\n");
    let app = write_in(
        &dir,
        "app.ts",
        "import { two } from './util';\n\
         import { three } from './nested';\n\
         import { four } from './helper.js';\n\
         console.log(two + three + four);\n",
    );
    let out = esdev_in(&dir)
        .arg(app.file_name().expect("entry"))
        .output()
        .expect("spawn esdev");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "9");
}

/// …and the other half of that boundary: `esrun` still refuses them.
///
/// Deployment resolution stays exactly what the module spec says, because the
/// artifact `esrun` runs has been through a build — a production binary that
/// guessed at filenames would be reading the disk to decide what a program
/// means.
#[test]
fn esrun_still_refuses_the_specifiers_esdev_resolves() {
    let dir = build_dir("t_resolve_prod");
    write_in(&dir, "util.ts", "export const two = 2;\n");
    let app = write_in(
        &dir,
        "app.mjs",
        "import { two } from './util';\nconsole.log(two);\n",
    );
    let Some(esrun) = sibling_binary("esrun") else {
        eprintln!("skipping: esrun is not built beside esdev");
        return;
    };
    let out = Command::new(esrun)
        .current_dir(&dir)
        .arg(app.file_name().expect("entry"))
        .output()
        .expect("spawn esrun");
    assert!(
        !out.status.success(),
        "esrun resolved an extensionless specifier — bundler-style resolution \
         has leaked into production"
    );
}

/// A miss still reports the specifier that was written, not the last spelling
/// tried: "cannot resolve ./nope.ts" for `import "./nope"` sends the reader
/// looking for a file they never mentioned.
#[test]
fn an_unresolvable_import_names_what_the_file_said() {
    let dir = build_dir("t_resolve_miss");
    let app = write_in(&dir, "app.ts", "import './nope';\n");
    let out = esdev_in(&dir)
        .arg(app.file_name().expect("entry"))
        .output()
        .expect("spawn esdev");
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("nope"), "{text}");
    assert!(
        !text.contains("nope.mjs") && !text.contains("nope/index"),
        "the error named a spelling the file never wrote:\n{text}"
    );
}

/// A `.js` file must not be reprinted on its way through: every byte the
/// stripper changed would be a byte the stack traces no longer match.
#[test]
fn a_javascript_file_keeps_its_own_line_numbers() {
    let app = write(
        "js_frames.js",
        "\n\n\n\nfunction boom() { throw new Error('x'); }\nboom();\n",
    );
    let out = esdev().arg(&app).output().expect("spawn esdev");
    assert!(!out.status.success());
    // The throw is on line 5 of the file as written.
    assert!(stderr(&out).contains(":5:"), "{}", stderr(&out));
}

/// A file that does not parse is named with the line and column, and shown:
/// run by itself, imported, or as a test.
#[test]
fn a_syntax_error_says_where_it_is() {
    let dir = build_dir("syntax_error_place");
    write_in(&dir, "bad.ts", "const a: number = 1;\nconst b = = 2;\n");
    write_in(&dir, "imports.mjs", "import './bad.ts';\n");
    write_in(
        &dir,
        "bad.test.ts",
        "const a: number = 1;\nconst b = = 2;\n",
    );
    write_in(&dir, "plain.mjs", "const a = 1;\nconst b = = 2;\n");
    let run = |args: &[&str]| {
        let out = esdev_in(&dir).args(args).output().expect("spawn esdev");
        assert!(!out.status.success(), "{args:?}");
        stderr(&out)
    };
    for (args, file) in [
        (&["bad.ts"][..], "bad.ts"),
        (&["imports.mjs"][..], "bad.ts"),
        (&["test", "bad.test.ts"][..], "bad.test.ts"),
    ] {
        let text = run(args);
        assert!(text.contains(&format!("{file}:2:11")), "{args:?}: {text}");
        assert!(text.contains("> 2 | const b = = 2;"), "{args:?}: {text}");
    }
    // Plain JavaScript is the engine's to parse, and says the same place.
    let text = run(&["plain.mjs"]);
    assert!(text.contains("plain.mjs:2:11"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// What a run, a test and a build each make of the same decorated classes.
fn decorated_three_ways(dir: &Path, entry: &str) -> [String; 3] {
    let run = esdev_in(dir).arg(entry).output().expect("spawn esdev");
    assert!(run.status.success(), "run {entry}: {}", stderr(&run));

    write_in(
        dir,
        "app.test.ts",
        &format!(
            "import './{entry}';\nimport {{ test }} from 'runtime:test';\ntest('loads', () => {{}});\n"
        ),
    );
    let test = esdev_in(dir)
        .args(["test", "app.test.ts"])
        .output()
        .expect("spawn esdev test");
    assert!(
        test.status.success(),
        "test {entry}: {}{}",
        stdout(&test),
        stderr(&test)
    );

    let build = esdev_in(dir)
        .args(["build", entry, "--out=dist/out.js"])
        .output()
        .expect("spawn esdev build");
    assert!(build.status.success(), "build {entry}: {}", stderr(&build));
    let built = std::fs::read_to_string(dir.join("dist/out.js")).expect("built");
    assert!(!built.contains("@oxc-project/runtime\""), "{built}");
    let built = esdev_in(dir)
        .arg("dist/out.js")
        .output()
        .expect("spawn esdev on the bundle");
    assert!(built.status.success(), "built {entry}: {}", stderr(&built));

    [stdout(&run), stdout(&test), stdout(&built)]
}

const STANDARD: &str = r#"
const log = [];
const seen = (value, context) => { log.push(`${context.kind}:${String(context.name)}`); };
const doubled = (_, context) => (initial) => initial * 2;
const loud = (method) => function (...args) { return method.apply(this, args).toUpperCase(); };
const held = ({ get, set }) => ({ get() { return get.call(this) + 1; }, set, init: (v) => v * 10 });
@seen
class Box {
  #secret = "s";
  @seen @doubled size = 4;
  @held accessor count = 1;
  accessor plain = 7;
  @loud name() { return `box${this.#secret}`; }
  @seen static make() { return new Box(); }
}
const box = Box.make();
box.count = 5;
console.log("RESULT", JSON.stringify([log, box.size, box.count, box.plain, box.name(), Box.name]));
"#;

#[test]
fn standard_decorators_mean_the_same_in_a_run_a_test_and_a_build() {
    let dir = build_dir("ts_decorators_standard");
    write_in(&dir, "package.json", r#"{"name":"app","type":"module"}"#);
    write_in(&dir, "app.js", STANDARD);
    write_in(&dir, "typed.ts", &format!("// @ts-nocheck\n{STANDARD}"));
    let expected = r#"RESULT [["method:make","field:size","class:Box"],8,6,7,"BOXS","Box"]"#;
    // Whatever the project's tsconfig.json targets, and with none at all.
    for target in ["", "es2022", "esnext"] {
        if !target.is_empty() {
            write_in(
                &dir,
                "tsconfig.json",
                &format!(r#"{{"compilerOptions":{{"target":"{target}"}}}}"#),
            );
        }
        for entry in ["app.js", "typed.ts"] {
            for (way, out) in ["run", "test", "build"]
                .iter()
                .zip(decorated_three_ways(&dir, entry))
            {
                assert!(out.contains(expected), "{target} {way} {entry}: {out}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `experimentalDecorators` asks for TypeScript's older decorators, which are
/// called with other arguments: every way of running the file has to agree.
#[test]
fn typescripts_older_decorators_follow_the_tsconfig_everywhere() {
    let dir = build_dir("ts_decorators_legacy");
    write_in(&dir, "package.json", r#"{"name":"app","type":"module"}"#);
    write_in(
        &dir,
        "tsconfig.json",
        r#"{"compilerOptions":{"target":"es2022","experimentalDecorators":true,
            "emitDecoratorMetadata":true,"useDefineForClassFields":false}}"#,
    );
    write_in(
        &dir,
        "app.ts",
        r#"
const log: string[] = [];
(Reflect as any).metadata = (key: string, value: any) => () => { log.push(`${key}=${value?.name}`); };
function prop(proto: any, name: string) {
  // As a component library does: an accessor on the prototype, which a field
  // that was defined rather than assigned would hide.
  Object.defineProperty(proto, name, { set(v) { this[`_${name}`] = `set ${v}`; }, get() { return this[`_${name}`]; } });
}
const arg = (_: any, name: string, index: number) => { log.push(`arg ${name} ${index}`); };
class Card {
  @prop who: string = "you";
  greet(@arg name: string) { return name; }
}
console.log("RESULT", JSON.stringify([new Card().who, log]));
"#,
    );
    for (way, out) in ["run", "test", "build"]
        .iter()
        .zip(decorated_three_ways(&dir, "app.ts"))
    {
        assert!(
            out.contains(r#"RESULT ["set you",["design:type=String","design:returntype=undefined","design:paramtypes=undefined","design:type=Function","arg greet 0"]]"#),
            "{way}: {out}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file whose own pragma sends it through esdev's JSX pass keeps its
/// decorators' meaning: its types are gone by the time the bundler sees it.
#[test]
fn a_file_with_its_own_jsx_pragma_keeps_its_decorators() {
    let dir = build_dir("ts_decorators_pragma");
    write_in(&dir, "package.json", r#"{"name":"app","type":"module"}"#);
    write_in(
        &dir,
        "tsconfig.json",
        r#"{"compilerOptions":{"target":"es2022","experimentalDecorators":true}}"#,
    );
    write_in(
        &dir,
        "app.tsx",
        "/** @jsxRuntime classic */\n/** @jsx h */\n\
         const h = (tag: string) => tag;\n\
         const tag = (...args: unknown[]) => { console.log('RESULT', args.length); };\n\
         class Page { @tag view() { return <main />; } }\n\
         console.log(new Page().view());\n",
    );
    for (way, out) in ["run", "test", "build"]
        .iter()
        .zip(decorated_three_ways(&dir, "app.tsx"))
    {
        assert!(
            out.contains("RESULT 3") && out.contains("main"),
            "{way}: {out}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A library leaves its dependencies as imports; the helpers are not one of
/// them, since nobody would install them.
#[test]
fn a_library_carries_the_helpers_its_decorators_call() {
    let dir = build_dir("ts_decorators_lib");
    write_in(
        &dir,
        "package.json",
        r#"{"name":"lib","type":"module","exports":"./dist/index.js"}"#,
    );
    std::fs::create_dir_all(dir.join("src")).expect("create src");
    write_in(
        &dir,
        "src/index.js",
        "const tag = (c) => { c.tagged = true; };\n@tag export class Box { accessor size = 1; }\n",
    );
    let out = esdev_in(&dir)
        .args(["build", "--lib", "src"])
        .output()
        .expect("spawn esdev build --lib");
    assert!(out.status.success(), "{}", stderr(&out));
    write_in(
        &dir,
        "use.js",
        "import { Box } from './dist/index.js';\nconsole.log(Box.tagged, new Box().size);\n",
    );
    let used = esdev_in(&dir).arg("use.js").output().expect("spawn esdev");
    assert_eq!(stdout(&used).trim(), "true 1", "{}", stderr(&used));
    let _ = std::fs::remove_dir_all(&dir);
}
