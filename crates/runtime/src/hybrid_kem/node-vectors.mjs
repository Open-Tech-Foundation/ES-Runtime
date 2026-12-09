// Regenerates `node-vectors.json` (D280): for each hybrid KEM, keys derived
// by Node from fixed seeds, and an encapsulation Node made under each. Node's
// implementation is independent of ours (OpenSSL 3.5), so our key derivation
// and decapsulation are checked against it in CI. Run with Node 26.10 or later:
//   node crates/runtime/src/hybrid_kem/node-vectors.mjs
import { writeFileSync } from "node:fs";

const s = globalThis.crypto.subtle;
const hex = (b) => Buffer.from(b).toString("hex");
const out = { node: process.version, openssl: process.versions.openssl, vectors: {} };
for (const name of ["MLKEM768-X25519", "MLKEM768-P256", "MLKEM1024-P384"]) {
  out.vectors[name] = [];
  for (const fill of [0x00, 0x5a, 0xff]) {
    const seed = new Uint8Array(32).fill(fill);
    const priv = await s.importKey("raw-seed", seed, name, true, ["decapsulateBits"]);
    const pub = await s.getPublicKey(priv, ["encapsulateBits"]);
    const { sharedKey, ciphertext } = await s.encapsulateBits(name, pub);
    out.vectors[name].push({
      seed: hex(seed),
      encapsulation_key: hex(await s.exportKey("raw-public", pub)),
      ciphertext: hex(ciphertext),
      shared_secret: hex(sharedKey),
    });
  }
}
writeFileSync(new URL("node-vectors.json", import.meta.url), JSON.stringify(out, null, 1) + "\n");
