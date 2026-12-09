#!/usr/bin/env bash
# Regenerates the ML-DSA-87 test PKI (D278): a CA and a `localhost` leaf it
# signs. Needs OpenSSL 3.5 or later, the first with ML-DSA. Committed rather
# than made in the tests because rcgen signs ML-DSA only behind aws-lc-rs's
# `unstable` feature, which would then be built into the tests' esrun.
set -euo pipefail
cd "$(dirname "$0")"
days=36500
openssl req -x509 -newkey ML-DSA-87 -keyout ca.key -out ca.pem -days "$days" -nodes \
  -subj "/CN=ES-Runtime ML-DSA-87 test CA" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign"
openssl req -newkey ML-DSA-87 -keyout localhost.key -out localhost.csr -nodes -subj "/CN=localhost"
printf '%s\n' "subjectAltName=DNS:localhost" "basicConstraints=CA:FALSE" \
  "keyUsage=critical,digitalSignature" "extendedKeyUsage=serverAuth" > leaf.cnf
openssl x509 -req -in localhost.csr -CA ca.pem -CAkey ca.key -set_serial 1 \
  -out localhost.pem -days "$days" -extfile leaf.cnf
rm -f localhost.csr leaf.cnf ca.key
