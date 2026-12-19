// Complete-stack JSON API benchmark tables for the Benchmarks page.
//
// One shared Hono app (Zod validation, jose HS256 JWTs, Postgres) on all four
// runtimes, driven by a standalone Rust HTTP/1.1 load generator. Data comes
// from `SECTIONS=app bench/gen-bench-data.sh` (bench/app/run.sh).
//
// NOTE: the @opentf/afw compiler rewrites `.map()` into a reactive list helper,
// so non-render computations use plain loops and map only inside JSX.
import { LABELS, ORDER } from "../src/runtimes.js";

const WIN = "font-semibold text-emerald-600 dark:text-emerald-400";
const PLAIN = "text-zinc-600 dark:text-zinc-400";
const HEAD = "bg-zinc-50 text-xs uppercase tracking-wider text-zinc-500 dark:bg-zinc-800 dark:text-zinc-400";
const BOX = "overflow-x-auto rounded-xl border border-zinc-200 bg-white dark:border-zinc-800 dark:bg-zinc-900";

const SCENARIO_LABELS = {
  list: "list — paginated items",
  search: "search — title prefix",
  detail_stable: "detail — seeded row",
  me: "me — session check",
  create: "create + audit transaction",
  update_open: "update created + audit",
  update_slot: "update slot row + audit",
  delete_open: "delete created + audit",
  detail_open: "detail — created row",
  login_valid: "login — valid (PBKDF2)",
  login_wrong_password: "login — wrong password",
  login_unknown_user: "login — unknown user",
  login_invalid_body: "login — missing field (400)",
  me_missing_token: "me — no token (401)",
  me_invalid_token: "me — invalid token (401)",
  me_expired_token: "me — expired token (401)",
  bad_query: "bad query limit=0 (400)",
  bad_param: "bad path parameter (400)",
  missing_item: "missing item (404)",
  create_missing_title: "create without title (400)",
  patch_empty: "empty patch (400)",
  malformed_json: "malformed JSON (400)",
  health: "health — DB ping",
};

const fmtInt = (v) => (typeof v === "number" && Number.isFinite(v) ? Math.round(v).toLocaleString("en-US") : "n/a");
const fmtMs = (v) => (typeof v === "number" && Number.isFinite(v) ? `${v.toFixed(2)} ms` : "n/a");
const fmtNum = (v, digits = 1) =>
  typeof v === "number" && Number.isFinite(v) ? v.toFixed(digits) : "n/a";
const fmtPct = (v) => (typeof v === "number" && Number.isFinite(v) ? `${v.toFixed(1)}%` : "n/a");

function bestOf(rows, data, pick, higher) {
  let best = null;
  for (const rt of rows) {
    const value = pick(data[rt]);
    if (typeof value !== "number" || !Number.isFinite(value)) continue;
    if (best === null || (higher ? value > best : value < best)) best = value;
  }
  return best;
}

function tone(value, best) {
  if (typeof value !== "number" || !Number.isFinite(value) || best === null) return PLAIN;
  return value === best ? WIN : PLAIN;
}

export default function AppTable({ data, method }) {
  const hasData = Boolean(data);
  const tableData = data ?? {};
  const rows = [];
  for (const rt of ORDER) if (tableData[rt]) rows.push(rt);

  // Headline: each runtime's best-throughput concurrency from the sweep.
  // Only req/s is a peak metric here; all other figures on that row belong to
  // that row's own concurrency and are deliberately not crowned across C.
  const bestRps = bestOf(rows, tableData, (r) => r.rps, true);

  // Highest concurrency present for every runtime, used for the fixed-load
  // comparison and per-scenario display so latency/RSS/CPU compare equally.
  let fixedConcurrency = null;
  let maxSweepLevel = 0;
  for (const rt of rows) {
    const sweep = tableData[rt].by_concurrency ?? {};
    for (const key of Object.keys(sweep)) {
      const level = Number(key);
      if (!Number.isInteger(level) || level <= 0) continue;
      if (level > maxSweepLevel) maxSweepLevel = level;
      if (fixedConcurrency !== null && level <= fixedConcurrency) continue;
      let common = true;
      for (const other of rows) {
        if (!tableData[other].by_concurrency?.[key]) {
          common = false;
          break;
        }
      }
      if (common) fixedConcurrency = level;
    }
  }
  const fixedEntries = {};
  for (const rt of rows) {
    const cell = fixedConcurrency !== null ? tableData[rt].by_concurrency?.[String(fixedConcurrency)] : null;
    fixedEntries[rt] = cell ?? tableData[rt];
  }
  const fixedShown = fixedConcurrency ?? fixedEntries[rows[0]]?.concurrency ?? null;
  const fixedBestRps = bestOf(rows, fixedEntries, (r) => r.rps, true);
  const fixedBestP50 = bestOf(rows, fixedEntries, (r) => r.latency_ms?.p50, false);
  const fixedBestP95 = bestOf(rows, fixedEntries, (r) => r.latency_ms?.p95, false);
  const fixedBestP99 = bestOf(rows, fixedEntries, (r) => r.latency_ms?.p99, false);
  const fixedBestCpu = bestOf(rows, fixedEntries, (r) => r.server_cpu_us_per_request, false);
  const fixedBestRss = bestOf(rows, fixedEntries, (r) => r.peak_rss_mb, false);
  const fixedBestDriverCpu = bestOf(rows, fixedEntries, (r) => r.driver_cpu_pct, false);
  const fixedBestDbCpu = bestOf(rows, fixedEntries, (r) => r.db_cpu_pct, false);
  const fixedBestXact = bestOf(rows, fixedEntries, (r) => r.db_xact_per_s, true);

  // Concurrency sweep columns, unioned across runtimes.
  const levels = [];
  for (const rt of rows) {
    const sweep = tableData[rt].by_concurrency ?? {};
    for (const key of Object.keys(sweep)) {
      const level = Number(key);
      if (Number.isInteger(level) && level > 0 && !levels.includes(level)) levels.push(level);
    }
  }
  levels.sort((a, b) => a - b);
  const bestByLevel = {};
  for (const level of levels) {
    let best = null;
    for (const rt of rows) {
      const value = tableData[rt].by_concurrency?.[String(level)]?.rps;
      if (typeof value !== "number" || !Number.isFinite(value)) continue;
      if (best === null || value > best) best = value;
    }
    bestByLevel[level] = best;
  }

  // Scenario order follows the driver's published mix weights, then anything
  // else present in the results (so a new scenario appears without edits here).
  const scenarioOrder = [];
  const weights = method?.workload?.mix_weights ?? {};
  for (const name of Object.keys(weights)) scenarioOrder.push(name);
  for (const rt of rows) {
    const scenarios = fixedEntries[rt].by_scenario ?? {};
    for (const name of Object.keys(scenarios)) {
      if (!scenarioOrder.includes(name)) scenarioOrder.push(name);
    }
  }
  const bestScenarioP50 = {};
  for (const name of scenarioOrder) {
    let best = null;
    for (const rt of rows) {
      const value = fixedEntries[rt].by_scenario?.[name]?.p50_ms;
      if (typeof value !== "number" || !Number.isFinite(value)) continue;
      if (best === null || value < best) best = value;
    }
    bestScenarioP50[name] = best;
  }

  return hasData && rows.length > 0 ? (
    <div className="mt-3 space-y-6">
      <div>
        <div className="mb-1 text-xs font-medium uppercase tracking-wider text-zinc-500 dark:text-zinc-400">
          Best tested throughput per runtime (sweep up to C={maxSweepLevel || "n/a"}; each row at the C shown)
        </div>
        <p className="mb-2 text-xs text-zinc-500 dark:text-zinc-400">
          Only req/s is a sweep peak (higher wins). Latency, CPU, RSS and DB
          cells belong to that row's own concurrency and are not compared across
          different C values; the fixed-C table below compares them at one load.
        </p>
        <div className={BOX}>
          <table className="w-full text-left text-sm">
            <thead className={HEAD}>
              <tr>
                <th className="px-3 py-3 font-semibold">Runtime</th>
                <th className="px-3 py-3 text-right font-semibold">req/s</th>
                <th className="px-3 py-3 text-right font-semibold">at C</th>
                <th className="px-3 py-3 text-right font-semibold">p50</th>
                <th className="px-3 py-3 text-right font-semibold">p95</th>
                <th className="px-3 py-3 text-right font-semibold">p99</th>
                <th className="px-3 py-3 text-right font-semibold">CPU µs/req</th>
                <th className="px-3 py-3 text-right font-semibold">RSS MB</th>
                <th className="px-3 py-3 text-right font-semibold">Driver CPU</th>
                <th className="px-3 py-3 text-right font-semibold">Postgres CPU</th>
                <th className="px-3 py-3 text-right font-semibold">DB xact/s</th>
                <th className="px-3 py-3 text-right font-semibold">Spread / CoV</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-zinc-100 dark:divide-zinc-800">
              {rows.map((rt) => {
                const r = tableData[rt];
                const lat = r.latency_ms ?? {};
                const neutral = "px-3 py-3 text-right font-mono tabular-nums " + PLAIN;
                return (
                  <tr>
                    <td className="px-3 py-3 font-mono text-zinc-900 dark:text-zinc-100">{LABELS[rt] || rt}</td>
                    <td className={"px-3 py-3 text-right font-mono tabular-nums " + tone(r.rps, bestRps)}>
                      {fmtInt(r.rps)}
                    </td>
                    <td className={neutral}>{r.concurrency}</td>
                    <td className={neutral}>{fmtMs(lat.p50)}</td>
                    <td className={neutral}>{fmtMs(lat.p95)}</td>
                    <td className={neutral}>{fmtMs(lat.p99)}</td>
                    <td className={neutral}>{fmtNum(r.server_cpu_us_per_request, 0)}</td>
                    <td className={neutral}>{fmtNum(r.peak_rss_mb)}</td>
                    <td className={neutral}>{fmtPct(r.driver_cpu_pct)}</td>
                    <td className={neutral}>{fmtPct(r.db_cpu_pct)}</td>
                    <td className={neutral}>{fmtInt(r.db_xact_per_s)}</td>
                    <td className={neutral}>
                      {fmtPct(r.spread_pct)} / {fmtPct(r.cov_pct)}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </div>

      <div>
        <div className="mb-2 text-xs font-medium uppercase tracking-wider text-zinc-500 dark:text-zinc-400">
          Fixed concurrency C={fixedShown} — comparable across runtimes
        </div>
        <div className={BOX}>
          <table className="w-full text-left text-sm">
            <thead className={HEAD}>
              <tr>
                <th className="px-3 py-3 font-semibold">Runtime</th>
                <th className="px-3 py-3 text-right font-semibold">req/s</th>
                <th className="px-3 py-3 text-right font-semibold">p50</th>
                <th className="px-3 py-3 text-right font-semibold">p95</th>
                <th className="px-3 py-3 text-right font-semibold">p99</th>
                <th className="px-3 py-3 text-right font-semibold">CPU µs/req</th>
                <th className="px-3 py-3 text-right font-semibold">RSS MB</th>
                <th className="px-3 py-3 text-right font-semibold">Driver CPU</th>
                <th className="px-3 py-3 text-right font-semibold">Postgres CPU</th>
                <th className="px-3 py-3 text-right font-semibold">DB xact/s</th>
                <th className="px-3 py-3 text-right font-semibold">Spread / CoV</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-zinc-100 dark:divide-zinc-800">
              {rows.map((rt) => {
                const r = fixedEntries[rt];
                const lat = r.latency_ms ?? {};
                return (
                  <tr>
                    <td className="px-3 py-3 font-mono text-zinc-900 dark:text-zinc-100">{LABELS[rt] || rt}</td>
                    <td className={"px-3 py-3 text-right font-mono tabular-nums " + tone(r.rps, fixedBestRps)}>
                      {fmtInt(r.rps)}
                    </td>
                    <td className={"px-3 py-3 text-right font-mono tabular-nums " + tone(lat.p50, fixedBestP50)}>
                      {fmtMs(lat.p50)}
                    </td>
                    <td className={"px-3 py-3 text-right font-mono tabular-nums " + tone(lat.p95, fixedBestP95)}>
                      {fmtMs(lat.p95)}
                    </td>
                    <td className={"px-3 py-3 text-right font-mono tabular-nums " + tone(lat.p99, fixedBestP99)}>
                      {fmtMs(lat.p99)}
                    </td>
                    <td className={"px-3 py-3 text-right font-mono tabular-nums " + tone(r.server_cpu_us_per_request, fixedBestCpu)}>
                      {fmtNum(r.server_cpu_us_per_request, 0)}
                    </td>
                    <td className={"px-3 py-3 text-right font-mono tabular-nums " + tone(r.peak_rss_mb, fixedBestRss)}>
                      {fmtNum(r.peak_rss_mb)}
                    </td>
                    <td className={"px-3 py-3 text-right font-mono tabular-nums " + tone(r.driver_cpu_pct, fixedBestDriverCpu)}>
                      {fmtPct(r.driver_cpu_pct)}
                    </td>
                    <td className={"px-3 py-3 text-right font-mono tabular-nums " + tone(r.db_cpu_pct, fixedBestDbCpu)}>
                      {fmtPct(r.db_cpu_pct)}
                    </td>
                    <td className={"px-3 py-3 text-right font-mono tabular-nums " + tone(r.db_xact_per_s, fixedBestXact)}>
                      {fmtInt(r.db_xact_per_s)}
                    </td>
                    <td className="px-3 py-3 text-right font-mono tabular-nums text-zinc-500 dark:text-zinc-400">
                      {fmtPct(r.spread_pct)} / {fmtPct(r.cov_pct)}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </div>

      <div>
        <div className="mb-2 text-xs font-medium uppercase tracking-wider text-zinc-500 dark:text-zinc-400">
          Concurrency sweep — req/s (p50 latency below each cell)
        </div>
        <p className="mb-2 text-xs text-zinc-500 dark:text-zinc-400">
          Pool max is 32 connections; above C=32, extra requests mostly wait for
          a pooled Postgres connection in each runtime's driver. Every level
          executes the same weighted scenario quotas across runtimes.
        </p>
        <div className={BOX}>
          <table className="w-full text-left text-sm">
            <thead className={HEAD}>
              <tr>
                <th className="px-3 py-3 font-semibold">Runtime</th>
                {levels.map((level) => (
                  <th className="px-3 py-3 text-right font-semibold">C={level}</th>
                ))}
              </tr>
            </thead>
            <tbody className="divide-y divide-zinc-100 dark:divide-zinc-800">
              {rows.map((rt) => (
                <tr>
                  <td className="px-3 py-3 font-mono text-zinc-900 dark:text-zinc-100">{LABELS[rt] || rt}</td>
                  {levels.map((level) => {
                    const cell = tableData[rt].by_concurrency?.[String(level)];
                    const rps = cell?.rps;
                    return (
                      <td className={"px-3 py-2 text-right font-mono tabular-nums " + tone(rps, bestByLevel[level])}>
                        {fmtInt(rps)}
                        <div className="text-[11px] font-normal text-zinc-400">
                          {cell ? fmtMs(cell.latency_ms?.p50) : "n/a"}
                        </div>
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>

      <div>
        <div className="mb-2 text-xs font-medium uppercase tracking-wider text-zinc-500 dark:text-zinc-400">
          Per-scenario p50 latency (p95 below) at fixed C={fixedShown}
        </div>
        <div className={BOX}>
          <table className="w-full text-left text-sm">
            <thead className={HEAD}>
              <tr>
                <th className="px-3 py-3 font-semibold">Scenario</th>
                <th className="px-3 py-3 text-right font-semibold">Mix weight</th>
                {rows.map((rt) => (
                  <th className="px-3 py-3 text-right font-semibold">{LABELS[rt] || rt}</th>
                ))}
              </tr>
            </thead>
            <tbody className="divide-y divide-zinc-100 dark:divide-zinc-800">
              {scenarioOrder.map((name) => (
                <tr>
                  <td className="px-3 py-2 text-zinc-900 dark:text-zinc-100">{SCENARIO_LABELS[name] || name}</td>
                  <td className="px-3 py-2 text-right font-mono tabular-nums text-zinc-500 dark:text-zinc-400">
                    {typeof weights[name] === "number" ? `${weights[name]}%` : "—"}
                  </td>
                  {rows.map((rt) => {
                    const s = fixedEntries[rt].by_scenario?.[name];
                    return (
                      <td
                        className={
                          "px-3 py-2 text-right font-mono tabular-nums " +
                          tone(s?.p50_ms, bestScenarioP50[name])
                        }
                      >
                        {s ? fmtMs(s.p50_ms) : "n/a"}
                        <div className="text-[11px] font-normal text-zinc-400">
                          {s ? fmtMs(s.p95_ms) : ""}
                        </div>
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  ) : null;
}
