#!/usr/bin/env bash
# Runs pooler.mjs against a PostgreSQL behind two PgBouncers in transaction
# mode: one that does not track prepared statements and one that does. All three
# run in one container, removed afterwards. Needs docker.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
esrun="${ESRUN:-$root/target/release/esrun}"
name="${PG_POOLER_CONTAINER:-esrun-pg-pooler}"
plain="${PG_POOLER_PORT:-6442}"
tracking="$((plain + 1))"
[ -x "$esrun" ] || { echo "no esrun at $esrun — cargo build --release -p es-runtime-cli" >&2; exit 1; }

docker rm -f "$name" >/dev/null 2>&1 || true
trap 'docker rm -f "$name" >/dev/null 2>&1' EXIT
docker run -d --name "$name" -e POSTGRES_PASSWORD=esrun -e POSTGRES_DB=esrun_test \
  -p "127.0.0.1:$plain:6432" -p "127.0.0.1:$tracking:6433" postgres:18 >/dev/null
docker exec "$name" bash -c '
  set -e
  apt-get update -qq >/dev/null
  apt-get install -y -qq pgbouncer >/dev/null 2>&1
  echo "\"postgres\" \"esrun\"" > /tmp/users.txt
  for pooler in "6432 0" "6433 200"; do
    set -- $pooler
    printf "%s\n" "[databases]" "* = host=127.0.0.1 port=5432 password=esrun" "[pgbouncer]" \
      "listen_addr = 0.0.0.0" "listen_port = $1" "unix_socket_dir =" "auth_type = plain" \
      "auth_file = /tmp/users.txt" "pool_mode = transaction" "default_pool_size = 3" \
      "max_prepared_statements = $2" "pidfile = /tmp/$1.pid" "logfile = /tmp/$1.log" > /tmp/$1.ini
  done
  chmod 644 /tmp/*.ini /tmp/users.txt
  # Over TCP: the image runs a temporary server, without it, while it sets up.
  until pg_isready -q -h 127.0.0.1; do sleep 0.5; done
  for port in 6432 6433; do su postgres -c "pgbouncer -d /tmp/$port.ini"; done
  for port in 6432 6433; do until pg_isready -q -h 127.0.0.1 -p $port; do sleep 0.2; done; done'

export PG_POOLER_URL="postgres://postgres:esrun@127.0.0.1:$plain/esrun_test?sslmode=disable"
export PG_TRACKING_POOLER_URL="postgres://postgres:esrun@127.0.0.1:$tracking/esrun_test?sslmode=disable"
"$esrun" --allow-imports --allow-net --allow-env "$here/pooler.mjs"
