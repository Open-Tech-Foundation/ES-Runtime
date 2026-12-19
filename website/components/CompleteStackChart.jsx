// Complete-stack JSON API chart for the homepage Benchmarks section: one
// shared Hono + Zod + jose + Postgres app across runtimes, driven by the Rust
// load generator. Throughput, p95 latency and peak RSS are from each runtime's
// best-throughput concurrency in the sweep.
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
  return typeof v === "number" ? v.toLocaleString("en-US") : "n/a";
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
  const runtimes = ORDER.filter((rt) => data[rt] && typeof data[rt].rps === "number")
    .slice()
    .sort((a, b) => data[b].rps - data[a].rps);

  const rpsVal = {};
  const p95Val = {};
  const rssVal = {};
  for (const rt of runtimes) {
    rpsVal[rt] = data[rt].rps;
    p95Val[rt] = data[rt].latency_ms?.p95 ?? null;
    rssVal[rt] = data[rt].peak_rss_mb ?? null;
  }
  const rpsWin = getWinner(rpsVal, runtimes, true);
  const p95Win = getWinner(p95Val, runtimes, false);
  const rssWin = getWinner(rssVal, runtimes, false);

  const titleCls = large
    ? "text-sm font-semibold uppercase tracking-wider text-zinc-500 dark:text-zinc-400"
    : "text-xs font-semibold uppercase tracking-wider text-zinc-500 dark:text-zinc-400";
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
      <div className="mb-3 flex items-center justify-between">
        <span className={titleCls}>
          Complete-stack JSON API · Hono + Zod + jose + Postgres
        </span>
      </div>

      <div className={"mb-2 grid grid-cols-12 gap-2 " + headCls}>
        <div className="col-span-3">Runtime</div>
        <div className="col-span-3 text-left">Throughput, req/s ↑</div>
        <div className="col-span-3 text-left">p95 latency ↓</div>
        <div className="col-span-3 text-left">Peak RSS ↓</div>
      </div>

      <div className={large ? "space-y-3" : "space-y-2"}>
        {runtimes.map((rt) => {
          const row = data[rt];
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
                  "Best throughput at C=" +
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
