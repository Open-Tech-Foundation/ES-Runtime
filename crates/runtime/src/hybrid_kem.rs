//! The hybrid KEMs of the "Modern Algorithms in WebCrypto" draft (D280):
//! `MLKEM768-X25519`, `MLKEM768-P256` and `MLKEM1024-P384`, as
//! draft-irtf-cfrg-concrete-hybrid-kems-04 instantiates the CG framework of
//! draft-irtf-cfrg-hybrid-kems-12.
//!
//! Every instance is the same construction over a different traditional
//! group:
//!
//! - **Keys.** A private key is a 32-byte seed. `SHAKE256(seed)` gives 64
//!   bytes for ML-KEM's `d ‖ z` followed by the group's `Nseed` bytes, which
//!   `RandomScalar` turns into the group's secret. The public key is
//!   `ek_PQ ‖ ek_T`.
//! - **Encapsulation.** ML-KEM encapsulates under `ek_PQ`; an ephemeral
//!   scalar meets `ek_T`. The ciphertext is `ct_PQ ‖ ct_T`.
//! - **The shared key** is `SHA3-256(ss_PQ ‖ ss_T ‖ ct_T ‖ ek_T ‖ label)` —
//!   the C2PRI combiner, which can leave out `ct_PQ` and `ek_PQ` because
//!   ML-KEM binds them itself.
//!
//! As in [`crate::pq_ops`], no randomness is drawn here: the seed and the
//! encapsulation randomness come from the prelude, which takes them from the
//! injected Entropy provider. The randomness is split as the drafts'
//! `EncapsDerand` splits it: ML-KEM's 32 bytes first, the group's `Nseed`
//! after.

use es_runtime_engine::OpError;
use ml_kem::{Decapsulate as _, KeyExport as _, MlKem768, MlKem1024};
use p256::elliptic_curve::sec1::ToSec1Point as _;
use sha3::digest::{Digest as _, ExtendableOutput as _, Update as _, XofReader as _};

use crate::crypto_ops::{data_error, operation_error};

/// The three instances, by their WebCrypto names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hybrid {
    X25519,
    P256,
    P384,
}

/// The ML-KEM half's seed (`d ‖ z`), and the encapsulation randomness it takes.
const PQ_SEED: usize = 64;
const PQ_RANDOM: usize = 32;
/// The hybrid's own seed: its private key.
pub(crate) const SEED: usize = 32;

impl Hybrid {
    pub(crate) fn parse(name: &str) -> Option<Hybrid> {
        match name {
            "MLKEM768-X25519" => Some(Hybrid::X25519),
            "MLKEM768-P256" => Some(Hybrid::P256),
            "MLKEM1024-P384" => Some(Hybrid::P384),
            _ => None,
        }
    }

    /// The combiner's domain separator (concrete-hybrid-kems-04 §4).
    fn label(self) -> &'static [u8] {
        match self {
            Hybrid::X25519 => b"\\.//^\\",
            Hybrid::P256 => b"MLKEM768-P256",
            Hybrid::P384 => b"MLKEM1024-P384",
        }
    }

    /// The group's `Nseed`: what `RandomScalar` reads (§3.1).
    fn group_seed(self) -> usize {
        match self {
            Hybrid::X25519 => 32,
            Hybrid::P256 => 128,
            Hybrid::P384 => 48,
        }
    }

    /// The group's `Nelem`: an encoded element.
    fn group_element(self) -> usize {
        match self {
            Hybrid::X25519 => 32,
            Hybrid::P256 => 65,
            Hybrid::P384 => 97,
        }
    }

    fn pq_public(self) -> usize {
        match self {
            Hybrid::X25519 | Hybrid::P256 => 1184,
            Hybrid::P384 => 1568,
        }
    }

    fn pq_ciphertext(self) -> usize {
        match self {
            Hybrid::X25519 | Hybrid::P256 => 1088,
            Hybrid::P384 => 1568,
        }
    }

    /// `Nek`.
    pub(crate) fn public_len(self) -> usize {
        self.pq_public() + self.group_element()
    }

    /// `Nct`.
    pub(crate) fn ciphertext_len(self) -> usize {
        self.pq_ciphertext() + self.group_element()
    }

    /// The encapsulation randomness: ML-KEM's, then the group's.
    pub(crate) fn random_len(self) -> usize {
        PQ_RANDOM + self.group_seed()
    }
}

/// A traditional group's secret scalar, held as its encoding.
struct GroupSecret(Vec<u8>);

/// `RandomScalar(seed)`: X25519's is the seed itself; a NIST curve's is the
/// first `Nscalar`-byte window of the seed that is a non-zero scalar below the
/// order (§3.1.1).
fn random_scalar(hybrid: Hybrid, seed: &[u8]) -> Result<GroupSecret, OpError> {
    let width = match hybrid {
        Hybrid::X25519 => return Ok(GroupSecret(seed.to_vec())),
        Hybrid::P256 => 32,
        Hybrid::P384 => 48,
    };
    for window in seed.chunks_exact(width) {
        let valid = match hybrid {
            Hybrid::P256 => p256::SecretKey::from_slice(window).is_ok(),
            _ => p384::SecretKey::from_slice(window).is_ok(),
        };
        if valid {
            return Ok(GroupSecret(window.to_vec()));
        }
    }
    Err(operation_error("rejection sampling failed"))
}

/// `Exp(g, x)`: the public element for a secret.
fn base_point(hybrid: Hybrid, secret: &GroupSecret) -> Vec<u8> {
    match hybrid {
        Hybrid::X25519 => {
            x25519_dalek::x25519(fixed32(&secret.0), x25519_dalek::X25519_BASEPOINT_BYTES).to_vec()
        }
        Hybrid::P256 => p256::SecretKey::from_slice(&secret.0)
            .expect("random_scalar checked it")
            .public_key()
            .to_sec1_point(false)
            .as_bytes()
            .to_vec(),
        Hybrid::P384 => p384::SecretKey::from_slice(&secret.0)
            .expect("random_scalar checked it")
            .public_key()
            .to_sec1_point(false)
            .as_bytes()
            .to_vec(),
    }
}

/// `ElementToSharedSecret(Exp(element, secret))`: X25519's output, or a NIST
/// curve's x-coordinate. An element that is not a valid uncompressed point is
/// an error, as the framework's `Exp` makes it.
fn agree(hybrid: Hybrid, element: &[u8], secret: &GroupSecret) -> Result<Vec<u8>, OpError> {
    macro_rules! nist {
        ($curve:ident) => {{
            if element.first() != Some(&0x04) {
                return Err(operation_error(
                    "the group element is not an uncompressed point",
                ));
            }
            let point = $curve::PublicKey::from_sec1_bytes(element)
                .map_err(|_| operation_error("the group element is not on the curve"))?;
            let secret =
                $curve::SecretKey::from_slice(&secret.0).expect("random_scalar checked it");
            $curve::ecdh::diffie_hellman(secret.to_nonzero_scalar(), point.as_affine())
                .raw_secret_bytes()
                .to_vec()
        }};
    }
    Ok(match hybrid {
        Hybrid::X25519 => x25519_dalek::x25519(fixed32(&secret.0), fixed32(element)).to_vec(),
        Hybrid::P256 => nist!(p256),
        Hybrid::P384 => nist!(p384),
    })
}

fn fixed32(bytes: &[u8]) -> [u8; 32] {
    bytes.try_into().expect("a 32-byte value")
}

/// `expandDecapsKeyG`: the ML-KEM seed and the group secret, from the seed.
fn expand(hybrid: Hybrid, seed: &[u8]) -> Result<([u8; PQ_SEED], GroupSecret), OpError> {
    if seed.len() != SEED {
        return Err(data_error(format!(
            "a hybrid KEM seed must be {SEED} bytes"
        )));
    }
    let mut out = vec![0u8; PQ_SEED + hybrid.group_seed()];
    let mut shake = sha3::Shake256::default();
    shake.update(seed);
    shake.finalize_xof().read(&mut out);
    let pq: [u8; PQ_SEED] = out[..PQ_SEED].try_into().expect("64 bytes");
    Ok((pq, random_scalar(hybrid, &out[PQ_SEED..])?))
}

/// The C2PRI combiner: `SHA3-256(ss_PQ ‖ ss_T ‖ ct_T ‖ ek_T ‖ label)`.
fn combine(hybrid: Hybrid, ss_pq: &[u8], ss_t: &[u8], ct_t: &[u8], ek_t: &[u8]) -> Vec<u8> {
    let mut hash = sha3::Sha3_256::new();
    for part in [ss_pq, ss_t, ct_t, ek_t, hybrid.label()] {
        sha3::Digest::update(&mut hash, part);
    }
    hash.finalize().to_vec()
}

macro_rules! with_kem {
    ($hybrid:expr, $p:ident => $body:expr) => {
        match $hybrid {
            Hybrid::X25519 | Hybrid::P256 => {
                type $p = MlKem768;
                $body
            }
            Hybrid::P384 => {
                type $p = MlKem1024;
                $body
            }
        }
    };
}

/// The encapsulation key, `ek_PQ ‖ ek_T`, for a seed.
pub(crate) fn public_key(hybrid: Hybrid, seed: &[u8]) -> Result<Vec<u8>, OpError> {
    let (pq_seed, secret) = expand(hybrid, seed)?;
    let mut public = with_kem!(hybrid, P => ml_kem::DecapsulationKey::<P>::from_seed(pq_seed.into())
        .encapsulation_key()
        .to_bytes()
        .to_vec());
    public.extend(base_point(hybrid, &secret));
    Ok(public)
}

/// An encapsulation key's checks: its length, ML-KEM's own check (FIPS 203
/// §7.2), and the group element being a valid point.
pub(crate) fn check_public(hybrid: Hybrid, public: &[u8]) -> Result<(), OpError> {
    if public.len() != hybrid.public_len() {
        return Err(data_error(format!(
            "a {hybrid:?} hybrid public key must be {} bytes",
            hybrid.public_len()
        )));
    }
    let (ek_pq, ek_t) = public.split_at(hybrid.pq_public());
    with_kem!(hybrid, P => {
        let key = ml_kem::Key::<ml_kem::EncapsulationKey<P>>::try_from(ek_pq)
            .map_err(|_| data_error("the ML-KEM half has the wrong length"))?;
        ml_kem::EncapsulationKey::<P>::new(&key)
            .map_err(|_| data_error("the ML-KEM half is malformed"))?;
    });
    let valid = match hybrid {
        Hybrid::X25519 => true,
        Hybrid::P256 => ek_t[0] == 0x04 && p256::PublicKey::from_sec1_bytes(ek_t).is_ok(),
        Hybrid::P384 => ek_t[0] == 0x04 && p384::PublicKey::from_sec1_bytes(ek_t).is_ok(),
    };
    if valid {
        Ok(())
    } else {
        Err(data_error(
            "the group half is not a valid uncompressed point",
        ))
    }
}

/// `EncapsDerand`: `(ciphertext, shared key)` for `random_len()` bytes of
/// randomness.
pub(crate) fn encapsulate(
    hybrid: Hybrid,
    public: &[u8],
    random: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), OpError> {
    if random.len() != hybrid.random_len() {
        return Err(operation_error(
            "the encapsulation randomness has the wrong length",
        ));
    }
    if public.len() != hybrid.public_len() {
        return Err(operation_error(
            "the hybrid public key has the wrong length",
        ));
    }
    let (ek_pq, ek_t) = public.split_at(hybrid.pq_public());
    let (m, group_random) = random.split_at(PQ_RANDOM);
    let m: [u8; PQ_RANDOM] = m.try_into().expect("32 bytes");
    let (mut ciphertext, ss_pq) = with_kem!(hybrid, P => {
        let key = ml_kem::Key::<ml_kem::EncapsulationKey<P>>::try_from(ek_pq)
            .map_err(|_| operation_error("the ML-KEM half has the wrong length"))?;
        let key = ml_kem::EncapsulationKey::<P>::new(&key)
            .map_err(|_| operation_error("the ML-KEM half failed its check"))?;
        let (ct, ss) = key.encapsulate_deterministic(&m.into());
        (ct.to_vec(), ss.to_vec())
    });
    let ephemeral = random_scalar(hybrid, group_random)?;
    let ct_t = base_point(hybrid, &ephemeral);
    let ss_t = agree(hybrid, ek_t, &ephemeral)?;
    let shared = combine(hybrid, &ss_pq, &ss_t, &ct_t, ek_t);
    ciphertext.extend(ct_t);
    Ok((ciphertext, shared))
}

/// `Decaps`: the shared key for a seed and a ciphertext.
pub(crate) fn decapsulate(
    hybrid: Hybrid,
    seed: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, OpError> {
    if ciphertext.len() != hybrid.ciphertext_len() {
        return Err(operation_error("the ciphertext has the wrong length"));
    }
    let (ct_pq, ct_t) = ciphertext.split_at(hybrid.pq_ciphertext());
    let (pq_seed, secret) = expand(hybrid, seed)?;
    let ek_t = base_point(hybrid, &secret);
    let ss_pq = with_kem!(hybrid, P => {
        let key = ml_kem::DecapsulationKey::<P>::from_seed(pq_seed.into());
        let ct = ml_kem::Ciphertext::<P>::try_from(ct_pq)
            .map_err(|_| operation_error("the ML-KEM ciphertext has the wrong length"))?;
        key.decapsulate(&ct).to_vec()
    });
    let ss_t = agree(hybrid, ct_t, &secret)?;
    Ok(combine(hybrid, &ss_pq, &ss_t, ct_t, &ek_t))
}

#[cfg(test)]
mod tests;
