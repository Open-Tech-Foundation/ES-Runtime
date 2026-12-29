//! What a finished TLS handshake agreed, in IANA's names, for `tls.*`
//! attributes and `info.tls` (D201). The reading is `otf-http-net`'s; this is the
//! provider type everything here shares, one per connection.

use std::sync::Arc;

use es_runtime_providers::TlsFacts;
use tokio_rustls::rustls::CommonState;

/// The facts of `conn`'s handshake, or `None` before it finished.
pub(crate) fn tls_facts(conn: &CommonState) -> Option<Arc<TlsFacts>> {
    otf_http_net::tls_facts(conn).map(|facts| Arc::new(from_net(facts)))
}

/// `otf-http-net`'s facts as the provider type.
pub(crate) fn from_net(facts: otf_http_net::TlsFacts) -> TlsFacts {
    TlsFacts {
        version: facts.version,
        cipher: facts.cipher,
        group: facts.group,
        alpn: facts.alpn,
    }
}
