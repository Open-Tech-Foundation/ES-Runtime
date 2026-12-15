# Test-runner DX, observed

The benchmark measures wall time. This file records the part a timer cannot:
what a developer sees when a test fails, and which controls each runner
offers. It is an observation, not generated data — re-check it when a runner
has a major release.

Observed 2026-12-12 against Bun `1.4.5`, Deno `2.9.7` and Vitest `5.1.2`,
with esdev built from the tree that adds the source-line frame below, using
the same one-pass/one-failure suite the benchmark's fixtures are shaped from.

## Failure output

Bun, Deno and Vitest each show the failing source line, mark the column, and
print a structural diff of two values that differ deeply:

| Runner | What a failure shows |
| --- | --- |
| `bun test` | source excerpt with a caret, coloured diff, per-test milliseconds |
| `deno test` | per-test line with milliseconds, source excerpt, coloured diff |
| `vitest run` | per-test milliseconds, source excerpt with context, coloured diff, timing split into transform/import/tests/worker |
| `esdev test` | file name, failing test name, a one-line `expected …, got …`, the stack, and now the source line with `>` and a caret |

So the remaining gap is not location but **shape**: an esdev deep-equality
failure prints both records as JSON on one line, however large they are. The
other three print the changed paths and their unchanged neighbours.

## Controls

All four ship watch mode, name filtering, sharding, coverage, bail and snapshot
updating. Beyond that:

- **Bun** adds `--timings`/`--update-timings` for CI balancing,
  `--rerun-each`, `--retry`, `--only-failures` and `--changed`.
- **Deno** adds `--doc`, `--sanitize-ops`, `--sanitize-resources`,
  `--parallel`, `--filter` and `--fail-fast`.
- **Vitest** adds `--lastFailed`, `--sinceLastRun`, a browser UI, browser mode
  and `--typecheck`.
- **esdev** has the broadest surface of the four: process-per-file with
  `--isolation=none`, `--jobs`, `--shard`, `--randomize`/`--seed`,
  `--changed`/`--related`, `--repeats`, `--detect-async-leaks`, `--typecheck`,
  `--dom`, `--browser` over WebDriver BiDi, tags, `--deny-all` to rehearse the
  production grant, human/json/junit/tap/dots reporters, file and inline
  snapshots, mocks and a fake clock.

## Where to improve esdev, in order

1. **Structural diff for deep equality.** Keep `error.message` as it is —
   tests assert on it — and render the diff in the reporter, from the actual
   and expected values the assertion already compared. This is the one place
   the other three are visibly ahead.
2. **Per-test durations in the human reporter.** `Case::duration_ms` is
   already carried into `FileResult`; only the human line omits it.
3. **Put the user frame first.** The stack currently starts with
   `at assertEquals (runtime:test:…)` and buries the file's own line. Keep the
   harness frames, but below the frame that matters.
4. **`--last-failed` outside watch.** Watch has `f`; a one-shot run has no
   equivalent, while Vitest ships `--lastFailed`.
5. **A `node:test` shim, only if migration friction is real.** Two of the
   three other runners here read it, while `runtime:test` is Vitest/Jest-shaped
   by design and a good second API is a cost. Measure how many target projects
   actually use `node:test` before adding one.

The speed table and these notes answer different questions. A runner can win
the wall clock and still be slower to diagnose; keep both visible.
