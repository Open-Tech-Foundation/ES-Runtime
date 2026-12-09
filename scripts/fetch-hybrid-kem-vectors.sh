#!/usr/bin/env bash
# Fetches draft-irtf-cfrg-concrete-hybrid-kems-04 and extracts its Appendix B
# test vectors to target/hybrid-kem-vectors.json (D280), for the ignored test
# `hybrid_kem::tests::the_draft_vectors_pass`.
#
# Fetched rather than committed: the draft is the IETF Trust's text. CI checks
# the hybrid KEMs against Node-made vectors instead (src/hybrid_kem/).
set -euo pipefail

URL=https://www.ietf.org/archive/id/draft-irtf-cfrg-concrete-hybrid-kems-04.txt
# Pinned: an archived draft does not change, and a different file is an error.
SHA256=b47aa429c2db5b53f74a6e68cdaf4f30bb754e84d72b0dca0849e92a0916353c

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
curl -fsSL -o "$work/draft.txt" "$URL"
echo "$SHA256  $work/draft.txt" | sha256sum -c --quiet
mkdir -p "$root/target"
python3 -I "$root/scripts/extract-hybrid-kem-vectors.py" "$work/draft.txt" "$root/target/hybrid-kem-vectors.json"
