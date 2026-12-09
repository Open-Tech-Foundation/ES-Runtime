#!/usr/bin/env bash
# What an idle process costs: CPU time and voluntary context switches (each one
# a wake-up) over a fixed window, for an idle server and for twenty idle
# workers. The numbers on the driver's ASYNC_FALLBACK_MS come from here.
#
#   bash bench/probe-idle-wakeups.sh [SECONDS]
#
# Linux only: it reads /proc/<pid>/stat and /proc/<pid>/status (summed over
# the process's threads) just before stopping each program.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SECONDS_IDLE="${1:-10}"
cd "$ROOT"
cargo build --release --quiet -p es-runtime-cli
ESRUN="$ROOT/target/release/esrun"
TICKS=$(getconf CLK_TCK)

probe() {
  local label=$1 script=$2 pid cpu switches
  "$ESRUN" --allow-listen --allow-workers --allow-imports "$script" >/dev/null 2>&1 &
  pid=$!
  sleep "$SECONDS_IDLE"
  cpu=0
  switches=0
  # A thread may end between the listing and the read; it is skipped.
  for task in /proc/"$pid"/task/*; do
    { read -r -a stat <"$task/stat"; } 2>/dev/null || continue
    n=$(awk '/^voluntary_ctxt_switches/ {print $2}' "$task/status" 2>/dev/null) || continue
    cpu=$((cpu + stat[13] + stat[14]))
    switches=$((switches + ${n:-0}))
  done
  kill "$pid"
  wait "$pid" 2>/dev/null || true
  awk -v l="$label" -v c="$cpu" -v t="$TICKS" -v s="$switches" -v w="$SECONDS_IDLE" \
    'BEGIN { printf "%-16s cpu %6.2f s   wake-ups %8d   (%.0f/s) over %d s\n", l, c / t, s, s / w, w }'
}

probe "idle server" bench/idle/server.js
probe "20 idle workers" bench/idle/workers.js
