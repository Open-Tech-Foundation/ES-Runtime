//! `--trace-permissions` — what the run actually reached for, and the `esrun`
//! command line that would grant exactly that (DECISIONS.md D59).
//!
//! The gap this closes is the last-mile one D59 was written about, and D65 made
//! sharper: `esrun` now grants **nothing** by default, so a deployment that
//! names no capability does not run at all. That is the right failure, but it
//! still leaves a developer working out the flag set by trial and error — and
//! `esdev` grants everything, so the dev loop never surfaces it. Running the
//! program once under this prints the line to deploy with.
//!
//! What it observes is the capability check itself, in `engine`, which is the
//! only place that knows what a program *reached for* rather than what it was
//! given. Everything here is the other half: turning those observations into a
//! command line, which is a question about `esrun`'s flag grammar and belongs in
//! the binary a developer runs, not in the one that serves production.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use es_runtime_cli_common::{Capability, CapabilityObserver};

/// One capability, as this run used it.
#[derive(Default)]
struct Used {
    /// Held at least once when something asked for it.
    granted: bool,
    /// Refused at least once — the program wanted it and did not have it.
    denied: bool,
    /// What asked, by op name (`fs_read`, `process_env`) or `import` for the
    /// module loader. Ordered and deduplicated: the same op firing in a loop is
    /// one fact, not ten thousand.
    ops: BTreeSet<String>,
}

/// What the run was started with, for the printed line.
enum Source {
    /// A file, as it was named on the command line.
    File(String),
    /// `-e` code, which the line carries as `-e=<code>`.
    Eval(String),
}

/// Records every capability check and reports the grant line at the end.
pub struct PermissionTrace {
    /// Keyed by the flag name (`read`, `imports`, …) rather than the capability,
    /// because that is the vocabulary the report is written in and the one the
    /// user will type. Capabilities with no flag — the clock, entropy, timers —
    /// are dropped on the way in: no flag revokes them, so naming them in a
    /// report about flags would only suggest one does.
    used: Mutex<HashMap<&'static str, Used>>,
    /// The entry, for the printed line.
    source: Source,
    /// The program's own arguments, after the entry: the line has to pass them
    /// too, or it runs a different program than the one traced.
    args: Vec<String>,
    /// Reported already. The run has several ways to end and each of them says
    /// so, which is the point — but the report is printed once.
    reported: AtomicBool,
}

impl PermissionTrace {
    /// A trace for a run of the file `entry` with `args`.
    pub fn file(entry: String, args: Vec<String>) -> PermissionTrace {
        PermissionTrace::new(Source::File(entry), args)
    }

    /// A trace for a run of `-e` code with `args`.
    pub fn eval(code: String, args: Vec<String>) -> PermissionTrace {
        PermissionTrace::new(Source::Eval(code), args)
    }

    fn new(source: Source, args: Vec<String>) -> PermissionTrace {
        PermissionTrace {
            used: Mutex::new(HashMap::new()),
            source,
            args,
            reported: AtomicBool::new(false),
        }
    }

    /// The report, as text. Separate from printing it so a test can read it.
    fn report(&self) -> String {
        let used = self.used.lock().unwrap_or_else(|e| e.into_inner());

        // Fixed order — the one `Capability::HOST_FACING` is written in — so two
        // runs of the same program produce the same report, and a diff between
        // two programs is about the programs.
        let rows: Vec<(&'static str, &Used)> = Capability::HOST_FACING
            .iter()
            .filter_map(|capability| capability.flag_name())
            .filter_map(|name| used.get(name).map(|entry| (name, entry)))
            .collect();

        let mut out = String::from("\nesdev: the permissions this run used\n\n");
        if rows.is_empty() {
            out.push_str("  none — it reached past the isolate for nothing at all\n");
        }
        for (name, entry) in &rows {
            let ops: Vec<&str> = entry.ops.iter().map(String::as_str).collect();
            let status = if entry.denied && !entry.granted {
                "  (denied — the program asked and was refused)"
            } else if entry.denied {
                "  (also denied somewhere — a worker's grants are set at the spawn)"
            } else {
                ""
            };
            out.push_str(&format!("  {name:<9} {}{status}\n", ops.join(", ")));
        }

        // The line to deploy with lists what was **granted and used**. A denied
        // capability is deliberately left out: the program asked for it and was
        // refused, and whether that was the right answer is the developer's
        // call, not a trace's.
        let mut line: Vec<String> = rows
            .iter()
            .filter(|(_, entry)| entry.granted)
            .map(|(name, _)| format!("--allow-{name}"))
            .collect();
        // No `--deny-all`: esrun grants nothing to begin with (D65), so the
        // grants *are* the line. A trace that printed the flag anyway would be
        // teaching the habit of writing a no-op.
        // esrun loads JavaScript only: a TypeScript or JSX entry is what esdev
        // strips as it loads, and what esrun runs is the bundle `esdev build`
        // writes from it. Naming the source would print a line that fails.
        // The source entry is the one word left unquoted when it is not
        // runnable, so the placeholder reads as one.
        let mut source_entry = None;
        match &self.source {
            Source::Eval(code) => line.push(shell_word(&format!("-e={code}"))),
            Source::File(entry)
                if [".js", ".mjs", ".cjs"]
                    .iter()
                    .any(|ext| entry.ends_with(ext)) =>
            {
                line.push(shell_word(entry));
            }
            Source::File(entry) => {
                line.push("<bundle>".to_string());
                source_entry = Some(entry);
            }
        }
        line.extend(self.args.iter().map(|arg| shell_word(arg)));
        out.push_str(&format!("\n  esrun {}\n", line.join(" ")));
        if let Some(entry) = source_entry {
            out.push_str(&format!(
                "\n  esrun runs JavaScript, not {entry}: `esdev build` it, and name the\n  \
                 bundle it writes (the target's `out` in esdev.json) in place of <bundle>.\n"
            ));
        }
        // The line above grants capabilities, not scopes: `--allow-env` means
        // every variable, `--allow-read` every path. Saying so here is what
        // keeps the line honest until scopes are traced too — and what that
        // work replaces, rather than contradicts.
        out.push_str(
            "\n  warning: this traces permissions, not scopes — `--allow-env` here means every\n  \
             variable, `--allow-read` every path. Narrow each grant by hand\n  \
             (`--allow-env=APP_NAME`, `--allow-read=./data`) before deploying.\n",
        );
        out
    }
}

/// `word` as the shell reads it back: left bare when every character means
/// itself, single-quoted otherwise. The quote inside is closed, escaped and
/// reopened (`'\''`) in a POSIX shell; PowerShell, Windows' shell, doubles it.
fn shell_word(word: &str) -> String {
    let bare = !word.is_empty()
        && word.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '-' | '_' | '.' | '/' | '=' | ':' | ',' | '@' | '+' | '%')
        });
    if bare {
        return word.to_string();
    }
    let quote = if cfg!(windows) { "''" } else { "'\\''" };
    format!("'{}'", word.replace('\'', quote))
}

impl CapabilityObserver for PermissionTrace {
    fn observed(&self, op: &str, capability: Capability, granted: bool) {
        // A capability with no flag cannot be denied and cannot be granted back,
        // so it is not part of the question being asked here.
        let Some(name) = capability.flag_name() else {
            return;
        };
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        let entry = used.entry(name).or_default();
        if granted {
            entry.granted = true;
        } else {
            entry.denied = true;
        }
        if !entry.ops.contains(op) {
            entry.ops.insert(op.to_string());
        }
    }

    fn run_finished(&self) {
        if self.reported.swap(true, Ordering::SeqCst) {
            return;
        }
        // stderr: this is a report about the run, not the run's output, so a
        // program being piped somewhere keeps its stdout to itself.
        eprint!("{}", self.report());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace() -> PermissionTrace {
        PermissionTrace::file("app.mjs".to_string(), Vec::new())
    }

    #[test]
    fn a_run_that_touched_nothing_gets_the_tightest_line() {
        let report = trace().report();
        assert!(
            report.contains("reached past the isolate for nothing"),
            "{report}"
        );
        assert!(report.contains("esrun app.mjs"), "{report}");
    }

    #[test]
    fn a_granted_capability_becomes_its_allow_flag() {
        let trace = trace();
        trace.observed("fs_read", Capability::FileRead, true);
        trace.observed("fetch", Capability::Net, true);
        let report = trace.report();
        assert!(
            report.contains("esrun --allow-read --allow-net app.mjs"),
            "{report}"
        );
    }

    #[test]
    fn the_flags_are_ordered_the_same_way_every_run() {
        let trace = trace();
        // Observed in the reverse of the order they are reported in.
        trace.observed("http_serve", Capability::NetListen, true);
        trace.observed("fetch", Capability::Net, true);
        trace.observed("import", Capability::FileSystem, true);
        trace.observed("fs_read", Capability::FileRead, true);
        let report = trace.report();
        assert!(
            report.contains("--allow-read --allow-imports --allow-net --allow-listen"),
            "{report}"
        );
    }

    #[test]
    fn a_denied_capability_is_named_but_not_granted() {
        let trace = trace();
        trace.observed("fs_read", Capability::FileRead, true);
        trace.observed("system_spawn", Capability::Run, false);
        let report = trace.report();
        assert!(report.contains("run       system_spawn"), "{report}");
        assert!(report.contains("asked and was refused"), "{report}");
        // The deploy line grants what worked, never what was refused: whether a
        // refusal was correct is not a trace's call.
        assert!(report.contains("esrun --allow-read app.mjs"), "{report}");
    }

    #[test]
    fn an_op_firing_in_a_loop_is_one_fact() {
        let trace = trace();
        for _ in 0..1000 {
            trace.observed("fs_read", Capability::FileRead, true);
        }
        trace.observed("fs_stat", Capability::FileRead, true);
        let report = trace.report();
        assert!(report.contains("read      fs_read, fs_stat"), "{report}");
    }

    #[test]
    fn capabilities_no_flag_can_revoke_are_left_out() {
        let trace = trace();
        // Nothing revokes the clock, so a report about flags must not imply one
        // does.
        trace.observed("now", Capability::Clock, true);
        let report = trace.report();
        assert!(report.contains("nothing at all"), "{report}");
    }

    /// The grant line is capabilities, never scopes — so every report carries
    /// the warning saying so, with what narrowing looks like. When scopes are
    /// traced too, it is this paragraph that goes away.
    #[test]
    fn every_report_warns_it_traces_permissions_not_scopes() {
        for report in [trace().report(), {
            let trace = trace();
            trace.observed("fs_read", Capability::FileRead, true);
            trace.report()
        }] {
            assert!(
                report.contains("traces permissions, not scopes"),
                "{report}"
            );
            assert!(report.contains("--allow-env=APP_NAME"), "{report}");
            assert!(report.contains("--allow-read=./data"), "{report}");
        }
    }

    /// esrun loads JavaScript only, so a TypeScript or JSX entry is never put
    /// on the line as if it would run: the line names the bundle to build.
    #[test]
    fn a_source_entry_is_replaced_by_the_bundle_it_builds_to() {
        for entry in ["src/server.ts", "app.tsx", "app.jsx", "app.mts"] {
            let trace = PermissionTrace::file(entry.to_string(), Vec::new());
            trace.observed("http_serve", Capability::NetListen, true);
            let report = trace.report();
            assert!(
                report.contains("esrun --allow-listen <bundle>\n"),
                "{report}"
            );
            assert!(
                report.contains(&format!("not {entry}: `esdev build` it")),
                "{report}"
            );
        }
        for entry in ["app.js", "app.mjs", "app.cjs"] {
            let report = PermissionTrace::file(entry.to_string(), Vec::new()).report();
            assert!(report.contains(&format!("esrun {entry}\n")), "{report}");
            assert!(!report.contains("<bundle>"), "{report}");
        }
    }

    /// The line runs the program that was traced: its arguments come along,
    /// and a word the shell would split or expand is quoted.
    #[test]
    fn the_line_carries_the_arguments_and_quotes_what_a_shell_would_split() {
        let trace = PermissionTrace::file(
            "my app.mjs".to_string(),
            vec![
                "build".into(),
                "--out=dist".into(),
                "it's $HOME".into(),
                String::new(),
            ],
        );
        trace.observed("process_env", Capability::Env, true);
        let report = trace.report();
        let quoted = if cfg!(windows) {
            "'it''s $HOME'"
        } else {
            "'it'\\''s $HOME'"
        };
        assert!(
            report.contains(&format!(
                "esrun --allow-env 'my app.mjs' build --out=dist {quoted} ''\n"
            )),
            "{report}"
        );
    }

    /// `-e` code is put on the line itself, quoted, rather than a placeholder
    /// that esrun would try to compile.
    #[test]
    fn eval_code_is_on_the_line() {
        let trace = PermissionTrace::eval("console.log(1)".to_string(), vec!["x".into()]);
        let report = trace.report();
        assert!(report.contains("esrun '-e=console.log(1)' x\n"), "{report}");
        assert!(
            !report.contains("<code>") && !report.contains("<bundle>"),
            "{report}"
        );
    }

    /// A source entry still gets the placeholder for its bundle — unquoted, so
    /// it reads as one — and the arguments after it.
    #[test]
    fn a_source_entry_keeps_its_arguments_after_the_bundle() {
        let trace = PermissionTrace::file("src/app.ts".to_string(), vec!["serve".into()]);
        let report = trace.report();
        assert!(report.contains("esrun <bundle> serve\n"), "{report}");
    }

    #[test]
    fn the_report_is_printed_once_however_the_run_ended() {
        let trace = trace();
        trace.run_finished();
        trace.run_finished();
        assert!(
            trace.reported.load(Ordering::SeqCst),
            "the first report must latch"
        );
    }
}
