// WinterTC §2.10 — crypto / crypto.subtle. (Async tests return a Promise.)

const hex = (buf) =>
  [...new Uint8Array(buf)].map((b) => b.toString(16).padStart(2, "0")).join("");

test("randomUUID has the v4 shape", () => {
  const id = crypto.randomUUID();
  assert(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(id));
});

test("getRandomValues fills the view and returns it", () => {
  const v = new Uint8Array(16);
  const r = crypto.getRandomValues(v);
  assert(r === v);
});

test("getRandomValues rejects oversized requests", () => {
  assertThrows(() => crypto.getRandomValues(new Uint8Array(65537)), "QuotaExceededError");
});

test("subtle.digest SHA-256 matches the known vector for 'abc'", async () => {
  const d = await crypto.subtle.digest("SHA-256", new TextEncoder().encode("abc"));
  assertEquals(hex(d), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
});

test("subtle HMAC sign/verify round-trips", async () => {
  const enc = new TextEncoder();
  const key = await crypto.subtle.importKey(
    "raw", enc.encode("secret"), { name: "HMAC", hash: "SHA-256" }, false, ["sign", "verify"]);
  const sig = await crypto.subtle.sign("HMAC", key, enc.encode("msg"));
  assertEquals(await crypto.subtle.verify("HMAC", key, sig, enc.encode("msg")), true);
  assertEquals(await crypto.subtle.verify("HMAC", key, sig, enc.encode("tampered")), false);
});

test("subtle AES-GCM round-trips", async () => {
  const key = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, true, ["encrypt", "decrypt"]);
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const pt = new TextEncoder().encode("secret data");
  const ct = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, key, pt);
  const out = await crypto.subtle.decrypt({ name: "AES-GCM", iv }, key, ct);
  assertEquals(new TextDecoder().decode(out), "secret data");
});

test("subtle ECDSA P-256 sign/verify round-trips", async () => {
  const enc = new TextEncoder();
  const kp = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"]);
  const sig = await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, kp.privateKey, enc.encode("m"));
  assertEquals(await crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, kp.publicKey, sig, enc.encode("m")), true);
});

test("subtle PBKDF2 deriveBits matches RFC 6070", async () => {
  const enc = new TextEncoder();
  const base = await crypto.subtle.importKey("raw", enc.encode("password"), "PBKDF2", false, ["deriveBits"]);
  const bits = await crypto.subtle.deriveBits(
    { name: "PBKDF2", hash: "SHA-1", salt: enc.encode("salt"), iterations: 1 }, base, 160);
  assertEquals(hex(bits), "0c60c80f961f0e71f3a9b524af6012062fe037a6");
});


test("subtle.digest SHA-1 and SHA-512 match known vectors", async () => {
  const enc = new TextEncoder();
  const d1 = await crypto.subtle.digest("SHA-1", enc.encode("abc"));
  assertEquals(hex(d1), "a9993e364706816aba3e25717850c26c9cd0d89d");
  const d512 = await crypto.subtle.digest("SHA-512", enc.encode("abc"));
  assertEquals(hex(d512), "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f");
});


// ---- Key wrapping ---------------------------------------------------------

test("AES-KW wrap matches the RFC 3394 vector and round-trips", async () => {
  const bytes = (s) => Uint8Array.from(s.match(/../g).map((b) => parseInt(b, 16)));
  const kek = await crypto.subtle.importKey(
    "raw", bytes("000102030405060708090a0b0c0d0e0f"), "AES-KW", false, ["wrapKey", "unwrapKey"]);
  const target = await crypto.subtle.importKey(
    "raw", bytes("00112233445566778899aabbccddeeff"), "AES-CBC", true, ["encrypt"]);

  const wrapped = await crypto.subtle.wrapKey("raw", target, kek, "AES-KW");
  // Wrapping adds one 8-byte semiblock: the integrity check value.
  assertEquals(wrapped.byteLength, 24);
  assertEquals(hex(wrapped), "1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5");

  const back = await crypto.subtle.unwrapKey(
    "raw", wrapped, kek, "AES-KW", "AES-CBC", true, ["encrypt"]);
  assertEquals(hex(await crypto.subtle.exportKey("raw", back)), "00112233445566778899aabbccddeeff");
});

test("a tampered AES-KW ciphertext fails to unwrap", async () => {
  const kek = await crypto.subtle.generateKey({ name: "AES-KW", length: 256 }, true, ["wrapKey", "unwrapKey"]);
  const target = await crypto.subtle.generateKey({ name: "AES-GCM", length: 128 }, true, ["encrypt"]);
  const wrapped = new Uint8Array(await crypto.subtle.wrapKey("raw", target, kek, "AES-KW"));
  wrapped[3] ^= 1;
  let name = null;
  try {
    await crypto.subtle.unwrapKey("raw", wrapped, kek, "AES-KW", "AES-GCM", true, ["encrypt"]);
  } catch (e) {
    name = e.name;
  }
  assertEquals(name, "OperationError");
});

test("AES-GCM wraps a key as JWK", async () => {
  const kek = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, true, ["wrapKey", "unwrapKey"]);
  const target = await crypto.subtle.generateKey({ name: "AES-CTR", length: 128 }, true, ["encrypt"]);
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const raw = hex(await crypto.subtle.exportKey("raw", target));

  const wrapped = await crypto.subtle.wrapKey("jwk", target, kek, { name: "AES-GCM", iv });
  const back = await crypto.subtle.unwrapKey(
    "jwk", wrapped, kek, { name: "AES-GCM", iv }, { name: "AES-CTR" }, true, ["encrypt"]);
  assertEquals(hex(await crypto.subtle.exportKey("raw", back)), raw);
});

test("wrapping requires the wrapKey usage and an extractable key", async () => {
  const kek = await crypto.subtle.generateKey({ name: "AES-KW", length: 128 }, true, ["unwrapKey"]);
  const target = await crypto.subtle.generateKey({ name: "AES-GCM", length: 128 }, true, ["encrypt"]);
  let noUsage = null;
  try {
    await crypto.subtle.wrapKey("raw", target, kek, "AES-KW");
  } catch (e) {
    noUsage = e.name;
  }
  assertEquals(noUsage, "InvalidAccessError");

  const wrapper = await crypto.subtle.generateKey({ name: "AES-KW", length: 128 }, true, ["wrapKey"]);
  const locked = await crypto.subtle.generateKey({ name: "AES-GCM", length: 128 }, false, ["encrypt"]);
  let notExtractable = null;
  try {
    await crypto.subtle.wrapKey("raw", locked, wrapper, "AES-KW");
  } catch (e) {
    notExtractable = e.name;
  }
  assertEquals(notExtractable, "InvalidAccessError");
});

test("AES-KW is not reachable from encrypt or decrypt", async () => {
  const kek = await crypto.subtle.generateKey({ name: "AES-KW", length: 128 }, true, ["wrapKey", "unwrapKey"]);
  const data = new Uint8Array(16);
  let name = null;
  try {
    await crypto.subtle.encrypt({ name: "AES-KW" }, kek, data);
  } catch (e) {
    name = e.name;
  }
  assertEquals(name, "NotSupportedError");
});

test("symmetric keys export and import as oct JWK", async () => {
  const key = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, true, ["encrypt", "decrypt"]);
  const jwk = await crypto.subtle.exportKey("jwk", key);
  assertEquals(jwk.kty, "oct");
  assertEquals(jwk.alg, "A256GCM");
  assertEquals(jwk.ext, true);

  const back = await crypto.subtle.importKey("jwk", jwk, "AES-GCM", true, ["encrypt"]);
  assertEquals(
    hex(await crypto.subtle.exportKey("raw", back)),
    hex(await crypto.subtle.exportKey("raw", key)),
  );

  const hmac = await crypto.subtle.generateKey({ name: "HMAC", hash: "SHA-384" }, true, ["sign"]);
  assertEquals((await crypto.subtle.exportKey("jwk", hmac)).alg, "HS384");

  // A JWK labelled for one algorithm must not import as another.
  let mismatch = null;
  try {
    await crypto.subtle.importKey("jwk", jwk, "AES-CBC", true, ["encrypt"]);
  } catch (e) {
    mismatch = e.name;
  }
  assertEquals(mismatch, "DataError");
});

// ---- Secure Curves: Ed25519 / X25519 --------------------------------------

const okpBytes = (s) => Uint8Array.from(s.match(/../g).map((b) => parseInt(b, 16)));

test("Ed25519 signs the RFC 8032 test-2 vector", async () => {
  // RFC 8032 §7.1 TEST 2 wrapped in the RFC 8410 PKCS#8 envelope.
  const key = await crypto.subtle.importKey(
    "pkcs8",
    okpBytes("302e020100300506032b6570042204204ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb"),
    "Ed25519", true, ["sign"]);
  const sig = await crypto.subtle.sign("Ed25519", key, new Uint8Array([0x72]));
  assertEquals(
    hex(sig),
    "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da" +
      "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
  );
  // The public key comes out of the private one, so exporting agrees with it.
  const jwk = await crypto.subtle.exportKey("jwk", key);
  assertEquals(jwk.kty, "OKP");
  assertEquals(jwk.crv, "Ed25519");
  const pub = await crypto.subtle.importKey(
    "jwk", { kty: "OKP", crv: "Ed25519", x: jwk.x }, "Ed25519", true, ["verify"]);
  assertEquals(await crypto.subtle.verify("Ed25519", pub, sig, new Uint8Array([0x72])), true);
  assertEquals(await crypto.subtle.verify("Ed25519", pub, sig, new Uint8Array([0x73])), false);
});

test("a generated Ed25519 key round-trips through spki/pkcs8", async () => {
  const pair = await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"]);
  // The usages split by key half, as they do for ECDSA.
  assertEquals(JSON.stringify(pair.privateKey.usages), '["sign"]');
  assertEquals(JSON.stringify(pair.publicKey.usages), '["verify"]');

  const priv = await crypto.subtle.importKey(
    "pkcs8", await crypto.subtle.exportKey("pkcs8", pair.privateKey), "Ed25519", true, ["sign"]);
  const pub = await crypto.subtle.importKey(
    "spki", await crypto.subtle.exportKey("spki", pair.publicKey), "Ed25519", true, ["verify"]);
  const msg = new TextEncoder().encode("round trip");
  assertEquals(await crypto.subtle.verify("Ed25519", pub, await crypto.subtle.sign("Ed25519", priv, msg), msg), true);
});

test("X25519 agrees on the RFC 7748 shared secret", async () => {
  const alice = await crypto.subtle.importKey(
    "pkcs8",
    okpBytes("302e020100300506032b656e042204207707 6d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a".replace(/ /g, "")),
    "X25519", true, ["deriveBits", "deriveKey"]);
  const bob = await crypto.subtle.importKey(
    "raw", okpBytes("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"),
    "X25519", true, []);
  const shared = await crypto.subtle.deriveBits({ name: "X25519", public: bob }, alice, null);
  assertEquals(hex(shared), "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");

  // Truncation to a requested bit length, and deriveKey on top of it.
  assertEquals((await crypto.subtle.deriveBits({ name: "X25519", public: bob }, alice, 128)).byteLength, 16);
  const aes = await crypto.subtle.deriveKey(
    { name: "X25519", public: bob }, alice, { name: "AES-GCM", length: 256 }, true, ["encrypt"]);
  assertEquals(aes.algorithm.length, 256);
});

test("X25519 refuses a low-order peer key", async () => {
  const alice = await crypto.subtle.generateKey({ name: "X25519" }, true, ["deriveBits"]);
  const zero = await crypto.subtle.importKey("raw", new Uint8Array(32), "X25519", true, []);
  let name = null;
  try {
    await crypto.subtle.deriveBits({ name: "X25519", public: zero }, alice.privateKey, null);
  } catch (e) {
    name = e.name;
  }
  // An all-zero shared secret must be an error, not a usable key.
  assertEquals(name, "OperationError");
});

test("an OKP key cannot be imported under the wrong curve", async () => {
  const pair = await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"]);
  const pkcs8 = await crypto.subtle.exportKey("pkcs8", pair.privateKey);
  let name = null;
  try {
    await crypto.subtle.importKey("pkcs8", pkcs8, "X25519", true, ["deriveBits"]);
  } catch (e) {
    name = e.name;
  }
  assertEquals(name, "DataError");

  // …and a JWK's crv is checked the same way.
  const jwk = await crypto.subtle.exportKey("jwk", pair.publicKey);
  let jwkName = null;
  try {
    await crypto.subtle.importKey("jwk", jwk, "X25519", true, []);
  } catch (e) {
    jwkName = e.name;
  }
  assertEquals(jwkName, "DataError");
});

// ---- Key usages ------------------------------------------------------------
//
// `key.usages` is the authority record every operation is checked against, so
// it is enforced at both ends: nothing outside the algorithm's registration can
// be recorded, and nothing recorded can be exceeded.

test("an operation the key's usages do not allow is an InvalidAccessError", async () => {
  const enc = new TextEncoder();
  const verifyOnly = await crypto.subtle.importKey(
    "raw", enc.encode("k"), { name: "HMAC", hash: "SHA-256" }, true, ["verify"],
  );
  await assertRejects(() => crypto.subtle.sign("HMAC", verifyOnly, enc.encode("m")), "InvalidAccessError");

  const signOnly = await crypto.subtle.importKey(
    "raw", enc.encode("k"), { name: "HMAC", hash: "SHA-256" }, true, ["sign"],
  );
  await assertRejects(
    () => crypto.subtle.verify("HMAC", signOnly, new Uint8Array(32), enc.encode("m")),
    "InvalidAccessError",
  );

  const decryptOnly = await crypto.subtle.importKey("raw", new Uint8Array(32), "AES-GCM", true, ["decrypt"]);
  await assertRejects(
    () => crypto.subtle.encrypt({ name: "AES-GCM", iv: new Uint8Array(12) }, decryptOnly, enc.encode("m")),
    "InvalidAccessError",
  );

  const deriveKeyOnly = await crypto.subtle.importKey("raw", enc.encode("ikm"), "HKDF", false, ["deriveKey"]);
  await assertRejects(
    () => crypto.subtle.deriveBits(
      { name: "HKDF", salt: new Uint8Array(0), info: new Uint8Array(0), hash: "SHA-256" },
      deriveKeyOnly, 256,
    ),
    "InvalidAccessError",
  );
});

test("deriveKey and deriveBits are gated on their own usage, not each other's", async () => {
  const enc = new TextEncoder();
  // Only `deriveKey`: deriving a key must work even though it derives bits
  // internally. Only `deriveBits`: it must not be a back door to minting keys.
  const keyOnly = await crypto.subtle.importKey("raw", enc.encode("ikm"), "HKDF", false, ["deriveKey"]);
  const params = { name: "HKDF", salt: new Uint8Array(0), info: new Uint8Array(0), hash: "SHA-256" };
  const derived = await crypto.subtle.deriveKey(
    params, keyOnly, { name: "AES-GCM", length: 256 }, true, ["encrypt"],
  );
  assertEquals(derived.algorithm.name, "AES-GCM");

  const bitsOnly = await crypto.subtle.importKey("raw", enc.encode("ikm"), "HKDF", false, ["deriveBits"]);
  await assertRejects(
    () => crypto.subtle.deriveKey(params, bitsOnly, { name: "AES-GCM", length: 256 }, true, ["encrypt"]),
    "InvalidAccessError",
  );
});

test("wrapKey uses the wrapping key's wrap usage, not encrypt", async () => {
  // Wrapping is encryption underneath, but the usage checked is `wrapKey` — a
  // key granted only that must still wrap.
  const wrapper = await crypto.subtle.importKey(
    "raw", new Uint8Array(32), "AES-GCM", true, ["wrapKey", "unwrapKey"],
  );
  const target = await crypto.subtle.importKey("raw", new Uint8Array(16), "AES-GCM", true, ["encrypt"]);
  const iv = new Uint8Array(12);
  const wrapped = await crypto.subtle.wrapKey("raw", target, wrapper, { name: "AES-GCM", iv });
  const back = await crypto.subtle.unwrapKey(
    "raw", wrapped, wrapper, { name: "AES-GCM", iv }, { name: "AES-GCM" }, true, ["encrypt"],
  );
  assertEquals((await crypto.subtle.exportKey("raw", back)).byteLength, 16);
});

test("importKey and generateKey reject usages the algorithm does not register", async () => {
  const enc = new TextEncoder();
  await assertRejects(
    () => crypto.subtle.importKey("raw", new Uint8Array(32), "AES-GCM", true, ["sign"]),
    "SyntaxError",
  );
  await assertRejects(
    () => crypto.subtle.importKey("raw", enc.encode("k"), { name: "HMAC", hash: "SHA-256" }, true, ["encrypt"]),
    "SyntaxError",
  );
  await assertRejects(
    () => crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["encrypt"]),
    "SyntaxError",
  );
});

test("a secret or private key must be created with at least one usage", async () => {
  await assertRejects(
    () => crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, true, []),
    "SyntaxError",
  );
  await assertRejects(
    () => crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, []),
    "SyntaxError",
  );
});

test("an algorithm that registers no such operation is NotSupportedError, not a usage denial", async () => {
  // The standard normalizes the algorithm before it looks at the key, so this
  // must not surface as InvalidAccessError just because the key lacks `encrypt`.
  const kw = await crypto.subtle.importKey("raw", new Uint8Array(32), "AES-KW", true, ["wrapKey"]);
  await assertRejects(
    () => crypto.subtle.encrypt({ name: "AES-KW" }, kw, new Uint8Array(16)),
    "NotSupportedError",
  );
});

// ---- ECDSA hash/curve matrix ----------------------------------------------

test("ECDSA signs and verifies with any hash on any curve", async () => {
  // A digest narrower than the curve's field is used whole, zero-padded on the
  // left (SEC1 bits2int). The backend refuses to pad below half the field
  // width, so P-521/SHA-256 and P-384/SHA-1 failed outright until the prehash
  // was padded here — both are ordinary combinations every browser accepts.
  const enc = new TextEncoder();
  const widths = { "P-256": 64, "P-384": 96, "P-521": 132 };
  for (const curve of ["P-256", "P-384", "P-521"]) {
    for (const hash of ["SHA-1", "SHA-256", "SHA-384", "SHA-512"]) {
      const kp = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: curve }, true, ["sign", "verify"]);
      const msg = enc.encode(`${curve}/${hash}`);
      const sig = await crypto.subtle.sign({ name: "ECDSA", hash }, kp.privateKey, msg);
      assertEquals(sig.byteLength, widths[curve]);
      assertEquals(await crypto.subtle.verify({ name: "ECDSA", hash }, kp.publicKey, sig, msg), true);
      // …and it is a real signature, not one that verifies against anything.
      assertEquals(
        await crypto.subtle.verify({ name: "ECDSA", hash }, kp.publicKey, sig, enc.encode("other")),
        false,
      );
    }
  }
});

test("getRandomValues rejects a non-integer view with TypeMismatchError", () => {
  // The wrong *kind* of typed array, which the standard reports as a
  // DOMException rather than the bare TypeError a non-view gets.
  assertThrows(() => crypto.getRandomValues(new Float32Array(4)), "TypeMismatchError");
  assertThrows(() => crypto.getRandomValues(new Float64Array(4)), "TypeMismatchError");
  // Not a view at all: still a plain TypeError.
  assertThrows(() => crypto.getRandomValues([1, 2, 3]), "TypeError");
  // …and the integer views still work.
  assertEquals(crypto.getRandomValues(new Uint8Array(4)).length, 4);
});

// ---- Post-quantum: ML-KEM / ML-DSA (D270) ---------------------------------

test("ML-KEM: both sides get the same 256-bit shared key, at every size", async () => {
  for (const name of ["ML-KEM-512", "ML-KEM-768", "ML-KEM-1024"]) {
    const kp = await crypto.subtle.generateKey(name, false, ["encapsulateBits", "decapsulateBits"]);
    assertEquals(kp.publicKey.usages.join(), "encapsulateBits");
    assertEquals(kp.privateKey.usages.join(), "decapsulateBits");
    assertEquals(kp.publicKey.extractable, true);
    const { sharedKey, ciphertext } = await crypto.subtle.encapsulateBits(name, kp.publicKey);
    assertEquals(sharedKey.byteLength, 32);
    const recovered = await crypto.subtle.decapsulateBits(name, kp.privateKey, ciphertext);
    assertEquals(hex(recovered), hex(sharedKey));
  }
});

test("ML-KEM: encapsulateKey/decapsulateKey give a usable AES key", async () => {
  const kp = await crypto.subtle.generateKey("ML-KEM-1024", false, ["encapsulateKey", "decapsulateKey"]);
  const aes = { name: "AES-GCM", length: 256 };
  const { sharedKey, ciphertext } = await crypto.subtle.encapsulateKey(
    "ML-KEM-1024", kp.publicKey, aes, false, ["encrypt"]);
  const theirs = await crypto.subtle.decapsulateKey(
    "ML-KEM-1024", kp.privateKey, ciphertext, aes, false, ["decrypt"]);
  const iv = new Uint8Array(12);
  const sealed = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, sharedKey, new TextEncoder().encode("pq"));
  const opened = await crypto.subtle.decrypt({ name: "AES-GCM", iv }, theirs, sealed);
  assertEquals(new TextDecoder().decode(opened), "pq");
  // A shared key with no usage is a malformed call.
  await assertRejects(
    () => crypto.subtle.encapsulateKey("ML-KEM-1024", kp.publicKey, aes, false, []), "SyntaxError");
});

test("ML-KEM: the wrong key or usage is an InvalidAccessError", async () => {
  const kp = await crypto.subtle.generateKey("ML-KEM-768", false, ["encapsulateBits", "decapsulateBits"]);
  await assertRejects(() => crypto.subtle.encapsulateBits("ML-KEM-512", kp.publicKey), "InvalidAccessError");
  await assertRejects(() => crypto.subtle.encapsulateBits("ML-KEM-768", kp.privateKey), "InvalidAccessError");
  await assertRejects(
    () => crypto.subtle.decapsulateBits("ML-KEM-768", kp.privateKey, new Uint8Array(3)), "OperationError");
  const bitsOnly = await crypto.subtle.generateKey("ML-KEM-768", false, ["encapsulateBits", "decapsulateBits"]);
  await assertRejects(
    () => crypto.subtle.encapsulateKey("ML-KEM-768", bitsOnly.publicKey, "HMAC", false, ["sign"]),
    "InvalidAccessError");
});

test("ML-KEM: every format round-trips and keeps decapsulating", async () => {
  const name = "ML-KEM-768";
  const kp = await crypto.subtle.generateKey(name, true, ["encapsulateBits", "decapsulateBits"]);
  const seed = await crypto.subtle.exportKey("raw-seed", kp.privateKey);
  assertEquals(seed.byteLength, 64);
  const raw = await crypto.subtle.exportKey("raw-public", kp.publicKey);
  assertEquals(raw.byteLength, 1184);
  const spki = await crypto.subtle.exportKey("spki", kp.publicKey);
  const pkcs8 = await crypto.subtle.exportKey("pkcs8", kp.privateKey);
  const jwk = await crypto.subtle.exportKey("jwk", kp.privateKey);
  assertEquals(jwk.kty, "AKP");
  assertEquals(jwk.alg, name);
  for (const [format, data, usage] of [
    ["raw-public", raw, "encapsulateBits"], ["spki", spki, "encapsulateBits"],
    ["raw-seed", seed, "decapsulateBits"], ["pkcs8", pkcs8, "decapsulateBits"],
    ["jwk", jwk, "decapsulateBits"],
  ]) {
    const key = await crypto.subtle.importKey(format, data, name, true, [usage]);
    if (key.type === "public") {
      assertEquals(hex(await crypto.subtle.exportKey("raw-public", key)), hex(raw));
    } else {
      assertEquals(hex(await crypto.subtle.exportKey("raw-seed", key)), hex(seed));
    }
  }
  await assertRejects(() => crypto.subtle.importKey("raw-seed", new Uint8Array(32), name, true, ["decapsulateBits"]), "DataError");
  await assertRejects(() => crypto.subtle.importKey("spki", spki, "ML-KEM-512", true, ["encapsulateBits"]), "DataError");
  await assertRejects(() => crypto.subtle.exportKey("spki", kp.privateKey), "InvalidAccessError");
  await assertRejects(() => crypto.subtle.importKey("raw-private", seed, name, true, ["decapsulateBits"]), "NotSupportedError");
});

test("ML-DSA: signs and verifies, bound to its context", async () => {
  const enc = new TextEncoder();
  for (const name of ["ML-DSA-44", "ML-DSA-65", "ML-DSA-87"]) {
    const kp = await crypto.subtle.generateKey(name, true, ["sign", "verify"]);
    const msg = enc.encode("release 1.0");
    const sig = await crypto.subtle.sign(name, kp.privateKey, msg);
    assertEquals(await crypto.subtle.verify(name, kp.publicKey, sig, msg), true);
    assertEquals(await crypto.subtle.verify(name, kp.publicKey, sig, enc.encode("release 1.1")), false);
    const context = enc.encode("firmware");
    const bound = await crypto.subtle.sign({ name, context }, kp.privateKey, msg);
    assertEquals(await crypto.subtle.verify({ name, context }, kp.publicKey, bound, msg), true);
    assertEquals(await crypto.subtle.verify(name, kp.publicKey, bound, msg), false);
  }
  const kp = await crypto.subtle.generateKey("ML-DSA-87", true, ["sign", "verify"]);
  await assertRejects(
    () => crypto.subtle.sign({ name: "ML-DSA-87", context: new Uint8Array(256) }, kp.privateKey, new Uint8Array(1)),
    "OperationError");
  // A seed and its pkcs8 are the same key: a signature from one verifies under
  // the public key exported from the other.
  const pkcs8 = await crypto.subtle.exportKey("pkcs8", kp.privateKey);
  const again = await crypto.subtle.importKey("pkcs8", pkcs8, "ML-DSA-87", false, ["sign"]);
  const sig = await crypto.subtle.sign("ML-DSA-87", again, new Uint8Array([1]));
  const spki = await crypto.subtle.exportKey("spki", kp.publicKey);
  const pub = await crypto.subtle.importKey("spki", spki, "ML-DSA-87", false, ["verify"]);
  assertEquals(await crypto.subtle.verify("ML-DSA-87", pub, sig, new Uint8Array([1])), true);
  await assertRejects(() => crypto.subtle.generateKey("ML-DSA-65", true, ["encrypt"]), "SyntaxError");
});

// ---- getPublicKey and SubtleCrypto.supports (D279) -------------------------

test("getPublicKey: the public half of every asymmetric private key", async () => {
  const rsa = { modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" };
  const cases = [
    [{ name: "ECDSA", namedCurve: "P-256" }, ["sign", "verify"], ["verify"], "spki"],
    [{ name: "ECDH", namedCurve: "P-384" }, ["deriveBits"], [], "raw"],
    ["Ed25519", ["sign", "verify"], ["verify"], "raw"],
    ["X25519", ["deriveBits"], [], "raw"],
    [{ name: "RSA-PSS", ...rsa }, ["sign", "verify"], ["verify"], "spki"],
    [{ name: "RSA-OAEP", ...rsa }, ["encrypt", "decrypt"], ["encrypt"], "spki"],
    ["ML-DSA-44", ["sign", "verify"], ["verify"], "raw-public"],
    ["ML-KEM-512", ["encapsulateBits", "decapsulateBits"], ["encapsulateBits"], "raw-public"],
  ];
  for (const [algorithm, usages, publicUsages, format] of cases) {
    // A private key that cannot be exported still yields an extractable public key.
    const pair = await crypto.subtle.generateKey(algorithm, false, usages);
    const derived = await crypto.subtle.getPublicKey(pair.privateKey, publicUsages);
    const name = algorithm.name ?? algorithm;
    assertEquals(derived.type, "public", name);
    assertEquals(derived.extractable, true, name);
    assertEquals(derived.usages.join(), publicUsages.join(), name);
    assertEquals(JSON.stringify(derived.algorithm), JSON.stringify(pair.publicKey.algorithm), name);
    assert(derived.algorithm !== pair.privateKey.algorithm, `${name}: the algorithm is a copy`);
    assertEquals(
      hex(await crypto.subtle.exportKey(format, derived)),
      hex(await crypto.subtle.exportKey(format, pair.publicKey)),
      name,
    );
  }
});

test("getPublicKey: what it refuses, and when", async () => {
  const pair = await crypto.subtle.generateKey("Ed25519", true, ["sign", "verify"]);
  await assertRejects(() => crypto.subtle.getPublicKey(pair.publicKey, []), "InvalidAccessError");
  await assertRejects(() => crypto.subtle.getPublicKey(pair.privateKey, ["sign"]), "SyntaxError");
  const hmac = await crypto.subtle.generateKey({ name: "HMAC", hash: "SHA-256" }, true, ["sign"]);
  await assertRejects(() => crypto.subtle.getPublicKey(hmac, []), "NotSupportedError");
  await assertRejects(() => crypto.subtle.getPublicKey({}, []), "TypeError");
  assertEquals(crypto.subtle.getPublicKey.length, 2);
});

test("SubtleCrypto.supports: what this runtime implements, as booleans", () => {
  const S = SubtleCrypto;
  const hkdf = { name: "HKDF", hash: "SHA-256", salt: new Uint8Array(), info: new Uint8Array() };
  const yes = [
    ["digest", "SHA-384"], ["sign", "Ed25519"], ["sign", "ML-DSA-87"], ["verify", { name: "ECDSA", hash: "SHA-256" }],
    ["generateKey", { name: "AES-CBC", length: 192 }], ["generateKey", { name: "ECDH", namedCurve: "P-521" }],
    ["generateKey", "ML-KEM-1024"], ["importKey", "X25519"], ["exportKey", "RSA-OAEP"],
    ["encrypt", { name: "AES-GCM", iv: new Uint8Array(12) }], ["decrypt", { name: "RSA-OAEP" }],
    ["deriveBits", hkdf, 256], ["wrapKey", "AES-KW"], ["unwrapKey", { name: "RSA-OAEP" }],
    ["encapsulateBits", "ML-KEM-768"], ["decapsulateBits", "ML-KEM-512"], ["getPublicKey", "X25519"],
  ];
  const no = [
    ["digest", "SHA3-256"], ["digest", "MD5"], ["sign", "AES-GCM"], ["sign", "X25519"], ["encrypt", "Ed25519"],
    ["generateKey", { name: "AES-GCM", length: 192 }], ["generateKey", { name: "ECDSA", namedCurve: "secp256k1" }],
    ["generateKey", "HKDF"], ["exportKey", "PBKDF2"], ["encrypt", { name: "AES-GCM", iv: new Uint8Array(12), tagLength: 96 }],
    ["encrypt", { name: "AES-CBC", iv: new Uint8Array(8) }], ["deriveBits", hkdf], ["deriveBits", hkdf, 12],
    ["sign", { name: "ML-DSA-44", context: new Uint8Array(256) }], ["encapsulateBits", "ML-DSA-44"],
    ["getPublicKey", "HMAC"], ["getPublicKey", "AES-KW"], ["frobnicate", "SHA-256"], ["digest", null],
  ];
  for (const [op, algorithm, extra] of yes) {
    assertEquals(S.supports(op, algorithm, extra), true, `${op} ${JSON.stringify(algorithm)}`);
  }
  for (const [op, algorithm, extra] of no) {
    assertEquals(S.supports(op, algorithm, extra), false, `${op} ${JSON.stringify(algorithm)}`);
  }
  // The additional algorithm: what deriveKey and encapsulateKey make.
  assertEquals(S.supports("deriveKey", hkdf, { name: "AES-GCM", length: 256 }), true);
  assertEquals(S.supports("deriveKey", hkdf, { name: "AES-GCM", length: 100 }), false);
  assertEquals(S.supports("deriveKey", hkdf, "Ed25519"), false);
  assertEquals(S.supports("encapsulateKey", "ML-KEM-768", { name: "HMAC", hash: "SHA-256" }), true);
  assertEquals(S.supports("encapsulateKey", "ML-KEM-768", "HKDF"), false);
  assertEquals(S.supports("wrapKey", "AES-KW", "HKDF"), false);
});

test("SubtleCrypto.supports: WebIDL conversion, then a boolean; static, arity 2", () => {
  const S = SubtleCrypto;
  // An algorithm that throws while read, or makes no sense, is unsupported.
  const hostile = { get name() { throw new Error("boom"); } };
  for (const args of [["digest", hostile], ["digest", 42], ["sign", { name: "ECDSA" }], ["deriveKey", "HKDF", 256]]) {
    assertEquals(S.supports(...args), false, `${args[0]} ${typeof args[1]}`);
  }
  // Argument conversion is WebIDL's, before the algorithm: DOMString refuses
  // a Symbol, and [EnforceRange] a length out of range.
  assertThrows(() => S.supports(Symbol(), "SHA-256"), "TypeError");
  assertThrows(() => S.supports("deriveBits", "PBKDF2", -1), "TypeError");
  assertThrows(() => S.supports("deriveBits", "PBKDF2", Infinity), "TypeError");
  assertThrows(() => S.supports("digest"), "TypeError");
  assertEquals(S.supports.length, 2);
  assertEquals(typeof crypto.subtle.supports, "undefined");
});

test("SubtleCrypto.supports agrees with the operations it describes", async () => {
  const enc = new TextEncoder();
  const probes = [
    ["generateKey", { name: "AES-GCM", length: 192 }, () => crypto.subtle.generateKey({ name: "AES-GCM", length: 192 }, true, ["encrypt"])],
    ["generateKey", { name: "AES-CBC", length: 192 }, () => crypto.subtle.generateKey({ name: "AES-CBC", length: 192 }, true, ["encrypt"])],
    ["generateKey", { name: "ECDSA", namedCurve: "P-192" }, () => crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-192" }, true, ["sign"])],
    ["digest", "SHA-512", () => crypto.subtle.digest("SHA-512", enc.encode("x"))],
    ["digest", "SHA-224", () => crypto.subtle.digest("SHA-224", enc.encode("x"))],
  ];
  for (const [op, algorithm, run] of probes) {
    let worked = true;
    try { await run(); } catch { worked = false; }
    assertEquals(SubtleCrypto.supports(op, algorithm), worked, `${op} ${JSON.stringify(algorithm)}`);
  }
});

// ---- Hybrid KEMs (D280) ------------------------------------------------------

test("hybrid KEMs: keys from a seed match Node's, and every format round-trips", async () => {
  // SHA-256 of the public key Node 26 derives from the all-zero seed.
  const expected = {
    "MLKEM768-X25519": ["3bb0b003f553f49f38bab31546b7f4fdd323c74cbf4aaf97d9703ede4e83eff7", 1216],
    "MLKEM768-P256": ["2627712d7aa5b010d292dfaef982ff9dd66ccdadb35804780b9d891c7fe29526", 1249],
    "MLKEM1024-P384": ["9275d0f9dfe19bd24a15364a9e010baf1ec4b78211c03263c3d6a94025de98f8", 1665],
  };
  for (const [name, [digest, length]] of Object.entries(expected)) {
    const priv = await crypto.subtle.importKey("raw-seed", new Uint8Array(32), name, true, ["decapsulateBits"]);
    const pub = await crypto.subtle.getPublicKey(priv, ["encapsulateBits"]);
    const raw = await crypto.subtle.exportKey("raw-public", pub);
    assertEquals(raw.byteLength, length, name);
    assertEquals(hex(await crypto.subtle.digest("SHA-256", raw)), digest, name);
    const jwk = await crypto.subtle.exportKey("jwk", priv);
    assertEquals(jwk.kty, "AKP", name);
    assertEquals(jwk.alg, name);
    const again = await crypto.subtle.importKey("jwk", jwk, name, true, ["decapsulateBits"]);
    assertEquals(hex(await crypto.subtle.exportKey("raw-seed", again)), hex(new Uint8Array(32)), name);
    const pubAgain = await crypto.subtle.importKey("raw-public", raw, name, true, ["encapsulateBits"]);
    assertEquals(hex(await crypto.subtle.exportKey("raw-public", pubAgain)), hex(raw), name);
  }
});

test("hybrid KEMs: encapsulate to decapsulate, bits and keys", async () => {
  for (const name of ["MLKEM768-X25519", "MLKEM768-P256", "MLKEM1024-P384"]) {
    const pair = await crypto.subtle.generateKey(name, true, ["encapsulateBits", "decapsulateBits", "encapsulateKey", "decapsulateKey"]);
    const { sharedKey, ciphertext } = await crypto.subtle.encapsulateBits(name, pair.publicKey);
    assertEquals(sharedKey.byteLength, 32, name);
    const back = await crypto.subtle.decapsulateBits(name, pair.privateKey, ciphertext);
    assertEquals(hex(back), hex(sharedKey), name);
    // A different key pair recovers a different secret, not an error.
    const other = await crypto.subtle.generateKey(name, false, ["decapsulateBits"]);
    assert(hex(await crypto.subtle.decapsulateBits(name, other.privateKey, ciphertext)) !== hex(sharedKey), name);
    const made = await crypto.subtle.encapsulateKey(name, pair.publicKey, "AES-GCM", true, ["encrypt"]);
    const recovered = await crypto.subtle.decapsulateKey(name, pair.privateKey, made.ciphertext, "AES-GCM", true, ["encrypt"]);
    assertEquals(hex(await crypto.subtle.exportKey("raw", recovered)), hex(await crypto.subtle.exportKey("raw", made.sharedKey)), name);
  }
});

test("hybrid KEMs: what they refuse", async () => {
  const name = "MLKEM768-P256";
  const pair = await crypto.subtle.generateKey(name, true, ["encapsulateBits", "decapsulateBits"]);
  await assertRejects(() => crypto.subtle.exportKey("spki", pair.publicKey), "NotSupportedError");
  await assertRejects(() => crypto.subtle.exportKey("pkcs8", pair.privateKey), "NotSupportedError");
  await assertRejects(() => crypto.subtle.exportKey("raw", pair.publicKey), "NotSupportedError");
  await assertRejects(() => crypto.subtle.importKey("raw-seed", new Uint8Array(64), name, true, ["decapsulateBits"]), "DataError");
  const raw = new Uint8Array(await crypto.subtle.exportKey("raw-public", pair.publicKey));
  await assertRejects(() => crypto.subtle.importKey("raw-public", raw.subarray(1), name, true, ["encapsulateBits"]), "DataError");
  raw[raw.length - 1] ^= 1; // the P-256 point leaves the curve
  await assertRejects(() => crypto.subtle.importKey("raw-public", raw, name, true, ["encapsulateBits"]), "DataError");
  await assertRejects(() => crypto.subtle.decapsulateBits(name, pair.privateKey, new Uint8Array(1153 - 1)), "OperationError");
  await assertRejects(() => crypto.subtle.generateKey(name, true, ["sign"]), "SyntaxError");
  assertEquals(SubtleCrypto.supports("encapsulateBits", name), true);
  assertEquals(SubtleCrypto.supports("encapsulateKey", "MLKEM1024-P384", "AES-GCM"), true);
  assertEquals(SubtleCrypto.supports("getPublicKey", "MLKEM768-X25519"), true);
  assertEquals(SubtleCrypto.supports("sign", "MLKEM768-X25519"), false);
});
