// Gate between a benchmark run and the site's data module.
//
// bench/gen-bench-data.sh writes website/src/benchmarks.js from real runs, so
// the numbers are never typed by hand. That only holds if a run that went wrong
// is *rejected* — otherwise a suite that half-failed writes a module full of
// nulls, every chart quietly renders "n/a", and the fix is a human editing the
// file back. This checks the generated JSON against what the site actually
// reads, and fails the generation instead.
//
// Usage: node bench/validate-bench-data.mjs <candidate.json> [website-dir]
import { readFileSync } from "node:fs";
import { join } from "node:path";

const [, , candidatePath, siteDir = new URL("../website", import.meta.url).pathname] =
  process.argv;

if (!candidatePath) {
  console.error("usage: validate-bench-data.mjs <candidate.json> [website-dir]");
  process.exit(2);
}

const data = JSON.parse(readFileSync(candidatePath, "utf8"));
const errors = [];
const warnings = [];
const APP_NOISE_LIMIT_PCT = 10;

// --- what the site asks for -------------------------------------------------

// The run publishes its own row catalogue (label, unit, group, where it is
// shown); the benchmarks page names groups and lets the data fill them in. So
// the two have to agree in both directions, and this checks both:
//
//   * every group the page charts must exist in the run, or the section renders
//     empty and nobody notices until someone looks at the page;
//   * every row the run publishes must reach the page, because a measurement
//     taken and then shown nowhere is a result quietly dropped. The home page is
//     a shop window and shows a subset; the benchmarks page shows everything.
const catalogue = data.rows || {};
const groups = data.groups || [];
if (Object.keys(catalogue).length === 0) {
  errors.push("`rows` is missing — the run published no row catalogue for the site to render");
}

const mdxPath = join(siteDir, "app/docs/benchmarks/page.mdx");
const mdx = readFileSync(mdxPath, "utf8");

const charted = new Set();
for (const [, attr, value] of mdx.matchAll(/<BenchChart[^>]*?\b(group|rows)="([^"]+)"/g)) {
  for (const name of value.trim().split(/\s+/)) {
    if (attr === "rows") {
      charted.add(name);
      continue;
    }
    const g = groups.find((x) => x.id === name);
    if (!g) {
      errors.push(`the benchmarks page charts group "${name}", which the run does not define`);
      continue;
    }
    for (const key of g.rows) charted.add(key);
  }
}

if (charted.size === 0) {
  errors.push(`no <BenchChart group="..."> found in ${mdxPath} — did the page change shape?`);
}

for (const key of charted) {
  if (!(key in catalogue)) {
    errors.push(`the benchmarks page charts "${key}", which is not a row the run defines`);
  }
}
for (const [key, meta] of Object.entries(catalogue)) {
  if (meta.display !== "hidden" && !charted.has(key)) {
    errors.push(
      `row "${key}" is measured and marked display="${meta.display}" but no chart on the ` +
        `benchmarks page reaches it — add its group to the page, or mark the row hidden`,
    );
  }
}

const wanted = [...charted];

const runtimes = Object.keys(data.runtimes || {});
if (runtimes.length === 0) errors.push("runtimes is empty — no runtime was detected");

// The numbers must come from the build being shipped, not an older one.
//
// This is not hypothetical. v0.12, v0.13, v0.14 and v0.15 all published the same
// data — identical to the digit, down to `http` at 92.2ms — because it was never
// regenerated. `runtimes.esrun` said "esrun 0.9.0" on all four, so the site
// carried numbers from seven minor versions earlier while claiming to describe
// the current release, and the only clue was a version string nothing compared.
const cargoToml = readFileSync(join(siteDir, "../Cargo.toml"), "utf8");
const workspaceVersion = cargoToml.match(/^version = "([^"]+)"/m)?.[1];
const measuredVersion = String(data.runtimes?.esrun || "").match(/\d+\.\d+\.\d+/)?.[0];
if (workspaceVersion && measuredVersion && workspaceVersion !== measuredVersion) {
  errors.push(
    `these numbers were measured on esrun ${measuredVersion}, but the workspace is ` +
      `${workspaceVersion} — rebuild (\`cargo build --release -p es-runtime-cli\`) and ` +
      `re-run, or the site will describe a build nobody is shipping`,
  );
}

// --- every charted row exists, and carries real numbers ---------------------

const rows = data.results_ms || {};
for (const key of wanted) {
  if (!(key in rows)) {
    errors.push(`results_ms is missing "${key}", which the benchmarks page charts`);
    continue;
  }
  const row = rows[key];
  const measured = runtimes.filter((rt) => typeof row[rt] === "number");
  if (measured.length === 0) {
    errors.push(`results_ms."${key}" has no measured value for any runtime`);
  }
  for (const rt of runtimes) {
    const v = row[rt];
    if (v === null || v === undefined) continue; // n/a is a legitimate outcome
    if (typeof v !== "number" || !Number.isFinite(v) || v < 0) {
      errors.push(`results_ms."${key}"."${rt}" is not a usable number: ${JSON.stringify(v)}`);
    }
  }
}

// esrun is the subject of the comparison; a run where it produced nothing is a
// broken run, not a result.
const esrunRows = Object.entries(rows).filter(([, r]) => typeof r.esrun === "number");
if (runtimes.includes("esrun") && esrunRows.length === 0) {
  errors.push("esrun has no measured value in any row");
}

// --- the sections fed by the other scripts ----------------------------------

// Each entry: the path the site reads, and how to tell "present and populated".
const sections = [
  ["results_rps.hono", () => data.results_rps?.hono, "SECTIONS=rps"],
  ["results_rps.elysia", () => data.results_rps?.elysia, "SECTIONS=rps_elysia"],
  ["results_rps.h3", () => data.results_rps?.h3, "SECTIONS=rps_h3"],
  ["dev_server", () => data.dev_server, "SECTIONS=devserver"],
  ["build_time", () => data.build_time, "SECTIONS=buildtime"],
  ["results_test_runner", () => data.results_test_runner, "SECTIONS=test_runner"],
  ["results_test_runner_rss", () => data.results_test_runner_rss, "SECTIONS=test_runner"],
  [
    "results_test_runner_rss_largest",
    () => data.results_test_runner_rss_largest,
    "SECTIONS=test_runner",
  ],
  ["results_pg_qps", () => data.results_pg_qps, "SECTIONS=pg_qps"],
  ["results_mysql_qps", () => data.results_mysql_qps, "SECTIONS=mysql_qps"],
  [
    "results_rps.hono_sustained",
    () => data.results_rps?.hono_sustained,
    "SECTIONS=rps_sustained",
  ],
  [
    "results_rps.staticserver",
    () => data.results_rps?.staticserver,
    "SECTIONS=rps_static",
  ],
  ["websocket.server", () => data.websocket?.server, "SECTIONS=websocket"],
  ["websocket.client", () => data.websocket?.client, "SECTIONS=websocket"],
  ["results_http2", () => data.results_http2, "SECTIONS=http2"],
  ["memory_safety", () => data.memory_safety, "SECTIONS=memory_safety"],
  ["results_images", () => data.results_images, "SECTIONS=images"],
  ["results_pdf", () => data.results_pdf, "SECTIONS=pdf"],
  ["results_app", () => data.results_app, "SECTIONS=app"],
  ["app_method", () => data.app_method, "SECTIONS=app"],
];
for (const [path, get, source] of sections) {
  const v = get();
  if (!v || Object.keys(v).length === 0) {
    errors.push(`${path} is missing or empty — ${source} did not produce data`);
  }
}

// --- complete-stack JSON API ------------------------------------------------

function checkAppLatency(path, latency, errors) {
  if (!latency || typeof latency !== "object") {
    errors.push(`${path} is missing — latency percentiles were not published`);
    return;
  }
  let orderable = true;
  for (const key of ["p50", "p95", "p99"]) {
    const value = latency[key];
    if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
      errors.push(`${path}.${key} is not a usable latency: ${JSON.stringify(value)}`);
      orderable = false;
    }
  }
  if (orderable && !(latency.p50 <= latency.p95 && latency.p95 <= latency.p99)) {
    errors.push(
      `${path} percentiles are out of order: ${latency.p50}/${latency.p95}/${latency.p99}`,
    );
  }
}

function checkAppStats(path, entry, errors) {
  if (typeof entry.rps !== "number" || !Number.isFinite(entry.rps) || entry.rps <= 0) {
    errors.push(`${path}.rps is not a positive number: ${JSON.stringify(entry.rps)}`);
  }
  if (typeof entry.requests !== "number" || !Number.isInteger(entry.requests) || entry.requests <= 0) {
    errors.push(`${path}.requests is not a positive integer: ${JSON.stringify(entry.requests)}`);
  }
  for (const key of ["spread_pct", "cov_pct"]) {
    const value = entry[key];
    if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
      errors.push(`${path}.${key} is not a usable percentage: ${JSON.stringify(value)}`);
    } else if (value > APP_NOISE_LIMIT_PCT) {
      errors.push(
        `${path}.${key} is ${value}% — exceeds the ${APP_NOISE_LIMIT_PCT}% spread/CoV gate; re-run`,
      );
    }
  }
  if (entry.error_pct !== 0) {
    errors.push(
      `${path}.error_pct is ${JSON.stringify(entry.error_pct)} — the driver aborts on any failed request`,
    );
  }
  checkAppLatency(`${path}.latency_ms`, entry.latency_ms, errors);
  for (const key of [
    "server_cpu_ms",
    "server_cpu_us_per_request",
    "driver_cpu_ms",
    "driver_cpu_pct",
    "db_cpu_ms",
    "db_cpu_pct",
    "db_xact_per_s",
  ]) {
    const value = entry[key];
    if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
      errors.push(`${path}.${key} is not a usable number: ${JSON.stringify(value)}`);
    }
  }
  if (
    typeof entry.peak_rss_mb !== "number" ||
    !Number.isFinite(entry.peak_rss_mb) ||
    entry.peak_rss_mb <= 0
  ) {
    errors.push(`${path}.peak_rss_mb is not a positive number: ${JSON.stringify(entry.peak_rss_mb)}`);
  }
  if (typeof entry.parity !== "string" || entry.parity.length === 0) {
    errors.push(`${path}.parity is missing`);
  }
}

function checkAppMix(path, entry, weights, errors) {
  if (!weights || typeof weights !== "object" || Array.isArray(weights)) return;
  const names = Object.keys(weights);
  if (names.length === 0) return;
  if (!entry.by_scenario || typeof entry.by_scenario !== "object" || Array.isArray(entry.by_scenario)) {
    errors.push(`${path}.by_scenario is missing — scenario quotas were not published`);
    return;
  }
  const requests = entry.requests;
  if (!Number.isInteger(requests) || requests <= 0) return;
  let totalWeight = 0;
  for (const name of names) {
    const weight = weights[name];
    if (typeof weight !== "number" || !Number.isFinite(weight) || weight < 0) return;
    totalWeight += weight;
  }
  if (totalWeight !== 100) return;
  const allIntegers = names.every((name) => Number.isInteger(weights[name]));
  const rows = names.map((name, index) => {
    const exact = (requests * weights[name]) / 100;
    const base = Math.floor(exact);
    const remainder = allIntegers
      ? ((requests * weights[name]) % 100)
      : exact - base;
    return { name, index, count: base, remainder };
  });
  let assigned = 0;
  for (const row of rows) assigned += row.count;
  rows.sort((a, b) => b.remainder - a.remainder || a.index - b.index);
  for (let i = 0; i < requests - assigned; i++) rows[i].count += 1;
  const expected = new Map(rows.map((row) => [row.name, row.count]));
  let executed = 0;
  for (const name of names) {
    const want = expected.get(name) ?? 0;
    const got = entry.by_scenario[name]?.count ?? 0;
    if (!Number.isInteger(got) || got !== want) {
      errors.push(
        `${path}.by_scenario counts do not match mix_weights: ${name} executed ${got}, expected ${want}`,
      );
      return;
    }
  }
  for (const name of Object.keys(entry.by_scenario)) {
    if (!expected.has(name)) {
      errors.push(`${path}.by_scenario has unexpected scenario ${name}`);
      return;
    }
    executed += entry.by_scenario[name].count;
  }
  if (executed !== requests) {
    errors.push(`${path}.by_scenario counts sum to ${executed}, expected ${requests}`);
  }
}

const app = data.results_app;
const appMethod = data.app_method;
if (app && typeof app === "object") {
  // The shared app benchmark measures only the four HTTP runtimes; LLRT has no
  // HTTP server and is not part of this comparison.
  const required = new Set(["node", "bun", "deno", "esrun"]);
  const appParities = new Map();
  const appWeights = appMethod?.app?.workload?.mix_weights;
  for (const rt of required) {
    const path = `results_app.${rt}`;
    const entry = app[rt];
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      errors.push(`${path} is missing — SECTIONS=app did not measure ${rt}`);
      continue;
    }
    checkAppStats(path, entry, errors);
    checkAppMix(path, entry, appWeights, errors);
    if (typeof entry.concurrency !== "number" || !Number.isInteger(entry.concurrency) || entry.concurrency < 1) {
      errors.push(`${path}.concurrency is not a usable concurrency level: ${JSON.stringify(entry.concurrency)}`);
    }
    if (entry.by_scenario && typeof entry.by_scenario === "object" && !Array.isArray(entry.by_scenario)) {
      const names = Object.keys(entry.by_scenario);
      if (names.length === 0) errors.push(`${path}.by_scenario is empty`);
      for (const [name, scenario] of Object.entries(entry.by_scenario)) {
        const spath = `${path}.by_scenario.${name}`;
        if (!scenario || typeof scenario !== "object") {
          errors.push(`${spath} is not an object`);
          continue;
        }
        if (typeof scenario.count !== "number" || !Number.isInteger(scenario.count) || scenario.count <= 0) {
          errors.push(`${spath}.count is not a positive integer: ${JSON.stringify(scenario.count)}`);
        }
        for (const key of ["p50_ms", "p95_ms", "p99_ms"]) {
          const value = scenario[key];
          if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
            errors.push(`${spath}.${key} is not a usable latency: ${JSON.stringify(value)}`);
          }
        }
      }
    } else {
      errors.push(`${path}.by_scenario is missing — per-endpoint latency was not published`);
    }
    if (entry.by_concurrency && typeof entry.by_concurrency === "object" && !Array.isArray(entry.by_concurrency)) {
      const levels = Object.keys(entry.by_concurrency);
      if (levels.length === 0) errors.push(`${path}.by_concurrency is empty`);
      for (const [level, stats] of Object.entries(entry.by_concurrency)) {
        const lpath = `${path}.by_concurrency.${level}`;
        if (!/^[1-9]\d*$/.test(level) || !stats || typeof stats !== "object") {
          errors.push(`${lpath} is not a usable concurrency level`);
          continue;
        }
        checkAppStats(lpath, stats, errors);
        checkAppMix(lpath, stats, appWeights, errors);
        if (stats.concurrency !== Number(level)) {
          errors.push(`${lpath}.concurrency is ${JSON.stringify(stats.concurrency)}, expected ${level}`);
        }
      }
      const headlineLevel = entry.by_concurrency[String(entry.concurrency)];
      if (!headlineLevel) {
        errors.push(`${path}.concurrency ${JSON.stringify(entry.concurrency)} is not in by_concurrency`);
      } else {
        let maxRps = -Infinity;
        for (const [level, stats] of Object.entries(entry.by_concurrency)) {
          if (typeof stats?.rps === "number" && stats.rps > maxRps) maxRps = stats.rps;
        }
        if (typeof headlineLevel.rps === "number" && headlineLevel.rps !== entry.rps) {
          errors.push(
            `${path}.rps ${JSON.stringify(entry.rps)} disagrees with by_concurrency["${entry.concurrency}"].rps ${JSON.stringify(headlineLevel.rps)}`,
          );
        }
        if (typeof headlineLevel.rps === "number" && headlineLevel.rps < maxRps) {
          errors.push(
            `${path}.concurrency ${entry.concurrency} is not the highest-throughput level (${headlineLevel.rps} < ${maxRps})`,
          );
        }
      }
    } else {
      errors.push(`${path}.by_concurrency is missing — the concurrency sweep was not published`);
    }
    if (typeof entry.parity === "string") appParities.set(rt, entry.parity);
  }
  let expectedParity = null;
  for (const [rt, value] of appParities) {
    if (expectedParity === null) expectedParity = value;
    else if (value !== expectedParity) {
      errors.push(`results_app.${rt}.parity is ${value}, expected ${expectedParity} from the other runtimes`);
    }
  }
  if (expectedParity === null) {
    errors.push("results_app has no parity checksum");
  } else if (appMethod && appMethod.parity !== expectedParity) {
    errors.push(
      `app_method.parity is ${JSON.stringify(appMethod.parity)}, but the runtimes' parity is ${expectedParity}`,
    );
  }
}

if (appMethod && typeof appMethod === "object") {
  if (typeof appMethod.parity !== "string" || appMethod.parity.length === 0) {
    errors.push("app_method.parity is missing or empty");
  }
  const methodApp = appMethod.app;
  if (!methodApp || typeof methodApp !== "object") {
    errors.push("app_method.app is missing");
  } else {
    const weights = methodApp.workload?.mix_weights;
    if (!weights || typeof weights !== "object" || Object.keys(weights).length === 0) {
      errors.push("app_method.app.workload.mix_weights is missing");
    } else {
      let total = 0;
      for (const value of Object.values(weights)) {
        if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
          errors.push(`app_method.app.workload.mix_weights has an invalid weight: ${JSON.stringify(value)}`);
        } else total += value;
      }
      if (total !== 100) errors.push(`app_method.app.workload.mix_weights sums to ${total}, expected 100`);
    }
    const hash = methodApp.auth?.password_hash;
    if (
      !hash ||
      typeof hash.algorithm !== "string" ||
      !/PBKDF2/i.test(hash.algorithm) ||
      typeof hash.iterations !== "number" ||
      !Number.isInteger(hash.iterations) ||
      hash.iterations <= 0 ||
      typeof hash.salt !== "string"
    ) {
      errors.push("app_method.app.auth.password_hash is missing its algorithm/iterations/salt");
    }
    if (!methodApp.auth?.jwt || !/HS256/i.test(String(methodApp.auth.jwt))) {
      errors.push("app_method.app.auth.jwt is missing or does not record HS256");
    }
  }
  if (!appMethod.database || appMethod.database.engine !== "PostgreSQL") {
    errors.push("app_method.database does not record PostgreSQL");
  } else {
    const pool = appMethod.database.pool;
    if (
      !pool ||
      pool.max !== 32 ||
      typeof pool.acquire_timeout_ms !== "number" ||
      typeof pool.asymmetry !== "string"
    ) {
      errors.push("app_method.database.pool is missing the standardized pool settings or asymmetry note");
    }
  }
  if (!appMethod.measurement || typeof appMethod.measurement.seed !== "number") {
    errors.push("app_method.measurement is missing its seed/method");
  }
}

// --- quality signals: reported, not fatal -----------------------------------

// The run knows which cells were noisy or timed out. Surfacing them here means
// the person publishing sees them, rather than only whoever watched stderr.
// Spread is disclosed; the *floor* is what gets gated.
//
// The published number is the minimum, so judging it by coefficient of variation
// asks the wrong question: one writeback stall or scheduler hiccup sends CoV past
// 100% while leaving the minimum exactly where it was — which is the whole reason
// the harness aggregates by min. What decides whether that minimum is real is
// whether anything corroborates it. `results_floor_gap` is how far the second
// -lowest sample sits above the lowest; when two samples agree the floor is a
// measurement, and when nothing comes near it the floor is a fluke.
//
// So: high CoV is reported, a lone unsupported minimum is rejected.
const COV_WOBBLY = 10;
const FLOOR_GAP_UNPUBLISHABLE = 25;

const cov = data.results_cov || {};
for (const [key, row] of Object.entries(cov)) {
  for (const rt of runtimes) {
    const c = row?.[rt];
    if (typeof c === "number" && c > COV_WOBBLY) {
      warnings.push(`${key}/${rt}: coefficient of variation ${c}% — the number is wobbly`);
    }
  }
}

// esrun is the subject of every comparison, and a section where it produced
// nothing is a broken run, not a result. The Hono row published `esrun: null`
// for weeks this way: esrun's server could not start from bench/ and the
// section was "present and populated" by the other three runtimes.
if (runtimes.includes("esrun")) {
  const subjects = [
    ...Object.entries(data.results_rps || {}).map(([k, v]) => [`results_rps.${k}`, v]),
    ["results_pg_qps.pg_qps", data.results_pg_qps?.pg_qps],
    ["results_mysql_qps.mysql_qps", data.results_mysql_qps?.mysql_qps],
    ...Object.entries(data.results_test_runner || {}).map(([k, v]) => [
      `results_test_runner.${k}`,
      v,
    ]),
    ...Object.entries(data.results_test_runner_rss || {}).map(([k, v]) => [
      `results_test_runner_rss.${k}`,
      v,
    ]),
    ...Object.entries(data.results_test_runner_rss_largest || {}).map(([k, v]) => [
      `results_test_runner_rss_largest.${k}`,
      v,
    ]),
    ...Object.entries(data.results_images || {}).map(([k, v]) => [
      `results_images.${k}`,
      v && { esrun: v.esrun?.ms },
    ]),
    ...Object.entries(data.results_pdf || {}).map(([k, v]) => [
      `results_pdf.${k}`,
      v && { esrun: v.esrun?.ms },
    ]),
    ...["server", "client"].flatMap((side) =>
      Object.entries(data.websocket?.[side] || {}).map(([c, v]) => [`websocket.${side}.${c}`, v]),
    ),
  ];
  for (const [path, row] of subjects) {
    if (row && typeof row.esrun !== "number") {
      errors.push(`${path}.esrun is missing — esrun did not produce a number in that section`);
    }
  }
}

const floorGap = data.results_floor_gap || {};
for (const [key, row] of Object.entries(floorGap)) {
  for (const rt of runtimes) {
    const g = row?.[rt];
    if (typeof g !== "number") continue;
    if (g > FLOOR_GAP_UNPUBLISHABLE) {
      errors.push(
        `results_floor_gap."${key}"."${rt}": the next-lowest sample is ${g}% above ` +
          `the published minimum — nothing corroborates that floor, so it is one ` +
          `lucky run rather than a measurement`,
      );
    }
  }
}

const status = data.status || {};
for (const [key, row] of Object.entries(status)) {
  for (const rt of runtimes) {
    if (row?.[rt] === "timeout") {
      warnings.push(`${key}/${rt}: timed out — published as n/a, but it is not unsupported`);
    }
  }
}

// A workload that finished too fast measured the clock. It is a warning rather
// than an error because raising the workload's N is a code change, not a re-run.
// The wall-clock rows are exempt: startup and bigscript time a process launch,
// so a small number there is the finding, not an under-sized workload.
const MIN_MS = 5;
const WALL_CLOCK_ROWS = new Set(["startup", "bigscript", "rss"]);
for (const [key, row] of Object.entries(rows)) {
  if (WALL_CLOCK_ROWS.has(key)) continue;
  for (const rt of runtimes) {
    const v = row?.[rt];
    if (typeof v === "number" && v > 0 && v < MIN_MS) {
      warnings.push(`${key}/${rt}: ${v}ms is below the ${MIN_MS}ms measurement floor — raise its N`);
    }
  }
}

// --- verdict ----------------------------------------------------------------

for (const w of warnings) console.error(`  warn: ${w}`);
if (errors.length > 0) {
  console.error(`\nbenchmark data rejected (${errors.length} problem(s)):`);
  for (const e of errors) console.error(`  error: ${e}`);
  console.error("\nwebsite/src/benchmarks.js was left unchanged. Re-run the benchmark;");
  console.error("do not edit the data module by hand to work around this.");
  process.exit(1);
}
console.error(
  `benchmark data OK: ${Object.keys(rows).length} rows x ${runtimes.length} runtimes` +
    (warnings.length ? `, ${warnings.length} warning(s)` : ""),
);
