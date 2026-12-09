"""Extracts the test vectors of draft-irtf-cfrg-concrete-hybrid-kems
(Appendix B) from the draft's plain text into JSON, keyed by algorithm name.

Usage: extract-hybrid-kem-vectors.py DRAFT.txt OUT.json
Called by fetch-hybrid-kem-vectors.sh.
"""
import sys, re, json
text = open(sys.argv[1]).read()
# Drop page breaks: footer, form feed, header lines.
lines = [l for l in text.split("\n") if not re.match(r"^(Connolly & Barnes|Internet-Draft)\s", l) and "\f" not in l]
sections = {"B.1.": "MLKEM768-P256", "B.2.": "MLKEM768-X25519", "B.3.": "MLKEM1024-P384"}
out, cur, vec, field = {}, None, None, None
for l in lines:
    m = re.match(r"^(B\.[123]\.)\s", l)
    if m:
        cur = sections[m.group(1)]; out[cur] = []; vec = None; continue
    if cur is None: continue
    m = re.match(r"^\s{3}(\w+) = ([0-9a-fA-F]+)\s*$", l)
    if m:
        field = m.group(1)
        if field == "seed":
            vec = {}; out[cur].append(vec)
        vec[field] = m.group(2).lower(); continue
    m = re.match(r"^\s+([0-9a-fA-F]+)\s*$", l)
    if m and field and vec is not None:
        vec[field] += m.group(1).lower(); continue
    if l.strip() == "": continue
    field = None
json.dump(out, open(sys.argv[2], "w"))
for k, v in out.items(): print(k, len(v), {f: len(x)//2 for f, x in v[0].items()})
