#!/usr/bin/env node
// Test-runner speed: wall time for each dedicated test runner to discover,
// load, run and report the same generated suite.
//
// The suite is generated rather than committed, from one template and four
// shapes, so the cases and assertions are identical and only the runner
// differs. Each runner reads the API its own users write: `bun:test` for Bun,
// `Deno.test` with `@std/assert` for Deno, `vitest` for Vitest — the
// third-party baseline — and `runtime:test` for `esdev test`. A runner timed
// through a compatibility layer (say, Bun or Deno reading `node:test`) would
// be measuring that layer, which is not what their users run.
//
// Node's built-in `node --test` is deliberately not measured: this compares
// the dedicated test runners a project adopts, not the runtime's own harness.
//
// Time is measured around the process, so it is what a user waits for: the
// runner's start-up, discovery, module loading, execution and reporting. The
// fixture's own work is a few arithmetic operations per case, which keeps the
// measurement about the runner rather than the code under test. Each runner
// keeps its shipped parallelism settings — Bun runs one process, Deno's
// default is sequential, esdev runs files in parallel at one process each,
// Vitest runs files in its worker pool — because "how fast is my suite" is the
// question being answered. The host's core count is recorded with the result,
// because that is what the parallel runners scale with.
//
// Every runner is warm: one discarded run per cell before timing, and Deno's
// one remote dependency is fetched into a DENO_DIR of the benchmark's own
// before anything is timed, then read with `--cached-only`, so no timed run
// touches the network or the user's caches. Children get a fixed, minimal
// environment, so a `CI` or colour setting in the caller's shell cannot change
// what a reporter does.
//
// Each cell is the median of REPS interleaved runs. The interquartile range is
// published beside it, and a cell whose IQR is more than TEST_RUNNER_NOISE of
// its median fails the run: a noisy publish is re-run, not published.
//
// Peak RSS is measured on the warm-up pass through maxrss.py, because a python
// start-up around a timed 18 ms run would distort the number. It is the
// runner process's own high-water mark, the same measure bench/run.sh uses;
// workers the runner forks are not added to it.
//
// Usage:
//   node bench/test-runner/run.mjs                 # human table
//   BENCH_JSON=1 node bench/test-runner/run.mjs    # for gen-bench-data.sh
//   REPS=25 node bench/test-runner/run.mjs         # timed runs per cell
//   ESDEV=... DENO=... BUN=... VITEST=...          # override the binaries
import { spawnSync } from "node:child_process";
import { accessSync, constants, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { availableParallelism, cpus, homedir, release } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, "..", "..");

// Four shapes, so start-up, per-test cost and per-file (process) cost separate:
// one test is dominated by the runner starting; 1000 tests in one file adds
// per-test cost; the same 1000 spread over 40 files adds discovery and the
// runner's file isolation.
export const SCENARIOS = [
  { id: "boot", files: 1, tests: 1, label: "1 file · 1 test" },
  { id: "one_file", files: 1, tests: 25, label: "1 file · 25 tests" },
  { id: "one_file_large", files: 1, tests: 1000, label: "1 file · 1000 tests" },
  { id: "many_files", files: 40, tests: 1000, label: "40 files · 1000 tests" },
];

const REPS = Number(process.env.REPS || 15);
const NOISE = Number(process.env.TEST_RUNNER_NOISE || 0.1);
const TIMEOUT_MS = Number(process.env.TEST_RUNNER_TIMEOUT_MS || 180000);
const FIXTURES = join(HERE, ".fixtures");
const MAXRSS = join(HERE, "maxrss.py");
const PYTHON = binary("python3");

// --- runners ----------------------------------------------------------------

function binary(name, fallbacks = []) {
  for (const candidate of [process.env[name.toUpperCase()], name, ...fallbacks]) {
    if (!candidate) continue;
    const probe = spawnSync(candidate, ["--version"], { stdio: "ignore" });
    if (probe.status === 0) return candidate;
  }
  return null;
}

function executable(candidate) {
  try {
    accessSync(candidate, constants.X_OK);
    return candidate;
  } catch {
    return null;
  }
}

// `parse` reads the runner's own summary, so a fast run that discovered no
// files (or skipped them) is rejected rather than published. Each returns the
// number of passing tests, or null when the output is not the expected shape.
//
// `dialect` is how the generated fixture spells a test for this runner: the
// import, the function that registers a test, and an equality assertion. The
// cases themselves are the same text for every runner.
export const RUNNERS = [
  {
    id: "bun",
    label: "bun test",
    command: () => binary("bun"),
    args: ["test"],
    dialect: {
      head: 'import { test, expect } from "bun:test";',
      test: "test",
      eq: (a, b) => `expect(${a}).toBe(${b});`,
    },
    parse(output) {
      const m = output.match(/Ran (\d+) tests? across/);
      const failed = output.match(/^\s*(\d+) fail$/m);
      if (failed && Number(failed[1]) > 0) return null;
      return m ? Number(m[1]) : null;
    },
  },
  {
    id: "deno",
    label: "deno test",
    command: () => binary("deno", [join(homedir(), ".deno", "bin", "deno")]),
    // `--cached-only`: the one remote import was fetched before timing, so a
    // timed run that would reach the network fails instead. `--no-check`:
    // `deno test` type-checks by default — here the TypeScript sources of
    // `@std/assert`, about 0.5 s on every run, cache or not — and the other
    // runners do not; a type-checker is not a test runner.
    args: ["test", "--quiet", "--cached-only", "--no-lock", "--no-check"],
    dialect: {
      head: 'import { assertEquals } from "jsr:@std/assert@1";',
      test: "Deno.test",
      eq: (a, b) => `assertEquals(${a}, ${b});`,
    },
    parse(output) {
      const all = [...output.matchAll(/(\d+) passed \| (\d+) failed/g)];
      if (!all.length || Number(all.at(-1)[2]) > 0) return null;
      return Number(all.at(-1)[1]);
    },
  },
  {
    id: "vitest",
    label: "vitest run",
    // Vitest is the third-party baseline, not a runtime, so it comes from this
    // package's dev dependencies rather than PATH. VITEST overrides it.
    command: () =>
      executable(process.env.VITEST || join(HERE, "..", "node_modules", ".bin", "vitest")),
    args: ["run"],
    dialect: {
      head: 'import { test, expect } from "vitest";',
      test: "test",
      eq: (a, b) => `expect(${a}).toBe(${b});`,
    },
    parse(output) {
      const m = output.match(/Tests\s+(\d+) passed/);
      if (/Tests\s+\d+ failed/.test(output)) return null;
      return m ? Number(m[1]) : null;
    },
  },
  {
    id: "esrun",
    label: "esdev test",
    command: () => executable(process.env.ESDEV || join(ROOT, "target", "release", "esdev")),
    args: ["test"],
    dialect: {
      head: 'import { test, expect } from "runtime:test";',
      test: "test",
      eq: (a, b) => `expect(${a}).toBe(${b});`,
    },
    parse(output) {
      // One "N passed, M failed" block per file; the run's total is their sum.
      let total = 0;
      for (const m of output.matchAll(/^\s*(\d+) passed, (\d+) failed$/gm)) {
        if (Number(m[2]) > 0) return null;
        total += Number(m[1]);
      }
      return total > 0 ? total : null;
    },
  },
];

// --- fixtures ---------------------------------------------------------------

// The same cases in every dialect, so the only difference is the import and the
// spelling of the assertion. The last test guards the count: if a runner
// skipped cases inside a file, it fails instead of producing a fast, wrong
// number.
export function fixtureSource(dialect, tests) {
  return `${dialect.head}

let seen = 0;
for (let i = 0; i < ${tests - 1}; i++) {
  ${dialect.test}(\`case \${i}\`, () => {
    const row = [i, i + 1, i + 2].map((n) => n * 3);
    ${dialect.eq("row.length", "3")}
    ${dialect.eq("row[2]", "(i + 2) * 3")}
    seen++;
  });
}
${dialect.test}("ran every case", () => {
  ${dialect.eq("seen", String(tests - 1))}
});
`;
}

// Writes one tree per scenario and runner under `root`; returns a map the
// measurement and the tests share, as `layout[scenario][runner]`.
export function writeFixtures(root = FIXTURES, runners = RUNNERS) {
  rmSync(root, { recursive: true, force: true });
  const layout = {};
  for (const scenario of SCENARIOS) {
    layout[scenario.id] = {};
    const perFile = scenario.tests / scenario.files;
    if (!Number.isInteger(perFile)) {
      throw new Error(`${scenario.id}: ${scenario.tests} tests do not split over ${scenario.files} files`);
    }
    for (const runner of runners) {
      const dir = join(root, scenario.id, runner.id);
      mkdirSync(dir, { recursive: true });
      // Deno gets no package.json: with one it resolves as an npm project,
      // which is not how a Deno suite is laid out.
      if (runner.id !== "deno") {
        writeFileSync(
          join(dir, "package.json"),
          JSON.stringify({ name: `bench-${scenario.id}-${runner.id}`, private: true, type: "module" }, null, 2) +
            "\n",
        );
      }
      for (let file = 0; file < scenario.files; file++) {
        const name = `case_${String(file + 1).padStart(2, "0")}.test.js`;
        writeFileSync(join(dir, name), fixtureSource(runner.dialect, perFile));
      }
      layout[scenario.id][runner.id] = dir;
    }
  }
  return layout;
}

// --- environment ------------------------------------------------------------

/// The fixed environment every runner gets. Only what a runner needs to find
/// itself and its caches is passed through; colour is off, and nothing that
/// makes a reporter behave differently (`CI`, `FORCE_COLOR`, a test runner's
/// own context variables) reaches it from the caller's shell.
export function childEnv(parent, denoDir) {
  const env = { NO_COLOR: "1" };
  for (const key of ["PATH", "HOME", "TMPDIR", "LANG", "USER"]) {
    if (parent[key] !== undefined) env[key] = parent[key];
  }
  if (denoDir) env.DENO_DIR = denoDir;
  return env;
}

/// Fetches Deno's one remote import into the benchmark's own DENO_DIR, so the
/// timed runs can require the cache. Returns an error message, or null.
function primeDeno(runner, layout, env) {
  const files = SCENARIOS.map((s) => join(layout[s.id].deno, "case_01.test.js"));
  const result = spawnSync(runner.bin, ["cache", "--no-lock", ...files], { env, encoding: "utf8" });
  return result.status === 0 ? null : `deno cache failed: ${(result.stderr || "").trim()}`;
}

// --- statistics -------------------------------------------------------------

/// Linear-interpolated quantile of sorted `values`.
function quantile(sorted, q) {
  const at = (sorted.length - 1) * q;
  const lo = Math.floor(at);
  const hi = Math.ceil(at);
  return sorted[lo] + (sorted[hi] - sorted[lo]) * (at - lo);
}

const round1 = (v) => Math.round(v * 10) / 10;

/// Median, quartiles and relative spread of one cell's samples. `spread` is
/// the interquartile range over the median: robust to the odd descheduled
/// run, which a standard deviation of a dozen 20 ms samples is not.
export function summarise(samples) {
  if (samples.length === 0) return null;
  const sorted = [...samples].sort((a, b) => a - b);
  const median = quantile(sorted, 0.5);
  const p25 = quantile(sorted, 0.25);
  const p75 = quantile(sorted, 0.75);
  return {
    median: round1(median),
    p25: round1(p25),
    p75: round1(p75),
    n: sorted.length,
    spread: median > 0 ? (p75 - p25) / median : 0,
  };
}

// --- host -------------------------------------------------------------------

/// Whether `dir` lives on a spinning disk — the same test bench/publish.sh
/// makes. Linux only; null where it cannot tell.
function rotational(dir) {
  const source = spawnSync("findmnt", ["-n", "-o", "SOURCE", "--target", dir], { encoding: "utf8" });
  const dev = (source.stdout || "").trim();
  if (!dev.startsWith("/dev/")) return null;
  const parent = spawnSync("lsblk", ["-n", "-o", "PKNAME", dev], { encoding: "utf8" });
  const name = (parent.stdout || "").trim().split("\n")[0] || dev.slice(5);
  try {
    return readFileSync(`/sys/block/${name}/queue/rotational`, "utf8").trim() === "1";
  } catch {
    return null;
  }
}

function host(dir) {
  return {
    cpu: cpus()[0]?.model?.trim() || null,
    cores: availableParallelism(),
    kernel: `${process.platform} ${release()}`,
    fixtures_on_rotational_disk: rotational(dir),
  };
}

// --- measurement ------------------------------------------------------------

/// The high-water mark `maxrss.py` writes to stderr, in KiB.
export function maxRssKb(output) {
  const m = output.match(/^MAXRSS_KB=(\d+)$/m);
  return m ? Number(m[1]) : null;
}

/// One run of one runner over one scenario. `withMemory` wraps it in
/// maxrss.py, which is only done on the warm-up pass so that no python
/// start-up lands inside a timed run. Returns `{ ms, rss }`, or `{ error }`.
export function runOne(runner, scenario, layout, env, withMemory = false) {
  const cwd = layout[scenario.id][runner.id];
  const wrapped = withMemory && PYTHON !== null;
  const bin = wrapped ? PYTHON : runner.bin;
  const args = wrapped ? [MAXRSS, runner.bin, ...runner.args] : runner.args;
  const started = performance.now();
  const result = spawnSync(bin, args, {
    cwd,
    env,
    encoding: "utf8",
    timeout: TIMEOUT_MS,
    maxBuffer: 16 * 1024 * 1024,
  });
  const ms = performance.now() - started;
  const output = `${result.stdout || ""}${result.stderr || ""}`.replace(/\x1b\[[0-9;]*m/g, "");
  const passed = runner.parse(output);
  if (result.status !== 0 || result.error || passed !== scenario.tests) {
    return {
      error: result.error?.message || `exit ${result.status}, ${passed ?? "?"} of ${scenario.tests} tests`,
    };
  }
  const kb = wrapped ? maxRssKb(output) : null;
  return { ms, rss: kb == null ? null : Math.round(kb / 1024) };
}

function shuffle(items) {
  const out = [...items];
  for (let i = out.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [out[i], out[j]] = [out[j], out[i]];
  }
  return out;
}

/// The runner's own version, as its `--version` prints it, so a published
/// number says what it measured.
function version(runner, env) {
  const probe = spawnSync(runner.bin, ["--version"], { encoding: "utf8", env });
  return (probe.stdout || "").trim().split("\n")[0] || null;
}

function main() {
  const strict = Boolean(process.env.BENCH_JSON);
  const all = RUNNERS.map((runner) => ({ ...runner, bin: runner.command() }));
  const missing = all.filter((runner) => !runner.bin).map((runner) => runner.label);
  // A published section replaces the previous one whole, so a runner missing
  // here would silently vanish from the site. Measuring for publication needs
  // all of them; a local look at the table can do with what is installed.
  if (strict && missing.length) {
    process.stderr.write(`test-runner: not found: ${missing.join(", ")}\n`);
    process.exit(1);
  }
  let runners = all.filter((runner) => runner.bin);
  if (runners.length === 0) {
    process.stderr.write("test-runner: no runner found (bun, deno, vitest, esdev)\n");
    process.exit(1);
  }
  const layout = writeFixtures(FIXTURES, runners);
  const env = childEnv(process.env, join(FIXTURES, ".deno"));
  const problems = [];

  const deno = runners.find((runner) => runner.id === "deno");
  if (deno) {
    const failed = primeDeno(deno, layout, env);
    if (failed) {
      problems.push(failed);
      runners = runners.filter((runner) => runner !== deno);
    }
  }

  const results = {};
  const spread = {};
  const memory = {};
  for (const scenario of SCENARIOS) {
    results[scenario.id] = {};
    spread[scenario.id] = {};
    memory[scenario.id] = {};
    const samples = Object.fromEntries(runners.map((runner) => [runner.id, []]));
    const failed = new Set();
    // One warm-up round, discarded: fills the page cache and the runners' own
    // caches, and is where peak RSS is read.
    for (const runner of shuffle(runners)) {
      const warm = runOne(runner, scenario, layout, env, true);
      if (warm.error) {
        failed.add(runner.id);
        problems.push(`${scenario.id}/${runner.id}: ${warm.error}`);
      } else if (warm.rss != null) {
        memory[scenario.id][runner.id] = warm.rss;
      }
    }
    for (let rep = 0; rep < REPS; rep++) {
      for (const runner of shuffle(runners)) {
        if (failed.has(runner.id)) continue;
        const run = runOne(runner, scenario, layout, env);
        if (run.error) {
          // A cell with any failed run is not published: the median of the
          // runs that happened to succeed is not the runner's speed.
          failed.add(runner.id);
          problems.push(`${scenario.id}/${runner.id}: ${run.error}`);
          continue;
        }
        samples[runner.id].push(run.ms);
      }
      process.stderr.write(`  ${scenario.id}: repetition ${rep + 1}/${REPS}\n`);
    }
    for (const runner of runners) {
      if (failed.has(runner.id)) continue;
      const cell = summarise(samples[runner.id]);
      results[scenario.id][runner.id] = cell.median;
      spread[scenario.id][runner.id] = { p25: cell.p25, p75: cell.p75, n: cell.n };
      if (cell.spread > NOISE) {
        problems.push(
          `${scenario.id}/${runner.id}: noisy — IQR is ${Math.round(cell.spread * 100)}% of the median (limit ${Math.round(NOISE * 100)}%)`,
        );
      }
    }
  }

  const where = host(FIXTURES);
  if (where.fixtures_on_rotational_disk) {
    problems.push(`${FIXTURES} is on a spinning disk — publish with bench/publish.sh`);
  }
  for (const problem of problems) process.stderr.write(`  ${problem}\n`);

  if (strict) {
    if (problems.length) {
      process.stderr.write("test-runner: not publishing — re-run on a quiet machine\n");
      process.exit(1);
    }
    console.log(
      JSON.stringify(
        {
          results_test_runner: results,
          results_test_runner_rss: memory,
          test_runner_spread: spread,
          test_runner_method: {
            commands: Object.fromEntries(runners.map((r) => [r.id, `${r.label}`])),
            apis: Object.fromEntries(runners.map((r) => [r.id, r.dialect.head])),
            versions: Object.fromEntries(runners.map((r) => [r.id, version(r, env)])),
            scenarios: Object.fromEntries(
              SCENARIOS.map((s) => [s.id, { files: s.files, tests: s.tests }]),
            ),
            host: where,
            reps: REPS,
            aggregate: "median",
            spread: "test_runner_spread holds each cell's quartiles",
            noise_limit: NOISE,
            warm: "one discarded run per cell; Deno's dependency cached before timing",
            parallelism: "each runner's shipped defaults",
            output: "discarded (stdout and stderr are captured only to count tests)",
            memory:
              "peak RSS in MB of one runner process, read in KiB via getrusage on one warm-up run; workers or per-file test processes it spawns are not included",
          },
        },
        null,
        2,
      ),
    );
    return;
  }

  const width = 12;
  console.log(`Test runner speed — wall time, median of ${REPS}, lower is better`);
  console.log(`${"suite".padEnd(22)}${runners.map((r) => r.label.padStart(width)).join("")}`);
  for (const scenario of SCENARIOS) {
    const cells = runners.map((r) => {
      const v = results[scenario.id][r.id];
      return (v == null ? "n/a" : `${Math.round(v)} ms`).padStart(width);
    });
    console.log(`${scenario.label.padEnd(22)}${cells.join("")}`);
  }

  const measured = Object.values(memory).some((row) => Object.keys(row).length > 0);
  if (measured) {
    console.log("\nPeak RSS — runner process, MB, lower is better");
    console.log(`${"suite".padEnd(22)}${runners.map((r) => r.label.padStart(width)).join("")}`);
    for (const scenario of SCENARIOS) {
      const cells = runners.map((r) => {
        const v = memory[scenario.id][r.id];
        return (v == null ? "n/a" : `${v} MB`).padStart(width);
      });
      console.log(`${scenario.label.padEnd(22)}${cells.join("")}`);
    }
  } else {
    console.log("\npeak RSS: python3 not found — memory not measured");
  }
  console.log(`\nhost: ${where.cpu}, ${where.cores} cores`);
  console.log("fixtures: bench/test-runner/.fixtures (generated)");
  console.log("each runner uses its shipped parallelism; output is discarded");
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main();
}
