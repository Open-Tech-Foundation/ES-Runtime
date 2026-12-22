//! End-to-end tests for `--env-file` loading, OS/file precedence, and the
//! secret-masking convention (DECISIONS D30). These spawn the real `esrun`
//! binary so the actual dotenv parser, `SystemProcess` overlay, and the
//! `runtime:process` `Secret` wrapper are exercised together. The OS
//! environment is set per-process via `Command::env`, so no `unsafe` set_var is
//! needed (and the test process's own env is untouched).

use std::path::PathBuf;
use std::process::{Command, Output};

mod common;

/// A unique path under the harness scratch directory (`common::tmpdir`).
fn temp(name: &str) -> PathBuf {
    common::tmpdir().join(name)
}

fn write(name: &str, contents: &str) -> PathBuf {
    let path = temp(name);
    std::fs::write(&path, contents).expect("write temp file");
    path
}

/// esrun, already granted `env`.
///
/// The grant is fixture, not subject: esrun grants nothing on its own (D65) and
/// every test in this file is about what `env` *contains*, so making each one
/// spell the flag would say the same thing thirty times. A test about the gate
/// itself lives in `permissions.rs`.
fn esrun() -> Command {
    let mut command = Command::new(common::esrun_bin());
    command.arg("--allow-env");
    // Run *from* the directory these fixtures are written into: the sandbox is
    // the working directory (D79), so a program is run from where it lives.
    command.current_dir(common::tmpdir());
    command
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}
fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A program that prints selected env vars; used across the precedence tests.
const PRINT_APP: &str = r#"
import { env } from "runtime:process";
for (const k of ["A", "B", "C"]) console.log(k + "=" + env[k]);
"#;

#[test]
fn loads_values_from_env_file() {
    let envf = write("load.env", "A=one\nB=two\n");
    let app = write("load.mjs", PRINT_APP);
    let out = esrun()
        .arg(format!("--env-file={}", envf.display()))
        .arg(&app)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let s = stdout(&out);
    assert!(s.contains("A=one"), "{s}");
    assert!(s.contains("B=two"), "{s}");
}

#[test]
fn os_env_wins_by_default() {
    let envf = write("prec_default.env", "A=from_file\n");
    let app = write("prec_default.mjs", PRINT_APP);
    let out = esrun()
        .arg(format!("--env-file={}", envf.display()))
        .arg(&app)
        .env("A", "from_os")
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("A=from_os"), "{}", stdout(&out));
}

#[test]
fn env_override_lets_file_win() {
    let envf = write("prec_override.env", "A=from_file\n");
    let app = write("prec_override.mjs", PRINT_APP);
    let out = esrun()
        .arg(format!("--env-file={}", envf.display()))
        .arg("--env-override")
        .arg(&app)
        .env("A", "from_os")
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("A=from_file"), "{}", stdout(&out));
}

#[test]
fn missing_env_file_is_an_error() {
    let app = write("missing.mjs", "console.log('ran')");
    let out = esrun()
        .arg(format!(
            "--env-file={}",
            temp("does-not-exist.env").display()
        ))
        .arg(&app)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--env-file"), "{}", stderr(&out));
    assert!(!stdout(&out).contains("ran"), "should not have run");
}

#[test]
fn secret_keyed_values_are_redacted_everywhere_but_unmaskable() {
    // Keys matching *_SECRET(S) / *_PASSWORD(S) are masked; others are plain.
    let envf = write(
        "secret.env",
        "DB_PASSWORD=s3cr3t-pw\nAPI_SECRET=tok-123\nPLAIN_VALUE=visible\n",
    );
    let app = write(
        "secret.mjs",
        r#"
        import { env, unmask } from "runtime:process";
        console.log("log:" + "" , env.DB_PASSWORD);
        console.log("tmpl:" + `${env.API_SECRET}`);
        console.log("json:" + JSON.stringify({ a: env.DB_PASSWORD, b: env.API_SECRET }));
        console.log("whole:" + (JSON.stringify(env).includes("s3cr3t") ? "LEAK" : "clean"));
        console.log("plain:" + env.PLAIN_VALUE);
        console.log("unmask:" + unmask(env.DB_PASSWORD));
        console.log("unmask-plain:" + unmask(env.PLAIN_VALUE));
        "#,
    );
    let out = esrun()
        .arg(format!("--env-file={}", envf.display()))
        .arg(&app)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let s = stdout(&out);

    // No raw secret leaks via console, template literal, or JSON.stringify.
    assert!(
        !s.contains("s3cr3t-pw") || s.contains("unmask:s3cr3t-pw"),
        "{s}"
    );
    assert!(s.contains("log: [redacted]"), "{s}");
    assert!(s.contains("tmpl:[redacted]"), "{s}");
    assert!(
        s.contains(r#"json:{"a":"[redacted]","b":"[redacted]"}"#),
        "{s}"
    );
    assert!(s.contains("whole:clean"), "{s}");
    // Plain (non-secret) values are untouched.
    assert!(s.contains("plain:visible"), "{s}");
    // unmask reveals the real value; plain strings pass through.
    assert!(s.contains("unmask:s3cr3t-pw"), "{s}");
    assert!(s.contains("unmask-plain:visible"), "{s}");
    // The token must not appear except where explicitly unmasked (it isn't here).
    assert!(!s.contains("tok-123"), "API_SECRET leaked: {s}");
}

#[test]
fn secret_key_convention_covers_the_full_pattern_set() {
    // Positives: *_SECRET(S), *_PASSWORD(S), *_PASS, *_KEY(S), *_TOKEN(S), and
    // CREDENTIAL / AUTH as underscore-delimited words. Negatives: lookalikes
    // (MONKEY ends in KEY, AUTHOR contains AUTH), names that run the word into
    // another (DBAUTH, XCREDENTIAL — the docs ask for `_`, D264) and ordinary
    // config keys.
    let envf = write(
        "patterns.env",
        "API_KEY=v\nACCESS_TOKEN=v\nDB_PASS=v\nDB_PASSWORD=v\nAPP_SECRET=v\n\
         AWS_CREDENTIALS=v\nAUTH_TOKEN=v\nAPI_AUTH=v\nPUBLIC_KEY=v\n\
         MONKEY=v\nAUTHOR=v\nDBAUTH=v\nXCREDENTIAL=v\nDATABASE_URL=v\n",
    );
    let app = write(
        "patterns.mjs",
        r#"
        import { env } from "runtime:process";
        const keys = ["API_KEY","ACCESS_TOKEN","DB_PASS","DB_PASSWORD","APP_SECRET",
          "AWS_CREDENTIALS","AUTH_TOKEN","API_AUTH","PUBLIC_KEY",
          "MONKEY","AUTHOR","DBAUTH","XCREDENTIAL","DATABASE_URL"];
        for (const k of keys)
          console.log(k + "=" + (String(env[k]) === "[redacted]" ? "masked" : "plain"));
        "#,
    );
    let out = esrun()
        .arg(format!("--env-file={}", envf.display()))
        .arg(&app)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let s = stdout(&out);
    for masked in [
        "API_KEY=masked",
        "ACCESS_TOKEN=masked",
        "DB_PASS=masked",
        "DB_PASSWORD=masked",
        "APP_SECRET=masked",
        "AWS_CREDENTIALS=masked",
        "AUTH_TOKEN=masked",
        "API_AUTH=masked",
        "PUBLIC_KEY=masked",
    ] {
        assert!(s.contains(masked), "expected {masked}\n{s}");
    }
    for plain in [
        "MONKEY=plain",
        "AUTHOR=plain",
        "DBAUTH=plain",
        "XCREDENTIAL=plain",
        "DATABASE_URL=plain",
    ] {
        assert!(s.contains(plain), "expected {plain}\n{s}");
    }
}

/// Masking applies to what a program *writes*, not only to the host snapshot.
///
/// `env.MY_API_KEY = "…"` — how a program threads a value it just fetched down
/// to a child — stored the string raw, so the same key that arrives masked from
/// the environment stayed unmasked when the program set it, and leaked in a log
/// line or a `JSON.stringify` like any other value.
#[test]
fn a_secret_key_assigned_at_runtime_is_masked_too() {
    let app = write(
        "runtime-secret.mjs",
        r#"
import { env, unmask, Secret } from "runtime:process";
env.MY_API_KEY = "secret_123";
env.PLAIN_VALUE = "not a secret";
console.log("wrapped=" + (env.MY_API_KEY instanceof Secret));
console.log("string=" + String(env.MY_API_KEY));
console.log("json=" + JSON.stringify({ k: env.MY_API_KEY }));
console.log("template=" + `${env.MY_API_KEY}`);
// The real value is still reachable deliberately…
console.log("unmask=" + unmask(env.MY_API_KEY));
// …a key that is not secret-bearing is untouched…
console.log("plain=" + env.PLAIN_VALUE);
// …and an already-wrapped value is not wrapped twice.
env.OTHER_TOKEN = new Secret("wrapped once");
console.log("double=" + unmask(env.OTHER_TOKEN));
"#,
    );
    let out = esrun().arg(&app).output().expect("spawn esrun");
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let s = stdout(&out);
    for expected in [
        "wrapped=true",
        "string=[redacted]",
        "json={\"k\":\"[redacted]\"}",
        "template=[redacted]",
        "unmask=secret_123",
        "plain=not a secret",
        "double=wrapped once",
    ] {
        assert!(s.contains(expected), "missing {expected:?} in:\n{s}");
    }
}

/// `env` is a string-to-string map — the only thing an OS environment can hold,
/// and the only thing a child process can receive. Assigning a non-string left
/// the raw value in place: `typeof env.PORT` came back "number", and passing the
/// object on as `new Command(cmd, { env })` then threw "must be a string" for a
/// value the program had every reason to believe it had set. Node and Deno both
/// coerce with string semantics, including rejecting a symbol.
#[test]
fn env_values_are_coerced_to_strings_on_assignment() {
    let app = write(
        "env-coercion.mjs",
        r#"
import { env, unmask, Secret } from "runtime:process";
const show = (k) => console.log(k + "=" + JSON.stringify(env[k]) + ":" + typeof env[k]);

env.NUM = 8080;      show("NUM");
env.BOOL = true;     show("BOOL");
env.NUL = null;      show("NUL");
env.UNDEF = undefined; show("UNDEF");
env.OBJ = { a: 1 };  show("OBJ");
env.STR = "plain";   show("STR");

// A write that bypasses the `set` trap must coerce too.
Object.defineProperty(env, "DEFINED", {
  value: 42, writable: true, enumerable: true, configurable: true,
});
show("DEFINED");

// A symbol has no string value to store; Node and Deno throw here.
try { env.SYM = Symbol("x"); console.log("sym=no throw"); }
catch (e) { console.log("sym=" + e.constructor.name); }

// Masking still applies, and wraps the *coerced* value rather than the raw one.
env.MY_API_KEY = 8080;
console.log("secret=" + String(env.MY_API_KEY));
console.log("secretWrapped=" + (env.MY_API_KEY instanceof Secret));
console.log("secretUnmasked=" + JSON.stringify(unmask(env.MY_API_KEY)));
"#,
    );
    let out = esrun().arg(&app).output().expect("spawn esrun");
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let s = stdout(&out);
    for expected in [
        "NUM=\"8080\":string",
        "BOOL=\"true\":string",
        "NUL=\"null\":string",
        "UNDEF=\"undefined\":string",
        "OBJ=\"[object Object]\":string",
        "STR=\"plain\":string",
        "DEFINED=\"42\":string",
        "sym=TypeError",
        "secret=[redacted]",
        "secretWrapped=true",
        "secretUnmasked=\"8080\"",
    ] {
        assert!(s.contains(expected), "missing {expected:?} in:\n{s}");
    }
}

/// The point of the coercion: a value assigned to `env` can be handed straight
/// to a child, which used to be impossible for anything but a string.
#[test]
fn a_coerced_env_value_reaches_a_child_process() {
    // The child is `esrun` itself rather than `sh -c echo`: what is under test
    // is that a coerced value survives the crossing, which is nothing to do
    // with shells, and Windows has no `sh` to spawn. The program path is
    // interpolated with `{:?}`, whose `Debug` for a string escapes the
    // backslashes a Windows path is full of — pasted with `{}` it would be a
    // JavaScript escape sequence instead of a path.
    let esrun_path = common::esrun_bin();
    let app = write(
        "env-coercion-child.mjs",
        &format!(
            r#"
import {{ env }} from "runtime:process";
import {{ Command }} from "runtime:system";
env.PORT = 8080;
const out = await new Command({esrun_path:?}, {{
  args: ["--allow-env", "-e=import {{ env }} from 'runtime:process'; console.log(`PORT=[${{env.PORT}}]`);"],
  env: {{ PORT: env.PORT }},
}}).output();
console.log(new TextDecoder().decode(out.stdout).trim());
"#
        ),
    );
    let out = esrun()
        .arg(format!("--allow-run={}", esrun_path.display()))
        .arg(&app)
        .output()
        .expect("spawn esrun");
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(
        stdout(&out).contains("PORT=[8080]"),
        "the child did not receive the coerced value:\n{}",
        stdout(&out)
    );
}

/// The process's own stdout, as bytes with no newline added — the thing a
/// progress display needs and `console.log` cannot be. Ungated for the reason
/// `console.log` is: writing to the stream this program was started with
/// reaches nothing it was not already handed, so it works under `--deny-all`.
#[test]
fn stdout_writes_exactly_what_it_was_given_under_deny_all() {
    let app = write(
        "process-stdout.mjs",
        r#"
import { stdout, stderr } from "runtime:process";
stdout.write("one");
stdout.write("|two|");
stdout.write(new TextEncoder().encode("three"));
// Piped, not a terminal — which is exactly what a program has to be able to
// ask before it starts redrawing a line.
stdout.write(`|tty=${stdout.isTTY}|cols=${stdout.columns}`);
stderr.write("on stderr");
"#,
    );
    let out = esrun()
        .arg("--deny-all")
        .arg(&app)
        .output()
        .expect("spawn esrun");
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "one|two|three|tty=false|cols=undefined");
    assert!(stderr(&out).contains("on stderr"), "{}", stderr(&out));
}

/// `environment()` (D192): `RUNTIME_ENV`, else `NODE_ENV`, else "production",
/// with an empty value counting as unset.
#[test]
fn environment_reads_runtime_env_then_node_env_then_defaults_to_production() {
    let app = write(
        "environment.mjs",
        "import { environment } from \"runtime:process\";\nconsole.log(environment());\n",
    );
    let run = |vars: &[(&str, &str)]| {
        let mut command = esrun();
        command.env_remove("RUNTIME_ENV").env_remove("NODE_ENV");
        for (k, v) in vars {
            command.env(k, v);
        }
        let out = command.arg(&app).output().unwrap();
        assert!(out.status.success(), "stderr: {}", stderr(&out));
        stdout(&out).trim().to_string()
    };
    assert_eq!(run(&[]), "production");
    assert_eq!(run(&[("NODE_ENV", "development")]), "development");
    assert_eq!(
        run(&[("RUNTIME_ENV", "staging"), ("NODE_ENV", "production")]),
        "staging"
    );
    assert_eq!(run(&[("RUNTIME_ENV", ""), ("NODE_ENV", "qa")]), "qa");
    // esrun gives a deployment nothing of its own: no default of its own either.
    assert_eq!(run(&[("RUNTIME_ENV", "")]), "production");
}

/// The two names are all `environment()` needs, and it needs them: it reads
/// through `env`, so the capability decides, as for any other variable.
#[test]
fn environment_is_gated_like_any_env_read() {
    let app = write(
        "environment_gate.mjs",
        "import { environment } from \"runtime:process\";\nconsole.log(environment());\n",
    );
    let out = Command::new(common::esrun_bin())
        .current_dir(common::tmpdir())
        .arg("--allow-env=RUNTIME_ENV,NODE_ENV")
        .env("RUNTIME_ENV", "staging")
        .arg(&app)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "staging");

    let out = Command::new(common::esrun_bin())
        .current_dir(common::tmpdir())
        .env("RUNTIME_ENV", "staging")
        .arg(&app)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("capability denied: Env"),
        "stderr: {}",
        stderr(&out)
    );
}

/// A variable spelled the way Windows spells `Path`: neither all upper nor all
/// lower, so every case-variant lookup below is a different spelling of it.
const MIXED: &str = "EsrunCaseVar";

/// `env` finds a variable as the platform names it (D195): on Windows a
/// lookup, write, delete or `in` in any case reaches the one variable, under
/// the spelling the OS gave it; elsewhere names are exact.
#[test]
fn env_names_follow_the_platform_s_case_rule() {
    let script = write(
        "env_case.js",
        r#"import { env } from "runtime:process";
const same = Object.keys(env).filter((k) => k.toUpperCase() === "ESRUNCASEVAR");
console.log(env.ESRUNCASEVAR, env.esruncasevar, "ESRUNCASEVAR" in env, same.join(","));
env.ESRUNCASEVAR = "w";
console.log(env.EsrunCaseVar);
delete env.esruncasevar;
console.log("EsrunCaseVar" in env);
"#,
    );
    let out = esrun().env(MIXED, "v").arg(&script).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let expected = if cfg!(windows) {
        "v v true EsrunCaseVar\nw\nfalse\n"
    } else {
        "undefined undefined false EsrunCaseVar\nv\ntrue\n"
    };
    assert_eq!(stdout(&out), expected);
}

/// `--allow-env=<names>` grants a variable as the platform names it (D195).
#[test]
fn an_allow_env_grant_names_a_variable_as_the_platform_does() {
    let script = write(
        "env_case_grant.js",
        "import { env } from \"runtime:process\";\nconsole.log(Object.keys(env).join(\",\"));\n",
    );
    let out = Command::new(common::esrun_bin())
        .current_dir(common::tmpdir())
        .arg("--allow-env=ESRUNCASEVAR")
        .arg(&script)
        .env(MIXED, "v")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let expected = if cfg!(windows) { MIXED } else { "" };
    assert_eq!(stdout(&out).trim(), expected);
}

/// `runtime:system`'s `env` over `inheritEnv` sets and removes the inherited
/// variable it names, as the platform names it (D195). The child is esrun.
#[test]
fn a_child_s_env_names_inherited_variables_as_the_platform_does() {
    let child = write(
        "env_case_child.js",
        "import { env } from \"runtime:process\";\n\
         console.log(Object.entries(env).filter(([k]) => k.toUpperCase() === \"ESRUNCASEVAR\").map(([k, v]) => `${k}=${v}`).join(\",\"));\n",
    );
    let parent = write(
        "env_case_parent.js",
        r#"import { env } from "runtime:process";
import { Command } from "runtime:system";
const run = async (changes) => {
  const out = await new Command(env.ESRUN_SELF, {
    args: ["--allow-env", env.ESRUN_CHILD],
    inheritEnv: true,
    env: changes,
  }).output();
  return new TextDecoder().decode(out.stdout).trim();
};
console.log(await run({ ESRUNCASEVAR: undefined }));
console.log(await run({ ESRUNCASEVAR: "w" }));
"#,
    );
    let out = Command::new(common::esrun_bin())
        .current_dir(common::tmpdir())
        .args(["--allow-env", "--allow-run"])
        .arg(&parent)
        .env(MIXED, "v")
        .env("ESRUN_SELF", common::esrun_bin())
        .env("ESRUN_CHILD", &child)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let expected = if cfg!(windows) {
        "\nEsrunCaseVar=w\n"
    } else {
        "EsrunCaseVar=v\nESRUNCASEVAR=w,EsrunCaseVar=v\n"
    };
    assert_eq!(stdout(&out), expected);
}

/// A NUL byte in an `--env-file` value is refused when the file is read,
/// naming the file and line and not the value (F18). It used to load, and fail
/// later at a child's spawn with a message about neither.
#[test]
fn a_nul_byte_in_an_env_file_is_refused_at_its_line() {
    let envf = write("nul-byte.env", "OK=1\nNUL=se\0cret\n");
    let app = write("nul-byte.mjs", PRINT_APP);
    let out = esrun()
        .arg(format!("--env-file={}", envf.display()))
        .arg(&app)
        .output()
        .unwrap();
    assert!(!out.status.success(), "stdout: {}", stdout(&out));
    let message = stderr(&out);
    assert!(
        message.contains("nul-byte.env:2") && message.contains("NUL byte"),
        "{message}"
    );
    assert!(
        !message.contains("cret"),
        "the value stays out of the error: {message}"
    );
}
