//! The process's TLS profile (D271): which versions, key exchanges, cipher
//! suites and signature algorithms every TLS client and server offers.
//!
//! The profiles themselves are `otf-http-net`'s [`TlsProfile`]: `Default` (servers
//! speak TLS 1.3 only, clients fall back to 1.2, hybrid X25519MLKEM768 preferred)
//! and `Cnsa2` (`--tls-profile=cnsa2`: TLS 1.3, ML-KEM-1024, AES-256-GCM-SHA384,
//! ML-DSA-87 or P-384/RSA-SHA384+, D278). What stays here is choosing one for the
//! whole process, once, from the flag.

use std::sync::OnceLock;

use es_runtime_providers::ProviderError;
pub use otf_http_net::TlsProfile;

/// Parses a `--tls-profile` value.
pub fn parse_tls_profile(value: &str) -> Result<TlsProfile, String> {
    match value {
        "default" => Ok(TlsProfile::Default),
        "cnsa2" => Ok(TlsProfile::Cnsa2),
        other => Err(format!(
            "unknown --tls-profile value: {other} (expected default or cnsa2)"
        )),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_value_parses_or_names_the_choices() {
        assert_eq!(parse_tls_profile("cnsa2"), Ok(TlsProfile::Cnsa2));
        assert_eq!(parse_tls_profile("default"), Ok(TlsProfile::Default));
        assert!(
            parse_tls_profile("cnsa")
                .unwrap_err()
                .contains("default or cnsa2")
        );
    }
}
