// Combines one measured driver result with the server RSS read and the
// Postgres before/after snapshots into the single record the aggregator reads.
//
// Usage: node record.mjs <driver.json> <stats_before.json> <stats_after.json> \
//          <peak_kb> <runtime> <concurrency> <rep>
import { readFileSync } from "node:fs";

const [, , driverPath, beforePath, afterPath, peakArg, runtime, concArg, repArg] = process.argv;
if (!driverPath || !runtime) {
  console.error(
    "usage: node record.mjs <driver.json> <before.json> <after.json> <peak_kb> <runtime> <concurrency> <rep>",
  );
  process.exit(2);
}
function fail(message) {
  throw new Error(`app record: ${message}`);
}
function rounded(v, digits) {
  const f = 10 ** digits;
  return Math.round(v * f) / f;
}
function numberOrNull(v) {
  return typeof v === "number" && Number.isFinite(v) ? v : null;
}

const driver = JSON.parse(readFileSync(driverPath, "utf8"));
const before = JSON.parse(readFileSync(beforePath, "utf8"));
const after = JSON.parse(readFileSync(afterPath, "utf8"));
const peakKb = Number(peakArg);
const concurrency = Number(concArg);
const rep = Number(repArg);

if (!Number.isFinite(peakKb) || peakKb <= 0) fail("missing server peak RSS");
if (driver.errors !== 0) fail(`driver reported ${driver.errors} errors`);
if (!(driver.rps > 0) || !(driver.wall_s > 0)) fail("driver produced no throughput");
if (!driver.latency_ms || typeof driver.latency_ms.p50 !== "number") {
  fail("driver latency percentiles missing");
}
if (!driver.by_scenario || typeof driver.by_scenario !== "object" || Array.isArray(driver.by_scenario)) {
  fail("driver per-scenario latency breakdown missing");
}
const serverCpuMs = numberOrNull(driver.server_cpu_ms);
if (serverCpuMs === null) fail("driver did not report server CPU (non-Linux /proc?)");

const wall = driver.wall_s;
const requests = driver.requests;
const driverCpuMs = Number(driver.driver_cpu_ms);
const pct = (ms) => (ms / (wall * 1000)) * 100;

const delta = (key) => Number(after[key]) - Number(before[key]);
const ticksSec = Number(after.clock_ticks_per_sec) || 100;
const cpuTicks = delta("cpu_ticks");
if (!Number.isFinite(cpuTicks) || cpuTicks < 0) fail("Postgres CPU ticks missing");
const dbCpuMs = (cpuTicks / ticksSec) * 1000;

const xact = delta("xact_commit") + delta("xact_rollback");
const rows =
  delta("tup_returned") +
  delta("tup_fetched") +
  delta("tup_inserted") +
  delta("tup_updated") +
  delta("tup_deleted");
const blksHit = delta("blks_hit");
const blksRead = delta("blks_read");
const hitTotal = blksHit + blksRead;

const record = {
  runtime,
  concurrency,
  rep,
  requests,
  warmup_requests: driver.warmup_requests,
  wall_s: wall,
  rps: driver.rps,
  latency_ms: driver.latency_ms,
  errors: driver.errors,
  error_pct: 0,
  by_scenario: driver.by_scenario,
  server_cpu_ms: serverCpuMs,
  server_cpu_pct: rounded(pct(serverCpuMs), 1),
  server_cpu_us_per_request: rounded((serverCpuMs * 1000) / requests, 2),
  peak_rss_mb: rounded(peakKb / 1024, 1),
  driver_cpu_ms: driverCpuMs,
  driver_cpu_pct: rounded(pct(driverCpuMs), 1),
  db_cpu_ms: rounded(dbCpuMs, 3),
  db_cpu_pct: rounded(pct(dbCpuMs), 1),
  db_xact_per_s: rounded(xact / wall, 1),
  db_rows_per_s: rounded(rows / wall, 1),
  db_cache_hit_pct: hitTotal > 0 ? rounded((blksHit / hitTotal) * 100, 2) : null,
  db_connections: Number(after.connections),
  db_max_connections: Number(after.max_connections),
  db_server_version: String(after.server_version),
  parity: String(driver.parity),
};
console.log(JSON.stringify(record));
