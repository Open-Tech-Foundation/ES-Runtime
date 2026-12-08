#!/usr/bin/env bash
# How far past its `memory` ceiling a worker's wasm memory gets before the
# ceiling ends it (DECISIONS D273). The bound on the workers internals page
# comes from here.
#
#   bash bench/probe-wasm-memory.sh [RUNS]
#
# For each case, runs bench/wasm-memory-ceiling.js under a release esrun and
# reads the process's peak resident set (VmHWM) while it runs. "over" is that
# peak less the peak of a run whose worker touches nothing (the process's own
# cost), less the ceiling: what the guest held past it at the worst moment.
# Linux only: it reads /proc/<pid>/status.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUNS="${1:-5}"
cd "$ROOT"
cargo build --release --quiet -p es-runtime-cli
ESRUN="$ROOT/target/release/esrun"

peak_kb() {
  local memory=$1 wasm=$2 pid hwm=0 line
  "$ESRUN" --allow-workers --allow-imports bench/wasm-memory-ceiling.js "$memory" "$wasm" >&2 &
  pid=$!
  while kill -0 "$pid" 2>/dev/null; do
    line=$(grep -s '^VmHWM:' "/proc/$pid/status" || true)
    [[ -n "$line" ]] && hwm=$(awk '{print $2}' <<<"$line")
    sleep 0.005
  done
  wait "$pid" || true
  echo "$hwm"
}

base=$(peak_kb 64 0)
echo "process alone: peak $((base / 1024)) MiB"
for memory in 16 64 256; do
  worst=0
  for _ in $(seq "$RUNS"); do
    peak=$(peak_kb "$memory" 1024)
    over=$(( (peak - base) / 1024 - memory ))
    (( over > worst )) && worst=$over
  done
  echo "memory ${memory} MB, 1 GiB of wasm touched: worst ${worst} MiB past the ceiling over ${RUNS} runs"
done

# The watchdog's cost when nothing runs: process CPU over 10 s with 20 idle
# workers, with ceilings (watched) and without (not), after a 2 s settle. An
# idle worker with a message handler still ticks about once a millisecond
# (the driver's fallback re-poll), so each of its turns is checked as it ends.
cpu_ticks() { awk '{print $14 + $15}' "/proc/$1/stat"; }
idle_cpu_ms() {
  local memory=$1 pid a b
  "$ESRUN" --allow-workers --allow-imports bench/wasm-memory-idle.js 20 13 "$memory" &
  pid=$!
  sleep 2; a=$(cpu_ticks "$pid")
  sleep 10; b=$(cpu_ticks "$pid")
  wait "$pid" || true
  echo $(( (b - a) * 1000 / $(getconf CLK_TCK) ))
}
# Alternating, because the process's own idle cost moves a good deal from run
# to run on a desktop.
for _ in 1 2 3; do
  echo "20 idle workers for 10 s: no ceiling $(idle_cpu_ms none) ms CPU, memory 64 each $(idle_cpu_ms 64) ms CPU"
done
