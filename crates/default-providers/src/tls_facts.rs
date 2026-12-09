//! What a finished TLS handshake agreed, in IANA's names (D281).
//!
//! Read once per connection, on either side, and shared by everything that
//! rides on it. rustls names its enums after its own constants
//! (`TLS13_AES_256_GCM_SHA384`); OpenTelemetry's `tls.cipher` and `tls.curve`
//! want the registry's names, so the mapping is by code point, in tables with a
//! test per entry. A code point the tables do not know is left out rather than
//! guessed: an absent attribute is honest, a wrong one is not.

use std::sync::Arc;

use es_runtime_providers::TlsFacts;
use tokio_rustls::rustls::{CommonState, ProtocolVersion};

/// The facts of `conn`'s handshake, or `None` before it finished.
pub(crate) fn tls_facts(conn: &CommonState) -> Option<Arc<TlsFacts>> {
    let version = match conn.protocol_version()? {
        ProtocolVersion::TLSv1_3 => "1.3",
        ProtocolVersion::TLSv1_2 => "1.2",
        // rustls negotiates nothing else; a future version is reported by no
        // name rather than by a wrong one.
        _ => return None,
    };
    let cipher = conn
        .negotiated_cipher_suite()
        .and_then(|suite| cipher_name(u16::from(suite.suite())));
    let group = conn
        .negotiated_key_exchange_group()
        .and_then(|group| group_name(u16::from(group.name())));
    let alpn = conn
        .alpn_protocol()
        .map(|id| String::from_utf8_lossy(id).into_owned());
    Some(Arc::new(TlsFacts {
        version,
        cipher,
        group,
        alpn,
    }))
}

/// IANA "TLS Cipher Suites" names for the suites rustls implements.
fn cipher_name(code: u16) -> Option<&'static str> {
    Some(match code {
        0x1301 => "TLS_AES_128_GCM_SHA256",
        0x1302 => "TLS_AES_256_GCM_SHA384",
        0x1303 => "TLS_CHACHA20_POLY1305_SHA256",
        0xc02b => "TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256",
        0xc02c => "TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384",
        0xc02f => "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256",
        0xc030 => "TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384",
        0xcca8 => "TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256",
        0xcca9 => "TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256",
        _ => return None,
    })
}

/// IANA "TLS Supported Groups" names, the registry `tls.curve` maps to.
fn group_name(code: u16) -> Option<&'static str> {
    Some(match code {
        0x0017 => "secp256r1",
        0x0018 => "secp384r1",
        0x0019 => "secp521r1",
        0x001d => "x25519",
        0x001e => "x448",
        0x0200 => "MLKEM512",
        0x0201 => "MLKEM768",
        0x0202 => "MLKEM1024",
        0x11eb => "SecP256r1MLKEM768",
        0x11ec => "X25519MLKEM768",
        0x11ed => "SecP384r1MLKEM1024",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_rustls::rustls::{CipherSuite, NamedGroup};

    #[test]
    fn every_suite_rustls_offers_has_its_iana_name() {
        let provider = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider();
        for suite in provider.cipher_suites {
            let code = u16::from(suite.suite());
            assert!(
                cipher_name(code).is_some(),
                "no name for {:?}",
                suite.suite()
            );
        }
        // Spot checks against the registry, by code point.
        assert_eq!(
            cipher_name(u16::from(CipherSuite::TLS13_AES_256_GCM_SHA384)),
            Some("TLS_AES_256_GCM_SHA384")
        );
        assert_eq!(
            cipher_name(u16::from(
                CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384
            )),
            Some("TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384")
        );
        assert_eq!(cipher_name(0x0000), None);
    }

    #[test]
    fn every_group_rustls_offers_has_its_iana_name() {
        let provider = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider();
        for group in provider.kx_groups {
            assert!(
                group_name(u16::from(group.name())).is_some(),
                "no name for {:?}",
                group.name()
            );
        }
        for (group, name) in [
            (NamedGroup::X25519MLKEM768, "X25519MLKEM768"),
            (NamedGroup::secp256r1MLKEM768, "SecP256r1MLKEM768"),
            (NamedGroup::MLKEM1024, "MLKEM1024"),
            (NamedGroup::X25519, "x25519"),
            (NamedGroup::secp384r1, "secp384r1"),
        ] {
            assert_eq!(group_name(u16::from(group)), Some(name));
        }
        assert_eq!(group_name(0x11ed), Some("SecP384r1MLKEM1024"));
        assert_eq!(group_name(0xffff), None);
    }
}
