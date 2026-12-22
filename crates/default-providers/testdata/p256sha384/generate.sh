#!/bin/sh
# A P-256 authority that signs with SHA-384, and a P-384 leaf for localhost.
# `cnsa2` must refuse the authority's key although the digest is allowed.
set -eu
cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$work/ca.key"
openssl req -x509 -new -key "$work/ca.key" -sha384 -subj "/CN=P-256 SHA-384 CA" -days 36500 \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" -out ca.pem
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-384 -out localhost.key
openssl req -new -key localhost.key -sha384 -subj "/CN=localhost" -out "$work/leaf.csr"
printf 'subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' > "$work/ext"
openssl x509 -req -in "$work/leaf.csr" -CA ca.pem -CAkey "$work/ca.key" -CAcreateserial \
  -CAserial "$work/serial" -sha384 -days 36500 -extfile "$work/ext" -out localhost.pem
