#!/usr/bin/env bash
#
# Complete-stack JSON API benchmark: the same Hono app (Zod validation, jose
# HS256 JWT auth, Postgres) on Node, Bun, Deno and esrun, driven by a
# standalone Rust HTTP/1.1 load generator.
#
# Each runtime gets the same shared app.mjs and the same database driver stack
# it would actually ship: esrun uses runtime:db (@opentf/esrun-postgres,
# staged from packages/postgres/dist), Node/Bun/Deno use postgres.js. The
# driver validates every response and the final database state, and every rep
# runs against a fresh copy of the seeded template database.
#
# Usage: PG_URL=postgres://postgres:esrun@127.0.0.1:5433/esrun_test bench/app/run.sh
#        BENCH_JSON=1 PG_URL=... bash bench/app/run.sh
#        REPS=1 APP_REQUESTS=2000 APP_WARMUP=200 CONCURRENCIES=16 bash bench/app/run.sh
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
bench="$(cd "$here/.." && pwd)"
root="$(cd "$bench/.." && pwd)"
cd "$bench"

[ -n "${PG_URL:-}" ] || {
  echo "app/run.sh needs PG_URL — see the complete-stack app section in bench/README.md" >&2
  exit 1
}
ESRUN="${ESRUN:-$root/target/release/esrun}"
case "$ESRUN" in /*) ;; *) ESRUN="$(cd "$(dirname "$ESRUN")" && pwd)/$(basename "$ESRUN")" ;; esac
[ -x "$ESRUN" ] || { echo "esrun not found at $ESRUN" >&2; exit 1; }
for cmd in node bun deno cargo; do
  command -v "$cmd" >/dev/null 2>&1 || {
    echo "app/run.sh needs $cmd on PATH (all four runtimes are measured)" >&2
    exit 1
  }
done
[ -f "$root/packages/postgres/dist/index.js" ] || {
  echo "the postgres driver is not built — run tsr build" >&2
  exit 1
}

REPS="${REPS:-3}"
CONCURRENCIES="${CONCURRENCIES:-16 32 64 128}"
APP_REQUESTS="${APP_REQUESTS:-12000}"
APP_WARMUP="${APP_WARMUP:-1000}"
APP_SEED="${APP_SEED:-20261219}"
APP_ORDER_SEED="${APP_ORDER_SEED:-}"
# shellcheck disable=SC2086
set -- $CONCURRENCIES
CONCURRENCY_LIST="$*"

for c in $CONCURRENCY_LIST; do
  case "$c" in '' | *[!0-9]*) echo "bad concurrency '$c'" >&2; exit 2 ;; esac
  [ "$c" -ge 1 ] && [ "$c" -le 128 ] || { echo "concurrency $c out of range 1..128" >&2; exit 2; }
done
for v in REPS APP_REQUESTS APP_WARMUP; do
  val="${!v}"
  case "$val" in '' | *[!0-9]*) echo "bad $v='$val'" >&2; exit 2 ;; esac
done
[ "$REPS" -ge 1 ] || { echo "REPS must be >= 1" >&2; exit 2; }
[ "$APP_REQUESTS" -ge 1 ] || { echo "APP_REQUESTS must be >= 1" >&2; exit 2; }

log() { echo "app: $*" >&2; }

WORK="$(mktemp -d)"
SERVER_PID=""
cleanup() {
  if [ -n "$SERVER_PID" ]; then
    kill "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

# Stage and build the Rust driver (committed source, local artifact). The
# driver is standalone so the published worktree does not need the workspace
# crate graph; building it here also keeps publish.sh's worktree usable.
rm -rf "$here/.driver"
cp -r "$root/packages/postgres/dist" "$here/.driver"
DRIVER_DIR="$here/driver"
DRIVER_BIN="$DRIVER_DIR/target/release/app-driver"
if [ ! -x "$DRIVER_BIN" ] || [ "$DRIVER_DIR/src/main.rs" -nt "$DRIVER_BIN" ] || [ "$DRIVER_DIR/Cargo.toml" -nt "$DRIVER_BIN" ]; then
  log "building the Rust load driver"
  (cd "$DRIVER_DIR" && (cargo build --release --offline >&2 || cargo build --release >&2))
fi
[ -x "$DRIVER_BIN" ] || { echo "driver binary missing at $DRIVER_BIN" >&2; exit 1; }

# CPU split, same convention as bench/rps.sh: server on the first half, load
# generator on the second half. PostgreSQL is a local container and unpinned.
NCPU="$(nproc 2>/dev/null || echo 0)"
SERVER_PIN=()
LOAD_PIN=()
PIN_ENABLED=0
SERVER_CPUS=""
LOAD_CPUS=""
DRIVER_THREADS="$NCPU"
if [ "${PIN:-1}" != 0 ] && command -v taskset >/dev/null 2>&1 && [ "$NCPU" -ge 4 ]; then
  half=$((NCPU / 2))
  SERVER_CPUS="${SERVER_CPUS_OVERRIDE:-${SERVER_CPUS:-0-$((half - 1))}}"
  LOAD_CPUS="${LOAD_CPUS_OVERRIDE:-${LOAD_CPUS:-$half-$((NCPU - 1))}}"
  SERVER_PIN=(taskset -c "$SERVER_CPUS")
  LOAD_PIN=(taskset -c "$LOAD_CPUS")
  PIN_ENABLED=1
  DRIVER_THREADS="${APP_DRIVER_THREADS:-$((NCPU - half))}"
fi
DRIVER_THREADS="${APP_DRIVER_THREADS:-$DRIVER_THREADS}"
PIN_DESC="none (unpinned — server, driver and Postgres share all cores)"
if [ "$PIN_ENABLED" = 1 ]; then
  PIN_DESC="server on CPUs $SERVER_CPUS, load driver on CPUs $LOAD_CPUS, PostgreSQL unpinned"
fi

# Seed the template database once, then get the working database URL.
log "seeding template database"
if ! PG_URL="$PG_URL" node "$here/db-setup.mjs" seed >"$WORK/seed.json" 2>"$WORK/seed.err"; then
  cat "$WORK/seed.err" >&2
  exit 1
fi
WORK_URL="$(
  PG_URL="$PG_URL" node "$here/db-setup.mjs" reset >"$WORK/reset.json" 2>"$WORK/reset.err" || {
    cat "$WORK/reset.err" >&2; exit 1;
  }
  node -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1],"utf8")).workingUrl)' "$WORK/reset.json"
)"
EXPIRED_JWT="$(node "$here/expired-jwt.mjs")"

# Interleaved randomized plan: for each concurrency level and repetition,
# shuffle the runtimes and run each once. Written out so the method can show
# the order that was actually used.
node - "$WORK/plan.json" "$REPS" "$CONCURRENCY_LIST" "$APP_ORDER_SEED" <<'EOF'
const fs = require("fs");
const [, , outPath, repsArg, concArg, seedArg] = process.argv;
const reps = Number(repsArg);
const concs = concArg.trim().split(/\s+/).map(Number);
const runtimes = ["node", "bun", "deno", "esrun"];
let seed = seedArg ? Number(seedArg) : (Date.now() ^ Math.floor(Math.random() * 0x7fffffff)) >>> 0;
if (!Number.isFinite(seed) || seed === 0) seed = 1;
const initialSeed = seed;
function next() {
  seed = (seed + 0x9e3779b9) >>> 0;
  let z = seed;
  z = Math.imul(z ^ (z >>> 16), 0x85ebca6b) >>> 0;
  z = Math.imul(z ^ (z >>> 13), 0xc2b2ae35) >>> 0;
  return (z ^ (z >>> 16)) >>> 0;
}
const entries = [];
for (const concurrency of concs) {
  for (let rep = 1; rep <= reps; rep++) {
    const order = runtimes.slice();
    for (let i = order.length - 1; i > 0; i--) {
      const j = next() % (i + 1);
      [order[i], order[j]] = [order[j], order[i]];
    }
    for (const runtime of order) entries.push({ concurrency, rep, runtime });
  }
}
fs.writeFileSync(outPath, JSON.stringify({ order_seed: initialSeed, entries }));
EOF
ORDER_SEED="$(node -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1],"utf8")).order_seed)' "$WORK/plan.json")"
log "plan: $REPS reps x concurrency [$CONCURRENCY_LIST], order seed $ORDER_SEED, $PIN_DESC"

pick_port() {
  local port tries=0
  while :; do
    port="$(node -e 'const net=require("net");const s=net.createServer();s.listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close();})')"
    if ! (echo >"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
      echo "$port"
      return 0
    fi
    tries=$((tries + 1))
    [ "$tries" -lt 20 ] || { echo "cannot find a free port" >&2; return 1; }
  done
}

boot_server() {
  local rt="$1" port="$2" logfile="$3"
  local envs=(BENCH_PORT="$port" APP_PG_URL="$WORK_URL")
  case "$rt" in
    node)
      (cd "$bench" && exec env "${envs[@]}" "${SERVER_PIN[@]}" node "$here/server-node.mjs") >"$logfile" 2>&1 &
      ;;
    bun)
      (cd "$bench" && exec env "${envs[@]}" "${SERVER_PIN[@]}" bun "$here/server-bun.mjs") >"$logfile" 2>&1 &
      ;;
    deno)
      (cd "$bench" && exec env "${envs[@]}" "${SERVER_PIN[@]}" deno run -A --quiet "$here/server-deno.mjs") >"$logfile" 2>&1 &
      ;;
    esrun)
      (cd "$root" && exec env "${envs[@]}" "${SERVER_PIN[@]}" "$ESRUN" --allow-all "$here/server-esrun.mjs") >"$logfile" 2>&1 &
      ;;
    *) echo "unknown runtime $rt" >&2; exit 2 ;;
  esac
  SERVER_PID=$!
  local i
  for i in $(seq 1 120); do
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
      log "$rt server exited before listening:"
      sed 's/^/  /' "$logfile" | head -30 >&2
      SERVER_PID=""
      exit 1
    fi
    if (echo >"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
      # A ready socket is not proof of our process if it raced with bind;
      # the check above plus this liveness check cover that.
      kill -0 "$SERVER_PID" 2>/dev/null || continue
      return 0
    fi
    sleep 0.1
  done
  log "$rt server did not listen on 127.0.0.1:$port"
  sed 's/^/  /' "$logfile" | head -30 >&2
  exit 1
}

stop_server() {
  if [ -n "$SERVER_PID" ]; then
    local pid="$SERVER_PID"
    kill "$pid" 2>/dev/null || true
    local i
    for i in $(seq 1 30); do
      kill -0 "$pid" 2>/dev/null || break
      sleep 0.1
    done
    kill -9 "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    SERVER_PID=""
  fi
}

run_driver() {
  local mode="$1" port="$2" conc="$3" expected="$4" server_pid="$5" out="$6"
  local envs=(
    APP_MODE="$mode"
    BENCH_PORT="$port"
    APP_CONCURRENCY="$conc"
    APP_REQUESTS="$APP_REQUESTS"
    APP_SEED="$APP_SEED"
    APP_USERNAME=user1
    APP_PASSWORD=bench-password-1
    APP_EXPIRED_JWT="$EXPIRED_JWT"
    APP_DRIVER_THREADS="$DRIVER_THREADS"
    APP_SERVER_PID="$server_pid"
  )
  if [ "$mode" = warmup ]; then
    envs+=(APP_WARMUP="$APP_WARMUP")
  else
    envs+=(APP_WARMUP=0 APP_EXPECTED="$expected")
  fi
  env "${envs[@]}" "${LOAD_PIN[@]}" "$DRIVER_BIN" >"$out" 2>"$out.err"
}

reset_database() {
  if ! PG_URL="$PG_URL" node "$here/db-setup.mjs" reset >"$WORK/reset.json" 2>"$WORK/reset.err"; then
    log "database reset failed:"
    cat "$WORK/reset.err" >&2
    exit 1
  fi
}

: >"$WORK/records.jsonl"
LAST_STATS=""

while IFS=$'\t' read -r conc rep rt; do
  reset_database
  port="$(pick_port)"
  slog="$WORK/server-$rt-$conc-$rep.log"
  boot_server "$rt" "$port" "$slog"

  if ! run_driver warmup "$port" "$conc" "" "$SERVER_PID" "$WORK/warmup.json"; then
    log "$rt conc=$conc rep=$rep warmup driver failed:"
    sed 's/^/  /' "$WORK/warmup.json.err" | tail -30 >&2
    sed 's/^/  /' "$slog" | tail -30 >&2
    stop_server
    exit 1
  fi

  if ! PG_URL="$PG_URL" node "$here/db-setup.mjs" cleanup-warmup >"$WORK/cleanup.json" 2>"$WORK/cleanup.err"; then
    log "$rt conc=$conc rep=$rep warmup database cleanup failed:"
    cat "$WORK/cleanup.err" >&2
    stop_server
    exit 1
  fi

  if ! node "$here/db-stats.mjs" "$WORK_URL" >"$WORK/before.json" 2>"$WORK/dbstats.err"; then
    log "db-stats before failed:"; cat "$WORK/dbstats.err" >&2; stop_server; exit 1
  fi

  expected="$WORK/expected-$rt-$conc-$rep.json"
  if ! run_driver measure "$port" "$conc" "$expected" "$SERVER_PID" "$WORK/driver.json"; then
    log "$rt conc=$conc rep=$rep measured driver failed:"
    sed 's/^/  /' "$WORK/driver.json.err" | tail -30 >&2
    sed 's/^/  /' "$slog" | tail -30 >&2
    stop_server
    exit 1
  fi

  if ! node "$here/db-stats.mjs" "$WORK_URL" >"$WORK/after.json" 2>"$WORK/dbstats.err"; then
    log "db-stats after failed:"; cat "$WORK/dbstats.err" >&2; stop_server; exit 1
  fi
  LAST_STATS="$WORK/after.json"

  peak_kb="$(awk '/^VmHWM:/{print $2}' "/proc/$SERVER_PID/status" 2>/dev/null || true)"
  stop_server

  if ! PG_URL="$PG_URL" node "$here/db-setup.mjs" verify "$expected" >/dev/null 2>"$WORK/verify.err"; then
    log "$rt conc=$conc rep=$rep final DB state verification failed:"
    cat "$WORK/verify.err" >&2
    exit 1
  fi

  if ! rec="$(node "$here/record.mjs" "$WORK/driver.json" "$WORK/before.json" "$WORK/after.json" "$peak_kb" "$rt" "$conc" "$rep" 2>"$WORK/record.err")"; then
    log "$rt conc=$conc rep=$rep could not build measurement record:"
    cat "$WORK/record.err" >&2
    exit 1
  fi
  printf '%s\n' "$rec" >>"$WORK/records.jsonl"
  log "$rt conc=$conc rep=$rep: $(node -e 'const r=JSON.parse(process.argv[1]);console.log(`${r.rps} req/s, p50 ${r.latency_ms.p50}ms, p95 ${r.latency_ms.p95}ms, p99 ${r.latency_ms.p99}ms, ${r.error_pct}% errors, ${r.server_cpu_us_per_request}µs CPU/req, ${r.peak_rss_mb}MB RSS`)' "$rec")"
done < <(node -e 'const p=JSON.parse(require("fs").readFileSync(process.argv[1],"utf8"));for(const e of p.entries)console.log([e.concurrency,e.rep,e.runtime].join("\t"))' "$WORK/plan.json")

node -e 'const fs=require("fs");const lines=fs.readFileSync(process.argv[1],"utf8").trim().split("\n").filter(Boolean);fs.writeFileSync(process.argv[2],JSON.stringify(lines.map((l)=>JSON.parse(l))))' "$WORK/records.jsonl" "$WORK/records.json"

# Method metadata, including the environment and the database snapshot.
PLAN_FILE="$WORK/plan.json" DB_SNAPSHOT="$LAST_STATS" APP_ESRUN_BIN="$ESRUN" \
  APP_REPS="$REPS" APP_CONCURRENCIES="$CONCURRENCY_LIST" APP_REQUESTS="$APP_REQUESTS" \
  APP_WARMUP="$APP_WARMUP" APP_SEED="$APP_SEED" \
  APP_PIN_ENABLED="$PIN_ENABLED" APP_SERVER_CPUS="$SERVER_CPUS" APP_LOAD_CPUS="$LOAD_CPUS" \
  APP_DRIVER_THREADS="$DRIVER_THREADS" APP_PG_URL="$PG_URL" \
  sh -c 'export APP_PLAN_FILE="$PLAN_FILE" APP_DB_SNAPSHOT="$DB_SNAPSHOT"; node "$1" > "$2"' _ \
  "$here/method.mjs" "$WORK/method.json"

node "$here/aggregate.mjs" "$WORK/records.json" "$WORK/method.json" >"$WORK/out.json"

if [ -n "${BENCH_JSON:-}" ]; then
  cat "$WORK/out.json"
else
  node -e '
const fs = require("fs");
const data = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
const app = data.results_app;
const order = ["node", "bun", "deno", "esrun"];
console.log("Complete-stack JSON API — Hono + Zod + jose JWT + Postgres");
console.log("status/payload/DB-state validated; parity " + data.app_method.parity);
console.log();
console.log("Best throughput across concurrency sweep:");
console.log("runtime | req/s | conc | p50 ms | p95 ms | p99 ms | cpu µs/req | rss MB | db cpu% | db xact/s | spread%");
for (const rt of order) {
  const r = app[rt];
  if (!r) continue;
  console.log([
    rt, r.rps, r.concurrency, r.latency_ms.p50, r.latency_ms.p95, r.latency_ms.p99,
    r.server_cpu_us_per_request, r.peak_rss_mb, r.db_cpu_pct, r.db_xact_per_s, r.spread_pct
  ].join(" | "));
}
console.log();
const concs = Object.keys(app[order[0]].by_concurrency).sort((a,b)=>Number(a)-Number(b));
console.log("req/s by concurrency:");
console.log("runtime | " + concs.join(" | "));
for (const rt of order) {
  const r = app[rt];
  if (!r) continue;
  console.log(rt + " | " + concs.map((c) => r.by_concurrency[c].rps).join(" | "));
}
' "$WORK/out.json"
fi
