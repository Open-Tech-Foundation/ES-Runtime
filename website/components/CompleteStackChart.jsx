// Complete-stack JSON API chart for the homepage Benchmarks section: one
// shared Hono + Zod + jose + Postgres app across runtimes, driven by the Rust
// load generator. All three bars are read at the highest concurrency common
// to every runtime (C=128 in the published sweep), so throughput, p95 latency
// and peak RSS compare the same fixed concurrency rather than mixing each
// runtime's peak-throughput C.
//
// NOTE: same compiler constraint as RpsChart — non-render computations use
// plain loops, dynamic styles are objects.
import bench from "../src/benchmarks.js";
import { LABELS, ORDER } from "../src/runtimes.js";
import RuntimeIcon from "./RuntimeIcon.jsx";

const BRAND = {
  bun: {
    bar: "bg-rose-500 dark:bg-rose-400",
    text: "text-rose-700 dark:text-rose-400 font-bold",
    dimText: "text-zinc-600 dark:text-zinc-300 font-medium",
  },
  deno: {
    bar: "bg-zinc-900 dark:bg-zinc-100",
    text: "text-zinc-900 dark:text-zinc-100 font-bold",
    dimText: "text-zinc-600 dark:text-zinc-300 font-medium",
  },
  esrun: {
    bar: "bg-orange-500 dark:bg-orange-400",
    text: "text-orange-700 dark:text-orange-400 font-bold",
    dimText: "text-zinc-600 dark:text-zinc-300 font-medium",
  },
  node: {
    bar: "bg-teal-600 dark:bg-teal-400",
    text: "text-teal-700 dark:text-teal-400 font-bold",
    dimText: "text-zinc-600 dark:text-zinc-300 font-medium",
  },
};

function getMax(values, runtimes) {
  let max = 0;
  for (const rt of runtimes) {
    const v = values[rt];
    if (typeof v === "number" && v > max) max = v;
  }
  return max;
}

function getWinner(values, runtimes, higher) {
  let best = higher ? 0 : Infinity;
  let winner = null;
  for (const rt of runtimes) {
    const v = values[rt];
    if (typeof v !== "number") continue;
    if ((higher && v > best) || (!higher && v < best)) {
      best = v;
      winner = rt;
    }
  }
  return winner;
}

function getPct(values, runtimes, rt) {
  const v = values[rt];
  const max = getMax(values, runtimes);
  if (typeof v !== "number" || !max) return 0;
  return Math.max((v / max) * 100, 2);
}

function fmtRps(v) {
  return typeof v === "number" ? Math.round(v).toLocaleString("en-US") : "n/a";
}

function fmtMs(v) {
  return typeof v === "number" ? v.toFixed(1) + " ms" : "n/a";
}

function fmtMb(v) {
  return typeof v === "number" ? Math.round(v) + " MB" : "n/a";
}

export default function CompleteStackChart({ large = false }) {
  const source = bench.results_app || null;
  const data = source ?? {};
  const available = ORDER.filter(
    (rt) => data[rt] && typeof data[rt].rps === "number",
  );

  // Compare at the highest concurrency present in every runtime's sweep.
  let fixedLevel = 0;
  for (const rt of available) {
    const sweep = data[rt].by_concurrency ?? {};
    for (const key of Object.keys(sweep)) {
      const level = Number(key);
      if (!Number.isInteger(level) || level <= 0 || level <= fixedLevel) continue;
      let common = true;
      for (const other of available) {
        if (!data[other].by_concurrency?.[key]) {
          common = false;
          break;
        }
      }
      if (common) fixedLevel = level;
    }
  }

  const entries = {};
  for (const rt of available) {
    entries[rt] =
      (fixedLevel && data[rt].by_concurrency?.[String(fixedLevel)]) || data[rt];
  }
  const runtimes = available
    .filter((rt) => entries[rt] && typeof entries[rt].rps === "number")
    .slice()
    .sort((a, b) => entries[b].rps - entries[a].rps);

  const rpsVal = {};
  const p95Val = {};
  const rssVal = {};
  for (const rt of runtimes) {
    const row = entries[rt];
    rpsVal[rt] = row.rps;
    p95Val[rt] = row.latency_ms?.p95 ?? null;
    rssVal[rt] = row.peak_rss_mb ?? null;
  }
  const rpsWin = getWinner(rpsVal, runtimes, true);
  const p95Win = getWinner(p95Val, runtimes, false);
  const rssWin = getWinner(rssVal, runtimes, false);
  const shownLevel = fixedLevel || entries[runtimes[0] || ""]?.concurrency || null;

  const titleCls = large
    ? "text-sm font-semibold uppercase tracking-wider text-zinc-500 dark:text-zinc-400"
    : "text-xs font-semibold uppercase tracking-wider text-zinc-500 dark:text-zinc-400";
  const subCls = large
    ? "mt-1 text-xs text-zinc-400 dark:text-zinc-500"
    : "mt-1 text-[10px] text-zinc-400 dark:text-zinc-500";
  const headCls = large
    ? "text-xs font-semibold uppercase tracking-wider text-zinc-400 dark:text-zinc-500"
    : "text-[10px] font-semibold uppercase tracking-wider text-zinc-400 dark:text-zinc-500";
  const nameCls = large
    ? "truncate text-sm font-medium text-zinc-700 dark:text-zinc-300"
    : "truncate text-[11px] font-medium text-zinc-700 dark:text-zinc-300";
  const barCls = large
    ? "h-4 flex-1 overflow-hidden rounded-full bg-zinc-100 dark:bg-zinc-800"
    : "h-3 flex-1 overflow-hidden rounded-full bg-zinc-100 dark:bg-zinc-800";
  const valCls = large
    ? "shrink-0 text-right text-sm tabular-nums "
    : "shrink-0 text-right text-[11px] tabular-nums ";

  return source && runtimes.length > 0 ? (
    <div>
      <div className="mb-3">
        <div className={titleCls}>
          Complete-stack JSON API · Hono + Zod + jose + Postgres
        </div>
        <div className={subCls}>
          {shownLevel ? "C=" + shownLevel + " fixed concurrency · " : ""}
          throughput, p95 latency and peak RSS at the same load
        </div>
      </div>

      <div className={"mb-2 grid grid-cols-12 gap-2 " + headCls}>
        <div className="col-span-3">Runtime</div>
        <div className="col-span-3 text-left">Throughput, req/s ↑</div>
        <div className="col-span-3 text-left">p95 latency ↓</div>
        <div className="col-span-3 text-left">Peak RSS ↓</div>
      </div>

      <div className={large ? "space-y-3" : "space-y-2"}>
        {runtimes.map((rt) => {
          const row = entries[rt];
          const lat = row.latency_ms ?? {};
          const brand = BRAND[rt] || {
            bar: "bg-zinc-400 dark:bg-zinc-500",
            text: "text-zinc-900 dark:text-zinc-100 font-semibold",
            dimText: "text-zinc-500 tabular-nums",
          };
          return (
            <div className="grid grid-cols-12 items-center gap-2">
              <div
                className="col-span-3 flex min-w-0 items-center gap-1.5"
                title={
                  "C=" +
                  row.concurrency +
                  " · p50 " +
                  lat.p50 +
                  " ms, p95 " +
                  lat.p95 +
                  " ms, p99 " +
                  lat.p99 +
                  " ms · peak RSS " +
                  row.peak_rss_mb +
                  " MB"
                }
              >
                <RuntimeIcon name={rt} />
                <div className="min-w-0">
                  <div className={nameCls}>{LABELS[rt] || rt}</div>
                  <div className="text-[10px] font-normal tabular-nums text-zinc-400 dark:text-zinc-500">
                    C={row.concurrency}
                  </div>
                </div>
              </div>

              <div className="col-span-3 flex items-center gap-1.5 pr-1">
                <div className={barCls}>
                  <div
                    className={"h-full rounded-full " + brand.bar}
                    style={{ width: getPct(rpsVal, runtimes, rt) + "%" }}
                  />
                </div>
                <span
                  className={
                    (large ? "w-14 " : "w-11 ") +
                    valCls +
                    (rt === rpsWin ? brand.text : brand.dimText)
                  }
                >
                  {fmtRps(rpsVal[rt])}
                </span>
              </div>

              <div className="col-span-3 flex items-center gap-1.5 pr-1">
                <div className={barCls}>
                  <div
                    className={"h-full rounded-full opacity-80 " + brand.bar}
                    style={{ width: getPct(p95Val, runtimes, rt) + "%" }}
                  />
                </div>
                <span
                  className={
                    (large ? "w-16 " : "w-12 ") +
                    valCls +
                    (rt === p95Win ? brand.text : brand.dimText)
                  }
                >
                  {fmtMs(p95Val[rt])}
                </span>
              </div>

              <div className="col-span-3 flex items-center gap-1.5">
                <div className={barCls}>
                  <div
                    className={"h-full rounded-full opacity-80 " + brand.bar}
                    style={{ width: getPct(rssVal, runtimes, rt) + "%" }}
                  />
                </div>
                <span
                  className={
                    (large ? "w-14 " : "w-12 ") +
                    valCls +
                    (rt === rssWin ? brand.text : brand.dimText)
                  }
                >
                  {fmtMb(rssVal[rt])}
                </span>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  ) : null;
}
