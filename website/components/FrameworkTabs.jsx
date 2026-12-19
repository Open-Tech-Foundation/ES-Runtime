// Tab switcher for the homepage Benchmarks section: request throughput
// (Hono vs Elysia vs h3 per runtime), complete-stack JSON API throughput and
// latency, dev-server startup (vite vs oj vs esdev vs bun), production build
// time (same four tools plus esbuild), database queries/sec (Postgres and
// MySQL, one card per row), and test-runner wall time (bun test vs deno test
// vs vitest vs esdev test). Every panel reads the generated benchmark data;
// the tab state is the only thing this component owns.
import bench from "../src/benchmarks.js";
import BuildChart from "./BuildChart.jsx";
import CompleteStackChart from "./CompleteStackChart.jsx";
import DevServerChart from "./DevServerChart.jsx";
import DbQpsChart from "./DbQpsChart.jsx";
import RpsChart from "./RpsChart.jsx";
import TestRunnerChart from "./TestRunnerChart.jsx";

// The selected tab keeps the white pill but draws its outline in the theme's
// primary colour, so the active view is visible without relying on contrast
// alone. The border is on every tab, transparent when inactive, so switching
// does not move the labels by a pixel.
const TAB = "shrink-0 rounded-full border-2 px-4 py-1.5 text-sm";

function tabClass(active) {
  return active
    ? TAB +
        " border-brand-500 bg-white font-semibold text-zinc-900 shadow-xs dark:border-brand-400 dark:bg-zinc-700 dark:text-zinc-100 transition-all"
    : TAB +
        " border-transparent font-medium text-zinc-500 hover:text-zinc-800 dark:text-zinc-400 dark:hover:text-zinc-200 transition-colors";
}

export default function FrameworkTabs() {
  let tab = $state("req");

  return (
    <div>
      <div className="mb-8 flex justify-center">
        <div role="group" aria-label="Benchmark views" className="flex max-w-full items-center gap-1 overflow-x-auto rounded-full bg-zinc-100 p-1 dark:bg-zinc-800/80">
          <button type="button" aria-pressed={tab === "req"} onclick={() => (tab = "req")} className={tabClass(tab === "req")}>
            Request throughput
          </button>
          <button type="button" aria-pressed={tab === "app"} onclick={() => (tab = "app")} className={tabClass(tab === "app")}>
            Complete stack
          </button>
          <button type="button" aria-pressed={tab === "dev"} onclick={() => (tab = "dev")} className={tabClass(tab === "dev")}>
            Dev server
          </button>
          <button type="button" aria-pressed={tab === "build"} onclick={() => (tab = "build")} className={tabClass(tab === "build")}>
            Build time
          </button>
          <button type="button" aria-pressed={tab === "test"} onclick={() => (tab = "test")} className={tabClass(tab === "test")}>
            Test runner
          </button>
          <button type="button" aria-pressed={tab === "db"} onclick={() => (tab = "db")} className={tabClass(tab === "db")}>
            Database QPS
          </button>
        </div>
      </div>

      {tab === "req" ? (
        <div>
          <div className="mx-auto max-w-4xl space-y-6">
            <div className="rounded-2xl border border-zinc-200 bg-white p-8 shadow-sm dark:border-zinc-800 dark:bg-zinc-900">
              <RpsChart server="hono" icon="hono" title="Hono hello-world" large sort="rps" />
            </div>
            <div className="rounded-2xl border border-zinc-200 bg-white p-8 shadow-sm dark:border-zinc-800 dark:bg-zinc-900">
              <RpsChart server="elysia" icon="elysia" title="Elysia hello-world" large sort="rps" />
            </div>
            <div className="rounded-2xl border border-zinc-200 bg-white p-8 shadow-sm dark:border-zinc-800 dark:bg-zinc-900">
              <RpsChart server="h3" icon="h3" title="h3 hello-world" large sort="rps" />
            </div>
          </div>
          <p className="mx-auto mt-8 max-w-3xl text-center text-sm text-zinc-500 dark:text-zinc-400">
            The same plaintext hello-world through three frameworks over
            loopback, driven by oha at 100 connections — best of three runs.
            Hono and h3 run from source; Elysia is measured on the esdev bundle
            every runtime serves (esrun is ESM-only), and Node serves all three
            through the same{" "}
            <code className="font-mono">@hono/node-server</code> glue, so the
            delta is route handling, not the adapter.{" "}
            <a
              href="/docs/benchmarks"
              className="font-medium text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
            >
              How it is measured →
            </a>
          </p>
        </div>
      ) : tab === "app" ? (
        <div>
          <div className="mx-auto max-w-4xl rounded-2xl border border-zinc-200 bg-white p-8 shadow-sm dark:border-zinc-800 dark:bg-zinc-900">
            <CompleteStackChart large />
          </div>
          <p className="mx-auto mt-8 max-w-3xl text-center text-sm text-zinc-500 dark:text-zinc-400">
            The same Hono JSON API — Zod validation,{" "}
            <code className="font-mono">jose</code> HS256 JWTs, transactional
            writes with audit and PostgreSQL — on all four runtimes, with{" "}
            <code className="font-mono">postgres.js</code> on Node, Bun and Deno
            and esrun's <code className="font-mono">runtime:db</code> driver. A
            deterministic Rust HTTP driver runs reads, writes, auth,
            validation/error paths and health across a concurrency sweep; every
            response and the final database state are verified on a fresh
            seeded copy each repetition. Throughput, p95 latency and peak RSS
            are compared at the same fixed concurrency — the highest level
            measured for every runtime — so bars do not mix each runtime's
            best-throughput C; the per-runtime peak and full sweep are on the
            benchmarks page.{" "}
            <a
              href="/docs/benchmarks#complete-stack-json-api"
              className="font-medium text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
            >
              How it is measured →
            </a>
          </p>
        </div>
      ) : tab === "dev" ? (
        <div>
          <div className="mx-auto max-w-4xl space-y-6">
            <div className="rounded-2xl border border-zinc-200 bg-white p-8 shadow-sm dark:border-zinc-800 dark:bg-zinc-900">
              <DevServerChart large view="startup" />
            </div>
            {bench.dev_server?.esdev?.hmr_leaf_ms !== undefined ? (
              <div className="rounded-2xl border border-zinc-200 bg-white p-8 shadow-sm dark:border-zinc-800 dark:bg-zinc-900">
                <DevServerChart large view="rebuild" />
              </div>
            ) : null}
          </div>
          <p className="mx-auto mt-8 max-w-3xl text-center text-sm text-zinc-500 dark:text-zinc-400">
            Same 10,000-component React app booted under{" "}
            <code className="font-mono">vite dev</code>,{" "}
            <code className="font-mono">oj dev --bundle</code>,{" "}
            <code className="font-mono">esdev start</code> and{" "}
            <code className="font-mono">bun ./index.html</code> — spawn to
            first paint in a real browser, min of three cold+warm sessions;
            memory is peak RSS. Rebuild is save-to-visible on the warm server:
            a leaf component's text, then the root's, edited on disk and timed
            until the page shows it, however the tool gets it there. The
            fixture shape follows oj's published bench.
          </p>
        </div>
      ) : tab === "build" ? (
        <div>
          <div className="mx-auto max-w-4xl rounded-2xl border border-zinc-200 bg-white p-8 shadow-sm dark:border-zinc-800 dark:bg-zinc-900">
            <BuildChart large />
          </div>
          <p className="mx-auto mt-8 max-w-3xl text-center text-sm text-zinc-500 dark:text-zinc-400">
            Same app, minified production build, min of three runs — every
            leg minifies and builds production React (bun and esbuild need an
            explicit production flag —{" "}
            <code className="font-mono">NODE_ENV=production</code> for bun,{" "}
            <code className="font-mono">--define:process.env.NODE_ENV</code>{" "}
            for esbuild — which the other three default to). Memory is the peak
            RSS sampled during the fastest run. Each output must mount in a real
            browser before its numbers publish.
          </p>
        </div>
      ) : tab === "db" ? (
        <div>
          <div className="mx-auto max-w-4xl space-y-6">
            <div className="rounded-2xl border border-zinc-200 bg-white p-8 shadow-sm dark:border-zinc-800 dark:bg-zinc-900">
              <DbQpsChart db="pg" large />
            </div>
            <div className="rounded-2xl border border-zinc-200 bg-white p-8 shadow-sm dark:border-zinc-800 dark:bg-zinc-900">
              <DbQpsChart db="mysql" large />
            </div>
          </div>
          <p className="mx-auto mt-8 max-w-3xl text-center text-sm text-zinc-500 dark:text-zinc-400">
            100,000 queries of 100 rows, 100 in flight at a time, against local
            Postgres and MySQL 8.4 — every response row-counted and the first
            checksummed, pools of 100 everywhere, best of three runs. Node and
            Deno use postgres.js and mysql2, Bun its built-in{" "}
            <code className="font-mono">Bun.SQL</code> for both, and esrun
            @opentf/esrun-postgres and @opentf/esrun-mysql.{" "}
            <a
              href="/docs/benchmarks"
              className="font-medium text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
            >
              How it is measured →
            </a>
          </p>
        </div>
      ) : (
        <div>
          <div className="mx-auto max-w-4xl rounded-2xl border border-zinc-200 bg-white p-5 shadow-sm dark:border-zinc-800 dark:bg-zinc-900 sm:p-8">
            <TestRunnerChart large />
          </div>
          <p className="mx-auto mt-8 max-w-3xl text-center text-sm text-zinc-500 dark:text-zinc-400">
            The same generated suite through{" "}
            <code className="font-mono">bun test</code>,{" "}
            <code className="font-mono">deno test</code>,{" "}
            <code className="font-mono">vitest run</code> and{" "}
            <code className="font-mono">esdev test</code>, each on its own
            users' API — discovery, module loading, execution and reporting,
            timed around the process, median of 15 runs, with the peak memory of
            every process the runner starts beside it. The cases are the same;
            the last test in each file fails the measurement if an earlier one
            was skipped.{" "}
            <a
              href="/docs/benchmarks#test-runner-speed"
              className="font-medium text-brand-600 hover:text-brand-700 dark:text-brand-400 dark:hover:text-brand-300"
            >
              How it is measured →
            </a>
          </p>
        </div>
      )}
    </div>
  );
}
