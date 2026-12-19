// Turns raw per-rep app measurements into the published `results_app` +
// `app_method` fragment. Kept out of run.sh so the aggregation, spread and
// parity gates can be tested without booting servers or Postgres.
//
// Usage: node bench/app/aggregate.mjs measurements.json method.json
import { readFileSync } from "node:fs";

const [, , measurementsPath, methodPath] = process.argv;
if (!measurementsPath || !methodPath) {
  console.error("usage: node bench/app/aggregate.mjs <measurements.json> <method.json>");
  process.exit(2);
}

const records = JSON.parse(readFileSync(measurementsPath, "utf8"));
const method = JSON.parse(readFileSync(methodPath, "utf8"));

function fail(message) {
  throw new Error(`app aggregate: ${message}`);
}

const mixWeights = method?.app?.workload?.mix_weights;
if (
  !mixWeights ||
  typeof mixWeights !== "object" ||
  Array.isArray(mixWeights) ||
  Object.keys(mixWeights).length === 0
) {
  fail("method app.workload.mix_weights is missing");
}
const weightNames = Object.keys(mixWeights);
let weightTotal = 0;
for (const name of weightNames) {
  const weight = mixWeights[name];
  if (typeof weight !== "number" || !Number.isFinite(weight) || weight <= 0) {
    fail(`mix_weights.${name} is not a positive number`);
  }
  weightTotal += weight;
}
if (weightTotal !== 100) fail(`mix_weights sums to ${weightTotal}, expected 100`);

// Same largest-remainder split the Rust driver uses for quota_counts().
function expectedCounts(requests) {
  const counts = {};
  for (const name of weightNames) {
    counts[name] = Math.floor((requests * mixWeights[name]) / 100);
  }
  let assigned = 0;
  for (const name of weightNames) assigned += counts[name];
  const order = weightNames.map((name, index) => ({
    name,
    remainder: (requests * mixWeights[name]) % 100,
    index,
  }));
  order.sort((a, b) => b.remainder - a.remainder || a.index - b.index);
  for (let i = 0; i < requests - assigned; i++) counts[order[i].name] += 1;
  return counts;
}

function checkScenarioMix(path, record) {
  const expected = expectedCounts(record.requests);
  const scenarios = record.by_scenario || {};
  let executed = 0;
  for (const name of weightNames) {
    const want = expected[name] ?? 0;
    const got = scenarios[name]?.count ?? 0;
    if (got !== want) {
      fail(
        `${path}: scenario ${name} executed ${got}, expected ${want} from mix_weights`,
      );
    }
  }
  for (const name of Object.keys(scenarios)) {
    if (!(name in expected)) fail(`${path}: unexpected scenario ${name}`);
    executed += scenarios[name].count;
  }
  if (executed !== record.requests) {
    fail(`${path}: scenario counts sum to ${executed}, expected ${record.requests}`);
  }
}

const MAX_APP_SPREAD_PCT = 10;
const MAX_APP_COV_PCT = 10;

function checkLatency(path, latency, errors) {
  for (const key of ["p50", "p95", "p99"]) {
    if (typeof latency?.[key] !== "number" || !Number.isFinite(latency[key]) || latency[key] < 0) {
      errors.push(`${path}: bad latency ${key}`);
    }
  }
  if (!errors.length && latency.p50 > latency.p95) {
    errors.push(`${path}: p50 ${latency.p50} exceeds p95 ${latency.p95}`);
  }
  if (!errors.length && latency.p95 > latency.p99) {
    errors.push(`${path}: p95 ${latency.p95} exceeds p99 ${latency.p99}`);
  }
}

if (!Array.isArray(records) || records.length === 0) fail("no measurements");

// Every path must have been validated, every measured latency present, and all
// runtimes must agree on the deterministic response checksum.
let parity = null;
for (const r of records) {
  if (!r.runtime || !r.concurrency || !r.rep) fail("incomplete record identity");
  if (r.errors !== 0) fail(`${r.runtime} conc ${r.concurrency} rep ${r.rep}: ${r.errors} errors`);
  if (r.error_pct !== 0) fail(`${r.runtime}: unexpected error_pct ${r.error_pct}`);
  if (typeof r.rps !== "number" || !(r.rps > 0)) fail(`${r.runtime}: bad rps`);
  const errors = [];
  checkLatency(`${r.runtime} conc ${r.concurrency} rep ${r.rep}`, r.latency_ms, errors);
  if (errors.length) fail(errors.join("; "));
  if (!r.by_scenario || typeof r.by_scenario !== "object" || Array.isArray(r.by_scenario)) {
    fail(`${r.runtime}: missing per-scenario breakdown`);
  }
  if (typeof r.parity !== "string" || r.parity.length === 0) fail(`${r.runtime}: missing parity`);
  checkScenarioMix(`${r.runtime} conc ${r.concurrency} rep ${r.rep}`, r);
  if (parity === null) parity = r.parity;
  else if (parity !== r.parity) {
    fail(`${r.runtime} parity ${r.parity} != ${parity} — runtimes disagree on the checksum`);
  }
}

const preferred = ["node", "bun", "deno", "esrun"];
const allRuntimes = [...new Set(records.map((r) => r.runtime))];
const runtimes = [
  ...preferred.filter((rt) => allRuntimes.includes(rt)),
  ...allRuntimes.filter((rt) => !preferred.includes(rt)).sort(),
];
const results = {};

for (const rt of runtimes) {
  const mine = records.filter((r) => r.runtime === rt);
  const levels = [...new Set(mine.map((r) => r.concurrency))].sort((a, b) => a - b);
  const byConcurrency = {};
  let bestOverall = null;

  for (const conc of levels) {
    const reps = mine.filter((r) => r.concurrency === conc).sort((a, b) => a.rep - b.rep);
    let best = reps[0];
    let worstRps = reps[0].rps;
    let sum = 0;
    let sum2 = 0;
    for (const r of reps) {
      if (r.rps > best.rps) best = r;
      if (r.rps < worstRps) worstRps = r.rps;
      sum += r.rps;
      sum2 += r.rps * r.rps;
    }
    const mean = sum / reps.length;
    const variance = Math.max(0, sum2 / reps.length - mean * mean);
    const cov = mean > 0 ? (Math.sqrt(variance) / mean) * 100 : null;
    const spread = best.rps > 0 ? ((best.rps - worstRps) / best.rps) * 100 : null;
    if (spread !== null && spread > MAX_APP_SPREAD_PCT) {
      fail(
        `${rt} conc ${conc}: spread ${spread.toFixed(1)}% exceeds ${MAX_APP_SPREAD_PCT}% — re-run`,
      );
    }
    if (cov !== null && cov > MAX_APP_COV_PCT) {
      fail(
        `${rt} conc ${conc}: coefficient of variation ${cov.toFixed(1)}% exceeds ${MAX_APP_COV_PCT}% — re-run`,
      );
    }
    const entry = {
      concurrency: conc,
      reps: reps.length,
      requests: best.requests,
      rps: best.rps,
      latency_ms: best.latency_ms,
      by_scenario: best.by_scenario,
      error_pct: best.error_pct,
      server_cpu_ms: best.server_cpu_ms,
      server_cpu_pct: best.server_cpu_pct,
      server_cpu_us_per_request: best.server_cpu_us_per_request,
      peak_rss_mb: best.peak_rss_mb,
      driver_cpu_ms: best.driver_cpu_ms,
      driver_cpu_pct: best.driver_cpu_pct,
      db_cpu_ms: best.db_cpu_ms,
      db_cpu_pct: best.db_cpu_pct,
      db_xact_per_s: best.db_xact_per_s,
      db_rows_per_s: best.db_rows_per_s,
      db_cache_hit_pct: best.db_cache_hit_pct,
      db_connections: best.db_connections,
      db_max_connections: best.db_max_connections,
      parity: best.parity,
      spread_pct: spread === null ? null : Math.round(spread * 10) / 10,
      cov_pct: cov === null ? null : Math.round(cov * 10) / 10,
    };
    byConcurrency[String(conc)] = entry;
    if (!bestOverall || entry.rps > bestOverall.rps) bestOverall = entry;
  }

  results[rt] = {
    ...bestOverall,
    by_concurrency: byConcurrency,
  };
}

for (const rt of runtimes) {
  if (results[rt].parity !== parity) fail(`parity mismatch for ${rt}`);
}

const output = {
  results_app: results,
  app_method: {
    ...method,
    parity: parity,
  },
};
process.stdout.write(`${JSON.stringify(output)}\n`);
