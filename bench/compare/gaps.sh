#!/usr/bin/env bash
# What each runtime does with the same small program, for the comparison page's
# "What esrun does not do" table. Every answer is a run: a program is written,
# each runtime is asked to run it, and its output is read for a proof token.
#
#   bash bench/compare/gaps.sh        # print the rows, with versions
#
# A program builds its proof token when it runs ("ts-" + "ok"), so an error
# message that quotes the failing source line cannot contain it.
#
# yes  the runtime did it and printed the token (or accepted the flag and kept
#      running, for a long-lived mode such as --watch)
# no   it refused, or ran and did not do it
#
# Runs on esrun (a release build), esdev (its companion, which holds what esrun
# leaves out by design), Node.js, Bun and Deno from a scratch directory; one
# that is missing is left out. python3 serves the module
# the remote-import row loads. The commands are each runtime's own: `node
# --test`, `bun test`, `deno test`, `node --build-sea`, `bun build --compile`,
# `deno compile`.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
ESRUN="${ESRUN:-$ROOT/target/release/esrun}"
# The shipped esdev: a local release build has no inspector unless it was built
# with ES_RUNTIME_INSPECTOR=1, so the installed binary is the one measured.
ESDEV="${ESDEV:-$HOME/.es-runtime/bin/esdev}"
[ -x "$ESDEV" ] || ESDEV="$ROOT/target/release/esdev"
PORT="${GAPS_PORT:-18765}"
WORK="$(mktemp -d)"
SERVER=""
cleanup() { [ -n "$SERVER" ] && kill "$SERVER" 2>/dev/null; rm -rf "$WORK"; }
trap cleanup EXIT
cd "$WORK"

names=()
declare -A RUN
if [ -x "$ESRUN" ]; then names+=(esrun); RUN[esrun]="$ESRUN --allow-all"; fi
if [ -x "$ESDEV" ]; then names+=(esdev); RUN[esdev]="$ESDEV"; fi
if command -v node >/dev/null; then names+=(node); RUN[node]="node"; fi
if command -v bun >/dev/null; then names+=(bun); RUN[bun]="bun"; fi
if command -v deno >/dev/null; then names+=(deno); RUN[deno]="deno run -A"; fi

echo 'const n: number = 1;
interface A { x: number }
console.log("ts-" + "ok", n);' > ts.ts
echo 'enum E { A = 1 }
console.log("enum-" + "ok", E.A);' > enum.ts
# A file written for one probe must not change what another sees: a runtime
# reads package.json and node_modules beside it, so the package lives apart.
mkdir pkg
echo '/** @jsx h */
const h = (t, p, ...c) => ({ t, p, c });
const el = <div id="x" />;
console.log("jsx-" + "ok");' > jsx.jsx
echo 'module.exports = { v: 7 };' > dep.cjs
echo 'const dep = require("./dep.cjs"); console.log("cjs-" + "ok", dep.v);' > cjs.cjs
mkdir -p pkg/node_modules/cjspkg
echo '{ "name": "cjspkg", "version": "1.0.0", "main": "index.js" }' > pkg/node_modules/cjspkg/package.json
echo 'module.exports = { v: 7 };' > pkg/node_modules/cjspkg/index.js
echo '{ "dependencies": { "cjspkg": "1.0.0" } }' > pkg/package.json
echo 'import pkg from "cjspkg"; console.log("pkg-" + "ok", pkg.v);' > pkg/pkg.mjs
echo 'export const v = 9; console.log("remote-" + "ok");' > served.js
echo "import \"http://127.0.0.1:$PORT/served.js\";" > remote.mjs
echo 'console.log("hello-" + "ok");' > hello.mjs
echo 'await new Promise((done) => setTimeout(done, 60000));' > wait.mjs
echo 'import test from "node:test"; test("a", () => {});' > node.test.mjs
echo 'import { test } from "bun:test"; test("a", () => {});' > bun.test.mjs
echo 'Deno.test("a", () => {});' > deno.test.mjs
mkdir esdev-test && echo 'import { test, expect } from "runtime:test"; test("a", () => { expect(1).toBe(1); });' > esdev-test/a.test.mjs

python3 -m http.server "$PORT" --bind 127.0.0.1 >/dev/null 2>&1 &
SERVER=$!
sleep 1

declare -A OUT
# check <row> <runtime> <token> <command...>: yes when the output holds the token.
check() {
  local row=$1 rt=$2 token=$3
  shift 3
  local out
  out="$(timeout 40 "$@" 2>&1)"
  [ -n "${GAPS_DEBUG:-}" ] && printf '## %s/%s\n%s\n' "$row" "$rt" "$out" >&2
  if grep -q -- "$token" <<<"$out"; then OUT["$row/$rt"]=yes; else OUT["$row/$rt"]=no; fi
}
# stays <row> <runtime> <command...>: yes when the command was still running at
# the timeout, as a long-lived mode (--watch, --inspect) is; a runtime that does
# not know the flag exits at once.
stays() {
  local row=$1 rt=$2
  shift 2
  timeout 4 "$@" >/dev/null 2>&1
  if [ $? -eq 124 ]; then OUT["$row/$rt"]=yes; else OUT["$row/$rt"]=no; fi
}
# exits0 <row> <runtime> <command...>: yes when the command succeeds.
exits0() {
  local row=$1 rt=$2
  shift 2
  if timeout 30 "$@" >/dev/null 2>&1; then OUT["$row/$rt"]=yes; else OUT["$row/$rt"]=no; fi
}
# repl <runtime> <command...>: feed the REPL an expression and read the answer.
repl() {
  local rt=$1
  shift
  if echo '6*7' | timeout 10 "$@" 2>&1 | grep -q '42'; then OUT["repl/$rt"]=yes; else OUT["repl/$rt"]=no; fi
}

for rt in "${names[@]}"; do
  run="${RUN[$rt]}"
  check typeAnnotations "$rt" ts-ok $run ts.ts
  check enums "$rt" enum-ok $run enum.ts
  check jsx "$rt" jsx-ok $run jsx.jsx
  check commonjsPackage "$rt" pkg-ok bash -c 'cd pkg && $0 pkg.mjs' "$run"
  check commonjsFile "$rt" cjs-ok $run cjs.cjs
  check remoteImport "$rt" remote-ok $run remote.mjs
  stays watchFlag "$rt" $run --watch wait.mjs
  stays inspectFlag "$rt" $run --inspect=127.0.0.1:0 wait.mjs
done

for rt in "${names[@]}"; do
  case "$rt" in
    esdev)
      check testRunner esdev "1 passed" bash -c 'cd esdev-test && "$0" test' "$ESDEV"
      exits0 compile esdev "$ESDEV" compile hello.mjs
      OUT[installer/esdev]=no; OUT[formatter/esdev]=no; OUT[linter/esdev]=no
      repl esdev "$ESDEV" repl ;;
    esrun)
      OUT[testRunner/esrun]=no
      exits0 compile esrun "$ESRUN" compile hello.mjs
      OUT[installer/esrun]=no; OUT[formatter/esrun]=no; OUT[linter/esrun]=no
      repl esrun "$ESRUN" repl ;;
    node)
      check testRunner node "pass 1" node --test node.test.mjs
      echo '{ "main": "hello.mjs", "output": "hello-node", "disableExperimentalSEAWarning": true }' > sea.json
      if node --build-sea sea.json >/dev/null 2>&1 && ./hello-node 2>&1 | grep -q hello-ok; then OUT[compile/node]=yes; else OUT[compile/node]=no; fi
      exits0 installer node npm --version
      OUT[formatter/node]=no; OUT[linter/node]=no
      repl node node -i ;;
    bun)
      check testRunner bun "1 pass" bun test bun.test.mjs
      if bun build --compile hello.mjs --outfile hello-bun >/dev/null 2>&1 && ./hello-bun 2>&1 | grep -q hello-ok; then OUT[compile/bun]=yes; else OUT[compile/bun]=no; fi
      exits0 installer bun bun install --help
      OUT[formatter/bun]=no; OUT[linter/bun]=no
      repl bun bun repl ;;
    deno)
      check testRunner deno "1 passed" deno test -A deno.test.mjs
      if deno compile -A -o hello-deno hello.mjs >/dev/null 2>&1 && ./hello-deno 2>&1 | grep -q hello-ok; then OUT[compile/deno]=yes; else OUT[compile/deno]=no; fi
      exits0 installer deno deno install --help
      exits0 formatter deno deno fmt --help
      exits0 linter deno deno lint --help
      repl deno deno repl ;;
  esac
done

rows=(typeAnnotations enums jsx commonjsPackage commonjsFile remoteImport testRunner watchFlag inspectFlag compile installer formatter linter repl)
for rt in "${names[@]}"; do
  case "$rt" in
    esrun) "$ESRUN" --version ;;
    esdev) "$ESDEV" --version ;;
    node) echo "node $(node --version)" ;;
    bun) echo "bun $(bun --version)" ;;
    deno) deno --version | head -1 | cut -d' ' -f1-2 ;;
  esac
done
echo
printf 'row'; for rt in "${names[@]}"; do printf '\t%s' "$rt"; done; echo
for row in "${rows[@]}"; do
  printf '%s' "$row"
  for rt in "${names[@]}"; do printf '\t%s' "${OUT[$row/$rt]:-n/a}"; done
  echo
done
