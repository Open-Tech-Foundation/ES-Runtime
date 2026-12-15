// Test-runner speed and memory as small multiples: one panel of runners per
// suite shape. Wall time is the ranking column — rows are ordered fastest
// first and numbered — and peak RSS sits beside it, because a runner that wins
// on time can still cost the most RAM. Each panel is scaled to its own slowest
// runner in each column: a 40-file run is seconds while a one-test run is
// milliseconds, so bars compare runners within a shape, not shapes with each
// other. `large` is the home-page card sizing.
//
// Data comes from bench/test-runner/run.mjs via bench.results_test_runner
// (median wall time), bench.test_runner_spread (its quartiles, shown on
// hover), bench.results_test_runner_rss (peak memory of the whole process
// tree) and bench.test_runner_method. Memory is hidden when it was not
// measured, so the chart degrades to the wall-time comparison rather than
// inventing bars.
//
// NOTE: same compiler constraint as the other charts — non-render computations
// use plain loops, dynamic styles are objects.
import bench from "../src/benchmarks.js";
import { LABELS, ORDER } from "../src/runtimes.js";
import RuntimeIcon from "./RuntimeIcon.jsx";

const SHAPES = [
  "boot",
  "one_file",
  "one_file_large",
  "many_files",
  "many_files_serial",
  "ts_graph",
  "async_tests",
];
// Vitest is a third-party runner, not a runtime, so it follows the runtimes.
const RUNNER_LABELS = { vitest: "Vitest" };
const META = {
  bun: {
    bar: "bg-rose-500 dark:bg-rose-400",
    win: "text-rose-700 dark:text-rose-400 font-bold",
  },
  deno: {
    bar: "bg-zinc-900 dark:bg-zinc-100",
    win: "text-zinc-900 dark:text-zinc-100 font-bold",
  },
  esrun: {
    bar: "bg-orange-500 dark:bg-orange-400",
    win: "text-orange-700 dark:text-orange-400 font-bold",
  },
  vitest: {
    bar: "bg-lime-600 dark:bg-lime-400",
    win: "text-lime-700 dark:text-lime-400 font-bold",
  },
};
const PLAIN = "text-zinc-600 dark:text-zinc-400 font-medium";
const RANK = "text-zinc-400 dark:text-zinc-500";

// The harness publishes each shape's label; the counts are the fallback.
function shape(scenario) {
  if (scenario.label) return scenario.label;
  const files = scenario.files + " file" + (scenario.files === 1 ? "" : "s");
  const tests =
    scenario.tests.toLocaleString("en-US") + " test" + (scenario.tests === 1 ? "" : "s");
  return files + " · " + tests;
}

function fmtMs(v) {
  return typeof v === "number" ? v.toLocaleString("en-US") + " ms" : "n/a";
}

function fmtMb(v) {
  return typeof v === "number" ? v + " MB" : "n/a";
}

// Fastest first, so each panel is its own ranking. A runner with no number
// sinks to the bottom rather than sorting as zero.
function ranked(data, id, runners) {
  const out = runners.slice();
  out.sort((a, b) => {
    const va = data[id]?.[a];
    const vb = data[id]?.[b];
    if (typeof va !== "number") return 1;
    if (typeof vb !== "number") return -1;
    return va - vb;
  });
  return out;
}

function maxOf(data, id, runners) {
  let max = 0;
  for (const rt of runners) {
    const v = data[id]?.[rt];
    if (typeof v === "number" && v > max) max = v;
  }
  return max;
}

// Lower is better in both columns, so the bar is the share of the slowest —
// not the best — runner. A floor keeps the fastest bar visible when the spread
// is 18×.
function pct(data, id, rt, runners) {
  const v = data[id]?.[rt];
  const max = maxOf(data, id, runners);
  if (typeof v !== "number" || !max) return 0;
  return Math.max((v / max) * 100, 2) + "%";
}

function fastest(data, id, runners) {
  let best = Infinity;
  let winner = null;
  for (const rt of runners) {
    const v = data[id]?.[rt];
    if (typeof v === "number" && v < best) {
      best = v;
      winner = rt;
    }
  }
  return winner;
}

// The hover text: the command, and how firm the median is.
function detail(command, cell) {
  if (!cell) return command;
  return (
    command +
    " — median of " +
    cell.n +
    " runs; middle half " +
    cell.p25.toLocaleString("en-US") +
    "–" +
    cell.p75.toLocaleString("en-US") +
    " ms"
  );
}

function runnersOf(data, id) {
  const row = data[id] || {};
  const out = [];
  for (const rt of [...ORDER, "vitest"]) {
    if (typeof row[rt] === "number") out.push(rt);
  }
  return out;
}

export default function TestRunnerChart({ large = false }) {
  const data = bench.results_test_runner || {};
  const rss = bench.results_test_runner_rss || {};
  const spread = bench.test_runner_spread || {};
  const method = bench.test_runner_method || {};
  const shapes = SHAPES.filter((id) => method.scenarios?.[id] && data[id]);
  const runners = runnersOf(data, shapes[0]);
  const hasMemory = shapes.some((id) => maxOf(rss, id, runners) > 0);

  const nameCls = large
    ? "text-sm font-medium text-zinc-700 dark:text-zinc-300"
    : "text-[11px] font-medium text-zinc-700 dark:text-zinc-300";
  const headCls = large
    ? "text-xs font-semibold uppercase tracking-wider text-zinc-500 dark:text-zinc-400"
    : "text-[10px] font-semibold uppercase tracking-wider text-zinc-500 dark:text-zinc-400";
  const timeCls = large ? "w-20 text-sm" : "w-16 text-[11px]";
  const memCls = large ? "w-16 text-sm" : "w-12 text-[10px]";
  const trackCls = large
    ? "h-2.5 flex-1 overflow-hidden rounded-full bg-zinc-100 dark:bg-zinc-800"
    : "h-2 flex-1 overflow-hidden rounded-full bg-zinc-100 dark:bg-zinc-800";
  const rankCls = large
    ? "hidden w-4 shrink-0 text-right text-sm tabular-nums sm:inline"
    : "hidden w-3 shrink-0 text-right text-[10px] tabular-nums sm:inline";
  // Two columns below sm — memory drops under the name — three from sm up.
  const rowCls =
    "grid items-center gap-x-2 gap-y-0.5 " +
    (hasMemory
      ? "grid-cols-[minmax(0,3fr)_minmax(0,5fr)] sm:grid-cols-[minmax(0,3fr)_minmax(0,5fr)_minmax(0,4fr)]"
      : "grid-cols-[minmax(0,3fr)_minmax(0,5fr)]");
  const pad = large
    ? ""
    : "mt-3 rounded-xl border border-zinc-200 bg-white p-5 dark:border-zinc-800 dark:bg-zinc-900 sm:p-6";

  return shapes.length > 0 ? (
    <div className={pad}>
      <div className={"mb-4 " + headCls + " " + rowCls}>
        <div>Runner</div>
        <div>Wall time (lower ↓)</div>
        {hasMemory ? (
          <div className="hidden sm:block">Peak memory, all processes (lower ↓)</div>
        ) : null}
      </div>
      <div className="space-y-6">
        {shapes.map((id) => {
          const order = ranked(data, id, runners);
          const timeWin = fastest(data, id, runners);
          const memWin = hasMemory ? fastest(rss, id, runners) : null;
          return (
            <div>
              <div className={"mb-3 " + (large ? "text-sm" : "text-[11px]") + " font-semibold text-zinc-700 dark:text-zinc-300"}>
                {shape(method.scenarios[id])}
              </div>
              <div className={large ? "space-y-3" : "space-y-2"}>
                {order.map((rt, index) => {
                  const meta = META[rt] || { bar: "bg-zinc-400", win: "font-bold" };
                  const t = data[id]?.[rt];
                  const m = rss[id]?.[rt];
                  const timeWon = rt === timeWin;
                  const memWon = hasMemory && rt === memWin;
                  return (
                    <div className={rowCls} title={detail(method.commands?.[rt], spread[id]?.[rt])}>
                      <div className="flex min-w-0 items-center gap-1.5">
                        <span className={rankCls + " " + (timeWon ? meta.win : RANK)}>
                          {index + 1}
                        </span>
                        <RuntimeIcon name={rt} />
                        <span className="min-w-0">
                          <span className={nameCls + " block truncate"}>
                            {LABELS[rt] || RUNNER_LABELS[rt] || rt}
                          </span>
                          {hasMemory ? (
                            <span
                              className={
                                "block truncate tabular-nums sm:hidden " +
                                (memWon ? meta.win : PLAIN)
                              }
                            >
                              {fmtMb(m)}
                            </span>
                          ) : null}
                        </span>
                      </div>
                      <div className="flex items-center gap-1.5">
                        <div className={trackCls}>
                          <div
                            className={"h-full rounded-full " + meta.bar}
                            style={{ width: pct(data, id, rt, runners) }}
                          />
                        </div>
                        <span
                          className={
                            timeCls + " shrink-0 text-right tabular-nums " + (timeWon ? meta.win : PLAIN)
                          }
                        >
                          {fmtMs(t)}
                        </span>
                      </div>
                      {hasMemory ? (
                        <div className="hidden items-center gap-1.5 sm:flex">
                          <div className={trackCls}>
                            <div
                              className={"h-full rounded-full opacity-80 " + meta.bar}
                              style={{ width: pct(rss, id, rt, runners) }}
                            />
                          </div>
                          <span
                            className={
                              memCls + " shrink-0 text-right tabular-nums " + (memWon ? meta.win : PLAIN)
                            }
                          >
                            {fmtMb(m)}
                          </span>
                        </div>
                      ) : null}
                    </div>
                  );
                })}
              </div>
            </div>
          );
        })}
      </div>
      <p className="mt-5 text-xs text-zinc-500 dark:text-zinc-400">
        Rows are ranked by median wall time, fastest first; hover a row for its
        spread. Each shape is scaled to its own slowest runner, so shorter is
        faster. Memory is the peak of the whole process tree — workers and
        per-file processes included, shared pages once — measured on separate
        runs; the runtime's own code, already in the page cache, is not counted.
      </p>
    </div>
  ) : null;
}
