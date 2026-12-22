#!/usr/bin/env bash
# Runs the adapter's tests: SQLite always, and PostgreSQL, CockroachDB and MySQL
# when there is a server to run them against. They create and drop `ky_*` tables
# and Kysely's migration tables; the MySQL ones, in a database of their own,
# `esrun_kysely`.
#
#   docker run -d -p 5433:5432 -e POSTGRES_PASSWORD=esrun -e POSTGRES_DB=esrun_test postgres:18
#   PG_URL='postgres://postgres:esrun@127.0.0.1:5433/esrun_test?sslmode=disable' ./test/run.sh
#
#   docker run -d -p 26257:26257 cockroachdb/cockroach:latest-v25.4 start-single-node --insecure
#   COCKROACH_URL='postgres://root@127.0.0.1:26257/defaultdb?sslmode=disable' ./test/run.sh
#
#   docker run -d -p 3307:3306 -e MYSQL_ROOT_PASSWORD=esrun mysql:8.4   # or mariadb:11.8
#   MYSQL_URL='mysql://root:esrun@127.0.0.1:3307/?ssl-mode=DISABLED&allowPublicKeyRetrieval=true' ./test/run.sh
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
esrun="${ESRUN:-$root/target/release/esrun}"

[ -x "$esrun" ] || { echo "no esrun at $esrun — cargo build --release -p es-runtime-cli" >&2; exit 1; }
[ -f "$here/../dist/v0/postgres.js" ] || { echo "not built — tsr build" >&2; exit 1; }

# The sandbox is the directory esrun runs in, and pnpm keeps kysely at the
# workspace root.
cd "$root"
status=0
run() {
  printf '\n== %s ==\n' "$1"
  "$esrun" --allow-imports --allow-net --allow-env "$here/$2.mjs" || status=1
}

run sqlite sqlite
if [ -n "${PG_URL:-}" ]; then run postgres postgres; else echo "PG_URL is not set: skipping PostgreSQL"; fi
if [ -n "${COCKROACH_URL:-}" ]; then
  PG_URL="$COCKROACH_URL" run cockroach postgres
else
  echo "COCKROACH_URL is not set: skipping CockroachDB"
fi
if [ -n "${MYSQL_URL:-}" ]; then run mysql mysql; else echo "MYSQL_URL is not set: skipping MySQL"; fi
exit $status
