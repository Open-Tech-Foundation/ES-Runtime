// Test-runner speed and memory as one matrix: a row per suite shape, a column
// per runner, and a toggle between wall time and peak memory.
//
// A matrix rather than a panel of bars per shape, because the shapes span
// three orders of magnitude (5 ms to 4 s): bars scaled per panel shrank the
// fastest runner to a dot, and seven panels re-ranked the runners seven times,
// so no runner could be followed down the page. Here the columns are ranked
// once per measure and hold that order in every row, the number is the
// figure itself, and each cell says how far it is from the best in its row.
// The best cell is drawn in its runner's colour. The thin bar is
// scaled within its row only, and never carries identity on its own: the
// column header names the runner.
//
// Data comes from bench/test-runner/run.mjs via bench.results_test_runner
// (median wall time), bench.test_runner_spread (its quartiles, on hover),
// bench.results_test_runner_rss_largest (resident: peak RSS of the largest
// process — the figure people mean by "how much RAM"), under it
// bench.results_test_runner_rss (total: the peak of memory the run allocated
// across all its processes, workers included, code already in the page cache
// not counted, so it can be below resident), and
// bench.test_runner_method. The memory toggle is hidden when memory was not
// measured.
//
// NOTE: same compiler constraint as the other charts — non-render computations
// use plain loops, dynamic styles are objects.
import bench from "../src/benchmarks.js";
import { LABELS } from "../src/runtimes.js";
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
// What each shape isolates, so a row says why it is there.
const HINTS = {
  boot: "start-up",
  one_file: "a small file",
  one_file_large: "per-test cost",
  many_files: "files, as each runner ships",
  many_files_serial: "files, scheduling taken out",
  ts_graph: "closest to a real suite",
  async_tests: "awaiting each case",
};
// Every runner this chart knows. Columns are ranked per measure (see
// `ranked`), so this order only decides ties. The esrun column is `esdev test`.
const RUNNERS = ["bun", "deno", "esrun", "vitest"];
const NAMES = { esrun: "esdev", vitest: "Vitest" };
const BAR = {
  bun: "bg-rose-500 dark:bg-rose-400",
  deno: "bg-zinc-700 dark:bg-zinc-300",
  esrun: "bg-orange-500 dark:bg-orange-400",
  vitest: "bg-lime-600 dark:bg-lime-400",
};
// The best cell in a row is drawn in its runner's own colour, as the rest of
// the site's charts mark a winner, so Bun stays rose wherever it leads.
const WIN = {
  bun: "font-semibold text-rose-600 dark:text-rose-400",
  deno: "font-semibold text-zinc-900 dark:text-zinc-100",
  esrun: "font-semibold text-orange-600 dark:text-orange-400",
  vitest: "font-semibold text-lime-700 dark:text-lime-400",
};
const PLAIN = "font-medium text-zinc-800 dark:text-zinc-200";
const MUTED = "text-zinc-400 dark:text-zinc-500";
// The suite column stays put while a narrow screen scrolls the runners, so a
// number is never read without its row. Its background matches the card's.
const STICKY = "sticky left-0 z-10 bg-white dark:bg-zinc-900";

function fmtMs(v) {
  if (v >= 1000) return (v / 1000).toFixed(2) + " s";
  if (v >= 100) return Math.round(v) + " ms";
  return v.toFixed(1) + " ms";
}

function fmtMb(v) {
  return v + " MB";
}

function factor(v, best) {
  const f = v / best;
  return (f < 10 ? f.toFixed(1) : Math.round(f).toLocaleString("en-US")) + "×";
}

function rowStats(row) {
  let best = Infinity;
  let max = 0;
  for (const rt of RUNNERS) {
    const v = row?.[rt];
    if (typeof v !== "number") continue;
    if (v < best) best = v;
    if (v > max) max = v;
  }
  return { best, max };
}

// Columns ranked best first by the geometric mean of a runner's figures over
// the shapes: one order for every row, so a runner can be followed down the
// table, and a mean that a single slow shape cannot dominate the way a sum
// of milliseconds would.
function ranked(runners, data, shapes) {
  const score = {};
  for (const rt of runners) {
    let logs = 0;
    let n = 0;
    for (const id of shapes) {
      const v = data[id]?.[rt];
      if (typeof v === "number" && v > 0) {
        logs += Math.log(v);
        n++;
      }
    }
    score[rt] = n === shapes.length ? logs / n : Infinity;
  }
  return runners.slice().sort((a, b) => score[a] - score[b]);
}

// The hover text: the command, and how firm the median is.
function detail(command, cell) {
  if (!cell) return command || "";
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

// One matrix: a row per shape, a column per runner. Rendered once per measure
// and switched by visibility, because a list renders its rows once — a value
// computed inside a row would not follow a toggle.
function Matrix({ data, fmt, spread, bestWord, extra, extraLabel, shapes, runners: all, method, large }) {
  const runners = ranked(all, data, shapes);
  // A grid rather than a <table>: the docs article styles every table inside
  // it, and this one carries its own look. The roles keep it a table to
  // assistive technology.
  const grid = { gridTemplateColumns: "minmax(9.5rem, 1.6fr) repeat(" + runners.length + ", minmax(6.25rem, 1fr))" };
  const cell = "border-t border-zinc-100 py-3 pl-3 text-right dark:border-zinc-800 sm:pl-4";
  return (
    <div className="-mx-1 overflow-x-auto px-1">
      <div role="table" className="grid min-w-[520px]" style={grid}>
        <div role="row" className="contents">
          <div
            role="columnheader"
            className={STICKY + " pb-3 pr-4 text-xs font-semibold uppercase tracking-wider text-zinc-500 dark:text-zinc-400"}
          >
            Suite
          </div>
          {runners.map((rt) => (
            <div role="columnheader" className="pb-3 pl-3 text-right sm:pl-4" title={method.commands?.[rt]}>
              <span className="inline-flex items-center gap-1.5 text-sm font-semibold text-zinc-800 dark:text-zinc-200">
                <RuntimeIcon name={rt} />
                {NAMES[rt] || LABELS[rt] || rt}
              </span>
            </div>
          ))}
        </div>
        {shapes.map((id) => {
          const row = data[id] || {};
          const { best, max } = rowStats(row);
          return (
            <div role="row" className="contents">
              <div role="rowheader" className={STICKY + " border-t border-zinc-100 py-3 pr-4 dark:border-zinc-800"}>
                <div className={(large ? "text-sm" : "text-[13px]") + " font-medium text-zinc-800 dark:text-zinc-200"}>
                  {method.scenarios[id].label || id}
                </div>
                <div className={"text-xs " + MUTED}>{HINTS[id] || ""}</div>
              </div>
              {runners.map((rt) => {
                const v = row[rt];
                const has = typeof v === "number";
                const won = has && v === best;
                return (
                  <div
                    role="cell"
                    className={cell}
                    title={spread ? detail(method.commands?.[rt], spread[id]?.[rt]) : method.commands?.[rt]}
                  >
                    <div className={"text-sm tabular-nums " + (won ? WIN[rt] : has ? PLAIN : MUTED)}>
                      {has ? fmt(v) : "n/a"}
                    </div>
                    <div className="mt-1.5 ml-auto h-1 w-full max-w-[7rem] overflow-hidden rounded-full bg-zinc-100 dark:bg-zinc-800">
                      {has ? (
                        <div
                          className={"ml-auto h-full rounded-full " + BAR[rt]}
                          style={{ width: Math.max((v / max) * 100, 3) + "%" }}
                        />
                      ) : null}
                    </div>
                    <div className={"mt-1 text-[11px] tabular-nums " + (won ? WIN[rt] : MUTED)}>
                      {has ? (won ? bestWord : factor(v, best)) : ""}
                    </div>
                    {extra && typeof extra[id]?.[rt] === "number" ? (
                      <div className={"text-[11px] tabular-nums " + MUTED}>
                        {fmt(extra[id][rt]) + " " + extraLabel}
                      </div>
                    ) : null}
                  </div>
                );
              })}
            </div>
          );
        })}
      </div>
    </div>
  );
}

export default function TestRunnerChart({ large = false }) {
  let metric = $state("time");
  const times = bench.results_test_runner || {};
  const total = bench.results_test_runner_rss || {};
  const resident = bench.results_test_runner_rss_largest || {};
  const spread = bench.test_runner_spread || {};
  const method = bench.test_runner_method || {};
  const shapes = SHAPES.filter((id) => method.scenarios?.[id] && times[id]);
  const runners = RUNNERS.filter((rt) => shapes.some((id) => typeof times[id]?.[rt] === "number"));
  const hasMemory = shapes.some((id) => rowStats(resident[id]).max > 0);
  // Derived, so the header and toggle follow it; the tables are both
  // rendered and shown by it.
  const memory = $derived(metric === "memory" && hasMemory);

  const pad = large
    ? ""
    : "mt-3 rounded-xl border border-zinc-200 bg-white p-5 dark:border-zinc-800 dark:bg-zinc-900 sm:p-6";
  const toggle = (active) =>
    "rounded-full px-3 py-1 text-xs font-medium transition-colors " +
    (active
      ? "bg-white text-zinc-900 shadow-xs dark:bg-zinc-700 dark:text-zinc-100"
      : "text-zinc-500 hover:text-zinc-800 dark:text-zinc-400 dark:hover:text-zinc-200");

  return shapes.length > 0 ? (
    <div className={pad}>
      <div className="mb-5 flex flex-wrap items-center justify-between gap-3">
        <div className="text-xs font-semibold uppercase tracking-wider text-zinc-500 dark:text-zinc-400">
          {memory ? "Peak memory, resident and total" : "Wall time, median of " + (method.reps || 15) + " runs"} ·
          lower is better
        </div>
        {hasMemory ? (
          <div role="group" aria-label="Measure" className="flex rounded-full bg-zinc-100 p-0.5 dark:bg-zinc-800">
            <button type="button" aria-pressed={!memory} onclick={() => (metric = "time")} className={toggle(!memory)}>
              Wall time
            </button>
            <button type="button" aria-pressed={memory} onclick={() => (metric = "memory")} className={toggle(memory)}>
              Memory
            </button>
          </div>
        ) : null}
      </div>
      <div className={memory ? "hidden" : ""}>
        <Matrix
          data={times}
          fmt={fmtMs}
          spread={spread}
          bestWord="fastest"
          shapes={shapes}
          runners={runners}
          method={method}
          large={large}
        />
      </div>
      {hasMemory ? (
        <div className={memory ? "" : "hidden"}>
          <Matrix
            data={resident}
            extra={total}
            extraLabel="total"
            fmt={fmtMb}
            spread={null}
            bestWord="least"
            shapes={shapes}
            runners={runners}
            method={method}
            large={large}
          />
        </div>
      ) : null}
      <p className="mt-4 text-xs text-zinc-500 dark:text-zinc-400">
        {memory
          ? "Resident is the peak RSS of the runner's largest process — its code included — and is what bars, × and the ranking use. Total is the peak of memory the run allocated across every process it starts, workers and per-file processes included; code already in memory is not counted, so a runtime whose resident set is mostly its own binary shows a total below its resident figure. Both are measured on separate runs. "
          : "Hover a cell for its spread. "}
        Columns are ranked by each runner's geometric mean over every suite. Each row's bars are scaled to that
        row; × is how far a cell is from the best in its row.
      </p>
    </div>
  ) : null;
}
