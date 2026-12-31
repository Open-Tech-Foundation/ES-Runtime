// Regression checks for benchmark tooling; no performance measurements.
// Run: node --test bench/tooling.test.mjs
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createServer } from "node:net";
import { setTimeout as delay } from "node:timers/promises";
import test from "node:test";
import {
  RUNNERS,
  SCENARIOS,
  argsFor,
  childEnv,
  graphModules,
  memoryKb,
  memoryWrapper,
  runOne,
  summarise,
  testFileName,
  writeFixtures,
} from "./test-runner/run.mjs";

const read = (name) => readFileSync(new URL(name, import.meta.url), "utf8");
const hasPython = spawnSync("python3", ["-c", ""], { encoding: "utf8" }).status === 0;

function temporary(fn) {
  const dir = mkdtempSync(join(tmpdir(), "es-bench-tooling-"));
  try {
    fn(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

// Exercise the code used by the publisher rather than a second implementation.
const publisher = read("gen-bench-data.sh");
const merge = publisher.match(/bun -e '(\n  const fs = require\("fs"\);[\s\S]*?)' "\$TMP_COMBINED"/)[1];

for (const name of ["run_rps_hono", "run_rps_h3", "run_rps_elysia", "run_rps_sustained"]) {
  test(`${name} publishes JSON even when text is requested by the caller`, () => {
    temporary((dir) => {
      const esdev = join(dir, "esdev");
      writeFileSync(esdev, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
      const fn = ["run_rps_hono", "run_rps_h3"].includes(name)
        ? publisher.match(new RegExp(`${name}\\(\\) \\{[^\\n]+`))[0]
        : publisher.match(new RegExp(`${name}\\(\\) \\{[\\s\\S]*?\\n\\}`))[0];
      const result = spawnSync("bash", ["-c", `${fn}\nbash() { printf '%s' "$BENCH_RESPONSE_MODE"; }\n${name}`], {
        encoding: "utf8",
        env: { ...process.env, BENCH_RESPONSE_MODE: "text", ESDEV: esdev },
      });
      assert.equal(result.status, 0, result.stderr);
      assert.equal(result.stdout, "json");
    });
  });
}

// The Elysia bundle runs on four runtimes, but its Node branch uses
// @hono/node-server, which imports node:http, node:http2 and node:stream.
// esdev refuses a bundle with imports no non-Node runtime can serve, so the
// publisher aliases those three to a run-time shim. If the alias list drifts
// from what the package imports, or the shim stops exporting what it needs,
// the full publish breaks at rps_elysia.
test("rps_elysia aliases every node built-in its bundle needs", () => {
  const fn = publisher.match(/run_rps_elysia\(\) \{[\s\S]*?\n\}/)[0];
  const shim = read("scripts/node-builtins-shim.js");
  const imports = {
    "node:http": ["STATUS_CODES", "ServerResponse", "createServer"],
    "node:http2": ["Http2ServerRequest", "constants"],
    "node:stream": ["Readable"],
  };
  for (const [specifier, names] of Object.entries(imports)) {
    assert.match(
      fn,
      new RegExp(`--alias=${specifier.replaceAll(":", "\\:")}=\\./scripts/node-builtins-shim\\.js`),
      `${specifier} is not aliased`,
    );
    assert.match(shim, new RegExp(`getBuiltinModule\\("${specifier.replaceAll(":", "\\:")}"\\)`));
    for (const name of names) {
      assert.match(shim, new RegExp(`export const ${name} =`), `${name} is not exported`);
    }
  }
});

for (const cached of [false, true]) {
  test(`scoped refresh preserves unmeasured rows (cached=${cached})`, () => {
    temporary((dir) => {
      const base = {
        rows: { edited: {}, kept: {} },
        results_ms: { edited: { esrun: 10, node: 12 }, kept: { esrun: 20 } },
        results_rss: { edited: { esrun: 30 }, kept: { esrun: 40 } },
        results_http2: { esrun: { narrow_h2: 100 } },
      };
      const patch = {
        rows: base.rows,
        results_ms: { edited: { esrun: 5 } },
        results_rss: { edited: { esrun: 25 } },
      };
      const existing = join(dir, "existing.js");
      const update = join(dir, "update.json");
      const kept = join(dir, "cached.json");
      const out = join(dir, "out.json");
      writeFileSync(existing, `export default ${JSON.stringify(base)}`);
      writeFileSync(update, JSON.stringify(patch));
      writeFileSync(kept, JSON.stringify({ results_ms: { edited: { esrun: 8 } } }));
      const fragments = cached ? [kept, update] : [update];
      const selection = publisher.slice(publisher.indexOf("OWNER_FRAGMENT="), publisher.indexOf("\nbun -e '", publisher.indexOf("OWNER_FRAGMENT=")));
      const owner = spawnSync("bash", ["-c", `${selection}\nprintf '%s' "$OWNER_FRAGMENT"`], {
        encoding: "utf8",
        env: { ...process.env, ROW_SCOPE: "edited", SECTIONS: "workloads", TMP1: kept, PATCHED_FULL: cached ? kept : "" },
      });
      assert.equal(owner.status, 0, owner.stderr);
      assert.equal(owner.stdout, "");
      const result = spawnSync(process.execPath, ["-e", merge, out, existing, owner.stdout, ...fragments], { encoding: "utf8" });
      assert.equal(result.status, 0, result.stderr);
      const value = JSON.parse(readFileSync(out, "utf8"));
      assert.deepEqual(value.results_ms, { edited: { esrun: 5, node: 12 }, kept: { esrun: 20 } });
      assert.deepEqual(value.results_rss, { edited: { esrun: 25 }, kept: { esrun: 40 } });
      assert.deepEqual(value.results_http2, base.results_http2);
    });
  });
}

test("full refresh removes retired workload rows and preserves other sections", () => {
  temporary((dir) => {
    const existing = join(dir, "existing.js");
    const update = join(dir, "update.json");
    const out = join(dir, "out.json");
    writeFileSync(existing, 'export default {"results_ms":{"retired":{"esrun":20}},"results_http2":{"esrun":{"narrow_h2":100}}}');
    writeFileSync(update, '{"results_ms":{"current":{"esrun":5}},"rows":{"current":{}}}');
    const result = spawnSync(process.execPath, ["-e", merge, out, existing, update, update], { encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);
    const value = JSON.parse(readFileSync(out, "utf8"));
    assert.deepEqual(value.results_ms, { current: { esrun: 5 } });
    assert.deepEqual(value.results_http2, { esrun: { narrow_h2: 100 } });
  });
});

test("a re-measured test-runner section drops a runner it no longer reports", () => {
  temporary((dir) => {
    const existing = join(dir, "existing.js");
    const update = join(dir, "update.json");
    const out = join(dir, "out.json");
    writeFileSync(
      existing,
      'export default {"results_test_runner":{"boot":{"node":86,"esrun":19}},"results_test_runner_rss":{"boot":{"node":120,"esrun":36}},"test_runner_spread":{"boot":{"node":{"p25":80,"p75":90,"n":3}}},"test_runner_method":{"aggregate":"min","reps":3},"results_ms":{"kept":{"esrun":20}}}',
    );
    writeFileSync(
      update,
      '{"results_test_runner":{"boot":{"esrun":18}},"results_test_runner_rss":{"boot":{"esrun":35}},"test_runner_spread":{"boot":{"esrun":{"p25":17,"p75":19,"n":15}}},"test_runner_method":{"reps":15}}',
    );
    const result = spawnSync(process.execPath, ["-e", merge, out, existing, update, update], { encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);
    const value = JSON.parse(readFileSync(out, "utf8"));
    // The sections are emitted whole, so a retired runner cannot linger in
    // the times, the memory table or the quartiles.
    assert.deepEqual(value.results_test_runner, { boot: { esrun: 18 } });
    assert.deepEqual(value.results_test_runner_rss, { boot: { esrun: 35 } });
    assert.deepEqual(value.test_runner_spread, { boot: { esrun: { p25: 17, p75: 19, n: 15 } } });
    // The method is replaced too: a field the harness no longer writes (the
    // old "min" aggregate) must not survive beside the new one.
    assert.deepEqual(value.test_runner_method, { reps: 15 });
    assert.deepEqual(value.results_ms, { kept: { esrun: 20 } });
  });
});

const hasScope =
  hasPython &&
  spawnSync("systemd-run", ["--user", "--scope", "--quiet", "--", "true"], { encoding: "utf8" }).status === 0;

// The control the memory figures rest on: four processes holding 8 MB each.
// The tree must count all four; the largest-process figure only one.
test("memory.py reports the whole tree inside a scope, and the largest process", { skip: !hasScope }, () => {
  const script = new URL("./test-runner/memory.py", import.meta.url).pathname;
  const child = "Buffer.alloc(8 << 20).fill(1); setTimeout(() => {}, 400);";
  const parent = `const { spawn } = require("node:child_process");
    let left = 4;
    for (let i = 0; i < 4; i++) spawn(process.execPath, ["-e", ${JSON.stringify(child)}]).on("exit", () => --left || process.exit(0));`;
  const result = spawnSync(
    "systemd-run",
    ["--user", "--scope", "--quiet", "--", "python3", script, process.execPath, "-e", parent],
    { encoding: "utf8" },
  );
  assert.equal(result.status, 0, result.stderr);
  const { tree, largest } = memoryKb(result.stderr);
  assert.ok(tree >= 4 * 8 * 1024, `the tree should hold four 8 MB children, got ${tree} KiB`);
  assert.ok(largest >= 8 * 1024, `the largest process should hold 8 MB, got ${largest} KiB`);
  // Each child's 8 MB is in the tree; one process cannot hold all four.
  assert.ok(largest < tree, `largest ${largest} KiB, tree ${tree} KiB`);
});

test("memory output is read, and a missing figure is null", () => {
  assert.deepEqual(memoryKb("TREE_KB=2048\nMAXRSS_KB=1024\n"), { tree: 2048, largest: 1024 });
  assert.deepEqual(memoryKb("MAXRSS_KB=1024\n"), { tree: null, largest: 1024 });
  assert.deepEqual(memoryKb("TREE_KB=nope\n"), { tree: null, largest: null });
  // Memory passes run in a scope of their own when systemd-run is there, with
  // the largest process alone when it is not, and not at all without python3.
  const scoped = memoryWrapper("py", "sr");
  assert.deepEqual(scoped.slice(0, 5), ["sr", "--user", "--scope", "--quiet", "--"]);
  assert.equal(scoped[5], "py");
  assert.match(scoped[6], /memory\.py$/);
  assert.equal(memoryWrapper("py", null).length, 2);
  assert.equal(memoryWrapper(null, "sr"), null);
});
for (const key of ["pg_qps_method", "mysql_qps_method"]) {
  test(`${key} replaces measured row metadata and preserves unmeasured rows`, () => {
    temporary((dir) => {
      const existing = join(dir, "existing.js");
      const update = join(dir, "update.json");
      const out = join(dir, "out.json");
      const kept = { measure_s: 10, aggregate: "max" };
      const fresh = { queries: 100000, reps: 3, aggregate: "max", spread_pct: { esrun: 2 } };
      writeFileSync(existing, `export default ${JSON.stringify({ [key]: { measured: kept, unmeasured: kept } })}`);
      writeFileSync(update, JSON.stringify({ [key]: { measured: fresh } }));
      const result = spawnSync(process.execPath, ["-e", merge, out, existing, "", update], { encoding: "utf8" });
      assert.equal(result.status, 0, result.stderr);
      assert.deepEqual(JSON.parse(readFileSync(out, "utf8"))[key], { measured: fresh, unmeasured: kept });
    });
  });
}

test("a re-measured app section replaces results_app and app_method outright", () => {
  temporary((dir) => {
    const existing = join(dir, "existing.js");
    const update = join(dir, "update.json");
    const out = join(dir, "out.json");
    writeFileSync(
      existing,
      'export default {"results_app":{"node":{"rps":10},"retired":{"rps":5}},"app_method":{"old":true},"results_ms":{"kept":{"esrun":20}}}',
    );
    writeFileSync(
      update,
      '{"results_app":{"esrun":{"rps":30}},"app_method":{"parity":"0123456789abcdef"}}',
    );
    const result = spawnSync(process.execPath, ["-e", merge, out, existing, update, update], {
      encoding: "utf8",
    });
    assert.equal(result.status, 0, result.stderr);
    const value = JSON.parse(readFileSync(out, "utf8"));
    assert.deepEqual(value.results_app, { esrun: { rps: 30 } });
    assert.deepEqual(value.app_method, { parity: "0123456789abcdef" });
    assert.deepEqual(value.results_ms, { kept: { esrun: 20 } });
  });
});

test("app aggregate publishes the best rep per concurrency with parity and scenarios", () => {
  temporary((dir) => {
    const aggregate = new URL("./app/aggregate.mjs", import.meta.url).pathname;
    const methodPath = join(dir, "method.json");
    const recordsPath = join(dir, "records.json");
    writeFileSync(
      methodPath,
      JSON.stringify({
        app: { name: "app", workload: { mix_weights: { health: 100 } } },
        database: { engine: "PostgreSQL" },
      }),
    );
    const scenario = {
      health: { count: 1200, rps: 600, p50_ms: 1, p95_ms: 2, p99_ms: 3 },
    };
    const record = (runtime, concurrency, rep, rps, parity = "0123456789abcdef") => ({
      runtime,
      concurrency,
      rep,
      requests: 1200,
      rps,
      latency_ms: { p50: 1 + rep, p95: 2 + rep, p99: 3 + rep },
      by_scenario: scenario,
      errors: 0,
      error_pct: 0,
      parity,
    });
    const run = (records) => {
      writeFileSync(recordsPath, JSON.stringify(records));
      return spawnSync(process.execPath, [aggregate, recordsPath, methodPath], {
        encoding: "utf8",
      });
    };
    const good = [
      record("node", 16, 1, 900),
      record("node", 16, 2, 1000),
      record("node", 32, 1, 1200),
      record("bun", 16, 1, 1100),
      record("bun", 32, 1, 1000),
      record("deno", 16, 1, 800),
      record("deno", 32, 1, 850),
      record("esrun", 16, 1, 950),
      record("esrun", 32, 1, 1250),
    ];
    const result = run(good);
    assert.equal(result.status, 0, result.stderr);
    const value = JSON.parse(result.stdout);
    assert.equal(value.app_method.parity, "0123456789abcdef");
    assert.equal(value.app_method.app.name, "app");
    assert.deepEqual(Object.keys(value.results_app), ["node", "bun", "deno", "esrun"]);
    assert.equal(value.results_app.node.rps, 1200);
    assert.equal(value.results_app.node.concurrency, 32);
    assert.equal(value.results_app.node.by_concurrency["16"].rps, 1000);
    assert.equal(value.results_app.node.by_concurrency["16"].spread_pct, 10);
    assert.equal(value.results_app.node.by_concurrency["16"].cov_pct, 5.3);
    assert.deepEqual(value.results_app.esrun.by_scenario, scenario);

    const mismatch = good.slice();
    mismatch[1] = { ...mismatch[1], parity: "ffffffffffffffff" };
    const badParity = run(mismatch);
    assert.notEqual(badParity.status, 0);
    assert.match(badParity.stderr, /parity/);

    const failed = good.slice();
    failed[0] = { ...failed[0], error_pct: 1 };
    const badError = run(failed);
    assert.notEqual(badError.status, 0);
    assert.match(badError.stderr, /error_pct/);

    const missingLatency = good.slice();
    missingLatency[0] = {
      ...missingLatency[0],
      latency_ms: { p50: 1, p95: null, p99: 3 },
    };
    const badLatency = run(missingLatency);
    assert.notEqual(badLatency.status, 0);
    assert.match(badLatency.stderr, /latency p95/);

    const missingScenarios = good.slice();
    missingScenarios[0] = { ...missingScenarios[0], by_scenario: undefined };
    const badScenarios = run(missingScenarios);
    assert.notEqual(badScenarios.status, 0);
    assert.match(badScenarios.stderr, /by_scenario|per-scenario/);

    const wrongMix = good.slice();
    wrongMix[0] = {
      ...wrongMix[0],
      by_scenario: { health: { ...scenario.health, count: scenario.health.count - 1 } },
    };
    const badMix = run(wrongMix);
    assert.notEqual(badMix.status, 0);
    assert.match(badMix.stderr, /mix_weights|scenario/);

    const noisySpread = good.slice();
    noisySpread[1] = { ...noisySpread[1], rps: 1400 };
    const badSpread = run(noisySpread);
    assert.notEqual(badSpread.status, 0);
    assert.match(badSpread.stderr, /spread/);
  });
});

test("app record combines driver metrics with Postgres CPU and pg_stat deltas", () => {
  temporary((dir) => {
    const recorder = new URL("./app/record.mjs", import.meta.url).pathname;
    const driverPath = join(dir, "driver.json");
    const beforePath = join(dir, "before.json");
    const afterPath = join(dir, "after.json");
    const driver = {
      requests: 2000,
      warmup_requests: 100,
      wall_s: 2,
      rps: 1000,
      latency_ms: { p50: 1, p95: 2, p99: 3 },
      errors: 0,
      driver_cpu_ms: 500,
      server_cpu_ms: 1000,
      parity: "0123456789abcdef",
      by_scenario: { health: { count: 10, rps: 5, p50_ms: 1, p95_ms: 2, p99_ms: 3 } },
    };
    const before = {
      cpu_ticks: 100,
      xact_commit: 10,
      xact_rollback: 1,
      tup_returned: 100,
      tup_fetched: 50,
      tup_inserted: 20,
      tup_updated: 10,
      tup_deleted: 0,
      blks_hit: 1000,
      blks_read: 0,
      connections: 32,
      max_connections: 200,
      clock_ticks_per_sec: 100,
      server_version: "18.6",
    };
    const after = {
      ...before,
      cpu_ticks: 150,
      xact_commit: 410,
      tup_returned: 500,
      tup_fetched: 250,
      tup_inserted: 70,
      tup_updated: 60,
      tup_deleted: 20,
      blks_hit: 1100,
      blks_read: 100,
    };
    const run = (d, b, a, peak = "204800") => {
      writeFileSync(driverPath, JSON.stringify(d));
      writeFileSync(beforePath, JSON.stringify(b));
      writeFileSync(afterPath, JSON.stringify(a));
      return spawnSync(process.execPath, [recorder, driverPath, beforePath, afterPath, peak, "esrun", "64", "1"], {
        encoding: "utf8",
      });
    };
    const result = run(driver, before, after);
    assert.equal(result.status, 0, result.stderr);
    const value = JSON.parse(result.stdout);
    assert.equal(value.runtime, "esrun");
    assert.equal(value.concurrency, 64);
    assert.equal(value.rep, 1);
    assert.equal(value.server_cpu_us_per_request, 500);
    assert.equal(value.server_cpu_pct, 50);
    assert.equal(value.driver_cpu_pct, 25);
    assert.equal(value.peak_rss_mb, 200);
    assert.equal(value.db_cpu_ms, 500);
    assert.equal(value.db_cpu_pct, 25);
    assert.equal(value.db_xact_per_s, 200);
    assert.equal(value.db_rows_per_s, 360);
    assert.equal(value.db_cache_hit_pct, 50);
    assert.equal(value.db_connections, 32);
    assert.equal(value.db_max_connections, 200);
    assert.equal(value.parity, "0123456789abcdef");
    assert.deepEqual(value.by_scenario, driver.by_scenario);

    for (const [name, bad, pattern] of [
      ["reported errors", { ...driver, errors: 1 }, /errors/],
      ["missing server CPU", { ...driver, server_cpu_ms: null }, /server CPU/],
    ]) {
      const rejected = run(bad, before, after);
      assert.notEqual(rejected.status, 0, name);
      assert.match(rejected.stderr, pattern, name);
    }
    const badRss = run(driver, before, after, "0");
    assert.notEqual(badRss.status, 0);
    assert.match(badRss.stderr, /peak RSS/);
    const backwards = run(driver, { ...before, cpu_ticks: 999 }, after);
    assert.notEqual(backwards.status, 0);
    assert.match(backwards.stderr, /CPU ticks/);
  });
});

test("validator rejects incomplete or inconsistent complete-stack app results", () => {
  const validator = new URL("./validate-bench-data.mjs", import.meta.url).pathname;
  const source = read("../website/src/benchmarks.js")
    .replace(/^\/\/.*\n/gm, "")
    .replace(/^export default /, "");
  const base = JSON.parse(source);
  temporary((dir) => {
    let count = 0;
    const validate = (candidate) => {
      const path = join(dir, `candidate-${count++}.json`);
      writeFileSync(path, JSON.stringify(candidate));
      return spawnSync(process.execPath, [validator, path], { encoding: "utf8" });
    };
    const baseline = validate(structuredClone(base));
    assert.equal(baseline.status, 0, baseline.stderr);

    const cases = [
      [
        "missing results_app",
        (d) => delete d.results_app,
        /results_app/,
      ],
      [
        "missing app_method",
        (d) => delete d.app_method,
        /app_method/,
      ],
      [
        "missing esrun result",
        (d) => delete d.results_app.esrun,
        /results_app\.esrun/,
      ],
      [
        "missing latency",
        (d) => {
          d.results_app.esrun.latency_ms.p95 = null;
        },
        /results_app\.esrun\.latency_ms\.p95/,
      ],
      [
        "bad rps",
        (d) => {
          d.results_app.esrun.rps = null;
        },
        /results_app\.esrun\.rps/,
      ],
      [
        "nonzero error_pct",
        (d) => {
          d.results_app.esrun.error_pct = 0.5;
        },
        /error_pct/,
      ],
      [
        "parity disagreement",
        (d) => {
          d.results_app.bun.parity = "0000000000000000";
        },
        /parity/,
      ],
      [
        "missing scenario latencies",
        (d) => delete d.results_app.esrun.by_scenario,
        /by_scenario/,
      ],
      [
        "missing pool asymmetry",
        (d) => delete d.app_method.database.pool.asymmetry,
        /pool/,
      ],
      [
        "weights not 100",
        (d) => {
          d.app_method.app.workload.mix_weights.health = 999;
        },
        /sums to/,
      ],
      [
        "executed mix differs from quotas",
        (d) => {
          d.results_app.esrun.by_scenario.create.count += 1;
        },
        /by_scenario counts|mix_weights/,
      ],
      [
        "nested by_concurrency scenario counts differ from quotas",
        (d) => {
          d.results_app.esrun.by_concurrency["16"].by_scenario.delete_open.count += 1;
        },
        /by_scenario counts|mix_weights/,
      ],
      [
        "nested by_concurrency omits scenario breakdown",
        (d) => {
          delete d.results_app.esrun.by_concurrency["16"].by_scenario;
        },
        /by_scenario/,
      ],
      [
        "spread above gate",
        (d) => {
          d.results_app.esrun.spread_pct = 25;
        },
        /spread/,
      ],
      [
        "noisy per-concurrency CoV",
        (d) => {
          d.results_app.esrun.by_concurrency["16"].cov_pct = 25;
        },
        /cov/,
      ],
      [
        "headline is not the highest-throughput concurrency",
        (d) => {
          d.results_app.esrun.concurrency = 16;
          d.results_app.esrun.rps = d.results_app.esrun.by_concurrency["16"].rps;
        },
        /highest-throughput/,
      ],
    ];
    for (const [name, mutate, pattern] of cases) {
      const candidate = structuredClone(base);
      mutate(candidate);
      const result = validate(candidate);
      assert.notEqual(result.status, 0, name);
      assert.match(result.stderr, pattern, name);
    }
  });
});

test("both complete-stack Postgres adapters prepare every query", () => {
  const pg = read("app/db/postgresjs.mjs");
  assert.match(pg, /QUERY_OPTIONS\s*=\s*\{\s*prepare:\s*true,\s*simple:\s*false\s*\}/);
  assert.match(pg, /conn\.unsafe\(text, params, QUERY_OPTIONS\)/);
  const esrun = read("app/db/esrun.mjs");
  assert.match(esrun, /driver:\s*postgres/);
  assert.match(esrun, /sslmode:\s*"disable"/);
  assert.match(esrun, /preparedStatementCacheSize:\s*PG\.preparedStatementCacheSize/);
  assert.match(esrun, /acquireTimeout:\s*PG\.acquireTimeoutMs/);
});

test("complete-stack app driver weights sum to 100 and match method extraction", () => {
  const source = read("app/driver/src/main.rs");
  const block = source.match(/const WEIGHTED:[\s\S]*?= &\[([\s\S]*?)\n\];/);
  assert.ok(block, "WEIGHTED table not found");
  let total = 0;
  let entries = 0;
  for (const match of block[1].matchAll(/\("([a-z_]+)",\s*(\d+)\)/g)) {
    entries += 1;
    total += Number(match[2]);
  }
  assert.ok(entries >= 20);
  assert.equal(total, 100);
  assert.match(source, /fn quota_counts\(requests: u64\)/);
  assert.match(source, /fn build_worker_sequence\(/);
  assert.match(source, /fn build_schedule\(\s*requests: u64,\s*concurrency: usize,\s*seed: u64,\s*\)/);
  assert.match(source, /build_schedule\(cfg\.warmup, concurrency/);
  assert.match(source, /let plans = build_schedule\(cfg\.requests, concurrency, cfg\.seed\)\?;/);
  assert.match(source, /worker\s*\.run\(&plan,/);
  assert.doesNotMatch(source, /fn choose\(/);
  assert.doesNotMatch(source, /name = "update_slot"|name = "detail_stable"/);
});

test("complete-stack warmup covers writes, cleans up, and keeps the initial order seed", () => {
  const runner = read("app/run.sh");
  assert.match(runner, /db-setup\.mjs" cleanup-warmup/);
  assert.match(runner, /const initialSeed = seed;/);
  assert.match(runner, /order_seed: initialSeed/);
  const setup = read("app/db-setup.mjs");
  assert.match(setup, /export async function cleanupWarmup/);
  assert.match(setup, /DELETE FROM audit/);
  assert.match(setup, /pg_get_serial_sequence\('items', 'id'\)/);
});

for (const name of ["rps.sh", "http2.sh"]) {
  for (const pin of ["", "env"]) {
    test(`${name} removes NO_COLOR with load prefix ${JSON.stringify(pin)}`, () => {
      temporary((dir) => {
        const tool = join(dir, "oha");
        const out = join(dir, "out.json");
        writeFileSync(tool, '#!/usr/bin/env python3\nimport json, os\nassert "NO_COLOR" not in os.environ\nprint(json.dumps({"summary":{"requestsPerSec":100,"average":0.001,"successRate":1},"statusCodeDistribution":{"200":1}}))\n', { mode: 0o755 });
        const load = read(name).match(/load\(\) \{[\s\S]*?\n\}/)[0];
        for (const duration of name === "rps.sh" ? ["", "1s"] : [""]) {
          const result = spawnSync("bash", ["-c", `${load}\nload h2 1 2`], {
            encoding: "utf8",
            env: { ...process.env, TOOL: "oha", OHA: tool, OUT: out, NO_COLOR: "1", LOAD_PIN: pin, REQUESTS: "10", CONN: "1", HDR: "Accept-Encoding: identity", URL: "http://localhost/", DURATION: duration },
          });
          assert.equal(result.status, 0, result.stderr);
          assert.equal(result.stdout.trim(), name === "rps.sh" ? "100 1.00" : "100");
        }
      });
    });
  }
}

test("generated dev fixture uses the current project configuration", () => {
  temporary((dir) => {
    const generator = join(dir, "gen.mjs");
    writeFileSync(generator, read("dev-server/gen.mjs"));
    const result = spawnSync(process.execPath, [generator, "11"], { encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);
    const config = JSON.parse(readFileSync(join(dir, "apps/app-11/esdev.json"), "utf8"));
    assert.deepEqual(config, {
      build: { targets: { web: { entry: "index.html", outDir: "dist" } } },
      dev: { servers: { web: {} }, watch: { targets: ["web"] } },
    });
  });
});

test("launch samples reject a failing process instead of timing its refusal", () => {
  const runner = read("run.sh");
  const sample = runner.match(/sample_once\(\) \{[\s\S]*?\n\}/)[0];
  const helpers = runner.match(/^now\(\).*\n.*to_ms\(\).*$/m)[0];
  for (const [command, expected] of [["/bin/false", "ERR"], ["/bin/true", null]]) {
    const result = spawnSync("bash", ["-c", `${helpers}\n${sample}\nsample_once startup ${command} ignored.js`], {
      encoding: "utf8", env: { ...process.env, WRAP: "" },
    });
    assert.equal(result.status, 0, result.stderr);
    if (expected) assert.equal(result.stdout.trim(), expected);
    else assert.match(result.stdout.trim(), /^\d+\.\d+$/);
  }
});

test("generated launch fixtures are created within the benchmark sandbox", () => {
  temporary((dir) => {
    const runner = read("run.sh");
    const setup = runner.match(/mkdir -p \.cache\nSCRATCH="[^\n]+/)[0];
    const result = spawnSync("bash", ["-c", `${setup}\nprintf '%s' "$SCRATCH"`], {
      cwd: dir, encoding: "utf8",
    });
    assert.equal(result.status, 0, result.stderr);
    assert.ok(result.stdout.startsWith(`${dir}/.cache/`));
  });
});

test("test-runner parsers read each runner's summary", () => {
  const parse = (id, output) => RUNNERS.find((runner) => runner.id === id).parse(output);
  assert.equal(parse("bun", " 2 pass\n 0 fail\nRan 2 tests across 1 file. [10.00ms]\n"), 2);
  assert.equal(parse("deno", "ok | 2 passed | 0 failed (8ms)\n"), 2);
  // A describe is one Deno test with its cases as steps; the steps count.
  assert.equal(parse("deno", "ok | 40 passed (1000 steps) | 0 failed (1s)\n"), 1000);
  assert.equal(parse("deno", "FAILED | 39 passed (999 steps) | 1 failed (1 step) (1s)\n"), null);
  assert.equal(parse("vitest", "\n Test Files  1 passed (1)\n      Tests  2 passed (2)\n   Duration  120ms\n"), 2);
  assert.equal(
    parse("esrun", "a.test.js\n  10 passed, 0 failed\n\nb.test.js\n  5 passed, 0 failed\n\n2 files passed\n"),
    15,
  );
  // Output in an unexpected shape is a failed measurement, not zero tests.
  for (const id of ["bun", "deno", "vitest", "esrun"]) {
    assert.equal(parse(id, "nothing useful here\n"), null, id);
  }
  // A summary that reports any failure is rejected even if the passing count
  // happens to match the target.
  assert.equal(parse("bun", " 2 pass\n 1 fail\nRan 2 tests across 1 file.\n"), null);
  assert.equal(parse("deno", "FAILED | 2 passed | 1 failed (8ms)\n"), null);
  assert.equal(parse("vitest", "      Tests  1 failed | 2 passed (3)\n"), null);
  assert.equal(parse("esrun", "a.test.js\n  2 passed, 1 failed\n"), null);
});

test("test-runner fixtures carry the same cases in each runner's own API", () => {
  temporary((dir) => {
    const layout = writeFixtures(join(dir, "fixtures"));
    const read = (id, shape = "many_files") => readFileSync(join(layout[shape][id], "case_01.test.js"), "utf8");
    assert.equal(readdirSync(layout.many_files.bun).filter((f) => f.endsWith(".test.js")).length, 40);
    assert.match(read("bun"), /from "bun:test"/);
    assert.match(read("deno"), /from "jsr:@std\/assert@1"/);
    assert.match(read("deno"), /Deno\.test\(/);
    assert.match(read("vitest"), /from "vitest"/);
    assert.match(read("esrun"), /from "runtime:test"/);
    // No runner reads another runtime's compatibility layer.
    for (const id of ["bun", "deno", "vitest", "esrun"]) {
      assert.doesNotMatch(read(id), /node:test/, id);
    }
    // 25 tests per file: 24 cases plus the guard that proves all 24 ran.
    assert.match(read("bun"), /expect\(seen\)\.toBe\(24\)/);
    assert.match(read("deno"), /assertEquals\(seen, 24\)/);
    // Apart from the import line and the assertion spelling, the text is the
    // same: the cases are identical.
    const body = (id) =>
      read(id)
        .split("\n")
        .slice(1)
        .join("\n")
        .replace(/Deno\.test/g, "test")
        .replace(/assertEquals\(([^,]+), (.+)\);/g, "expect($1).toBe($2);");
    for (const id of ["deno", "vitest", "esrun"]) assert.equal(body(id), body("bun"), id);
    // The one-test shape is the guard alone.
    assert.match(read("bun", "boot"), /expect\(seen\)\.toBe\(0\)/);
    // Deno is laid out as a Deno project, without a package.json.
    assert.equal(existsSync(join(layout.boot.deno, "package.json")), false);
    assert.equal(existsSync(join(layout.boot.bun, "package.json")), true);
  });
});

test("the serial 40-file shape runs every runner one file at a time", () => {
  const serial = SCENARIOS.find((s) => s.id === "many_files_serial");
  const parallel = SCENARIOS.find((s) => s.id === "many_files");
  assert.equal(serial.files, parallel.files);
  assert.equal(serial.tests, parallel.tests);
  const args = (id, scenario) => argsFor(RUNNERS.find((r) => r.id === id), scenario);
  assert.deepEqual(args("vitest", serial), ["run", "--no-file-parallelism"]);
  assert.deepEqual(args("esrun", serial), ["test", "--jobs=1"]);
  // Bun and Deno already run files one at a time by default; their serial
  // run is the same command as their shipped one.
  for (const id of ["bun", "deno"]) assert.deepEqual(args(id, serial), args(id, parallel), id);
  // No other shape changes any runner's arguments.
  for (const runner of RUNNERS) assert.deepEqual(argsFor(runner, parallel), runner.args, runner.id);
});

test("the TypeScript graph shape: describe, beforeEach and a 200-module graph in every runner", () => {
  temporary((dir) => {
    const layout = writeFixtures(join(dir, "fixtures"));
    const shape = SCENARIOS.find((s) => s.id === "ts_graph");
    assert.equal(testFileName(shape, 0), "case_01.test.ts");
    for (const runner of RUNNERS) {
      const root = layout.ts_graph[runner.id];
      const files = readdirSync(root).filter((f) => f.endsWith(".test.ts"));
      assert.equal(files.length, 40, runner.id);
      assert.equal(readdirSync(join(root, "src")).length, 201, runner.id); // 200 modules + types.ts
      const source = readFileSync(join(root, "case_01.test.ts"), "utf8");
      assert.match(source, /describe\("suite"/, runner.id);
      assert.match(source, /beforeEach\(/, runner.id);
      assert.match(source, /from "\.\/src\/m_000\.ts"/, runner.id);
      assert.match(source, /graph\(\{ n: i \}\)/, runner.id);
    }
    // Deno's describe comes from @std/testing, and its cases are `it`.
    const deno = readFileSync(join(layout.ts_graph.deno, "case_01.test.ts"), "utf8");
    assert.match(deno, /from "jsr:@std\/testing@1\/bdd"/);
    assert.match(deno, /\bit\(`case/);
    // The async shape awaits in every case, and only promises, never a timer.
    const async = readFileSync(join(layout.async_tests.bun, "case_01.test.js"), "utf8");
    assert.match(async, /test\(`case \$\{i\}`, async \(\) =>/);
    assert.doesNotMatch(async, /setTimeout/);
  });
});

test("the generated graph returns size * n only when every module ran", { timeout: 30000 }, () => {
  temporary((dir) => {
    for (const [file, source] of Object.entries(graphModules(200))) writeFileSync(join(dir, file), source);
    // Node strips the types itself; the root's value proves all 200 loaded.
    const probe = `import { f } from ${JSON.stringify(join(dir, "m_000.ts"))}; console.log(f({ n: 7 }));`;
    const run = spawnSync(process.execPath, ["--input-type=module", "-e", probe], { encoding: "utf8" });
    assert.equal(run.status, 0, run.stderr);
    assert.equal(run.stdout.trim(), String(200 * 7));
  });
});

test("test-runner children get a fixed environment", () => {
  const env = childEnv(
    { PATH: "/bin", HOME: "/home/x", CI: "1", FORCE_COLOR: "3", NODE_TEST_CONTEXT: "child", SECRET: "s" },
    "/d",
  );
  assert.deepEqual(env, { NO_COLOR: "1", PATH: "/bin", HOME: "/home/x", DENO_DIR: "/d" });
  // Deno never reaches the network while timed, and does not type-check.
  const deno = RUNNERS.find((runner) => runner.id === "deno").args;
  assert.ok(deno.includes("--cached-only") && deno.includes("--no-check"), deno.join(" "));
});

test("test-runner cells are the median, with quartiles and relative spread", () => {
  assert.equal(summarise([]), null);
  const cell = summarise([30, 10, 20, 40, 1000]);
  // One descheduled run moves neither the median nor the quartiles far.
  assert.equal(cell.median, 30);
  assert.equal(cell.p25, 20);
  assert.equal(cell.p75, 40);
  assert.equal(cell.n, 5);
  assert.ok(Math.abs(cell.spread - 20 / 30) < 1e-9);
  assert.deepEqual(summarise([12]), { median: 12, p25: 12, p75: 12, n: 1, spread: 0 });
  assert.equal(summarise([20, 20.04, 20.06]).median, 20);
});

// Each installed runner, on the generated one-test fixture, through the same
// arguments and environment the benchmark uses.
for (const runner of RUNNERS) {
  const bin = runner.command();
  test(`test-runner fixtures run under ${runner.label}, every shape`, { skip: !bin, timeout: 300000 }, () => {
    temporary((dir) => {
      const layout = writeFixtures(join(dir, "fixtures"));
      const env = childEnv(process.env, join(dir, "deno"));
      if (runner.id === "deno") {
        const files = SCENARIOS.map((s) => join(layout[s.id].deno, testFileName(s, 0)));
        // Offline: nothing to check against.
        if (spawnSync(bin, ["cache", "--no-lock", ...files], { env }).status !== 0) return;
      }
      // Every shape, through runOne, which checks the exit and the count.
      for (const scenario of SCENARIOS) {
        const run = runOne({ ...runner, bin }, scenario, layout, env);
        assert.equal(run.error, undefined, `${scenario.id}: ${run.error}`);
      }
    });
  });
}

// Negative controls: a benchmark that cannot fail proves nothing. Each
// installed runner is given a suite that is broken in one of the ways a fast,
// wrong number would come from, and the measurement must reject it.
const BROKEN = {
  // One case fails its assertion.
  failing: (source) => source.replace("(i + 2) * 3", "(i + 2) * 4"),
  // Every case before the guard is skipped, so the guard sees none of them.
  skipped: (source) =>
    source.replace(/(Deno\.test|test)\(`case/, (_, fn) => (fn === "Deno.test" ? "Deno.test.ignore(`case" : "test.skip(`case")),
};

for (const runner of RUNNERS) {
  const bin = runner.command();
  test(`test-runner measurement rejects a broken suite under ${runner.label}`, { skip: !bin, timeout: 180000 }, () => {
    temporary((dir) => {
      const layout = writeFixtures(join(dir, "fixtures"));
      const env = childEnv(process.env, join(dir, "deno"));
      const live = { ...runner, bin };
      if (runner.id === "deno") {
        const files = [layout.one_file.deno, layout.many_files.deno].map((d) => join(d, "case_01.test.js"));
        if (spawnSync(bin, ["cache", "--no-lock", ...files], { env }).status !== 0) return; // offline
      }
      const one = SCENARIOS.find((s) => s.id === "one_file");
      const file = join(layout.one_file[runner.id], "case_01.test.js");
      const original = readFileSync(file, "utf8");
      // The intact suite passes, so a rejection below is the breakage's doing.
      assert.ok(runOne(live, one, layout, env).ms > 0);
      for (const [how, breakIt] of Object.entries(BROKEN)) {
        const broken = breakIt(original);
        assert.notEqual(broken, original, how);
        writeFileSync(file, broken);
        assert.ok(runOne(live, one, layout, env).error, `${how} suite was measured`);
      }
      writeFileSync(file, original);
      // A file the runner never reached: the total falls short of the shape.
      const many = SCENARIOS.find((s) => s.id === "many_files");
      rmSync(join(layout.many_files[runner.id], "case_40.test.js"));
      assert.match(runOne(live, many, layout, env).error ?? "", /of 1000 tests/);
    });
  });
}

for (const framework of ["hono", "elysia", "h3"]) {
  for (const mode of ["json", "text"]) {
    test(`${framework} serves the expected ${mode} response`, { timeout: 15000 }, async (t) => {
      const probe = createServer();
      await new Promise((resolve) => probe.listen(0, "127.0.0.1", resolve));
      const port = probe.address().port;
      await new Promise((resolve) => probe.close(resolve));
      const env = { ...process.env, BENCH_PORT: String(port) };
      if (mode === "json") delete env.BENCH_RESPONSE_MODE;
      else env.BENCH_RESPONSE_MODE = mode;
      const child = spawn(process.execPath, [new URL(`scripts/${framework}.js`, import.meta.url).pathname], { env, stdio: ["ignore", "ignore", "pipe"] });
      let errors = "";
      child.stderr.on("data", (data) => { errors += data; });
      t.after(async () => {
        if (child.exitCode === null && child.signalCode === null) {
          const done = new Promise((resolve) => child.once("exit", resolve));
          child.kill("SIGKILL");
          await done;
        }
      });
      let response;
      for (let attempt = 0; attempt < 100; attempt++) {
        assert.equal(child.exitCode, null, errors);
        try {
          response = await fetch(`http://127.0.0.1:${port}/`, { signal: AbortSignal.timeout(500) });
          break;
        } catch {
          await delay(50);
        }
      }
      assert.ok(response, `server did not listen: ${errors}`);
      assert.equal(response.status, 200);
      assert.equal(await response.text(), mode === "json" ? '{"message":"Hello, World!"}' : "Hello, World!");
      assert.ok(response.headers.get("content-type").includes(mode === "json" ? "application/json" : "text/plain"));
    });
  }
}
