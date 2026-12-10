#!/usr/bin/env bash
# What each runtime's permissions do when a program reaches for the network,
# for the comparison page's "Permission models" table. The network rows are
# runs; the config-file and audit rows only check that the runtime has the
# option, which its own --help or a one-line run shows.
#
#   bash bench/compare/permissions.sh
#
# netGate    with no network grant, a request to a local server is refused
# netScope   with a grant for 127.0.0.1 only, a request to 127.0.0.2 is refused
#            (a grant that does not scope lets it through to a refused
#            connection, which is what "reached" means)
# configFile the runtime can load permissions from a config file
# audit      the runtime can report what a program needs without enforcing it
#
# Bun has no permission flags; its column is read from `bun --help`.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
ESRUN="${ESRUN:-$ROOT/target/release/esrun}"
ESDEV="${ESDEV:-$HOME/.es-runtime/bin/esdev}"
[ -x "$ESDEV" ] || ESDEV="$ROOT/target/release/esdev"
PORT="${PERMISSIONS_PORT:-18775}"
WORK="$(mktemp -d)"
SERVER=""
cleanup() { [ -n "$SERVER" ] && kill "$SERVER" 2>/dev/null; rm -rf "$WORK"; }
trap cleanup EXIT
cd "$WORK"

# One line per target: "<url> blocked" when the runtime refused on permission
# grounds, "<url> reached" when the request went out (even to a refused port).
cat > reach.mjs <<E
for (const host of ["127.0.0.1", "127.0.0.2"]) {
  const url = "http://" + host + ":$PORT/";
  let verdict = "reached";
  try {
    await fetch(url);
  } catch (e) {
    const text = [e.code, e.message, e.cause?.code, e.cause?.message].join(" ");
    if (/denied|requires|restricted|access/i.test(text) && !/refused/i.test(text)) verdict = "blocked";
  }
  console.log(host + " " + verdict);
}
E

python3 -m http.server "$PORT" --bind 127.0.0.1 >/dev/null 2>&1 &
SERVER=$!
sleep 1

declare -A OUT
names=()
declare -A NOGRANT SCOPED
if [ -x "$ESRUN" ]; then
  names+=(esrun)
  NOGRANT[esrun]="$ESRUN --allow-read reach.mjs"
  SCOPED[esrun]="$ESRUN --allow-read --allow-net=127.0.0.1:$PORT reach.mjs"
fi
if command -v node >/dev/null; then
  names+=(node)
  NOGRANT[node]="node --permission --allow-fs-read=$WORK reach.mjs"
  SCOPED[node]="node --permission --allow-fs-read=$WORK --allow-net=127.0.0.1 reach.mjs"
fi
if command -v deno >/dev/null; then
  names+=(deno)
  NOGRANT[deno]="deno run --allow-read reach.mjs"
  SCOPED[deno]="deno run --allow-read --allow-net=127.0.0.1:$PORT reach.mjs"
fi

# verdict <runtime> <host> <command...>: what that run said about that host.
verdict() {
  local host=$2
  shift 2
  timeout 40 "$@" 2>/dev/null | awk -v h="$host" '$1 == h { print $2 }'
}

for rt in "${names[@]}"; do
  # shellcheck disable=SC2086
  [ "$(verdict "$rt" 127.0.0.1 ${NOGRANT[$rt]})" = blocked ] && OUT["netGate/$rt"]=yes || OUT["netGate/$rt"]=no
  # shellcheck disable=SC2086
  [ "$(verdict "$rt" 127.0.0.2 ${SCOPED[$rt]})" = blocked ] && OUT["netScope/$rt"]=yes || OUT["netScope/$rt"]=no
done

# Config file and audit: the option is there.
if [[ " ${names[*]} " == *" node "* ]]; then
  echo '{ "permission": { "allow-fs-read": ["*"] } }' > node.config.json
  echo 'console.log(process.permission !== undefined ? "on" : "off")' > cfg.mjs
  [ "$(node --config-file=node.config.json cfg.mjs 2>/dev/null)" = on ] && OUT[configFile/node]=yes || OUT[configFile/node]=no
  node --permission-audit -p 1 >/dev/null 2>&1 && OUT[audit/node]=yes || OUT[audit/node]=no
fi
if [[ " ${names[*]} " == *" deno "* ]]; then
  deno run --help 2>&1 | grep -q -- '--permission-set' && OUT[configFile/deno]=yes || OUT[configFile/deno]=no
  deno run --help 2>&1 | grep -q 'DENO_AUDIT_PERMISSIONS' && OUT[audit/deno]=yes || OUT[audit/deno]=no
fi
if [[ " ${names[*]} " == *" esrun "* ]]; then
  "$ESRUN" --help 2>&1 | grep -q -i 'config' && OUT[configFile/esrun]=yes || OUT[configFile/esrun]=no
  "$ESDEV" --help 2>&1 | grep -q -- '--trace-permissions' && OUT[audit/esrun]="yes (esdev)" || OUT[audit/esrun]=no
fi

bun_has=no
if command -v bun >/dev/null; then
  bun --help 2>&1 | grep -q -i -E 'permission|--allow-' && bun_has=yes
fi

echo "esrun $("$ESRUN" --version 2>/dev/null)  esdev $("$ESDEV" --version 2>/dev/null)"
command -v node >/dev/null && echo "node $(node --version)"
command -v deno >/dev/null && deno --version | head -1
command -v bun >/dev/null && echo "bun $(bun --version)  permission flags in --help: $bun_has"
echo
printf 'row'; for rt in "${names[@]}"; do printf '\t%s' "$rt"; done; echo
for row in netGate netScope configFile audit; do
  printf '%s' "$row"
  for rt in "${names[@]}"; do printf '\t%s' "${OUT[$row/$rt]:-n/a}"; done
  echo
done
