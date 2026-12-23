#!/usr/bin/env bash
# runtime:queue against BullMQ on Redis, one after the other, on this machine
# (DECISIONS D305). Each side adds from one process; runtime:queue runs tasks on
# 4 Worker threads and BullMQ in 4 processes, 1,000 at a time each.
#
#   bench/queue/run.sh            both
#   bench/queue/run.sh ours       runtime:queue only
#
# ESRUN         the esrun to measure (default: target/release/esrun)
# REDIS_SERVER  a redis-server; without one, BullMQ is skipped
# DIR           where the files go; it must be on the disk to be measured, and
#               not a tmpfs, where a sync costs nothing (default: /var/tmp)
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
esrun=${ESRUN:-$here/../../target/release/esrun}
redis=${REDIS_SERVER:-$(command -v redis-server || true)}
only=${1:-both}
work=$(mktemp -d "${DIR:-/var/tmp}/queue-bench.XXXXXX")
pids=()
cleanup() {
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  wait 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT
cp "$here"/*.js "$here"/*.mjs "$work/"
cd "$work"
echo '{"type":"module","private":true}' > package.json

echo "$("$esrun" --version), $(uname -sr), load $(cut -d' ' -f1 /proc/loadavg 2>/dev/null || echo '?')"
sock=unix:$work/queue.sock
"$esrun" --allow-imports --allow-workers --allow-read=. --allow-write=. --allow-listen="$sock" serve.js "$work/queue.sock" > serve.log &
pids+=($!)
for _ in $(seq 100); do grep -q ready serve.log && break; sleep 0.1; done
grep -q ready serve.log
"$esrun" --allow-imports --allow-net="$sock" add.js "$work/queue.sock"
sleep 1
grep busy serve.log | sort | uniq -c | sort -rn | sed -n '1,3p'
cleanup_ours=${pids[0]}
kill "$cleanup_ours"
[ "$only" = ours ] && exit 0
if [ -z "$redis" ]; then
  echo "no redis-server: BullMQ skipped (set REDIS_SERVER)"
  exit 0
fi

npm install --ignore-scripts --no-audit --no-fund --silent bullmq@6.9.1 ioredis@5
export PORT=6397
for sync in always everysec; do
  mkdir "data-$sync"
  "$redis" --port $PORT --bind 127.0.0.1 --dir "$work/data-$sync" --appendonly yes \
    --appendfsync $sync --save '' --maxmemory-policy noeviction > redis.log &
  server=$!
  workers=()
  sleep 0.5
  for _ in 1 2 3 4; do node bullmq-work.mjs & workers+=($!); done
  pids=("$server" "${workers[@]}")
  sleep 0.7
  LABEL="BullMQ, sync $sync" node bullmq-add.mjs
  kill "${workers[@]}" "$server"
  wait "$server" 2>/dev/null || true
done
