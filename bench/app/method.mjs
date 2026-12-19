// Builds the published `app_method` block from the environment, the generated
// plan and the final Postgres snapshot. No measured number lives here — only
// what the benchmark was, derived from the files the run actually used.
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import os from "node:os";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import {
  JWT_TTL_SECONDS,
  MAX_SLOTS,
  PBKDF2_ITERATIONS,
  PG,
  USERS,
  ITEMS,
} from "./config.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const bench = join(here, "..");

const env = process.env;
const plan = JSON.parse(readFileSync(env.APP_PLAN_FILE, "utf8"));
const db = JSON.parse(readFileSync(env.APP_DB_SNAPSHOT, "utf8"));

function packageVersion(name) {
  try {
    const pkg = JSON.parse(
      readFileSync(join(bench, "node_modules", name, "package.json"), "utf8"),
    );
    return pkg.version ?? null;
  } catch {
    return null;
  }
}

function commandVersion(command, args) {
  const result = spawnSync(command, args, { encoding: "utf8" });
  const out = (result.stdout || result.stderr || "").trim();
  if (result.status !== 0 || !out) return null;
  return out.split("\n")[0].trim();
}

function fileLine(path, pattern) {
  try {
    const text = readFileSync(path, "utf8");
    return text.match(pattern)?.[1]?.trim() ?? null;
  } catch {
    return null;
  }
}

// The driver source is the single definition of the weighted mix; read it
// rather than restating the numbers here where they could drift.
function workloadWeights() {
  const src = readFileSync(join(here, "driver/src/main.rs"), "utf8");
  const block = src.match(/const WEIGHTED:[\s\S]*?= &\[([\s\S]*?)\n\];/);
  if (!block) throw new Error("could not find WEIGHTED in driver/src/main.rs");
  const weights = {};
  for (const m of block[1].matchAll(/\("([a-z_]+)",\s*(\d+)\)/g)) {
    weights[m[1]] = Number(m[2]);
  }
  if (Object.keys(weights).length === 0) throw new Error("empty workload weights");
  return weights;
}

const orders = {};
for (const entry of plan.entries) {
  const c = String(entry.concurrency);
  const r = String(entry.rep);
  if (!orders[c]) orders[c] = {};
  if (!orders[c][r]) orders[c][r] = [];
  orders[c][r].push(entry.runtime);
}

const cpuModel = fileLine("/proc/cpuinfo", /^model name\s*:\s*(.+)$/m);
const memTotalKb = Number(fileLine("/proc/meminfo", /^MemTotal:\s+(\d+)/m) ?? 0);
const osName = fileLine("/etc/os-release", /^PRETTY_NAME="?([^"\n]+)"?/m);

const hostUrl = new URL(env.APP_PG_URL);
const pgHost = `${hostUrl.hostname}:${hostUrl.port || "5432"}`;
const pinned = env.APP_PIN_ENABLED === "1";

const method = {
  app: {
    name: "complete-stack JSON API",
    description:
      "One shared Hono JSON app (Zod validation, jose HS256 JWT auth, Postgres) on all four runtimes; only HTTP server glue and the Postgres driver adapter differ.",
    shared_module: "bench/app/app.mjs",
    framework: `Hono ${packageVersion("hono") ?? "unknown"}`,
    validation: `Zod ${packageVersion("zod") ?? "unknown"}`,
    auth: {
      jwt: `jose ${packageVersion("jose") ?? "unknown"} HS256`,
      ttl_s: JWT_TTL_SECONDS,
      password_hash: {
        algorithm: "PBKDF2-HMAC-SHA256",
        iterations: PBKDF2_ITERATIONS,
        derived_bits: 256,
        salt: "bench-salt-<user id>, unique per seeded user (fixed seed)",
      },
    },
    workload: {
      shape: "JSON API only: reads, writes with audit transactions, auth, health, validation and error paths",
      mix_weights: workloadWeights(),
      expected_errors:
        "4xx paths are asserted per scenario (status, error code and issue path); malformed JSON, invalid parameter, invalid/expired JWT and missing fields are expected outcomes, not errors. Any unexpected status, body mismatch, 5xx, timeout or connection failure fails the section.",
      driver: {
        language: "Rust",
        crate: "bench/app/driver",
        http_client: "hyper 1.13 HTTP/1.1, one keep-alive connection per worker",
        concurrency_levels: env.APP_CONCURRENCIES.split(/\s+/).map(Number),
        requests_per_rep: Number(env.APP_REQUESTS),
        warmup_requests: Number(env.APP_WARMUP),
        warmup:
          "discarded weighted mix on fresh connections, including write routes, transactions and prepared statements; its database effects are cleared by direct SQL cleanup before the measured window so the server process stays warm and every measured rep starts from the seeded template state",
        reps_per_runtime_concurrency: Number(env.APP_REPS),
        aggregate:
          "best throughput rep per runtime and concurrency; headline published result is the highest-throughput concurrency in the sweep (capped at C=128 — best tested, not a saturation ceiling)",
        timeout_ms: 10_000,
        parity_algorithm: "FNV-1a checksum over deterministic probe responses",
        schedule:
          "exact weighted quotas split across workers at every concurrency and runtime; each worker's seeded order executes open-item operations only after its own creates and never deletes more items than it created, so there is no fallback remapping and the executed mix matches the weights",
        quality_gates: {
          executed_mix:
            "every measured rep's scenario counts must equal the largest-remainder split of requests by the published weights; any difference, unexpected scenario or missing scenario fails aggregation and validation",
          spread_pct: "reject a runtime/concurrency cell whose worst-to-best throughput spread exceeds 10%",
          cov_pct: "reject a runtime/concurrency cell whose throughput coefficient of variation exceeds 10%",
          errors:
            "any unexpected status/body, 5xx, timeout or connection failure aborts the run",
        },
        sweep_note:
          "the driver caps concurrency at 128; a peak at the top level is the best tested, not a measured saturation point",
        fidelity:
          "every response status and JSON shape/fields validated; writes tracked and final DB state verified after every measured rep",
        scenarios:
          "weighted deterministic mix: authenticated reads (list, search, detail, me), transactional writes with audit (create, update, delete, plus a stable slot row), auth paths (valid/wrong/unknown login, missing/invalid/expired JWT), validation and error paths (malformed JSON, bad query/param, missing fields, missing item) and health; per-scenario p50/p95/p99 published for the winning rep",
      },
    },
  },
  database: {
      engine: "PostgreSQL",
      version: db.server_version ?? null,
      host: pgHost,
      database: db.db ?? null,
      settings: {
        max_connections: db.max_connections ?? null,
        shared_buffers: db.shared_buffers ?? null,
        work_mem: db.work_mem ?? null,
      },
      schema: `users ${USERS}, items ${ITEMS}, audit (identity) with indexes on items(user_id,id), items(user_id,title text_pattern_ops) and audit(user_id,id); ANALYZE after seed`,
      pool: {
        max: PG.poolMax,
        idle_timeout_ms: PG.idleTimeoutMs,
        connect_timeout_ms: PG.connectTimeoutMs,
        acquire_timeout_ms: PG.acquireTimeoutMs,
        statement_timeout_ms: PG.statementTimeoutMs,
        prepared_statements: true,
        prepared_statement_cache: PG.preparedStatementCacheSize,
        application_name: PG.applicationName,
        sslmode: "disable",
        asymmetry:
          "runtime:db has an explicit 10s acquireTimeout and a 100-statement cache cap; postgres.js has no acquire-timeout option and caches prepared statements per connection without a size option",
        concurrency_note:
          "pool max is 32 connections; at concurrency above 32 extra requests can wait for a pooled connection in each runtime's driver, so those levels include pool-queue time",
      },
      fresh_state:
        "working database recreated from a seeded template database before every measured rep; template seeded once per run",
    },
    runtimes: {
      node: {
        server: `@hono/node-server ${packageVersion("@hono/node-server") ?? "unknown"} (node:http)`,
        database_driver: `postgres.js ${packageVersion("postgres") ?? "unknown"}`,
        module_loading: "shared app.mjs imported from source",
      },
      bun: {
        server: "Bun.serve",
        database_driver: `postgres.js ${packageVersion("postgres") ?? "unknown"}`,
        module_loading: "shared app.mjs imported from source",
      },
      deno: {
        server: "Deno.serve",
        database_driver: `postgres.js ${packageVersion("postgres") ?? "unknown"}`,
        module_loading: "shared app.mjs imported from source",
      },
      esrun: {
        server: "runtime:http",
        database_driver: "@opentf/esrun-postgres via runtime:db (staged packages/postgres/dist)",
        module_loading: "shared app.mjs imported from source",
      },
    },
    measurement: {
      seed: Number(env.APP_SEED),
      order_seed: plan.order_seed,
      order_by_concurrency_and_rep: orders,
      cpu_pinning: {
        enabled: pinned,
        server: env.APP_SERVER_CPUS || null,
        driver: env.APP_LOAD_CPUS || null,
        postgres: "unpinned (local container shares the machine)",
        note:
          "pinning uses logical CPU numbers; on SMT CPUs the two halves can be sibling threads of the same physical cores, so isolation is logical rather than physical (the same split applies to every runtime)",
      },
      driver_threads: Number(env.APP_DRIVER_THREADS),
      latency: "request latency over all measured requests of the winning rep; p50/p95/p99",
      throughput: "completed validated requests / measured wall seconds",
      server_cpu:
        "server process user+system CPU from /proc/<pid>/stat across the measured window; µs/req = CPU time / requests",
      server_rss: "peak resident set (VmHWM) of the server process after the measured window",
      driver_cpu: "load-driver process user+system CPU from /proc/self/stat across the measured window",
      db_cpu:
        "user+system CPU of the Postgres postmaster and its process tree from /proc across the measured window",
      db_stats:
        "deltas of pg_stat_database (xact_commit+xact_rollback, tuple activity, blks_hit/blks_read) and connection counts across the measured window",
      errors: "error_pct is the share of measured requests that failed validation or timed out; any such failure aborts the section",
    },
    environment: {
      cpu: cpuModel,
      cores: os.cpus().length,
      arch: os.arch(),
      memory_gb: memTotalKb ? Math.round((memTotalKb / 1024 / 1024) * 10) / 10 : null,
      kernel: os.release(),
      os: osName,
      node: process.version,
      bun: commandVersion("bun", ["--version"]),
      deno: commandVersion("deno", ["--version"]),
      esrun: commandVersion(env.APP_ESRUN_BIN || join(bench, "../target/release/esrun"), ["--version"]),
      postgres: db.server_version ?? null,
    },
    caveats: [
      "Single machine; server and load driver are pinned to disjoint logical CPU sets (on SMT CPUs these can share physical cores), PostgreSQL is a local container and is not pinned; the same split applies to every runtime.",
      "Pool max is 32 connections: above C=32, extra requests mostly wait for a pooled connection in each runtime's driver (postgres.js queue vs runtime:db acquire queue).",
      "The concurrency sweep stops at C=128; Node, Bun and Deno were still gaining throughput at the top of the sweep, so the published peak is the best tested concurrency, not a saturation ceiling.",
      "Warmup includes writes; its database effects are cleared by direct SQL before each measured window while the server's routes and prepared-statement caches stay warm.",
      "esrun uses its own runtime:db Postgres driver while Node, Bun and Deno use postgres.js — the comparison is the complete stack each runtime would ship, not Postgres drivers alone (see the PostgreSQL driver benchmark).",
      "PBKDF2 runs in WebCrypto crypto.subtle on every runtime; login paths (valid, wrong password, unknown user) are a deliberately small share of the mix.",
      "The dataset is small enough to stay in memory and page cache; this measures runtime + framework + validation + auth + driver + local Postgres, not disk I/O.",
      "One machine, one version of each runtime; treat differences as relative, not absolute.",
    ],
};

process.stdout.write(`${JSON.stringify(method)}\n`);
