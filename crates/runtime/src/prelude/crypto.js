// WebCrypto (SPEC §2.10): crypto.getRandomValues, crypto.randomUUID, and
// crypto.subtle (digest, HMAC, AES-GCM/CBC/CTR, HKDF/PBKDF2 derivation,
// ECDSA/ECDH over P-256/P-384/P-521, and RSA — RSASSA-PKCS1-v1_5/RSA-PSS/
// RSA-OAEP). Crypto runs in vetted Rust ops (RustCrypto, D9); this layer is the
// JS surface + key bookkeeping. Asymmetric keys cross the op boundary as
// PKCS#8 (private) / SEC1 points or SPKI (public); JWK is assembled here.
(() => {
  "use strict";
  const ops = __ops;

  const INTEGER_VIEWS = [
    Int8Array,
    Uint8Array,
    Uint8ClampedArray,
    Int16Array,
    Uint16Array,
    Int32Array,
    Uint32Array,
    BigInt64Array,
    BigUint64Array,
  ];

  function getRandomValues(view) {
    if (!ArrayBuffer.isView(view)) {
      throw new TypeError("getRandomValues expects an integer TypedArray");
    }
    // A float or bigint-free view is the *wrong kind* of typed array rather
    // than the wrong kind of argument, which the standard reports as
    // `TypeMismatchError` — code that branches on the DOMException name saw a
    // bare TypeError instead.
    if (!INTEGER_VIEWS.some((T) => view instanceof T)) {
      throw new DOMException(
        "getRandomValues expects an integer TypedArray",
        "TypeMismatchError",
      );
    }
    if (view.byteLength > 65536) {
      throw new DOMException("requested too many random bytes", "QuotaExceededError");
    }
    const bytes = ops.random_bytes(view.byteLength);
    new Uint8Array(view.buffer, view.byteOffset, view.byteLength).set(bytes);
    return view;
  }

  const HEX = [];
  for (let i = 0; i < 256; i++) HEX.push((i + 0x100).toString(16).slice(1));
  // One draw from the entropy provider serves 128 UUIDs, as in Node (whose
  // `randomUUID` caches the same amount): a draw is an op crossing and a
  // `getrandom` syscall, which cost several times the UUID itself. The pool
  // starts empty and is filled on first use, so the startup snapshot — shared
  // by every process — never holds random bytes. Each byte is used once.
  const UUID_POOL_BYTES = 16 * 128;
  let uuidPool = null;
  let uuidOffset = UUID_POOL_BYTES;
  function randomUUID() {
    if (uuidOffset === UUID_POOL_BYTES) {
      uuidPool = ops.random_bytes(UUID_POOL_BYTES);
      uuidOffset = 0;
    }
    const b = uuidPool;
    const o = uuidOffset;
    uuidOffset += 16;
    const v = (b[o + 6] & 0x0f) | 0x40; // version 4
    const r = (b[o + 8] & 0x3f) | 0x80; // variant
    return (
      HEX[b[o]] + HEX[b[o + 1]] + HEX[b[o + 2]] + HEX[b[o + 3]] + "-" +
      HEX[b[o + 4]] + HEX[b[o + 5]] + "-" +
      HEX[v] + HEX[b[o + 7]] + "-" +
      HEX[r] + HEX[b[o + 9]] + "-" +
      HEX[b[o + 10]] + HEX[b[o + 11]] + HEX[b[o + 12]] + HEX[b[o + 13]] + HEX[b[o + 14]] + HEX[b[o + 15]]
    );
  }

  // ---- subtle helpers -----------------------------------------------------

  const KEY = Symbol("cryptoKeyMaterial");
  // AES modes that encrypt data. AES-KW is deliberately not among them: it
  // wraps key material and is reachable only through wrapKey/unwrapKey.
  const AES_ALGS = new Set(["AES-GCM", "AES-CBC", "AES-CTR"]);
  const AES_KW = "AES-KW";
  // Every AES variant, for the paths that only care about key material.
  const ALL_AES = new Set([...AES_ALGS, AES_KW]);
  const KDF_ALGS = new Set(["HKDF", "PBKDF2"]);
  const EC_ALGS = new Set(["ECDSA", "ECDH"]);
  // The Secure Curves: one 32-byte scalar each, no curve parameter to pick.
  // JWK calls them OKP ("octet key pair"), which is the name used throughout.
  const OKP_ALGS = new Set(["Ed25519", "X25519"]);
  const RSA_ALGS = new Set(["RSASSA-PKCS1-v1_5", "RSA-PSS", "RSA-OAEP"]);
  // Post-quantum (D270), per the W3C "Modern Algorithms in WebCrypto" draft.
  const ML_KEM = new Set(["ML-KEM-512", "ML-KEM-768", "ML-KEM-1024"]);
  // The draft's hybrid KEMs (D280): ML-KEM with a traditional group, a 32-byte
  // seed for a private key, and this much randomness per encapsulation
  // (ML-KEM's 32 bytes, then the group's).
  const HYBRID_RANDOM = { "MLKEM768-X25519": 64, "MLKEM768-P256": 160, "MLKEM1024-P384": 80 };
  const HYBRID_KEM = new Set(Object.keys(HYBRID_RANDOM));
  const KEMS = new Set([...ML_KEM, ...HYBRID_KEM]);
  const ML_DSA = new Set(["ML-DSA-44", "ML-DSA-65", "ML-DSA-87"]);
  const KEM_PUBLIC = ["encapsulateKey", "encapsulateBits"];
  const KEM_PRIVATE = ["decapsulateKey", "decapsulateBits"];
  // The block size, which is an HMAC key's default length (NIST SP 800-224,
  // Table 2; 512 for SHA-1).
  const HASH_BLOCK_BITS = { "SHA-1": 512, "SHA-256": 512, "SHA-384": 1024, "SHA-512": 1024 };
  // No length makes more than this many bytes: the most getRandomValues hands
  // out in one call (D256). A number the caller picks never becomes a larger
  // allocation than that.
  const MAX_LENGTH_BYTES = 65536;
  // The tag lengths AES-GCM allows; only 128 is produced here.
  const GCM_TAG_LENGTHS = [32, 64, 96, 104, 112, 120, 128];

  // WebIDL's [EnforceRange] integer conversion: finite, truncated, in range,
  // or a TypeError.
  const ULONG = 0xffffffff;
  const USHORT = 0xffff;
  const OCTET = 0xff;
  function enforceRange(value, max, what) {
    const n = Number(value);
    if (!Number.isFinite(n)) throw new TypeError(`${what} must be a finite number`);
    const t = Math.trunc(n) || 0;
    if (t < 0 || t > max) throw new TypeError(`${what} is outside the range [0, ${max}]`);
    return t;
  }
  // Field byte length (and so the JWK coordinate width) per named curve.
  const EC_FIELD = { "P-256": 32, "P-384": 48, "P-521": 66 };

  // Which usages each algorithm recognises, per its WebCrypto registration —
  // the set `importKey`/`generateKey` validate against. A usage outside it is a
  // `SyntaxError` and not a silently-kept string, because `key.usages` is what
  // every later operation is checked against: accepting `["sign"]` on an AES
  // key would record an authority the algorithm has no way to honour.
  //
  // Split into public/private halves for the asymmetric algorithms, since a key
  // pair's two halves carry different usages (ECDSA signs with the private key
  // and verifies with the public one).
  const KEY_USAGES = {
    HMAC: { secret: ["sign", "verify"] },
    "AES-GCM": { secret: ["encrypt", "decrypt", "wrapKey", "unwrapKey"] },
    "AES-CBC": { secret: ["encrypt", "decrypt", "wrapKey", "unwrapKey"] },
    "AES-CTR": { secret: ["encrypt", "decrypt", "wrapKey", "unwrapKey"] },
    "AES-KW": { secret: ["wrapKey", "unwrapKey"] },
    HKDF: { secret: ["deriveKey", "deriveBits"] },
    PBKDF2: { secret: ["deriveKey", "deriveBits"] },
    ECDSA: { public: ["verify"], private: ["sign"] },
    ECDH: { public: [], private: ["deriveKey", "deriveBits"] },
    Ed25519: { public: ["verify"], private: ["sign"] },
    X25519: { public: [], private: ["deriveKey", "deriveBits"] },
    "RSASSA-PKCS1-v1_5": { public: ["verify"], private: ["sign"] },
    "RSA-PSS": { public: ["verify"], private: ["sign"] },
    "RSA-OAEP": {
      public: ["encrypt", "wrapKey"],
      private: ["decrypt", "unwrapKey"],
    },
  };
  for (const name of KEMS) KEY_USAGES[name] = { public: KEM_PUBLIC, private: KEM_PRIVATE };
  for (const name of ML_DSA) KEY_USAGES[name] = { public: ["verify"], private: ["sign"] };

  /// The usages `algorithmName` recognises for a key of `keyType`, or `null`
  /// when the algorithm is not one this runtime registers.
  function allowedUsages(algorithmName, keyType) {
    const entry = KEY_USAGES[algorithmName];
    if (!entry) return null;
    return entry[keyType] ?? entry.secret ?? null;
  }

  // Rejects usages the algorithm does not recognise. `SyntaxError` is what the
  // standard specifies here — it is a malformed argument, not a denied one.
  function checkUsages(algorithmName, keyType, usages) {
    const allowed = allowedUsages(algorithmName, keyType);
    if (allowed === null) return usages;
    const bad = usages.filter((u) => !allowed.includes(u));
    if (bad.length > 0) {
      throw new DOMException(
        `${algorithmName} keys do not support the usage${bad.length > 1 ? "s" : ""} ` +
          `${bad.map((u) => JSON.stringify(u)).join(", ")}` +
          `${allowed.length > 0 ? ` (supported: ${allowed.join(", ")})` : " (this key type carries no usages)"}`,
        "SyntaxError",
      );
    }
    return usages;
  }

  // A key that can do nothing is almost always a mistake at the call site, and
  // the standard makes it an error for exactly the key types where a usage is
  // the whole point: secret and private keys. A public key legitimately has
  // none (an ECDH public key is only ever an argument to a derivation).
  function requireNonEmptyUsages(algorithmName, keyType, usages) {
    if (usages.length === 0 && (keyType === "secret" || keyType === "private")) {
      throw new DOMException(
        `${algorithmName}: a ${keyType} key must be created with at least one usage`,
        "SyntaxError",
      );
    }
    return usages;
  }

  // The standard normalizes the algorithm for the requested operation *before*
  // it looks at the key, so an algorithm that registers no such operation is a
  // `NotSupportedError` and never a usage denial: `encrypt({name: "AES-KW"})`
  // is "AES-KW does not encrypt", not "this key may not encrypt".
  function requireOperation(algorithmName, operation) {
    const entry = KEY_USAGES[algorithmName];
    if (!entry) return;
    const registered = [
      ...(entry.secret ?? []),
      ...(entry.public ?? []),
      ...(entry.private ?? []),
    ];
    if (!registered.includes(operation)) {
      throw new DOMException(
        `${algorithmName} does not support ${operation}`,
        "NotSupportedError",
      );
    }
  }

  // `generateKey` validates before it has a key to inspect, and a key *pair*
  // splits the requested usages between its halves — so the request is judged
  // against everything the algorithm recognises, either half included.
  function checkRequestedUsages(algorithmName, usages) {
    const entry = KEY_USAGES[algorithmName];
    if (!entry) return usages;
    const allowed = [
      ...(entry.secret ?? []),
      ...(entry.public ?? []),
      ...(entry.private ?? []),
    ];
    const bad = usages.filter((u) => !allowed.includes(u));
    if (bad.length > 0) {
      throw new DOMException(
        `${algorithmName} keys do not support the usage${bad.length > 1 ? "s" : ""} ` +
          `${bad.map((u) => JSON.stringify(u)).join(", ")} (supported: ${allowed.join(", ")})`,
        "SyntaxError",
      );
    }
    return usages;
  }

  // Both checks, for the one-key paths (`importKey`, symmetric `generateKey`).
  function validateUsages(algorithmName, keyType, usages) {
    const list = normalizeUsageList(usages);
    checkUsages(algorithmName, keyType, list);
    requireNonEmptyUsages(algorithmName, keyType, list);
    return list;
  }

  function normalizeUsageList(usages) {
    if (usages === undefined || usages === null) return [];
    return Array.from(usages, (u) => String(u));
  }

  function toBytes(data) {
    if (data instanceof Uint8Array) return data;
    if (data instanceof ArrayBuffer) return new Uint8Array(data);
    if (ArrayBuffer.isView(data)) {
      return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    }
    throw new TypeError("expected a BufferSource");
  }
  function asArrayBuffer(u8) {
    return u8.buffer.slice(u8.byteOffset, u8.byteOffset + u8.byteLength);
  }
  // The numeric members of each operation's parameter dictionary, by
  // algorithm, with their WebIDL type and whether they are required (D256).
  const AES_GEN = { length: [USHORT, true] };
  const RSA_GEN = { modulusLength: [ULONG, true] };
  const NUMERIC = {
    generateKey: {
      HMAC: { length: [ULONG, false] },
      "AES-GCM": AES_GEN,
      "AES-CBC": AES_GEN,
      "AES-CTR": AES_GEN,
      "AES-KW": AES_GEN,
      "RSASSA-PKCS1-v1_5": RSA_GEN,
      "RSA-PSS": RSA_GEN,
      "RSA-OAEP": RSA_GEN,
    },
    importKey: { HMAC: { length: [ULONG, false] } },
    encrypt: { "AES-CTR": { length: [OCTET, true] }, "AES-GCM": { tagLength: [OCTET, false] } },
    decrypt: { "AES-CTR": { length: [OCTET, true] }, "AES-GCM": { tagLength: [OCTET, false] } },
    sign: { "RSA-PSS": { saltLength: [ULONG, true] } },
    verify: { "RSA-PSS": { saltLength: [ULONG, true] } },
    deriveBits: { PBKDF2: { iterations: [ULONG, true] } },
    // deriveKey's derived-key algorithm ("get key length").
    keyLength: {
      HMAC: { length: [ULONG, false] },
      "AES-GCM": AES_GEN,
      "AES-CBC": AES_GEN,
      "AES-CTR": AES_GEN,
      "AES-KW": AES_GEN,
    },
  };

  // The algorithm as `op` reads it: a name becomes `{ name }`, and the
  // dictionary's numeric members are converted as WebIDL says, so every later
  // step sees an integer in range. The caller's object is copied, not changed.
  function normalizeAlgorithm(algorithm, op) {
    if (typeof algorithm === "string") algorithm = { name: algorithm };
    const members = op === undefined ? undefined : NUMERIC[op]?.[algorithm?.name];
    if (members === undefined) return algorithm;
    const out = {};
    for (const key in algorithm) out[key] = algorithm[key];
    for (const [key, [max, required]] of Object.entries(members)) {
      const value = algorithm[key];
      if (value === undefined) {
        if (required) throw new TypeError(`${algorithm.name} needs ${key}`);
        continue;
      }
      out[key] = enforceRange(value, max, `${algorithm.name} ${key}`);
    }
    return out;
  }

  // An HMAC key's length when none is given: the hash's block size.
  function hmacDefaultBits(hash) {
    const bits = HASH_BLOCK_BITS[hash];
    if (bits === undefined) throw new DOMException(`unsupported HMAC hash: ${hash}`, "NotSupportedError");
    return bits;
  }

  // AES-GCM's tag: a length the spec lists but this runtime does not write is
  // refused rather than silently given a 128-bit tag.
  function checkGcmTag(algo) {
    const bits = algo.tagLength ?? 128;
    if (!GCM_TAG_LENGTHS.includes(bits)) {
      throw new DOMException(`AES-GCM tagLength must be one of ${GCM_TAG_LENGTHS.join(", ")}`, "OperationError");
    }
    if (bits !== 128) {
      throw new DOMException("AES-GCM tags shorter than 128 bits are not supported", "NotSupportedError");
    }
  }
  function hashName(h) {
    return typeof h === "string" ? h : h.name;
  }

  // ---- EC / JWK helpers ---------------------------------------------------

  function b64uToBytes(s) {
    let t = s.replace(/-/g, "+").replace(/_/g, "/");
    while (t.length % 4) t += "=";
    const bin = atob(t);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  }
  function bytesToB64u(bytes) {
    const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    let bin = "";
    for (let i = 0; i < u8.length; i++) bin += String.fromCharCode(u8[i]);
    return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  }
  // SEC1 uncompressed point (0x04 || X || Y) from raw coordinate bytes.
  function sec1FromXY(x, y) {
    const out = new Uint8Array(1 + x.length + y.length);
    out[0] = 0x04;
    out.set(x, 1);
    out.set(y, 1 + x.length);
    return out;
  }
  function ecCurve(algo) {
    const curve = algo.namedCurve;
    if (!EC_FIELD[curve]) {
      throw new DOMException(`unsupported named curve: ${curve}`, "NotSupportedError");
    }
    return curve;
  }

  // ---- Ed25519 / X25519 (OKP) ---------------------------------------------
  //
  // A private key is the 32-byte seed and a public key the 32-byte point, so
  // every format is a wrapper around those bytes: `raw` is the point itself,
  // `pkcs8`/`spki` the RFC 8410 DER, `jwk` an OKP with `x` (and `d` when
  // private).

  function importOkpKey(format, keyData, algo, extractable, usages) {
    const name = algo.name;
    const alg = { name };
    if (format === "raw") {
      // `raw` is public-only, matching the EC family.
      return new CryptoKey("public", extractable, alg, usages, toBytes(keyData).slice());
    }
    if (format === "spki") {
      return new CryptoKey("public", extractable, alg, usages, ops.okp_import_spki(name, toBytes(keyData)));
    }
    if (format === "pkcs8") {
      return new CryptoKey("private", extractable, alg, usages, ops.okp_import_pkcs8(name, toBytes(keyData)));
    }
    if (format === "jwk") {
      const jwk = keyData;
      if (jwk == null || typeof jwk !== "object") {
        throw new DOMException("JWK must be an object", "DataError");
      }
      if (jwk.kty !== "OKP") throw new DOMException("JWK kty must be OKP", "DataError");
      if (jwk.crv !== name) throw new DOMException("JWK crv does not match algorithm", "DataError");
      if (jwk.d != null) {
        return new CryptoKey("private", extractable, alg, usages, b64uToBytes(jwk.d));
      }
      if (jwk.x == null) throw new DOMException("JWK is missing x", "DataError");
      return new CryptoKey("public", extractable, alg, usages, b64uToBytes(jwk.x));
    }
    throw new DOMException(`unsupported import format: ${format}`, "NotSupportedError");
  }

  function exportOkpKey(format, key) {
    if (!key.extractable) {
      throw new DOMException("key is not extractable", "InvalidAccessError");
    }
    const name = key.algorithm.name;
    const isPrivate = key.type === "private";
    // The stored material is the seed for a private key; the public point is
    // derived rather than kept, so the two can never disagree.
    const publicBytes = isPrivate ? ops.okp_public(name, key[KEY]) : key[KEY];
    if (format === "raw") {
      if (isPrivate) throw new DOMException("raw export is public-only", "InvalidAccessError");
      return asArrayBuffer(key[KEY].slice());
    }
    if (format === "spki") {
      if (isPrivate) throw new DOMException("spki export is public-only", "InvalidAccessError");
      return asArrayBuffer(ops.okp_export_spki(name, key[KEY]));
    }
    if (format === "pkcs8") {
      if (!isPrivate) throw new DOMException("pkcs8 export is private-only", "InvalidAccessError");
      return asArrayBuffer(ops.okp_export_pkcs8(name, key[KEY]));
    }
    if (format === "jwk") {
      const jwk = {
        kty: "OKP",
        crv: name,
        x: bytesToB64u(publicBytes),
        key_ops: [...key.usages],
        ext: key.extractable,
      };
      if (isPrivate) jwk.d = bytesToB64u(key[KEY]);
      return jwk;
    }
    throw new DOMException(`unsupported export format: ${format}`, "NotSupportedError");
  }

  // ---- ML-KEM / ML-DSA (D270) ---------------------------------------------
  //
  // A private key is its seed (64 bytes for ML-KEM, 32 for ML-DSA) and a public
  // key its encoding. `raw-public` (alias `raw`) and `raw-seed` are those bytes,
  // `spki`/`pkcs8` the NIST-OID DER with the seed-only private form, `jwk` an
  // "AKP" key with `pub` (and `priv`, the seed).

  const pqSeedBytes = (name) => (ML_KEM.has(name) ? 64 : 32);
  // Every algorithm whose keys this section handles.
  const isPq = (name) => KEMS.has(name) || ML_DSA.has(name);

  function pqKeyPair(name, seed, extractable, usages) {
    const alg = { name };
    const publicKey = ops.pq_public(name, seed);
    const [pubOps, privOps] = KEMS.has(name) ? [KEM_PUBLIC, KEM_PRIVATE] : [["verify"], ["sign"]];
    return {
      privateKey: new CryptoKey("private", extractable, alg, usages.filter((u) => privOps.includes(u)), seed),
      publicKey: new CryptoKey("public", true, alg, usages.filter((u) => pubOps.includes(u)), publicKey),
    };
  }

  // A hybrid KEM has no `spki`/`pkcs8` (and no `raw` alias): the draft defines
  // `raw-public`, `raw-seed` and `jwk` only.
  function hybridFormat(name, format) {
    if (HYBRID_KEM.has(name) && !["raw-public", "raw-seed", "jwk"].includes(format)) {
      throw new DOMException(`${name} keys have no ${format} format`, "NotSupportedError");
    }
  }

  function importPqKey(format, keyData, algo, extractable, usages) {
    const name = algo.name;
    const alg = { name };
    hybridFormat(name, format);
    if (format === "raw-public" || format === "raw") {
      const data = toBytes(keyData).slice();
      ops.pq_check_public(name, data);
      return new CryptoKey("public", extractable, alg, usages, data);
    }
    if (format === "raw-seed") {
      const seed = toBytes(keyData).slice();
      if (seed.length !== pqSeedBytes(name)) {
        throw new DOMException(`a ${name} seed must be ${pqSeedBytes(name) * 8} bits`, "DataError");
      }
      return new CryptoKey("private", extractable, alg, usages, seed);
    }
    if (format === "spki") {
      return new CryptoKey("public", extractable, alg, usages, ops.pq_import_spki(name, toBytes(keyData)));
    }
    if (format === "pkcs8") {
      return new CryptoKey("private", extractable, alg, usages, ops.pq_import_pkcs8(name, toBytes(keyData)));
    }
    if (format === "jwk") {
      const jwk = keyData;
      if (jwk == null || typeof jwk !== "object") throw new DOMException("JWK must be an object", "DataError");
      if (jwk.kty !== "AKP") throw new DOMException("JWK kty must be AKP", "DataError");
      if (jwk.alg !== name) throw new DOMException(`JWK alg must be ${name}`, "DataError");
      const use = KEMS.has(name) ? "enc" : "sig";
      if (usages.length > 0 && jwk.use !== undefined && jwk.use !== use) {
        throw new DOMException(`JWK use must be ${use}`, "DataError");
      }
      if (jwk.key_ops !== undefined) {
        if (!Array.isArray(jwk.key_ops) || usages.some((u) => !jwk.key_ops.includes(u))) {
          throw new DOMException("JWK key_ops does not allow the requested usages", "DataError");
        }
      }
      if (jwk.ext === false && extractable) {
        throw new DOMException("JWK ext is false but an extractable key was requested", "DataError");
      }
      if (typeof jwk.pub !== "string") throw new DOMException("JWK is missing pub", "DataError");
      const pub = b64uToBytes(jwk.pub);
      if (jwk.priv !== undefined) {
        const seed = b64uToBytes(jwk.priv);
        if (seed.length !== pqSeedBytes(name)) throw new DOMException("JWK priv has the wrong length", "DataError");
        const derived = ops.pq_public(name, seed);
        if (derived.length !== pub.length || derived.some((b, i) => b !== pub[i])) {
          throw new DOMException("JWK pub does not match priv", "DataError");
        }
        return new CryptoKey("private", extractable, alg, usages, seed);
      }
      ops.pq_check_public(name, pub);
      return new CryptoKey("public", extractable, alg, usages, pub);
    }
    throw new DOMException(`unsupported import format: ${format}`, "NotSupportedError");
  }

  function exportPqKey(format, key) {
    if (!key.extractable) throw new DOMException("key is not extractable", "InvalidAccessError");
    const name = key.algorithm.name;
    hybridFormat(name, format);
    const isPrivate = key.type === "private";
    const onlyPublic = () => {
      if (isPrivate) throw new DOMException(`${format} export is public-only`, "InvalidAccessError");
    };
    const onlyPrivate = () => {
      if (!isPrivate) throw new DOMException(`${format} export is private-only`, "InvalidAccessError");
    };
    if (format === "raw-public" || format === "raw") {
      onlyPublic();
      return asArrayBuffer(key[KEY].slice());
    }
    if (format === "spki") {
      onlyPublic();
      return asArrayBuffer(ops.pq_export_spki(name, key[KEY]));
    }
    if (format === "raw-seed") {
      onlyPrivate();
      return asArrayBuffer(key[KEY].slice());
    }
    if (format === "pkcs8") {
      onlyPrivate();
      return asArrayBuffer(ops.pq_export_pkcs8(name, key[KEY]));
    }
    if (format === "jwk") {
      const jwk = {
        kty: "AKP",
        alg: name,
        pub: bytesToB64u(isPrivate ? ops.pq_public(name, key[KEY]) : key[KEY]),
        key_ops: [...key.usages],
        ext: key.extractable,
      };
      if (isPrivate) jwk.priv = bytesToB64u(key[KEY]);
      return jwk;
    }
    throw new DOMException(`unsupported export format: ${format}`, "NotSupportedError");
  }

  // ML-DSA's optional context, at most 255 bytes (FIPS 204 §5.2).
  function mlDsaContext(algo) {
    const context = algo.context === undefined ? new Uint8Array(0) : toBytes(algo.context);
    if (context.length > 255) {
      throw new DOMException("the ML-DSA context must be at most 255 bytes", "OperationError");
    }
    return context;
  }

  // The checks every encapsulate/decapsulate makes before it runs.
  function kemKey(algorithm, key, usage, type) {
    const algo = normalizeAlgorithm(algorithm);
    if (!KEMS.has(algo?.name)) {
      throw new DOMException(`${algo?.name} does not support ${usage}`, "NotSupportedError");
    }
    if (!(key instanceof CryptoKey) || key.algorithm.name !== algo.name) {
      throw new DOMException(`the key is not an ${algo.name} key`, "InvalidAccessError");
    }
    if (key.type !== type) throw new DOMException(`${usage} needs a ${type} key`, "InvalidAccessError");
    requireUsage(key, usage);
    return algo;
  }

  async function encapsulate(algorithm, key, usage) {
    const algo = kemKey(algorithm, key, usage, "public");
    const random = ops.random_bytes(HYBRID_RANDOM[algo.name] ?? 32);
    const [ciphertext, shared] = await ops.pq_encapsulate(algo.name, key[KEY], random);
    return { ciphertext, shared };
  }

  async function decapsulate(algorithm, key, ciphertext, usage) {
    const algo = kemKey(algorithm, key, usage, "private");
    return await ops.pq_decapsulate(algo.name, key[KEY], toBytes(ciphertext));
  }

  function importEcKey(format, keyData, algo, extractable, usages) {
    const curve = ecCurve(algo);
    const alg = { name: algo.name, namedCurve: curve };
    if (format === "raw") {
      // `raw` is public-only: an uncompressed SEC1 point.
      return new CryptoKey("public", extractable, alg, usages, toBytes(keyData).slice());
    }
    if (format === "spki") {
      return new CryptoKey("public", extractable, alg, usages, ops.ec_import_spki(curve, toBytes(keyData)));
    }
    if (format === "pkcs8") {
      return new CryptoKey("private", extractable, alg, usages, ops.ec_import_pkcs8(curve, toBytes(keyData)));
    }
    if (format === "jwk") {
      const jwk = keyData;
      if (jwk.kty !== "EC") throw new DOMException("JWK kty must be EC", "DataError");
      if (jwk.crv !== curve) throw new DOMException("JWK crv does not match algorithm", "DataError");
      if (jwk.d != null) {
        const pkcs8 = ops.ec_pkcs8_from_scalar(curve, b64uToBytes(jwk.d));
        return new CryptoKey("private", extractable, alg, usages, pkcs8);
      }
      if (jwk.x == null || jwk.y == null) {
        throw new DOMException("JWK is missing coordinates", "DataError");
      }
      const sec1 = sec1FromXY(b64uToBytes(jwk.x), b64uToBytes(jwk.y));
      return new CryptoKey("public", extractable, alg, usages, sec1);
    }
    throw new DOMException(`unsupported import format: ${format}`, "NotSupportedError");
  }

  function exportEcKey(format, key) {
    if (!key.extractable) {
      throw new DOMException("key is not extractable", "InvalidAccessError");
    }
    const curve = key.algorithm.namedCurve;
    const f = EC_FIELD[curve];
    if (format === "raw") {
      if (key.type !== "public") throw new DOMException("raw export is public-only", "InvalidAccessError");
      return asArrayBuffer(key[KEY].slice());
    }
    if (format === "spki") {
      if (key.type !== "public") throw new DOMException("spki export is public-only", "InvalidAccessError");
      return asArrayBuffer(ops.ec_export_spki(curve, key[KEY]));
    }
    if (format === "pkcs8") {
      if (key.type !== "private") throw new DOMException("pkcs8 export is private-only", "InvalidAccessError");
      return asArrayBuffer(key[KEY].slice());
    }
    if (format === "jwk") {
      let sec1 = key[KEY];
      let d;
      if (key.type === "private") {
        sec1 = ops.ec_public_point(curve, key[KEY]);
        d = bytesToB64u(ops.ec_private_scalar(curve, key[KEY]));
      }
      const jwk = {
        kty: "EC",
        crv: curve,
        x: bytesToB64u(sec1.subarray(1, 1 + f)),
        y: bytesToB64u(sec1.subarray(1 + f, 1 + 2 * f)),
        key_ops: [...key.usages],
        ext: key.extractable,
      };
      if (d != null) jwk.d = d;
      return jwk;
    }
    throw new DOMException(`unsupported export format: ${format}`, "NotSupportedError");
  }

  // ---- RSA helpers --------------------------------------------------------

  // Parse the host's length-prefixed framing (u32 BE length + bytes, repeated).
  function unframe(bytes) {
    const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    const dv = new DataView(u8.buffer, u8.byteOffset, u8.byteLength);
    const parts = [];
    let off = 0;
    while (off < u8.length) {
      const len = dv.getUint32(off);
      off += 4;
      parts.push(u8.subarray(off, off + len));
      off += len;
    }
    return parts;
  }

  function rsaAlgorithm(name, hashNm, n, e) {
    return {
      name,
      hash: { name: hashNm },
      modulusLength: n.length * 8,
      publicExponent: new Uint8Array(e),
    };
  }

  function importRsaKey(format, keyData, algo, extractable, usages) {
    const hashNm = hashName(algo.hash);
    if (format === "spki") {
      const spki = ops.rsa_import_spki(toBytes(keyData));
      const [n, e] = unframe(ops.rsa_jwk_public_params(spki));
      return new CryptoKey("public", extractable, rsaAlgorithm(algo.name, hashNm, n, e), usages, spki);
    }
    if (format === "pkcs8") {
      const pkcs8 = ops.rsa_import_pkcs8(toBytes(keyData));
      const [n, e] = unframe(ops.rsa_jwk_private_params(pkcs8));
      return new CryptoKey("private", extractable, rsaAlgorithm(algo.name, hashNm, n, e), usages, pkcs8);
    }
    if (format === "jwk") {
      const jwk = keyData;
      if (jwk.kty !== "RSA") throw new DOMException("JWK kty must be RSA", "DataError");
      if (jwk.n == null || jwk.e == null) throw new DOMException("JWK missing n/e", "DataError");
      const n = b64uToBytes(jwk.n);
      const e = b64uToBytes(jwk.e);
      if (jwk.d != null) {
        if (jwk.p == null || jwk.q == null) {
          throw new DOMException("RSA private JWK requires p and q", "DataError");
        }
        const pkcs8 = ops.rsa_pkcs8_from_jwk(n, e, b64uToBytes(jwk.d), b64uToBytes(jwk.p), b64uToBytes(jwk.q));
        return new CryptoKey("private", extractable, rsaAlgorithm(algo.name, hashNm, n, e), usages, pkcs8);
      }
      const spki = ops.rsa_spki_from_jwk(n, e);
      return new CryptoKey("public", extractable, rsaAlgorithm(algo.name, hashNm, n, e), usages, spki);
    }
    throw new DOMException(`unsupported import format: ${format}`, "NotSupportedError");
  }

  function exportRsaKey(format, key) {
    if (!key.extractable) {
      throw new DOMException("key is not extractable", "InvalidAccessError");
    }
    if (format === "spki") {
      if (key.type !== "public") throw new DOMException("spki export is public-only", "InvalidAccessError");
      return asArrayBuffer(key[KEY].slice());
    }
    if (format === "pkcs8") {
      if (key.type !== "private") throw new DOMException("pkcs8 export is private-only", "InvalidAccessError");
      return asArrayBuffer(key[KEY].slice());
    }
    if (format === "jwk") {
      const priv = key.type === "private";
      const parts = priv
        ? unframe(ops.rsa_jwk_private_params(key[KEY]))
        : unframe(ops.rsa_jwk_public_params(key[KEY]));
      const jwk = {
        kty: "RSA",
        n: bytesToB64u(parts[0]),
        e: bytesToB64u(parts[1]),
        key_ops: [...key.usages],
        ext: key.extractable,
      };
      if (priv) {
        const [, , d, p, q, dp, dq, qi] = parts;
        jwk.d = bytesToB64u(d);
        jwk.p = bytesToB64u(p);
        jwk.q = bytesToB64u(q);
        jwk.dp = bytesToB64u(dp);
        jwk.dq = bytesToB64u(dq);
        jwk.qi = bytesToB64u(qi);
      }
      return jwk;
    }
    throw new DOMException(`unsupported export format: ${format}`, "NotSupportedError");
  }

  class CryptoKey {
    #type;
    #extractable;
    #algorithm;
    #usages;
    constructor(type, extractable, algorithm, usages, material) {
      this.#type = type;
      this.#extractable = extractable;
      this.#algorithm = algorithm;
      this.#usages = usages;
      this[KEY] = material; // Uint8Array (raw key)
    }
    get type() {
      return this.#type;
    }
    get extractable() {
      return this.#extractable;
    }
    get algorithm() {
      return this.#algorithm;
    }
    get usages() {
      return this.#usages;
    }
  }

  const subtle = {
    async digest(algorithm, data) {
      const name = normalizeAlgorithm(algorithm).name;
      return asArrayBuffer(await ops.subtle_digest(name, toBytes(data)));
    },

    async generateKey(algorithm, extractable, usages) {
      // Checked before generating: a usage this algorithm has no meaning for is
      // a malformed call, and saying so beats handing back a key whose `usages`
      // silently lost it.
      checkRequestedUsages(normalizeAlgorithm(algorithm).name, normalizeUsageList(usages));
      const result = await generateKeyInner(algorithm, extractable, usages);
      if (result instanceof CryptoKey) {
        requireNonEmptyUsages(result.algorithm.name, result.type, normalizeUsageList(result.usages));
      } else {
        // A pair splits the requested usages between its halves; the private
        // half having none left means none of them applied to it.
        requireNonEmptyUsages(
          result.privateKey.algorithm.name,
          "private",
          normalizeUsageList(result.privateKey.usages),
        );
      }
      return result;
    },

    async importKey(format, keyData, algorithm, extractable, usages) {
      const key = await importKeyInner(format, keyData, algorithm, extractable, usages);
      validateUsages(key.algorithm.name, key.type, key.usages);
      return key;
    },
  };

  async function generateKeyInner(algorithm, extractable, usages) {
      const algo = normalizeAlgorithm(algorithm, "generateKey");
      if (algo.name === "HMAC") {
        const hash = hashName(algo.hash);
        const lengthBits = algo.length ?? hmacDefaultBits(hash);
        if (lengthBits === 0) throw new DOMException("HMAC key length must not be 0", "OperationError");
        if (lengthBits > MAX_LENGTH_BYTES * 8) {
          throw new DOMException(`HMAC key length must be at most ${MAX_LENGTH_BYTES * 8} bits`, "OperationError");
        }
        const material = ops.random_bytes(Math.ceil(lengthBits / 8));
        return new CryptoKey("secret", extractable, { name: "HMAC", hash: { name: hash }, length: lengthBits }, usages, material);
      }
      if (ALL_AES.has(algo.name)) {
        const allowed = algo.name === "AES-GCM" ? [128, 256] : [128, 192, 256];
        if (!allowed.includes(algo.length)) {
          throw new DOMException(
            `${algo.name} key length must be ${allowed.join(" or ")}`,
            "OperationError",
          );
        }
        const material = ops.random_bytes(algo.length / 8);
        return new CryptoKey("secret", extractable, { name: algo.name, length: algo.length }, usages, material);
      }
      if (OKP_ALGS.has(algo.name)) {
        // The seed is simply 32 bytes of entropy — there is no rejection
        // sampling or curve arithmetic to get wrong, which is why key
        // generation for these curves needs no host RNG of its own.
        const seed = ops.random_bytes(32);
        const publicKey = ops.okp_public(algo.name, seed);
        const alg = { name: algo.name };
        const isSigning = algo.name === "Ed25519";
        const privOps = isSigning ? ["sign"] : ["deriveBits", "deriveKey"];
        const pubOps = isSigning ? ["verify"] : [];
        return {
          privateKey: new CryptoKey("private", extractable, alg, usages.filter((u) => privOps.includes(u)), seed),
          publicKey: new CryptoKey("public", true, alg, usages.filter((u) => pubOps.includes(u)), publicKey),
        };
      }
      if (isPq(algo.name)) {
        // The seed is the key: drawn from the injected entropy, like Ed25519's.
        return pqKeyPair(algo.name, ops.random_bytes(pqSeedBytes(algo.name)), extractable, usages);
      }
      if (EC_ALGS.has(algo.name)) {
        const curve = ecCurve(algo);
        const alg = { name: algo.name, namedCurve: curve };
        const pkcs8 = await ops.ec_generate_pkcs8(curve);
        const sec1 = ops.ec_public_point(curve, pkcs8);
        // Split the requested usages between the two keys: ECDSA →
        // sign(private)/verify(public); ECDH → derive*(private), none public.
        const isEcdsa = algo.name === "ECDSA";
        const privOps = isEcdsa ? ["sign"] : ["deriveBits", "deriveKey"];
        const privUsages = usages.filter((u) => privOps.includes(u));
        const pubUsages = isEcdsa ? usages.filter((u) => u === "verify") : [];
        return {
          privateKey: new CryptoKey("private", extractable, alg, privUsages, pkcs8),
          publicKey: new CryptoKey("public", true, alg, pubUsages, sec1),
        };
      }
      if (RSA_ALGS.has(algo.name)) {
        const exp = toBytes(algo.publicExponent);
        const pkcs8 = await ops.rsa_generate_pkcs8(algo.modulusLength, exp);
        const spki = ops.rsa_public_spki(pkcs8);
        const alg = {
          name: algo.name,
          hash: { name: hashName(algo.hash) },
          modulusLength: algo.modulusLength,
          publicExponent: new Uint8Array(exp),
        };
        // OAEP keys do encrypt/decrypt(+wrap); SSA/PSS keys sign/verify.
        const isOaep = algo.name === "RSA-OAEP";
        const privOps = isOaep ? ["decrypt", "unwrapKey"] : ["sign"];
        const pubOps = isOaep ? ["encrypt", "wrapKey"] : ["verify"];
        return {
          privateKey: new CryptoKey("private", extractable, alg, usages.filter((u) => privOps.includes(u)), pkcs8),
          publicKey: new CryptoKey("public", true, alg, usages.filter((u) => pubOps.includes(u)), spki),
        };
      }
      throw new DOMException(`unsupported algorithm: ${algo.name}`, "NotSupportedError");
  }

  async function importKeyInner(format, keyData, algorithm, extractable, usages) {
      const algo = normalizeAlgorithm(algorithm, "importKey");
      if (isPq(algo.name)) {
        return importPqKey(format, keyData, algo, extractable, usages);
      }
      // "raw-secret" is the draft's name for a symmetric key's "raw".
      if (format === "raw-secret") format = "raw";
      if (OKP_ALGS.has(algo.name)) {
        return importOkpKey(format, keyData, algo, extractable, usages);
      }
      if (EC_ALGS.has(algo.name)) {
        return importEcKey(format, keyData, algo, extractable, usages);
      }
      if (RSA_ALGS.has(algo.name)) {
        return importRsaKey(format, keyData, algo, extractable, usages);
      }
      if (format !== "raw" && format !== "jwk") {
        throw new DOMException(`unsupported import format: ${format}`, "NotSupportedError");
      }
      const material =
        format === "jwk" ? octetJwkToBytes(keyData, algo) : toBytes(keyData).slice();
      if (algo.name === "HMAC") {
        const bits = material.length * 8;
        if (bits === 0) throw new DOMException("an HMAC key must not be empty", "DataError");
        // A given length names the last byte's significant bits: it may be
        // shorter than the data by under a byte, never longer.
        if (algo.length !== undefined && (algo.length > bits || algo.length <= bits - 8)) {
          throw new DOMException(`HMAC length ${algo.length} does not fit ${material.length} bytes of key`, "DataError");
        }
        return new CryptoKey(
          "secret",
          extractable,
          { name: "HMAC", hash: { name: hashName(algo.hash) }, length: algo.length ?? bits },
          usages,
          material,
        );
      }
      if (ALL_AES.has(algo.name)) {
        const bits = material.length * 8;
        if (bits !== 128 && bits !== 192 && bits !== 256) {
          throw new DOMException(`invalid ${algo.name} key length`, "DataError");
        }
        return new CryptoKey("secret", extractable, { name: algo.name, length: bits }, usages, material);
      }
      if (KDF_ALGS.has(algo.name)) {
        // HKDF/PBKDF2 base keys carry the raw IKM/password and are never
        // extractable (per spec); the derivation parameters are supplied at
        // derive time, so the key's algorithm is just its name.
        if (extractable) {
          throw new DOMException(`${algo.name} keys must be non-extractable`, "SyntaxError");
        }
        return new CryptoKey("secret", false, { name: algo.name }, usages, material);
      }
      throw new DOMException(`unsupported algorithm: ${algo.name}`, "NotSupportedError");
  }

  Object.assign(subtle, {
    // Key encapsulation (D270): the sender makes a fresh shared secret and the
    // ciphertext that carries it; only the private key's holder recovers it.
    async encapsulateBits(algorithm, encapsulationKey) {
      const { ciphertext, shared } = await encapsulate(algorithm, encapsulationKey, "encapsulateBits");
      return { sharedKey: asArrayBuffer(shared), ciphertext: asArrayBuffer(ciphertext) };
    },
    async encapsulateKey(algorithm, encapsulationKey, sharedKeyAlgorithm, extractable, usages) {
      const { ciphertext, shared } = await encapsulate(algorithm, encapsulationKey, "encapsulateKey");
      const sharedKey = await subtle.importKey("raw-secret", shared, sharedKeyAlgorithm, extractable, usages);
      return { sharedKey, ciphertext: asArrayBuffer(ciphertext) };
    },
    async decapsulateBits(algorithm, decapsulationKey, ciphertext) {
      return asArrayBuffer(await decapsulate(algorithm, decapsulationKey, ciphertext, "decapsulateBits"));
    },
    async decapsulateKey(algorithm, decapsulationKey, ciphertext, sharedKeyAlgorithm, extractable, usages) {
      const shared = await decapsulate(algorithm, decapsulationKey, ciphertext, "decapsulateKey");
      return await subtle.importKey("raw-secret", shared, sharedKeyAlgorithm, extractable, usages);
    },

    async exportKey(format, key) {
      if (isPq(key.algorithm.name)) {
        return exportPqKey(format, key);
      }
      if (format === "raw-secret" && key.type === "secret") format = "raw";
      if (OKP_ALGS.has(key.algorithm.name)) {
        return exportOkpKey(format, key);
      }
      if (EC_ALGS.has(key.algorithm.name)) {
        return exportEcKey(format, key);
      }
      if (RSA_ALGS.has(key.algorithm.name)) {
        return exportRsaKey(format, key);
      }
      if (format !== "raw" && format !== "jwk") {
        throw new DOMException(`unsupported export format: ${format}`, "NotSupportedError");
      }
      if (!key.extractable) {
        throw new DOMException("key is not extractable", "InvalidAccessError");
      }
      if (format === "jwk") return octetJwkFromKey(key);
      return asArrayBuffer(key[KEY].slice());
    },

    async sign(algorithm, key, data) {
      const algo = normalizeAlgorithm(algorithm, "sign");
      requireOperation(normalizeAlgorithm(algorithm).name, "sign");
      requireUsage(key, "sign");
      if (ML_DSA.has(algo.name)) {
        if (key.algorithm.name !== algo.name) {
          throw new DOMException(`the key is not an ${algo.name} key`, "InvalidAccessError");
        }
        // Hedged signing: FIPS 204's default, with `rnd` from the injected
        // entropy rather than an ambient RNG.
        return asArrayBuffer(
          await ops.pq_sign(algo.name, key[KEY], toBytes(data), mlDsaContext(algo), ops.random_bytes(32)),
        );
      }
      if (algo.name === "Ed25519") {
        // No hash to choose and no nonce to source: Ed25519 fixes SHA-512 and
        // derives its nonce from the key and message (RFC 8032).
        return asArrayBuffer(await ops.subtle_ed25519_sign(key[KEY], toBytes(data)));
      }
      if (algo.name === "HMAC") {
        return asArrayBuffer(
          await ops.subtle_hmac_sign(key.algorithm.hash.name, key[KEY], toBytes(data)),
        );
      }
      if (algo.name === "ECDSA") {
        return asArrayBuffer(
          await ops.ecdsa_sign(key.algorithm.namedCurve, hashName(algo.hash), key[KEY], toBytes(data)),
        );
      }
      if (algo.name === "RSASSA-PKCS1-v1_5") {
        return asArrayBuffer(await ops.rsa_pkcs1v15_sign(key.algorithm.hash.name, key[KEY], toBytes(data)));
      }
      if (algo.name === "RSA-PSS") {
        return asArrayBuffer(
          await ops.rsa_pss_sign(key.algorithm.hash.name, algo.saltLength, key[KEY], toBytes(data)),
        );
      }
      throw new DOMException(`unsupported sign algorithm: ${algo.name}`, "NotSupportedError");
    },

    async verify(algorithm, key, signature, data) {
      const algo = normalizeAlgorithm(algorithm, "verify");
      requireOperation(normalizeAlgorithm(algorithm).name, "verify");
      requireUsage(key, "verify");
      if (ML_DSA.has(algo.name)) {
        if (key.algorithm.name !== algo.name) {
          throw new DOMException(`the key is not an ${algo.name} key`, "InvalidAccessError");
        }
        return await ops.pq_verify(algo.name, key[KEY], toBytes(data), mlDsaContext(algo), toBytes(signature));
      }
      if (algo.name === "Ed25519") {
        return await ops.subtle_ed25519_verify(key[KEY], toBytes(signature), toBytes(data));
      }
      if (algo.name === "HMAC") {
        return await ops.subtle_hmac_verify(
          key.algorithm.hash.name,
          key[KEY],
          toBytes(signature),
          toBytes(data),
        );
      }
      if (algo.name === "ECDSA") {
        return await ops.ecdsa_verify(
          key.algorithm.namedCurve,
          hashName(algo.hash),
          key[KEY],
          toBytes(signature),
          toBytes(data),
        );
      }
      if (algo.name === "RSASSA-PKCS1-v1_5") {
        return await ops.rsa_pkcs1v15_verify(key.algorithm.hash.name, key[KEY], toBytes(signature), toBytes(data));
      }
      if (algo.name === "RSA-PSS") {
        return await ops.rsa_pss_verify(
          key.algorithm.hash.name,
          algo.saltLength,
          key[KEY],
          toBytes(signature),
          toBytes(data),
        );
      }
      throw new DOMException(`unsupported verify algorithm: ${algo.name}`, "NotSupportedError");
    },

    async encrypt(algorithm, key, data) {
      requireOperation(normalizeAlgorithm(algorithm).name, "encrypt");
      requireUsage(key, "encrypt");
      return encryptUnchecked(algorithm, key, data);
    },

    async decrypt(algorithm, key, data) {
      requireOperation(normalizeAlgorithm(algorithm).name, "decrypt");
      requireUsage(key, "decrypt");
      return decryptUnchecked(algorithm, key, data);
    },
  });

  async function encryptUnchecked(algorithm, key, data) {
      const algo = normalizeAlgorithm(algorithm, "encrypt");
      switch (algo.name) {
        case "AES-GCM": {
          checkGcmTag(algo);
          const iv = toBytes(algo.iv);
          const aad = algo.additionalData ? toBytes(algo.additionalData) : new Uint8Array(0);
          return asArrayBuffer(await ops.subtle_aes_gcm_encrypt(key[KEY], iv, toBytes(data), aad));
        }
        case "AES-CBC":
          return asArrayBuffer(await ops.subtle_aes_cbc_encrypt(key[KEY], toBytes(algo.iv), toBytes(data)));
        case "AES-CTR":
          return asArrayBuffer(
            await ops.subtle_aes_ctr(key[KEY], toBytes(algo.counter), algo.length, toBytes(data)),
          );
        case "RSA-OAEP": {
          const label = algo.label ? toBytes(algo.label) : new Uint8Array(0);
          return asArrayBuffer(await ops.rsa_oaep_encrypt(key.algorithm.hash.name, label, key[KEY], toBytes(data)));
        }
      }
      throw new DOMException(`unsupported encrypt algorithm: ${algo.name}`, "NotSupportedError");
  }

  async function decryptUnchecked(algorithm, key, data) {
      const algo = normalizeAlgorithm(algorithm, "decrypt");
      switch (algo.name) {
        case "AES-GCM": {
          checkGcmTag(algo);
          const iv = toBytes(algo.iv);
          const aad = algo.additionalData ? toBytes(algo.additionalData) : new Uint8Array(0);
          return asArrayBuffer(await ops.subtle_aes_gcm_decrypt(key[KEY], iv, toBytes(data), aad));
        }
        case "AES-CBC":
          return asArrayBuffer(await ops.subtle_aes_cbc_decrypt(key[KEY], toBytes(algo.iv), toBytes(data)));
        case "AES-CTR":
          // CTR is symmetric — the same op decrypts.
          return asArrayBuffer(
            await ops.subtle_aes_ctr(key[KEY], toBytes(algo.counter), algo.length, toBytes(data)),
          );
        case "RSA-OAEP": {
          const label = algo.label ? toBytes(algo.label) : new Uint8Array(0);
          return asArrayBuffer(await ops.rsa_oaep_decrypt(key.algorithm.hash.name, label, key[KEY], toBytes(data)));
        }
      }
      throw new DOMException(`unsupported decrypt algorithm: ${algo.name}`, "NotSupportedError");
  }

  Object.assign(subtle, {
    async deriveBits(algorithm, baseKey, length) {
      requireOperation(normalizeAlgorithm(algorithm).name, "deriveBits");
      requireUsage(baseKey, "deriveBits");
      return deriveBitsUnchecked(algorithm, baseKey, length);
    },

    async deriveKey(algorithm, baseKey, derivedKeyAlgorithm, extractable, usages) {
      // `deriveKey` is gated on its own usage, not on `deriveBits`: a key
      // granted only `deriveKey` must still work, and one granted only
      // `deriveBits` must not be able to mint a key through this door.
      requireOperation(normalizeAlgorithm(algorithm).name, "deriveKey");
      requireUsage(baseKey, "deriveKey");
      return deriveKeyFrom(algorithm, baseKey, derivedKeyAlgorithm, extractable, usages);
    },
  });

  async function deriveBitsUnchecked(algorithm, baseKey, length) {
      const algo = normalizeAlgorithm(algorithm, "deriveBits");
      // `optional [EnforceRange] unsigned long? length = null`.
      length = length == null ? null : enforceRange(length, ULONG, "deriveBits length");
      if (algo.name === "X25519") {
        // The shared secret is the full 32-byte X coordinate; a null length
        // returns all of it, otherwise the leading bits.
        const shared = await ops.x25519_derive(baseKey[KEY], algo.public[KEY]);
        if (length == null) return asArrayBuffer(shared);
        if (length % 8 !== 0) {
          throw new DOMException("X25519 length must be a multiple of 8", "OperationError");
        }
        const bytes = length / 8;
        if (bytes > shared.length) {
          throw new DOMException("requested X25519 length exceeds the shared secret", "OperationError");
        }
        return asArrayBuffer(shared.subarray(0, bytes));
      }
      if (algo.name === "ECDH") {
        // The full shared secret is the agreed X coordinate (field width).
        // A null length returns all of it; otherwise take the leading bits.
        const curve = baseKey.algorithm.namedCurve;
        const shared = await ops.ecdh_derive(curve, baseKey[KEY], algo.public[KEY]);
        if (length == null) return asArrayBuffer(shared);
        if (length % 8 !== 0) {
          throw new DOMException("ECDH length must be a multiple of 8", "OperationError");
        }
        const bytes = length / 8;
        if (bytes > shared.length) {
          throw new DOMException("requested ECDH length exceeds the shared secret", "OperationError");
        }
        return asArrayBuffer(shared.subarray(0, bytes));
      }
      if (length == null || length % 8 !== 0) {
        throw new DOMException("deriveBits length must be a non-null multiple of 8", "OperationError");
      }
      const lengthBytes = length / 8;
      if (algo.name === "HKDF") {
        const info = algo.info ? toBytes(algo.info) : new Uint8Array(0);
        return asArrayBuffer(
          await ops.subtle_hkdf(hashName(algo.hash), baseKey[KEY], toBytes(algo.salt), info, lengthBytes),
        );
      }
      if (algo.name === "PBKDF2") {
        if (lengthBytes > MAX_LENGTH_BYTES) {
          throw new DOMException(`PBKDF2 length must be at most ${MAX_LENGTH_BYTES * 8} bits`, "OperationError");
        }
        return asArrayBuffer(
          await ops.subtle_pbkdf2(
            hashName(algo.hash),
            baseKey[KEY],
            toBytes(algo.salt),
            algo.iterations,
            lengthBytes,
          ),
        );
      }
      throw new DOMException(`unsupported derive algorithm: ${algo.name}`, "NotSupportedError");
  }

  async function deriveKeyFrom(algorithm, baseKey, derivedKeyAlgorithm, extractable, usages) {
      const dka = normalizeAlgorithm(derivedKeyAlgorithm, "keyLength");
      let bits;
      if (AES_ALGS.has(dka.name)) {
        bits = dka.length;
        if (bits !== 128 && bits !== 192 && bits !== 256) {
          throw new DOMException(`invalid derived ${dka.name} key length`, "OperationError");
        }
      } else if (dka.name === "HMAC") {
        bits = dka.length ?? hmacDefaultBits(hashName(dka.hash));
        if (bits === 0) throw new TypeError("HMAC key length must not be 0");
      } else {
        throw new DOMException(`cannot derive ${dka.name} keys`, "NotSupportedError");
      }
      const derived = await deriveBitsUnchecked(algorithm, baseKey, bits);
      return subtle.importKey("raw", derived, dka, extractable, usages);
  }

  Object.assign(subtle, {
    // ---- Key wrapping ------------------------------------------------------
    //
    // Wrapping is export-then-encrypt and unwrapping is decrypt-then-import,
    // with one thing the two-step version cannot give you: the key material
    // never becomes a JS value the caller can read. `wrapKey` on a key that is
    // *not* extractable is still refused, though — wrapping is an export, and
    // the flag governs exports.

    async wrapKey(format, key, wrappingKey, wrapAlgorithm) {
      const algo = normalizeAlgorithm(wrapAlgorithm);
      requireUsage(wrappingKey, "wrapKey");
      if (!key.extractable) {
        throw new DOMException("key is not extractable", "InvalidAccessError");
      }
      const exported = await subtle.exportKey(format, key);
      const bytes = format === "jwk" ? jwkToBytes(exported) : toBytes(exported);
      if (algo.name === AES_KW) {
        return asArrayBuffer(await ops.subtle_aes_kw_wrap(wrappingKey[KEY], bytes));
      }
      return encryptUnchecked(algo, wrappingKey, bytes);
    },

    async unwrapKey(
      format,
      wrappedKey,
      unwrappingKey,
      unwrapAlgorithm,
      unwrappedKeyAlgorithm,
      extractable,
      keyUsages,
    ) {
      const algo = normalizeAlgorithm(unwrapAlgorithm);
      requireUsage(unwrappingKey, "unwrapKey");
      const bytes =
        algo.name === AES_KW
          ? await ops.subtle_aes_kw_unwrap(unwrappingKey[KEY], toBytes(wrappedKey))
          : new Uint8Array(await decryptUnchecked(algo, unwrappingKey, toBytes(wrappedKey)));
      const keyData = format === "jwk" ? bytesToJwk(bytes) : bytes;
      return subtle.importKey(
        format,
        keyData,
        unwrappedKeyAlgorithm,
        extractable,
        keyUsages,
      );
    },
  });

  // ---- Octet JWK (symmetric keys) ------------------------------------------
  //
  // AES and HMAC keys are `kty: "oct"`: the material is one base64url field.
  // `alg` names the exact algorithm, so it is checked on import rather than
  // trusted — a JWK labelled A128GCM must not silently become an AES-CBC key.

  function octetAlg(algo, bits) {
    if (algo.name === "HMAC") {
      const suffix = hashName(algo.hash) === "SHA-1" ? "1" : hashName(algo.hash).slice(4);
      return `HS${suffix}`;
    }
    const mode = { "AES-GCM": "GCM", "AES-CBC": "CBC", "AES-CTR": "CTR", "AES-KW": "KW" }[algo.name];
    return mode ? `A${bits}${mode}` : undefined;
  }

  function octetJwkToBytes(jwk, algo) {
    if (jwk == null || typeof jwk !== "object") {
      throw new DOMException("JWK must be an object", "DataError");
    }
    if (jwk.kty !== "oct") {
      throw new DOMException("JWK kty must be oct", "DataError");
    }
    if (typeof jwk.k !== "string") {
      throw new DOMException("JWK is missing k", "DataError");
    }
    const material = b64uToBytes(jwk.k);
    const expected = octetAlg(algo, material.length * 8);
    if (jwk.alg !== undefined && expected !== undefined && jwk.alg !== expected) {
      throw new DOMException(
        `JWK alg ${jwk.alg} does not match ${algo.name}`,
        "DataError",
      );
    }
    return material;
  }

  function octetJwkFromKey(key) {
    const jwk = {
      kty: "oct",
      k: bytesToB64u(key[KEY]),
      key_ops: [...key.usages],
      ext: key.extractable,
    };
    const alg = octetAlg(key.algorithm, key[KEY].length * 8);
    if (alg !== undefined) jwk.alg = alg;
    return jwk;
  }

  function requireUsage(key, usage) {
    if (!key.usages.includes(usage)) {
      throw new DOMException(`key does not allow ${usage}`, "InvalidAccessError");
    }
  }
  // A JWK crosses the wrapping boundary as its UTF-8 JSON serialization, which
  // is what the spec's "key data" is for that format.
  function jwkToBytes(jwk) {
    return new TextEncoder().encode(JSON.stringify(jwk));
  }
  function bytesToJwk(bytes) {
    try {
      return JSON.parse(new TextDecoder().decode(bytes));
    } catch {
      // The bytes decrypted but are not a JWK: with AES-KW the integrity check
      // has already passed, so this is a format mismatch, not a bad key.
      throw new DOMException("unwrapped data is not a valid JWK", "DataError");
    }
  }

  // ---- getPublicKey and SubtleCrypto.supports (D279) ----------------------
  //
  // Both from the "Modern Algorithms in WebCrypto" draft (23 October 2026,
  // §3.2.5, §3.2.6, §3.3).

  // The algorithms whose private key yields its public key, and how. Each
  // stores the public half the way its import and generateKey already do.
  const PUBLIC_FROM_PRIVATE = {};
  for (const name of OKP_ALGS) PUBLIC_FROM_PRIVATE[name] = (key) => ops.okp_public(name, key[KEY]);
  for (const name of EC_ALGS) {
    PUBLIC_FROM_PRIVATE[name] = (key) => ops.ec_public_point(key.algorithm.namedCurve, key[KEY]);
  }
  for (const name of RSA_ALGS) PUBLIC_FROM_PRIVATE[name] = (key) => ops.rsa_public_spki(key[KEY]);
  for (const name of [...KEMS, ...ML_DSA]) {
    PUBLIC_FROM_PRIVATE[name] = (key) => ops.pq_public(name, key[KEY]);
  }

  // A copy of a key's algorithm dictionary, so the two keys never share one.
  function copyAlgorithm(algorithm) {
    const out = { ...algorithm };
    if (out.hash) out.hash = { ...out.hash };
    if (out.publicExponent) out.publicExponent = new Uint8Array(out.publicExponent);
    return out;
  }

  Object.assign(subtle, {
    // The public half of a private key: always extractable, with the usages
    // asked for, which must be ones a public key of the algorithm can have.
    getPublicKey(key, keyUsages) {
      if (!(key instanceof CryptoKey)) {
        return Promise.reject(new TypeError("getPublicKey expects a CryptoKey"));
      }
      const derive = PUBLIC_FROM_PRIVATE[key.algorithm.name];
      if (derive === undefined) {
        return Promise.reject(
          new DOMException(`${key.algorithm.name} has no public key to derive`, "NotSupportedError"),
        );
      }
      const usages = normalizeUsageList(keyUsages);
      return (async () => {
        if (key.type !== "private") {
          throw new DOMException("getPublicKey needs a private key", "InvalidAccessError");
        }
        checkUsages(key.algorithm.name, "public", usages);
        let material;
        try {
          material = derive(key);
        } catch (error) {
          throw new DOMException(`could not derive the public key: ${error?.message ?? error}`, "OperationError");
        }
        return new CryptoKey("public", true, copyAlgorithm(key.algorithm), usages, material);
      })();
    },
  });

  // Which algorithm names register which operation: the draft's tables, for
  // what this runtime implements.
  const DIGESTS = new Set(["SHA-1", "SHA-256", "SHA-384", "SHA-512"]);
  const SIGNERS = new Set(["HMAC", "ECDSA", "Ed25519", "RSASSA-PKCS1-v1_5", "RSA-PSS", ...ML_DSA]);
  const CIPHERS = new Set([...AES_ALGS, "RSA-OAEP"]);
  const DERIVERS = new Set(["ECDH", "X25519", ...KDF_ALGS]);
  const KEY_ALGS = new Set([
    "HMAC", ...ALL_AES, ...KDF_ALGS, ...EC_ALGS, ...OKP_ALGS, ...RSA_ALGS, ...KEMS, ...ML_DSA,
  ]);
  const REGISTERED = {
    digest: DIGESTS,
    sign: SIGNERS,
    verify: SIGNERS,
    encrypt: CIPHERS,
    decrypt: CIPHERS,
    generateKey: new Set([...KEY_ALGS].filter((name) => !KDF_ALGS.has(name))),
    importKey: KEY_ALGS,
    exportKey: new Set([...KEY_ALGS].filter((name) => !KDF_ALGS.has(name))),
    deriveBits: DERIVERS,
    wrapKey: new Set([AES_KW]),
    unwrapKey: new Set([AES_KW]),
    encapsulate: KEMS,
    decapsulate: KEMS,
    keyLength: new Set(["HMAC", ...ALL_AES]),
  };
  const OPERATIONS = new Set([
    "encrypt", "decrypt", "sign", "verify", "digest", "generateKey", "deriveKey", "deriveBits",
    "importKey", "exportKey", "wrapKey", "unwrapKey", "encapsulateKey", "encapsulateBits",
    "decapsulateKey", "decapsulateBits", "getPublicKey",
  ]);

  const isBufferSource = (value) => value instanceof ArrayBuffer || ArrayBuffer.isView(value);
  const knownDigest = (hash) => hash !== undefined && DIGESTS.has(hashName(hash));

  // The draft's "determine support": the steps an operation takes before it
  // needs the key or data, or generates. A step that would throw is false.
  // Every refusal here is one the operation itself makes, in the same order.
  function parametersAccepted(op, algo, length) {
    const name = algo.name;
    switch (op) {
      case "digest":
      case "exportKey":
      case "encapsulate":
      case "decapsulate":
        return true;
      case "generateKey":
        if (name === "HMAC") return knownDigest(algo.hash) && algo.length !== 0;
        if (name === "AES-GCM") return [128, 256].includes(algo.length);
        if (ALL_AES.has(name)) return [128, 192, 256].includes(algo.length);
        if (EC_ALGS.has(name)) return algo.namedCurve in EC_FIELD;
        if (RSA_ALGS.has(name)) return knownDigest(algo.hash) && isBufferSource(algo.publicExponent);
        return true;
      case "importKey":
        if (name === "HMAC" || RSA_ALGS.has(name)) return knownDigest(algo.hash);
        if (EC_ALGS.has(name)) return algo.namedCurve in EC_FIELD;
        return true;
      case "keyLength":
        if (name === "HMAC") return knownDigest(algo.hash) && algo.length !== 0;
        return [128, 192, 256].includes(algo.length);
      case "sign":
      case "verify":
        if (name === "ECDSA") return knownDigest(algo.hash);
        if (ML_DSA.has(name)) {
          return algo.context === undefined || (isBufferSource(algo.context) && toBytes(algo.context).length <= 255);
        }
        return true;
      case "encrypt":
      case "decrypt":
        if (name === "AES-GCM") return isBufferSource(algo.iv) && (algo.tagLength ?? 128) === 128;
        if (name === "AES-CBC") return isBufferSource(algo.iv) && toBytes(algo.iv).length === 16;
        if (name === "AES-CTR") {
          return isBufferSource(algo.counter) && toBytes(algo.counter).length === 16 &&
            algo.length >= 1 && algo.length <= 128;
        }
        return algo.label === undefined || isBufferSource(algo.label);
      case "deriveBits":
        if (name === "ECDH" || name === "X25519") {
          const peer = algo.public;
          return peer instanceof CryptoKey && peer.type === "public" && peer.algorithm.name === name &&
            (length == null || length % 8 === 0);
        }
        if (length == null || length % 8 !== 0) return false;
        if (name === "HKDF") {
          return knownDigest(algo.hash) && isBufferSource(algo.salt) && isBufferSource(algo.info);
        }
        return knownDigest(algo.hash) && isBufferSource(algo.salt) && algo.iterations > 0 &&
          length / 8 <= MAX_LENGTH_BYTES;
      default:
        return false;
    }
  }

  // §3.3 "check support for an algorithm".
  function checkSupport(op, algorithm, length) {
    if (op === "encapsulateKey" || op === "encapsulateBits") op = "encapsulate";
    if (op === "decapsulateKey" || op === "decapsulateBits") op = "decapsulate";
    let algo;
    try {
      algo = normalizeAlgorithm(algorithm, op === "getPublicKey" ? "exportKey" : op);
    } catch {
      return false;
    }
    if (algo == null || typeof algo !== "object" || typeof algo.name !== "string") return false;
    if (op === "getPublicKey") return algo.name in PUBLIC_FROM_PRIVATE;
    if (op === "wrapKey" || op === "unwrapKey") {
      if (!REGISTERED[op].has(algo.name)) return checkSupport(op === "wrapKey" ? "encrypt" : "decrypt", algo, length);
      return true;
    }
    if (!REGISTERED[op]?.has(algo.name)) return false;
    try {
      return parametersAccepted(op, algo, length);
    } catch {
      return false;
    }
  }

  // The shared secret an encapsulation makes is 256 bits, imported as
  // `raw-secret`: true when `algorithm` takes that with either extractable.
  function takesSharedSecret(algorithm) {
    let algo;
    try {
      algo = normalizeAlgorithm(algorithm, "importKey");
    } catch {
      return false;
    }
    if (algo?.name === "HMAC") return knownDigest(algo.hash) && (algo.length ?? 256) === 256;
    return ALL_AES.has(algo?.name);
  }

  // §3.2.6. The arguments are converted as WebIDL says, which can throw (a
  // Symbol for `operation`, a length outside [EnforceRange]); after that every
  // answer is a boolean, an algorithm that throws while read included.
  function supportsImpl(operation, algorithm, lengthOrAdditionalAlgorithm) {
    operation = `${operation}`;
    const extra = lengthOrAdditionalAlgorithm;
    const additional = typeof extra === "string" || (extra !== null && typeof extra === "object");
    const length = additional || extra == null ? null : enforceRange(extra, ULONG, "SubtleCrypto.supports length");
    try {
      return supportsChecked(operation, algorithm, additional ? extra : undefined, length);
    } catch {
      return false;
    }
  }

  function supportsChecked(operation, algorithm, extra, length) {
    if (!OPERATIONS.has(operation)) return false;
    // A string or dictionary is the additional algorithm; anything else the
    // length (`optional [EnforceRange] unsigned long? length = null`).
    if (extra !== undefined) {
      if (operation === "deriveKey" || operation === "unwrapKey") {
        if (!checkSupport("importKey", extra)) return false;
      } else if (operation === "wrapKey") {
        if (!checkSupport("exportKey", extra)) return false;
      } else if (operation === "encapsulateKey" || operation === "decapsulateKey") {
        if (!takesSharedSecret(extra)) return false;
      }
      if (operation === "deriveKey") {
        if (!checkSupport("keyLength", extra)) return false;
        const dka = normalizeAlgorithm(extra, "keyLength");
        const bits = dka.name === "HMAC" ? dka.length ?? hmacDefaultBits(hashName(dka.hash)) : dka.length;
        return checkSupport("deriveBits", algorithm, bits);
      }
      return checkSupport(operation, algorithm, null);
    }
    if (operation === "deriveKey") return false;
    return checkSupport(operation, algorithm, operation === "deriveBits" ? length : null);
  }

  globalThis.CryptoKey = CryptoKey;
  // Expose `crypto` and `crypto.subtle` as instances of branded interfaces with
  // their members on the prototype, per WebIDL — rather than as object literals
  // whose methods are own properties of a singleton.
  const INTERNAL = Symbol("Crypto.construct");

  class SubtleCrypto {
    constructor(key) {
      if (key !== INTERNAL) throw new TypeError("Illegal constructor");
    }
  }
  // The operations were written as an object literal; move them onto the
  // prototype as enumerable members, which is how WebIDL defines operations.
  Object.defineProperties(
    SubtleCrypto.prototype,
    Object.getOwnPropertyDescriptors(subtle),
  );
  Object.defineProperty(SubtleCrypto, "supports", {
    // WebIDL counts only required arguments in `length`: 2.
    value: function supports(operation, algorithm) {
      if (arguments.length < 2) {
        throw new TypeError(`SubtleCrypto.supports needs 2 arguments, got ${arguments.length}`);
      }
      return supportsImpl(operation, algorithm, arguments[2]);
    },
    writable: true,
    enumerable: true,
    configurable: true,
  });
  const subtleInstance = new SubtleCrypto(INTERNAL);

  class Crypto {
    constructor(key) {
      if (key !== INTERNAL) throw new TypeError("Illegal constructor");
    }
    getRandomValues(array) {
      return getRandomValues(array);
    }
    randomUUID() {
      return randomUUID();
    }
    get subtle() {
      return subtleInstance;
    }
  }

  for (const Interface of [Crypto, SubtleCrypto]) {
    Object.defineProperty(Interface.prototype, Symbol.toStringTag, {
      value: Interface.name,
      configurable: true,
    });
    globalThis[Interface.name] = Interface;
  }
  globalThis.crypto = new Crypto(INTERNAL);
})();
