//! The process's TLS profile (D271): which versions, key exchanges, cipher
//! suites and signature algorithms every TLS client and server offers.
//!
//! **Default.** Servers speak TLS 1.3 only; clients offer 1.3 and fall back to
//! 1.2, since the far end is not ours to choose. Key exchange prefers the
//! hybrid X25519MLKEM768.
//!
//! **CNSA 2.0** (`--tls-profile=cnsa2`). For deployments that must meet the
//! NSA's Commercial National Security Algorithm Suite 2.0: TLS 1.3 only in
//! both directions, ML-KEM-1024 key exchange, AES-256-GCM with SHA-384, and
//! certificates and handshakes signed with ML-DSA-87 — CNSA 2.0's signature —
//! or, while public authorities do not issue ML-DSA certificates, CNSA 1.0's
//! P-384 or RSA over SHA-384/512 (D278). A peer without these
//! fails the handshake rather than falling back.

use std::sync::{Arc, OnceLock};

use es_runtime_providers::ProviderError;
use tokio_rustls::rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms, aws_lc_rs};
use tokio_rustls::rustls::pki_types::{SignatureVerificationAlgorithm, alg_id};
use tokio_rustls::rustls::{SignatureScheme, SupportedProtocolVersion, version};

/// Which algorithms TLS offers, process-wide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TlsProfile {
    /// Broad compatibility, post-quantum hybrid key exchange preferred.
    #[default]
    Default,
    /// CNSA 2.0: TLS 1.3, ML-KEM-1024, AES-256-GCM-SHA384, ML-DSA-87 or
    /// P-384/RSA-SHA384+.
    Cnsa2,
}

impl TlsProfile {
    /// Parses a `--tls-profile` value.
    pub fn parse(value: &str) -> Result<TlsProfile, String> {
        match value {
            "default" => Ok(TlsProfile::Default),
            "cnsa2" => Ok(TlsProfile::Cnsa2),
            other => Err(format!(
                "unknown --tls-profile value: {other} (expected default or cnsa2)"
            )),
        }
    }
}

static PROFILE: OnceLock<TlsProfile> = OnceLock::new();

/// Sets the process's profile. Once: a second, different value is refused,
/// so no connection is ever built under one profile and checked under another.
pub fn set_tls_profile(profile: TlsProfile) -> Result<(), ProviderError> {
    let set = *PROFILE.get_or_init(|| profile);
    if set == profile {
        Ok(())
    } else {
        Err(ProviderError::Other(format!(
            "the TLS profile is already {set:?}"
        )))
    }
}

/// The process's profile; `Default` when none was set.
pub(crate) fn current() -> TlsProfile {
    PROFILE.get().copied().unwrap_or_default()
}

/// The crypto provider for `profile`.
pub(crate) fn provider(profile: TlsProfile) -> Arc<CryptoProvider> {
    match profile {
        TlsProfile::Default => Arc::new(aws_lc_rs::default_provider()),
        TlsProfile::Cnsa2 => Arc::new(CryptoProvider {
            cipher_suites: vec![aws_lc_rs::cipher_suite::TLS13_AES_256_GCM_SHA384],
            kx_groups: vec![aws_lc_rs::kx_group::MLKEM1024],
            signature_verification_algorithms: cnsa_signatures(),
            ..aws_lc_rs::default_provider()
        }),
    }
}

static TLS13_ONLY: &[&SupportedProtocolVersion] = &[&version::TLS13];
static TLS13_THEN_12: &[&SupportedProtocolVersion] = &[&version::TLS13, &version::TLS12];

/// The versions a server accepts: TLS 1.3 under every profile.
pub(crate) fn server_versions(
    _profile: TlsProfile,
) -> &'static [&'static SupportedProtocolVersion] {
    TLS13_ONLY
}

/// The versions a client offers.
pub(crate) fn client_versions(profile: TlsProfile) -> &'static [&'static SupportedProtocolVersion] {
    match profile {
        TlsProfile::Default => TLS13_THEN_12,
        TlsProfile::Cnsa2 => TLS13_ONLY,
    }
}

/// The signature schemes CNSA allows for a handshake and a certificate chain:
/// CNSA 2.0's ML-DSA-87, and CNSA 1.0's for the transition (D278).
const CNSA_SCHEMES: [SignatureScheme; 6] = [
    SignatureScheme::ML_DSA_87,
    SignatureScheme::ECDSA_NISTP384_SHA384,
    SignatureScheme::RSA_PSS_SHA384,
    SignatureScheme::RSA_PSS_SHA512,
    SignatureScheme::RSA_PKCS1_SHA384,
    SignatureScheme::RSA_PKCS1_SHA512,
];

/// Whether CNSA allows `algorithm`'s key. A scheme does not settle it: rustls
/// lists every curve that can sign with SHA-384 under `ECDSA_NISTP384_SHA384`,
/// because TLS 1.2 names only the digest there, and certificates are checked
/// against that whole list. P-384 is the only curve CNSA allows.
fn cnsa_key(algorithm: &dyn SignatureVerificationAlgorithm) -> bool {
    let key = algorithm.public_key_alg_id();
    key != alg_id::ECDSA_P256 && key != alg_id::ECDSA_P521
}

/// aws-lc-rs's verification algorithms, narrowed to [`CNSA_SCHEMES`] and
/// [`cnsa_key`]. Built once: rustls wants `'static` slices, so the filtered
/// lists are leaked a single time for the life of the process.
fn cnsa_signatures() -> WebPkiSupportedAlgorithms {
    static NARROWED: OnceLock<WebPkiSupportedAlgorithms> = OnceLock::new();
    *NARROWED.get_or_init(|| {
        let full = aws_lc_rs::default_provider().signature_verification_algorithms;
        let mapping: Vec<_> = full
            .mapping
            .iter()
            .filter(|(scheme, _)| CNSA_SCHEMES.contains(scheme))
            .map(|(scheme, algorithms)| {
                let allowed: Vec<_> = algorithms
                    .iter()
                    .copied()
                    .filter(|algorithm| cnsa_key(*algorithm))
                    .collect();
                (*scheme, &*Vec::leak(allowed))
            })
            .collect();
        let mut all = Vec::new();
        for (_, algorithms) in &mapping {
            for algorithm in algorithms.iter() {
                if !all
                    .iter()
                    .any(|known: &&_| std::ptr::addr_eq(*known, *algorithm))
                {
                    all.push(*algorithm);
                }
            }
        }
        WebPkiSupportedAlgorithms {
            all: Vec::leak(all),
            mapping: Vec::leak(mapping),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cnsa_profile_offers_only_cnsa_algorithms() {
        let provider = provider(TlsProfile::Cnsa2);
        assert_eq!(provider.cipher_suites.len(), 1);
        assert_eq!(provider.kx_groups.len(), 1);
        let schemes: Vec<_> = provider
            .signature_verification_algorithms
            .mapping
            .iter()
            .map(|(scheme, _)| *scheme)
            .collect();
        assert!(!schemes.is_empty());
        assert!(schemes.iter().all(|scheme| CNSA_SCHEMES.contains(scheme)));
        assert!(!schemes.contains(&SignatureScheme::ECDSA_NISTP256_SHA256));
        assert!(schemes.contains(&SignatureScheme::ML_DSA_87));
        assert!(!schemes.contains(&SignatureScheme::ML_DSA_65));
        assert_eq!(client_versions(TlsProfile::Cnsa2).len(), 1);
    }

    /// Certificates are checked against `all`, whatever scheme each algorithm
    /// came from, so every key in it has to be one CNSA allows.
    #[test]
    fn the_cnsa_profile_verifies_no_curve_but_p384() {
        let algorithms = cnsa_signatures();
        let allowed = [
            alg_id::ML_DSA_87,
            alg_id::ECDSA_P384,
            alg_id::RSA_ENCRYPTION,
        ];
        for algorithm in algorithms.all {
            assert!(
                allowed.contains(&algorithm.public_key_alg_id()),
                "{algorithm:?}"
            );
        }
        for (scheme, algorithms) in algorithms.mapping {
            assert!(!algorithms.is_empty(), "{scheme:?} has no algorithm left");
        }
    }

    #[test]
    fn a_profile_value_parses_or_names_the_choices() {
        assert_eq!(TlsProfile::parse("cnsa2"), Ok(TlsProfile::Cnsa2));
        assert_eq!(TlsProfile::parse("default"), Ok(TlsProfile::Default));
        assert!(
            TlsProfile::parse("cnsa")
                .unwrap_err()
                .contains("default or cnsa2")
        );
    }
}
