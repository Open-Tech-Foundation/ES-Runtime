#!/usr/bin/env bash
# Runs the adapter's tests: unit and SQLite always, PostgreSQL and MySQL when
# there is a server to run them against. The MySQL tests use databases of their
# own, `esrun_drizzle` and `esrun_mig`.
#
#   docker run -d -p 5433:5432 -e POSTGRES_PASSWORD=esrun -e POSTGRES_DB=esrun_test postgres:18
#   PG_URL='postgres://postgres:esrun@127.0.0.1:5433/esrun_test?sslmode=disable' ./test/run.sh
#
#   docker run -d -p 3307:3306 -e MYSQL_ROOT_PASSWORD=esrun mysql:8.4   # or mariadb:11.8
#   MYSQL_URL='mysql://root:esrun@127.0.0.1:3307/?ssl-mode=DISABLED&allowPublicKeyRetrieval=true' ./test/run.sh
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
esrun="${ESRUN:-$root/target/release/esrun}"

[ -x "$esrun" ] || { echo "no esrun at $esrun — cargo build --release -p es-runtime-cli" >&2; exit 1; }
[ -f "$here/../dist/v0/postgres/index.js" ] || { echo "not built — tsr build" >&2; exit 1; }

tests=(unit/sqlite-script unit/values unit/version sqlite migrate)
if [ -n "${PG_URL:-}" ]; then
  tests+=(postgres)
else
  echo "PG_URL is not set: skipping the PostgreSQL tests"
fi
if [ -n "${MYSQL_URL:-}" ]; then
  tests+=(mysql)
else
  echo "MYSQL_URL is not set: skipping the MySQL tests"
fi

# The sandbox is the directory esrun runs in, and pnpm keeps drizzle-orm at the
# workspace root.
cd "$root"
status=0
for test in "${tests[@]}"; do
  printf '\n== %s ==\n' "$test"
  "$esrun" --allow-imports --allow-net --allow-env --allow-read --allow-write "$here/$test.mjs" || status=1
done
exit $status
