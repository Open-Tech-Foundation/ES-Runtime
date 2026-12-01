#!/usr/bin/env bash
#
# Tests for install.sh, offline: a stub `curl` first in PATH serves release
# assets from a local directory, so each case controls exactly what "GitHub"
# publishes. Checks that an archive is installed only when it matches the
# release's checksums.txt, and refused — with nothing installed — otherwise.
#
#   scripts/test-install.sh        (tsr test:install)
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

case "$(uname -m)" in
  x86_64 | amd64) arch="x86-64" ;;
  *) arch="arm64" ;;
esac
case "$(uname -s)" in
  Darwin) os="macos" ;;
  *) os="linux" ;;
esac
name="esrun-${os}-${arch}"

# The stub: `curl [flags] <url> [-o <file>]`. Serves
# $ASSETS/<tag>/<file> for .../releases/download/<tag>/<file>, and fails the
# way `curl -f` does (exit 22) for anything it does not have.
mkdir -p "$work/stub"
cat > "$work/stub/curl" <<'EOF'
#!/usr/bin/env bash
out="" url=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift ;;
    -H) shift ;;
    -*) ;;
    *) url="$1" ;;
  esac
  shift
done
rest="${url#*/releases/download/}"
src="$ASSETS/${rest%%/*}/${rest#*/}"
[ -f "$src" ] || exit 22
if [ -n "$out" ]; then cp "$src" "$out"; else cat "$src"; fi
EOF
chmod +x "$work/stub/curl"

# A release of one fake `esrun` binary, tagged esrun@9.9.9.
release() {
  local dir="$work/assets/esrun@9.9.9"
  rm -rf "$work/assets" && mkdir -p "$dir" "$work/build"
  printf '#!/bin/sh\necho esrun 9.9.9\n' > "$work/build/esrun"
  chmod +x "$work/build/esrun"
  tar -czf "$dir/$name.tar.gz" -C "$work/build" esrun
  (cd "$dir" && sha256sum "$name.tar.gz" > checksums.txt)
}

pass=0
# run <case> <expect: ok|refused> <message substring> [PATH]
run() {
  local label="$1" expect="$2" want="$3" path="${4:-$work/stub:$PATH}"
  local prefix="$work/prefix-$pass"
  local out status=0
  out="$(env -i HOME="$work/home" SHELL=/bin/sh PATH="$path:$prefix/bin" \
    ASSETS="$work/assets" ESRUN_VERSION=9.9.9 ES_RUNTIME_INSTALL="$prefix" \
    bash "$root/install.sh" --only=esrun < /dev/null 2>&1)" || status=$?
  local installed=no
  [ -x "$prefix/bin/esrun" ] && installed=yes
  if [ "$expect" = ok ] && { [ "$status" -ne 0 ] || [ "$installed" = no ]; }; then
    printf 'FAIL %s: expected an install (exit %s)\n%s\n' "$label" "$status" "$out"
    exit 1
  fi
  if [ "$expect" = refused ] && { [ "$status" -eq 0 ] || [ "$installed" = yes ]; }; then
    printf 'FAIL %s: expected a refusal, nothing installed (exit %s, installed %s)\n%s\n' \
      "$label" "$status" "$installed" "$out"
    exit 1
  fi
  case "$out" in
    *"$want"*) ;;
    *) printf 'FAIL %s: output lacks %q\n%s\n' "$label" "$want" "$out"; exit 1 ;;
  esac
  pass=$((pass + 1))
  printf 'ok   %s\n' "$label"
}

release
run "a matching archive is installed" ok "checksum verified"
[ "$("$work/prefix-0/bin/esrun")" = "esrun 9.9.9" ] || { echo "FAIL installed binary"; exit 1; }

release
printf 'tampered' >> "$work/assets/esrun@9.9.9/$name.tar.gz"
run "a tampered archive is refused" refused "checksum verification failed"

release
rm "$work/assets/esrun@9.9.9/checksums.txt"
run "a release without checksums.txt is refused" refused "publishes no checksums.txt"

release
echo "0000  other.tar.gz" > "$work/assets/esrun@9.9.9/checksums.txt"
run "an archive checksums.txt does not list is refused" refused "does not list"

# No sha256sum or shasum: only the tools install.sh needs otherwise.
release
mkdir -p "$work/nosha"
for tool in bash env tar gzip grep mktemp install uname getconf awk sort head cut \
  tr sed mkdir rm cp cat dirname chmod printf; do
  found="$(command -v "$tool" || true)"
  [ -n "$found" ] && [ "${found#/}" != "$found" ] && ln -sf "$found" "$work/nosha/$tool"
done
run "no hash tool is a refusal, not a pass" refused "sha256sum or shasum is required" \
  "$work/stub:$work/nosha"

printf '\n%d passed\n' "$pass"
