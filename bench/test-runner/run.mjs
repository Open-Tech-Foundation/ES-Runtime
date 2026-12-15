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
// Memory is measured on MEM_REPS passes of its own, never on a timed one,
// because the wrapper's start-up would distort an 18 ms run. Each pass runs
// in a cgroup of its own (`systemd-run --user --scope`) through memory.py,
// which reports the cgroup's peak — the whole process tree, so a runner that
// isolates files in processes or workers shows everything it occupies — and
// the largest single process, the measure bench/run.sh uses. Both are the
// median of the passes.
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
//
// The 40-file shape is run twice: with each runner's shipped parallelism —
// what a user waits for — and `serial`, one file at a time, which takes the
// scheduler and the core count out and leaves what a file costs each runner.
export const SCENARIOS = [
  { id: "boot", files: 1, tests: 1, label: "1 file · 1 test" },
  { id: "one_file", files: 1, tests: 25, label: "1 file · 25 tests" },
  { id: "one_file_large", files: 1, tests: 1000, label: "1 file · 1000 tests" },
  { id: "many_files", files: 40, tests: 1000, label: "40 files · 1000 tests" },
  {
    id: "many_files_serial",
    files: 40,
    tests: 1000,
    serial: true,
    label: "40 files · one at a time",
  },
  // Closer to a real suite: TypeScript test files, each in a `describe` with a
  // `beforeEach`, importing a 200-module TypeScript graph — the module loading
  // and type stripping a runner does for every file it isolates.
  {
    id: "ts_graph",
    files: 40,
    tests: 1000,
    ts: true,
    bdd: true,
    graph: 200,
    label: "40 .ts files · 200-module graph",
  },
  // Every case is an async function, so what the runner does to await one is
  // in the number. Only resolved promises are awaited: a timer would measure
  // each runtime's timer clamping, not its test runner.
  { id: "async_tests", files: 1, tests: 1000, async: true, label: "1 file · 1000 async tests" },
];

/// The name of a scenario's `index`th test file (from 0).
export function testFileName(scenario, index) {
  return `case_${String(index + 1).padStart(2, "0")}.test.${scenario.ts ? "ts" : "js"}`;
}

const REPS = Number(process.env.REPS || 15);
const NOISE = Number(process.env.TEST_RUNNER_NOISE || 0.1);
const TIMEOUT_MS = Number(process.env.TEST_RUNNER_TIMEOUT_MS || 180000);
const FIXTURES = join(HERE, ".fixtures");
const MEM_REPS = Number(process.env.MEM_REPS || 5);
const MEMORY = join(HERE, "memory.py");
const PYTHON = binary("python3");
const SYSTEMD_RUN = binary("systemd-run");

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
    // Bun runs every file in one process unless `--parallel` is passed.
    serial: [],
    parallelism: "one process, files one after another (--parallel is opt-in)",
    // From `bun test --help`: files share one global object and module
    // registry unless `--isolate` is passed, so a module graph that every file
    // imports is loaded once, not once per file.
    isolation: "none by default: files share one global and module registry (--isolate is opt-in)",
    dialect: {
      head: 'import { test, expect } from "bun:test";',
      bddHead: 'import { describe, test, expect, beforeEach } from "bun:test";',
      bddTest: "test",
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
    // `deno test` runs files one at a time unless `--parallel` is passed.
    serial: [],
    parallelism: "files one at a time (--parallel is opt-in)",
    // `deno test --help` documents no file-isolation setting; nothing is
    // claimed rather than something guessed.
    isolation: null,
    dialect: {
      head: 'import { assertEquals } from "jsr:@std/assert@1";',
      // `describe` in Deno is `@std/testing/bdd`, its tests are `it`.
      bddHead:
        'import { describe, it, beforeEach } from "jsr:@std/testing@1/bdd";\nimport { assertEquals } from "jsr:@std/assert@1";',
      bddTest: "it",
      test: "Deno.test",
      eq: (a, b) => `assertEquals(${a}, ${b});`,
    },
    parse(output) {
      // A `describe` is one Deno test whose `it`s are steps, so a summary with
      // steps counts the steps.
      const all = [...output.matchAll(/(\d+) passed(?: \((\d+) steps?\))? \| (\d+) failed/g)];
      if (!all.length || Number(all.at(-1)[3]) > 0) return null;
      const last = all.at(-1);
      return Number(last[2] ?? last[1]);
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
    serial: ["--no-file-parallelism"],
    parallelism: "files in parallel in a worker pool",
    isolation: "each file isolated (isolate: true by default), forks pool",
    dialect: {
      head: 'import { test, expect } from "vitest";',
      bddHead: 'import { describe, test, expect, beforeEach } from "vitest";',
      bddTest: "test",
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
    serial: ["--jobs=1"],
    parallelism: "files in parallel, one process each, up to min(cores, 8)",
    isolation: "each file in its own process",
    dialect: {
      head: 'import { test, expect } from "runtime:test";',
      bddHead: 'import { describe, test, expect, beforeEach } from "runtime:test";',
      bddTest: "test",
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
export function fixtureSource(dialect, tests, scenario = {}) {
  const t = scenario.bdd ? dialect.bddTest : dialect.test;
  const body = scenario.async ? "async () =>" : "() =>";
  const wait = scenario.async ? "\n    await null;\n    await Promise.resolve(i);" : "";
  const typed = (name) => (scenario.ts ? `${name}: number` : name);
  const lines = [scenario.bdd ? dialect.bddHead : dialect.head];
  if (scenario.graph) lines.push('import { f as graph } from "./src/m_000.ts";');
  lines.push("", `let seen${scenario.ts ? ": number" : ""} = 0;`);
  // With a graph, each case also checks a value computed by every module in
  // it, so a runner cannot leave the graph unloaded.
  const graphCheck = scenario.graph ? `\n    ${dialect.eq("graph({ n: i })", `${scenario.graph} * i`)}` : "";
  const cases = `for (let i = 0; i < ${tests - 1}; i++) {
  ${t}(\`case \${i}\`, ${body} {${wait}
    const row = [i, i + 1, i + 2].map((${typed("n")}) => n * ${scenario.bdd ? "base" : "3"});
    ${dialect.eq("row.length", "3")}
    ${dialect.eq("row[2]", "(i + 2) * 3")}${graphCheck}
    seen++;
  });
}
${t}("ran every case", () => {
  ${dialect.eq("seen", String(tests - 1))}
});`;
  if (scenario.bdd) {
    const indented = cases.replace(/^(?=.)/gm, "  ");
    lines.push(
      `describe("suite", () => {
  let base${scenario.ts ? ": number" : ""} = 0;
  beforeEach(() => {
    base = 3;
  });
${indented}
});`,
    );
  } else {
    lines.push(cases);
  }
  return `${lines.join("\n")}\n`;
}

/// The modules of a generated TypeScript graph: a binary tree of `size`
/// modules, `m_000.ts` its root, each exporting `f` that adds its children's
/// `f` to `row.n` — so the root returns `size * row.n`, and every module must
/// have been loaded and run for that to hold. A shared `types.ts` gives each
/// module types to strip.
export function graphModules(size) {
  const name = (k) => `m_${String(k).padStart(3, "0")}.ts`;
  const files = {
    "types.ts": `export interface Row {
  n: number;
}

export type Weighted<T extends Row> = { item: T; weight: number };
`,
  };
  for (let k = 0; k < size; k++) {
    const children = [2 * k + 1, 2 * k + 2].filter((c) => c < size);
    const imports = children.map((c, j) => `import { f as c${j} } from "./${name(c)}";`).join("\n");
    const sum = children.map((_, j) => ` + c${j}(row)`).join("");
    files[name(k)] = `import type { Row, Weighted } from "./types.ts";
${imports}

export const weight: Weighted<Row> = { item: { n: ${k} }, weight: ${k % 7} };

export function f(row: Row): number {
  return row.n${sum};
}
`;
  }
  return files;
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
    const graph = scenario.graph ? graphModules(scenario.graph) : null;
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
      if (graph) {
        mkdirSync(join(dir, "src"));
        for (const [file, source] of Object.entries(graph)) writeFileSync(join(dir, "src", file), source);
      }
      for (let file = 0; file < scenario.files; file++) {
        writeFileSync(join(dir, testFileName(scenario, file)), fixtureSource(runner.dialect, perFile, scenario));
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
  const files = SCENARIOS.map((s) => join(layout[s.id].deno, testFileName(s, 0)));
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

/// The arguments `runner` gets for `scenario`: its own, plus the flags that
/// make it run one file at a time on a `serial` shape.
export function argsFor(runner, scenario) {
  return scenario.serial ? [...runner.args, ...runner.serial] : runner.args;
}

/// What memory.py writes to stderr, in KiB: `tree` is the cgroup's peak for
/// the whole process tree, `largest` the biggest single process. Either is
/// null when it was not reported.
export function memoryKb(output) {
  const tree = output.match(/^TREE_KB=(\d+)$/m);
  const largest = output.match(/^MAXRSS_KB=(\d+)$/m);
  return { tree: tree ? Number(tree[1]) : null, largest: largest ? Number(largest[1]) : null };
}

/// How a memory pass is started: memory.py inside a scope of its own, so the
/// cgroup's peak is this run's alone. Without systemd-run only the largest
/// process can be read; without python3, nothing.
export function memoryWrapper(python = PYTHON, systemdRun = SYSTEMD_RUN) {
  if (!python) return null;
  if (!systemdRun) return [python, MEMORY];
  return [systemdRun, "--user", "--scope", "--quiet", "--", python, MEMORY];
}

/// One run of one runner over one scenario. `wrapper`, given on memory passes
/// only, is the command prefix from memoryWrapper. Returns `{ ms, tree,
/// largest }` with memory in MB (null when not measured), or `{ error }`.
export function runOne(runner, scenario, layout, env, wrapper = null) {
  const cwd = layout[scenario.id][runner.id];
  const own = argsFor(runner, scenario);
  const command = wrapper ? [...wrapper, runner.bin, ...own] : [runner.bin, ...own];
  const started = performance.now();
  const result = spawnSync(command[0], command.slice(1), {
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
  const kb = wrapper ? memoryKb(output) : { tree: null, largest: null };
  const mb = (v) => (v == null ? null : Math.round(v / 1024));
  return { ms, tree: mb(kb.tree), largest: mb(kb.largest) };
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
  // systemd-run reaches the user's service manager through these; they are
  // passed on memory passes only, and change nothing a reporter does.
  const memoryEnv = { ...env };
  for (const key of ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"]) {
    if (process.env[key] !== undefined) memoryEnv[key] = process.env[key];
  }
  const wrapper = memoryWrapper();
  const problems = [];
  if (!wrapper) problems.push("memory not measured: python3 not found");
  else if (wrapper[0] !== SYSTEMD_RUN) {
    problems.push("whole-tree memory not measured: systemd-run not found (needs cgroup v2)");
  }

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
  const largest = {};
  for (const scenario of SCENARIOS) {
    results[scenario.id] = {};
    spread[scenario.id] = {};
    memory[scenario.id] = {};
    largest[scenario.id] = {};
    const samples = Object.fromEntries(runners.map((runner) => [runner.id, []]));
    const failed = new Set();
    // One warm-up round, discarded: fills the page cache and the runners' own
    // caches.
    for (const runner of shuffle(runners)) {
      const warm = runOne(runner, scenario, layout, env);
      if (warm.error) {
        failed.add(runner.id);
        problems.push(`${scenario.id}/${runner.id}: ${warm.error}`);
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
    // Memory passes, after the timed ones and interleaved the same way.
    const trees = Object.fromEntries(runners.map((runner) => [runner.id, []]));
    const largests = Object.fromEntries(runners.map((runner) => [runner.id, []]));
    for (let rep = 0; wrapper && rep < MEM_REPS; rep++) {
      for (const runner of shuffle(runners)) {
        if (failed.has(runner.id)) continue;
        const run = runOne(runner, scenario, layout, memoryEnv, wrapper);
        if (run.error) {
          failed.add(runner.id);
          problems.push(`${scenario.id}/${runner.id}: memory pass: ${run.error}`);
          continue;
        }
        if (run.tree != null) trees[runner.id].push(run.tree);
        if (run.largest != null) largests[runner.id].push(run.largest);
      }
    }
    for (const runner of runners) {
      if (failed.has(runner.id)) continue;
      const tree = summarise(trees[runner.id]);
      const big = summarise(largests[runner.id]);
      if (tree) memory[scenario.id][runner.id] = Math.round(tree.median);
      if (big) largest[scenario.id][runner.id] = Math.round(big.median);
      if (wrapper?.[0] === SYSTEMD_RUN && !tree) {
        problems.push(`${scenario.id}/${runner.id}: the scope reported no memory.peak (cgroup v2 needed)`);
      }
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
          results_test_runner_rss_largest: largest,
          test_runner_spread: spread,
          test_runner_method: {
            commands: Object.fromEntries(runners.map((r) => [r.id, `${r.label}`])),
            apis: Object.fromEntries(runners.map((r) => [r.id, r.dialect.head])),
            versions: Object.fromEntries(runners.map((r) => [r.id, version(r, env)])),
            scenarios: Object.fromEntries(
              SCENARIOS.map((s) => [
                s.id,
                { label: s.label, files: s.files, tests: s.tests, serial: Boolean(s.serial) },
              ]),
            ),
            serial_flags: Object.fromEntries(runners.map((r) => [r.id, r.serial.join(" ")])),
            host: where,
            reps: REPS,
            aggregate: "median",
            spread: "test_runner_spread holds each cell's quartiles",
            noise_limit: NOISE,
            warm: "one discarded run per cell; Deno's dependency cached before timing",
            parallelism: Object.fromEntries(runners.map((r) => [r.id, r.parallelism])),
            isolation: Object.fromEntries(runners.map((r) => [r.id, r.isolation])),
            output: "discarded (stdout and stderr are captured only to count tests)",
            memory: `MB, median of ${MEM_REPS} untimed passes, each in a cgroup of its own: results_test_runner_rss is the cgroup's memory.peak (the whole process tree, workers and per-file processes included, shared pages once; page cache an earlier run brought in is not counted), results_test_runner_rss_largest the largest single process (getrusage ru_maxrss)`,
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
  console.log(`${"suite".padEnd(32)}${runners.map((r) => r.label.padStart(width)).join("")}`);
  for (const scenario of SCENARIOS) {
    const cells = runners.map((r) => {
      const v = results[scenario.id][r.id];
      return (v == null ? "n/a" : `${Math.round(v)} ms`).padStart(width);
    });
    console.log(`${scenario.label.padEnd(32)}${cells.join("")}`);
  }

  for (const [title, table] of [
    ["Peak memory — whole process tree, MB, lower is better", memory],
    ["Peak RSS — largest single process, MB", largest],
  ]) {
    if (!Object.values(table).some((row) => Object.keys(row).length > 0)) continue;
    console.log(`\n${title}`);
    console.log(`${"suite".padEnd(32)}${runners.map((r) => r.label.padStart(width)).join("")}`);
    for (const scenario of SCENARIOS) {
      const cells = runners.map((r) => {
        const v = table[scenario.id][r.id];
        return (v == null ? "n/a" : `${v} MB`).padStart(width);
      });
      console.log(`${scenario.label.padEnd(32)}${cells.join("")}`);
    }
  }
  console.log(`\nhost: ${where.cpu}, ${where.cores} cores`);
  console.log("fixtures: bench/test-runner/.fixtures (generated)");
  console.log("each runner uses its shipped parallelism, except the one-at-a-time row; output is discarded");
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main();
}
