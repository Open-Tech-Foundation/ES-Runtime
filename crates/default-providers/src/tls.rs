//! Server TLS for `runtime:http`, `runtime:net` and WebSocket servers: the
//! process's profile and a program's `SecureContext`, handed to
//! `otf-http-net`'s [`ServerTls`](otf_http_net::ServerTls), which builds and
//! swaps the acceptor (D271 TLS 1.3 only, SNI, client certificates).
//!
//! What stays here is the JavaScript-facing part: the option names in errors
//! (`requestCert`, `ca`, `crl`), and the `ErrorCode::Tls` they carry.

use es_runtime_common::ErrorCode;
use es_runtime_providers::{ProviderError, SecureContext};
use otf_http_net::{ServerTlsUpdate, TlsProfile};
use tokio_rustls::TlsAcceptor;

fn err(e: impl ToString) -> ProviderError {
    ProviderError::Coded {
        code: ErrorCode::Tls,
        message: e.to_string(),
    }
}

/// What a TLS server is configured from: PEM certificate chain and key, and —
/// with `request_cert` — the CA and CRLs client certificates are checked against.
#[derive(Clone, Default)]
pub(crate) struct ServerTlsMaterial {
    pub cert: Vec<u8>,
    pub key: Vec<u8>,
    pub client_ca: Vec<u8>,
    pub crl: Vec<u8>,
    pub request_cert: bool,
}

/// A server's TLS, swappable while it runs (`setSecureContext`). Cheap to clone.
#[derive(Clone)]
pub(crate) struct ServerTls(otf_http_net::ServerTls);

impl ServerTls {
    pub(crate) fn new(material: ServerTlsMaterial, alpn: &[String]) -> Result<Self, ProviderError> {
        Self::new_for(crate::tls_profile::current(), material, alpn)
    }

    fn new_for(
        profile: TlsProfile,
        material: ServerTlsMaterial,
        alpn: &[String],
    ) -> Result<Self, ProviderError> {
        check(&material)?;
        let alpn: Vec<&str> = alpn.iter().map(String::as_str).collect();
        let material = otf_http_net::ServerTlsMaterial {
            cert: material.cert,
            key: material.key,
            certificates: Vec::new(),
            request_cert: material.request_cert,
            client_ca: material.client_ca,
            crl: material.crl,
        };
        otf_http_net::ServerTls::new(profile, material, &alpn)
            .map(Self)
            .map_err(err)
    }

    pub(crate) fn acceptor(&self) -> TlsAcceptor {
        self.0.acceptor()
    }

    /// Replaces what `update` names; a failure leaves the running acceptor.
    pub(crate) fn set(&self, update: SecureContext) -> Result<(), ProviderError> {
        if update.crl.as_deref().is_some_and(|crl| !crl.is_empty()) {
            crls(update.crl.as_deref().unwrap_or_default())?;
        }
        self.0
            .set(ServerTlsUpdate {
                cert: update.cert,
                key: update.key,
                certificates: None,
                client_ca: update.ca,
                crl: update.crl,
            })
            .map_err(err)
    }
}

/// The checks whose wording names the program's options, made before the
/// library's own, so a program reads `requestCert`, not a Rust field name.
fn check(material: &ServerTlsMaterial) -> Result<(), ProviderError> {
    if material.request_cert {
        if material.client_ca.iter().all(u8::is_ascii_whitespace) {
            return Err(err(
                "requestCert: true needs a ca: the CA client certificates must chain to",
            ));
        }
    } else if !material.client_ca.is_empty() || !material.crl.is_empty() {
        // Without `requestCert` these would do nothing, and a server whose
        // operator believes it checks client certificates and does not is the
        // failure worth refusing.
        return Err(err(
            "ca and crl verify client certificates, which a server asks for only with \
             requestCert: true",
        ));
    }
    crls(&material.crl)?;
    Ok(())
}

/// Checks that `pem` is empty or holds X509 CRL blocks.
pub(crate) fn crls(pem: &[u8]) -> Result<(), ProviderError> {
    use tokio_rustls::rustls::pki_types::CertificateRevocationListDer;
    use tokio_rustls::rustls::pki_types::pem::PemObject;
    let crls = CertificateRevocationListDer::pem_slice_iter(pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    if crls.is_empty() && pem.iter().any(|b| !b.is_ascii_whitespace()) {
        return Err(err("crl holds no X509 CRL block"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::test_pki::Ca;

    fn material(ca: &Ca) -> ServerTlsMaterial {
        let leaf = ca.leaf(&["localhost"]);
        ServerTlsMaterial {
            cert: leaf.cert_pem.into_bytes(),
            key: leaf.key_pem.into_bytes(),
            ..ServerTlsMaterial::default()
        }
    }

    fn message(result: Result<ServerTls, ProviderError>) -> String {
        match result {
            Err(ProviderError::Coded { code, message }) => {
                assert_eq!(code, ErrorCode::Tls);
                message
            }
            Err(other) => panic!("not a TLS error: {other:?}"),
            Ok(_) => panic!("accepted"),
        }
    }

    #[test]
    fn errors_name_the_programs_options() {
        let ca = Ca::new("Test CA");
        let no_ca = ServerTlsMaterial {
            request_cert: true,
            ..material(&ca)
        };
        assert!(message(ServerTls::new(no_ca, &[])).contains("requestCert: true needs a ca"));
        let ca_alone = ServerTlsMaterial {
            client_ca: ca.pem.clone().into_bytes(),
            ..material(&ca)
        };
        assert!(message(ServerTls::new(ca_alone, &[])).contains("ca and crl verify"));
        let bad_crl = ServerTlsMaterial {
            request_cert: true,
            client_ca: ca.pem.clone().into_bytes(),
            crl: b"-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n".to_vec(),
            ..material(&ca)
        };
        assert!(message(ServerTls::new(bad_crl, &[])).contains("crl holds no X509 CRL block"));
    }

    #[test]
    fn a_server_builds_and_takes_a_new_certificate() {
        let ca = Ca::new("Test CA");
        let tls = ServerTls::new(material(&ca), &["h2".to_string()]).unwrap();
        let next = ca.leaf(&["localhost"]);
        tls.set(SecureContext {
            cert: Some(next.cert_pem.into_bytes()),
            key: Some(next.key_pem.into_bytes()),
            ..SecureContext::default()
        })
        .unwrap();
        let refused = tls.set(SecureContext {
            key: Some(b"not a key".to_vec()),
            ..SecureContext::default()
        });
        assert!(
            refused.is_err(),
            "a key that is not the certificate's is refused"
        );
    }

    #[test]
    fn the_cnsa_profile_is_passed_on() {
        // A P-384 leaf, which CNSA allows, builds under both profiles; which
        // algorithms each offers is the library's, and tested there.
        let ca = Ca::new_p384("Test CA");
        assert!(ServerTls::new_for(TlsProfile::Cnsa2, material(&ca), &[]).is_ok());
        assert!(ServerTls::new_for(TlsProfile::Default, material(&ca), &[]).is_ok());
    }
}
