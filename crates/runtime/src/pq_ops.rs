//! Host ops for post-quantum WebCrypto (D270): **ML-KEM** (FIPS 203) key
//! encapsulation and **ML-DSA** (FIPS 204) signatures, in the shapes of the
//! W3C "Modern Algorithms in WebCrypto" draft.
//!
//! As with Ed25519, no randomness is drawn here. A private key is its seed —
//! 64 bytes (`d ‖ z`) for ML-KEM, 32 (`ξ`) for ML-DSA — which the prelude takes
//! from the [`Entropy`](es_runtime_providers::Entropy) provider, and the
//! per-call randomness (ML-KEM's `m`, ML-DSA's hedging `rnd`) arrives as an
//! argument the same way. Every byte of randomness stays traceable to the
//! injected provider.
//!
//! Keys cross the boundary as the seed (private) and the encoded key (public);
//! `spki` and `pkcs8` are built and read here, with the seed-only private-key
//! form the draft specifies.

use std::sync::Arc;

use es_runtime_engine::{Engine, OpDecl, OpError, Value};
use es_runtime_providers::TaskSpawner;
use ml_dsa::{KeyExport as _, MlDsa44, MlDsa65, MlDsa87};
use ml_kem::{Decapsulate as _, MlKem512, MlKem768, MlKem1024};

use crate::Result;
use crate::blocking::blocking_op;
use crate::crypto_ops::{arg_bytes, arg_str, data_error, not_supported, operation_error};
use crate::hybrid_kem::{self, Hybrid};

/// The longest context string ML-DSA takes (FIPS 204 §5.2).
const MAX_CONTEXT: usize = 255;

/// The two families, by the algorithm name the prelude passes.
#[derive(Clone, Copy)]
enum Alg {
    Kem512,
    Kem768,
    Kem1024,
    Dsa44,
    Dsa65,
    Dsa87,
}

impl Alg {
    fn parse(name: &str) -> std::result::Result<Alg, OpError> {
        Ok(match name {
            "ML-KEM-512" => Alg::Kem512,
            "ML-KEM-768" => Alg::Kem768,
            "ML-KEM-1024" => Alg::Kem1024,
            "ML-DSA-44" => Alg::Dsa44,
            "ML-DSA-65" => Alg::Dsa65,
            "ML-DSA-87" => Alg::Dsa87,
            other => return Err(not_supported(format!("unsupported algorithm: {other}"))),
        })
    }

    /// The last arc of the algorithm's OID under 2.16.840.1.101.3.4: `4.n`
    /// for ML-KEM, `3.n` for ML-DSA.
    fn oid(self) -> [u8; 9] {
        let (family, n) = match self {
            Alg::Kem512 => (4, 1),
            Alg::Kem768 => (4, 2),
            Alg::Kem1024 => (4, 3),
            Alg::Dsa44 => (3, 17),
            Alg::Dsa65 => (3, 18),
            Alg::Dsa87 => (3, 19),
        };
        [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, family, n]
    }

    fn seed_len(self) -> usize {
        match self {
            Alg::Kem512 | Alg::Kem768 | Alg::Kem1024 => 64,
            Alg::Dsa44 | Alg::Dsa65 | Alg::Dsa87 => 32,
        }
    }

    /// The encoded public key's length (FIPS 203 Table 3, FIPS 204 Table 2).
    fn public_len(self) -> usize {
        match self {
            Alg::Kem512 => 800,
            Alg::Kem768 => 1184,
            Alg::Kem1024 => 1568,
            Alg::Dsa44 => 1312,
            Alg::Dsa65 => 1952,
            Alg::Dsa87 => 2592,
        }
    }

    #[cfg(test)]
    fn is_kem(self) -> bool {
        matches!(self, Alg::Kem512 | Alg::Kem768 | Alg::Kem1024)
    }
}

/// Registers the ML-KEM / ML-DSA host ops.
pub(crate) fn install(
    engine: &mut dyn Engine,
    spawner: Option<Arc<dyn TaskSpawner>>,
) -> Result<()> {
    // The ML-KEM ops also serve the hybrid KEMs (D280), by name: a hybrid's
    // seed is 32 bytes and its randomness `Hybrid::random_len()`.
    //
    // `(name, seed)` → the encoded public key.
    engine.register_op(OpDecl::sync("pq_public", |args| {
        let name = arg_str(&args, 0)?;
        if let Some(hybrid) = Hybrid::parse(&name) {
            return Ok(Value::Bytes(hybrid_kem::public_key(
                hybrid,
                &arg_bytes(&args, 1)?,
            )?));
        }
        let alg = Alg::parse(&name)?;
        let seed = arg_bytes(&args, 1)?;
        Ok(Value::Bytes(public_key(alg, &seed)?))
    }))?;

    // `(name, public key, m)` → `[ciphertext, shared key]`.
    engine.register_op(blocking_op("pq_encapsulate", &spawner, |args| {
        let name = arg_str(&args, 0)?;
        let public = arg_bytes(&args, 1)?;
        let m = arg_bytes(&args, 2)?;
        let (ciphertext, shared) = match Hybrid::parse(&name) {
            Some(hybrid) => hybrid_kem::encapsulate(hybrid, &public, &m)?,
            None => encapsulate(Alg::parse(&name)?, &public, &m)?,
        };
        Ok(Value::Array(vec![
            Value::Bytes(ciphertext),
            Value::Bytes(shared),
        ]))
    }))?;

    // `(name, seed, ciphertext)` → the shared key.
    engine.register_op(blocking_op("pq_decapsulate", &spawner, |args| {
        let name = arg_str(&args, 0)?;
        let seed = arg_bytes(&args, 1)?;
        let ciphertext = arg_bytes(&args, 2)?;
        if let Some(hybrid) = Hybrid::parse(&name) {
            return Ok(Value::Bytes(hybrid_kem::decapsulate(
                hybrid,
                &seed,
                &ciphertext,
            )?));
        }
        Ok(Value::Bytes(decapsulate(
            Alg::parse(&name)?,
            &seed,
            &ciphertext,
        )?))
    }))?;

    // `(name, seed, message, context, rnd)` → the signature.
    engine.register_op(blocking_op("pq_sign", &spawner, |args| {
        let alg = Alg::parse(&arg_str(&args, 0)?)?;
        let seed = arg_bytes(&args, 1)?;
        let message = arg_bytes(&args, 2)?;
        let context = arg_bytes(&args, 3)?;
        let rnd = arg_bytes(&args, 4)?;
        Ok(Value::Bytes(sign(alg, &seed, &message, &context, &rnd)?))
    }))?;

    // `(name, public key, message, context, signature)` → whether it verifies.
    engine.register_op(blocking_op("pq_verify", &spawner, |args| {
        let alg = Alg::parse(&arg_str(&args, 0)?)?;
        let public = arg_bytes(&args, 1)?;
        let message = arg_bytes(&args, 2)?;
        let context = arg_bytes(&args, 3)?;
        let signature = arg_bytes(&args, 4)?;
        Ok(Value::Bool(verify(
            alg, &public, &message, &context, &signature,
        )?))
    }))?;

    engine.register_op(OpDecl::sync("pq_export_spki", |args| {
        let alg = Alg::parse(&arg_str(&args, 0)?)?;
        Ok(Value::Bytes(spki(alg, &arg_bytes(&args, 1)?)))
    }))?;
    engine.register_op(OpDecl::sync("pq_import_spki", |args| {
        let alg = Alg::parse(&arg_str(&args, 0)?)?;
        let public = read_spki(alg, &arg_bytes(&args, 1)?)?;
        // A key of the wrong length or (for ML-KEM) with an out-of-range
        // coefficient is refused now, not at first use.
        check_public(alg, &public)?;
        Ok(Value::Bytes(public))
    }))?;
    engine.register_op(OpDecl::sync("pq_export_pkcs8", |args| {
        let alg = Alg::parse(&arg_str(&args, 0)?)?;
        Ok(Value::Bytes(pkcs8(alg, &arg_bytes(&args, 1)?)?))
    }))?;
    engine.register_op(OpDecl::sync("pq_import_pkcs8", |args| {
        let alg = Alg::parse(&arg_str(&args, 0)?)?;
        Ok(Value::Bytes(read_pkcs8(alg, &arg_bytes(&args, 1)?)?))
    }))?;
    // `(name, public key)` → nothing, or a DataError for a malformed key.
    engine.register_op(OpDecl::sync("pq_check_public", |args| {
        let name = arg_str(&args, 0)?;
        if let Some(hybrid) = Hybrid::parse(&name) {
            hybrid_kem::check_public(hybrid, &arg_bytes(&args, 1)?)?;
            return Ok(Value::Undefined);
        }
        let alg = Alg::parse(&name)?;
        check_public(alg, &arg_bytes(&args, 1)?)?;
        Ok(Value::Undefined)
    }))?;
    Ok(())
}

fn fixed<const N: usize>(bytes: &[u8], what: &str) -> std::result::Result<[u8; N], OpError> {
    bytes
        .try_into()
        .map_err(|_| data_error(format!("{what} must be {N} bytes")))
}

fn public_key(alg: Alg, seed: &[u8]) -> std::result::Result<Vec<u8>, OpError> {
    macro_rules! kem {
        ($p:ty) => {{
            let seed = fixed::<64>(seed, "an ML-KEM seed")?;
            let key = ml_kem::DecapsulationKey::<$p>::from_seed(seed.into());
            key.encapsulation_key().to_bytes().to_vec()
        }};
    }
    macro_rules! dsa {
        ($p:ty) => {{
            let seed = fixed::<32>(seed, "an ML-DSA seed")?;
            let key = ml_dsa::SigningKey::<$p>::from_seed(&seed.into());
            use ml_dsa::signature::Keypair as _;
            key.verifying_key().encode().to_vec()
        }};
    }
    Ok(match alg {
        Alg::Kem512 => kem!(MlKem512),
        Alg::Kem768 => kem!(MlKem768),
        Alg::Kem1024 => kem!(MlKem1024),
        Alg::Dsa44 => dsa!(MlDsa44),
        Alg::Dsa65 => dsa!(MlDsa65),
        Alg::Dsa87 => dsa!(MlDsa87),
    })
}

/// The FIPS 203 §7.2 encapsulation-key check (length, and every coefficient
/// reduced mod q), or the length check for an ML-DSA key.
fn check_public(alg: Alg, public: &[u8]) -> std::result::Result<(), OpError> {
    macro_rules! kem {
        ($p:ty) => {{
            let key = ml_kem::Key::<ml_kem::EncapsulationKey<$p>>::try_from(public)
                .map_err(|_| data_error("the ML-KEM public key has the wrong length"))?;
            ml_kem::EncapsulationKey::<$p>::new(&key)
                .map_err(|_| data_error("the ML-KEM public key is malformed"))?;
        }};
    }
    macro_rules! dsa {
        ($p:ty) => {{
            ml_dsa::EncodedVerifyingKey::<$p>::try_from(public)
                .map_err(|_| data_error("the ML-DSA public key has the wrong length"))?;
        }};
    }
    match alg {
        Alg::Kem512 => kem!(MlKem512),
        Alg::Kem768 => kem!(MlKem768),
        Alg::Kem1024 => kem!(MlKem1024),
        Alg::Dsa44 => dsa!(MlDsa44),
        Alg::Dsa65 => dsa!(MlDsa65),
        Alg::Dsa87 => dsa!(MlDsa87),
    }
    Ok(())
}

fn encapsulate(
    alg: Alg,
    public: &[u8],
    m: &[u8],
) -> std::result::Result<(Vec<u8>, Vec<u8>), OpError> {
    let m = fixed::<32>(m, "the encapsulation randomness")?;
    macro_rules! kem {
        ($p:ty) => {{
            let key = ml_kem::Key::<ml_kem::EncapsulationKey<$p>>::try_from(public)
                .map_err(|_| operation_error("the ML-KEM public key has the wrong length"))?;
            let key = ml_kem::EncapsulationKey::<$p>::new(&key)
                .map_err(|_| operation_error("the ML-KEM public key failed its check"))?;
            let (ciphertext, shared) = key.encapsulate_deterministic(&m.into());
            (ciphertext.to_vec(), shared.to_vec())
        }};
    }
    Ok(match alg {
        Alg::Kem512 => kem!(MlKem512),
        Alg::Kem768 => kem!(MlKem768),
        Alg::Kem1024 => kem!(MlKem1024),
        _ => return Err(not_supported("not an ML-KEM algorithm")),
    })
}

fn decapsulate(alg: Alg, seed: &[u8], ciphertext: &[u8]) -> std::result::Result<Vec<u8>, OpError> {
    let seed = fixed::<64>(seed, "an ML-KEM seed")?;
    macro_rules! kem {
        ($p:ty) => {{
            let key = ml_kem::DecapsulationKey::<$p>::from_seed(seed.into());
            // FIPS 203 §7.3's input check is the length; a wrong ciphertext of
            // the right length decapsulates to an unrelated key (implicit
            // rejection), as the standard requires.
            let ciphertext = ml_kem::Ciphertext::<$p>::try_from(ciphertext)
                .map_err(|_| operation_error("the ciphertext has the wrong length"))?;
            key.decapsulate(&ciphertext).to_vec()
        }};
    }
    Ok(match alg {
        Alg::Kem512 => kem!(MlKem512),
        Alg::Kem768 => kem!(MlKem768),
        Alg::Kem1024 => kem!(MlKem1024),
        _ => return Err(not_supported("not an ML-KEM algorithm")),
    })
}

/// FIPS 204's message representative for pure ML-DSA: `0 ‖ |ctx| ‖ ctx ‖ M`.
fn context_byte(context: &[u8]) -> std::result::Result<[u8; 2], OpError> {
    if context.len() > MAX_CONTEXT {
        return Err(operation_error(format!(
            "the ML-DSA context is {} bytes; at most {MAX_CONTEXT} are allowed",
            context.len()
        )));
    }
    Ok([0, context.len() as u8])
}

fn sign(
    alg: Alg,
    seed: &[u8],
    message: &[u8],
    context: &[u8],
    rnd: &[u8],
) -> std::result::Result<Vec<u8>, OpError> {
    let seed = fixed::<32>(seed, "an ML-DSA seed")?;
    let rnd = fixed::<32>(rnd, "the signing randomness")?;
    let prefix = context_byte(context)?;
    macro_rules! dsa {
        ($p:ty) => {{
            let key = ml_dsa::SigningKey::<$p>::from_seed(&seed.into());
            key.expanded_key()
                .sign_internal(&[&prefix, context, message], &rnd.into())
                .encode()
                .to_vec()
        }};
    }
    Ok(match alg {
        Alg::Dsa44 => dsa!(MlDsa44),
        Alg::Dsa65 => dsa!(MlDsa65),
        Alg::Dsa87 => dsa!(MlDsa87),
        _ => return Err(not_supported("not an ML-DSA algorithm")),
    })
}

fn verify(
    alg: Alg,
    public: &[u8],
    message: &[u8],
    context: &[u8],
    signature: &[u8],
) -> std::result::Result<bool, OpError> {
    context_byte(context)?;
    macro_rules! dsa {
        ($p:ty) => {{
            let Ok(public) = ml_dsa::EncodedVerifyingKey::<$p>::try_from(public) else {
                return Err(operation_error(
                    "the ML-DSA public key has the wrong length",
                ));
            };
            let key = ml_dsa::VerifyingKey::<$p>::decode(&public);
            // A signature of the wrong length, or one that does not decode, is
            // simply one that does not verify.
            let Ok(encoded) = ml_dsa::EncodedSignature::<$p>::try_from(signature) else {
                return Ok(false);
            };
            let Some(signature) = ml_dsa::Signature::<$p>::decode(&encoded) else {
                return Ok(false);
            };
            key.verify_with_context(message, context, &signature)
        }};
    }
    Ok(match alg {
        Alg::Dsa44 => dsa!(MlDsa44),
        Alg::Dsa65 => dsa!(MlDsa65),
        Alg::Dsa87 => dsa!(MlDsa87),
        _ => return Err(not_supported("not an ML-DSA algorithm")),
    })
}

// ---- DER --------------------------------------------------------------------
//
// Two fixed shapes, so they are written and matched byte for byte rather than
// parsed generally: anything else is refused.

fn der_len(len: usize, out: &mut Vec<u8>) {
    match len {
        0..=0x7f => out.push(len as u8),
        0x80..=0xff => out.extend_from_slice(&[0x81, len as u8]),
        _ => out.extend_from_slice(&[0x82, (len >> 8) as u8, len as u8]),
    }
}

fn der(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    der_len(body.len(), &mut out);
    out.extend_from_slice(body);
    out
}

/// `AlgorithmIdentifier` with no parameters.
fn algorithm_identifier(alg: Alg) -> Vec<u8> {
    der(0x30, &der(0x06, &alg.oid()))
}

fn spki(alg: Alg, public: &[u8]) -> Vec<u8> {
    let mut bits = vec![0u8];
    bits.extend_from_slice(public);
    let mut body = algorithm_identifier(alg);
    body.extend_from_slice(&der(0x03, &bits));
    der(0x30, &body)
}

fn read_spki(alg: Alg, der_bytes: &[u8]) -> std::result::Result<Vec<u8>, OpError> {
    // One parameter set has one public-key length, so its spki has one
    // possible encoding: compare everything before the key bytes exactly.
    let expected = spki(alg, &vec![0; alg.public_len()]);
    let head = expected.len() - alg.public_len();
    if der_bytes.len() != expected.len() || der_bytes[..head] != expected[..head] {
        return Err(data_error("not an spki for this algorithm"));
    }
    Ok(der_bytes[head..].to_vec())
}

fn pkcs8(alg: Alg, seed: &[u8]) -> std::result::Result<Vec<u8>, OpError> {
    if seed.len() != alg.seed_len() {
        return Err(data_error("the private key seed has the wrong length"));
    }
    let mut body = der(0x02, &[0]);
    body.extend_from_slice(&algorithm_identifier(alg));
    // The seed-only private key: `seed [0] IMPLICIT OCTET STRING`.
    body.extend_from_slice(&der(0x04, &der(0x80, seed)));
    Ok(der(0x30, &body))
}

fn read_pkcs8(alg: Alg, der_bytes: &[u8]) -> std::result::Result<Vec<u8>, OpError> {
    let seed_len = alg.seed_len();
    // The seed-only form has one possible encoding for this algorithm.
    let expected = pkcs8(alg, &vec![0; seed_len])?;
    let head = expected.len() - seed_len;
    if der_bytes.len() == expected.len() && der_bytes[..head] == expected[..head] {
        return Ok(der_bytes[head..].to_vec());
    }
    // The expanded-key and "both" forms (a `[0]`-less OCTET STRING or a
    // SEQUENCE where the seed would be) are valid encodings this runtime does
    // not take: the draft makes those NotSupportedError, not DataError.
    let mut prefix = der(0x02, &[0]);
    prefix.extend_from_slice(&algorithm_identifier(alg));
    if let Some(at) = der_bytes
        .windows(prefix.len())
        .position(|w| w == prefix.as_slice())
    {
        let after = at + prefix.len();
        if der_bytes.get(after) == Some(&0x04) {
            let mut inner = after + 1;
            // Skip the OCTET STRING's length to reach the CHOICE tag.
            match der_bytes.get(inner) {
                Some(0x81) => inner += 2,
                Some(0x82) => inner += 3,
                Some(_) => inner += 1,
                None => {}
            }
            if matches!(der_bytes.get(inner), Some(0x04 | 0x30)) {
                return Err(not_supported(
                    "only the seed-only private key form is supported",
                ));
            }
        }
    }
    Err(data_error("not a seed-only pkcs8 for this algorithm"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encapsulation_and_decapsulation_agree() {
        for alg in [Alg::Kem512, Alg::Kem768, Alg::Kem1024] {
            let seed = [7u8; 64];
            let public = public_key(alg, &seed).unwrap();
            let (ciphertext, shared) = encapsulate(alg, &public, &[9; 32]).unwrap();
            assert_eq!(shared.len(), 32);
            assert_eq!(decapsulate(alg, &seed, &ciphertext).unwrap(), shared);
            // Implicit rejection: a changed ciphertext gives another key.
            let mut tampered = ciphertext.clone();
            tampered[0] ^= 1;
            assert_ne!(decapsulate(alg, &seed, &tampered).unwrap(), shared);
        }
    }

    #[test]
    fn a_signature_verifies_only_with_its_context() {
        for alg in [Alg::Dsa44, Alg::Dsa65, Alg::Dsa87] {
            let seed = [3u8; 32];
            let public = public_key(alg, &seed).unwrap();
            let signature = sign(alg, &seed, b"msg", b"ctx", &[1; 32]).unwrap();
            assert!(verify(alg, &public, b"msg", b"ctx", &signature).unwrap());
            assert!(!verify(alg, &public, b"msg", b"", &signature).unwrap());
            assert!(!verify(alg, &public, b"other", b"ctx", &signature).unwrap());
            assert!(!verify(alg, &public, b"msg", b"ctx", &signature[1..]).unwrap());
        }
        let long = [0u8; MAX_CONTEXT + 1];
        assert!(sign(Alg::Dsa44, &[3; 32], b"m", &long, &[1; 32]).is_err());
    }

    #[test]
    fn spki_and_pkcs8_round_trip_and_refuse_other_shapes() {
        for alg in [Alg::Kem768, Alg::Dsa65] {
            let seed = vec![5u8; alg.seed_len()];
            let public = public_key(alg, &seed).unwrap();
            let encoded = spki(alg, &public);
            assert_eq!(read_spki(alg, &encoded).unwrap(), public);
            let private = pkcs8(alg, &seed).unwrap();
            assert_eq!(read_pkcs8(alg, &private).unwrap(), seed);
            // Another parameter set's OID is refused.
            let other = if alg.is_kem() {
                Alg::Kem512
            } else {
                Alg::Dsa44
            };
            assert!(read_spki(other, &encoded).is_err());
            assert!(read_pkcs8(other, &private).is_err());
        }
        // The expanded form is a known shape this runtime does not take.
        let mut body = der(0x02, &[0]);
        body.extend_from_slice(&algorithm_identifier(Alg::Kem512));
        body.extend_from_slice(&der(0x04, &der(0x04, &[0; 1632])));
        let expanded = der(0x30, &body);
        let error = read_pkcs8(Alg::Kem512, &expanded).unwrap_err();
        assert!(format!("{error:?}").contains("NotSupportedError"));
    }

    #[test]
    fn the_oids_are_the_nist_arcs() {
        // 2.16.840.1.101.3.4.4.3 and 2.16.840.1.101.3.4.3.19.
        assert_eq!(Alg::Kem1024.oid()[7..], [4, 3]);
        assert_eq!(Alg::Dsa87.oid()[7..], [3, 19]);
    }
}
