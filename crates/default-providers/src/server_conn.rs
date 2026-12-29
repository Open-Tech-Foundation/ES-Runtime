//! `runtime:http`'s connections, served by `otf-http-server` (HTTP/1.1 and
//! HTTP/2 on one port, WebSocket upgrades), and its requests turned into the
//! provider's.
//!
//! The library hands over each request with what answers it. What stays here
//! is the runtime's reading of it: the URL is built from the scheme, the
//! authority and the bound address (D20 of OTF HTTP), header names are
//! lower-cased and a value that is not visible ASCII reads as empty, the peer's
//! certificate is described as Node does, and the program's answer goes back
//! to the library as it is given — no task or channel of its own per request.

use std::net::SocketAddr;
use std::sync::Arc;

use es_runtime_providers::{
    ByteStream, HttpRequestHeaders, HttpServerBody, HttpServerRequest, HttpServerResponse,
    ProviderError, UpgradedIo,
};
use futures_util::StreamExt;
use otf_http_server::{Body, Connection, Disconnected, Exchange, Responder, Response, Upgrade};
use tokio_util::compat::TokioAsyncReadCompatExt;

use crate::prefixed::Prefixed;
use crate::system_http::{served_url, valid_authority};

/// The connection a TLS handshake (or none) produced, as the library takes it.
pub(crate) fn connection(
    peer: SocketAddr,
    tls: Option<&tokio_rustls::rustls::ServerConnection>,
) -> Connection {
    let mut connection = Connection::new(peer);
    if let Some(tls) = tls {
        connection.tls = otf_http_net::tls_facts(tls).map(Arc::new);
        connection.server_name = tls.server_name().map(str::to_owned);
        connection.peer_certificates = tls
            .peer_certificates()
            .map(|certs| certs.iter().map(|c| c.clone().into_owned()).collect())
            .unwrap_or_default();
    }
    connection
}

/// What the server keeps of one handed-over request, each part taken by a
/// different call in an order none of them controls.
pub(crate) struct Kept {
    pub(crate) responder: Responder,
    pub(crate) disconnected: Disconnected,
    /// The handshake waiting on its `101`, and the `Sec-WebSocket-Accept` that
    /// `101` carries; `None` when the request did not ask to be upgraded.
    pub(crate) upgrade: Option<(Upgrade, String)>,
}

/// The provider's request for `exchange`, and what answers it. `None` when no
/// URL can be made of the request, which has then been answered 400.
pub(crate) fn request(exchange: Exchange, origin: &str) -> Option<(HttpServerRequest, Kept)> {
    let Exchange {
        request,
        responder,
        disconnected,
        upgrade,
    } = exchange;
    let Some(url) = url(origin, request.authority.as_deref(), &request.path) else {
        let _ = responder.respond(Response::new(400));
        return None;
    };
    let connection = request.connection.clone();
    let headers = request.headers;
    let headers = HttpRequestHeaders::deferred(move || {
        headers
            .iter()
            .map(|(name, value)| {
                // Visible ASCII only, as before: a value with obs-text reads as
                // empty.
                let value = if value
                    .iter()
                    .all(|&b| b == b'\t' || (0x20..0x7f).contains(&b))
                {
                    String::from_utf8_lossy(value).into_owned()
                } else {
                    String::new()
                };
                (name.to_ascii_lowercase(), value)
            })
            .collect()
    });
    let body = if request.body.is_empty() {
        HttpServerBody::Empty
    } else {
        let stream: ByteStream = Box::pin(futures_util::stream::unfold(
            request.body,
            |mut body| async move {
                let chunk = body.chunk().await?;
                Some((chunk.map(|b| b.to_vec()).map_err(|e| body_error(&e)), body))
            },
        ));
        HttpServerBody::Stream(stream)
    };
    let provider_request = HttpServerRequest {
        method: request.method,
        url,
        headers,
        body,
        remote_address: connection.peer.ip().to_string(),
        remote_port: connection.peer.port(),
        peer_certificate: connection
            .peer_certificates
            .first()
            .map(|der| Arc::new(crate::trust::peer_certificate(der))),
        tls: connection
            .tls
            .as_ref()
            .map(|facts| Arc::new(crate::tls_facts::from_net((**facts).clone()))),
    };
    let upgrade = upgrade.map(|upgrade| {
        let accept = upgrade.accept().to_string();
        (upgrade, accept)
    });
    Some((
        provider_request,
        Kept {
            responder,
            disconnected,
            upgrade,
        },
    ))
}

/// The upgraded connection, once the `101` is written.
pub(crate) async fn upgraded(upgrade: Upgrade) -> Result<UpgradedIo, otf_http_server::Error> {
    let (io, leftover) = upgrade.stream().await?.into_parts();
    Ok(Box::new(Prefixed::new(io, leftover).compat()))
}

/// The request's URL: `scheme://authority/path`, the bound address standing in
/// for a missing authority. `None` for an authority that is not one, or a URL
/// that is not in its canonical form.
fn url(origin: &str, authority: Option<&str>, path: &str) -> Option<String> {
    let (scheme, fallback) = origin.split_once("://").unwrap_or(("http", origin));
    let host = match authority {
        None | Some("") => fallback.to_string(),
        Some(authority) => valid_authority(authority)?,
    };
    let path = path.split_once('#').map_or(path, |(p, _)| p);
    let path = if path.is_empty() { "/" } else { path };
    let url = format!("{scheme}://{host}{path}");
    // `OPTIONS *` names the server, not a resource: passed as it is.
    if path == "*" {
        return Some(url);
    }
    served_url(url)
}

/// The library's response for the program's.
pub(crate) fn answer_of(response: HttpServerResponse) -> Response {
    let HttpServerResponse {
        status,
        headers,
        body,
        trailers,
    } = response;
    Response {
        status,
        headers: headers
            .into_iter()
            .map(|(name, value)| (name, value.into_bytes()))
            .collect(),
        body: match body {
            HttpServerBody::Empty => Body::Empty,
            HttpServerBody::Bytes(bytes) => Body::Bytes(bytes.into()),
            HttpServerBody::Stream(stream) => Body::Stream(Box::pin(stream.map(|chunk| {
                chunk
                    .map(bytes::Bytes::from)
                    .map_err(|e| Box::new(e) as otf_http_server::BoxError)
            }))),
        },
        trailers: trailers.map(|trailers| {
            Box::pin(async move {
                trailers
                    .await
                    .into_iter()
                    .map(|(name, value)| (name, value.into_bytes()))
                    .collect()
            }) as otf_http_server::Trailers
        }),
    }
}

/// A request body that failed as it was read: too slow, too large, or cut
/// short.
fn body_error(e: &otf_http_server::Error) -> ProviderError {
    use es_runtime_common::ErrorCode;
    use otf_http_server::ErrorKind;
    match e.kind() {
        ErrorKind::Limit if e.io_kind() == Some(std::io::ErrorKind::TimedOut) => {
            ProviderError::Coded {
                code: ErrorCode::TimedOut,
                message: e.to_string(),
            }
        }
        ErrorKind::Limit => ProviderError::Coded {
            code: ErrorCode::BodyTooLarge,
            message: e.to_string(),
        },
        ErrorKind::Closed => ProviderError::Coded {
            code: ErrorCode::ConnectionReset,
            message: e.to_string(),
        },
        _ => ProviderError::Other(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::url;

    #[test]
    fn a_url_is_the_scheme_the_authority_and_the_path() {
        assert_eq!(
            url("https://127.0.0.1:8443", Some("example.com"), "/a?b=1").as_deref(),
            Some("https://example.com/a?b=1")
        );
        assert_eq!(
            url("http://127.0.0.1:8080", None, "/").as_deref(),
            Some("http://127.0.0.1:8080/")
        );
        assert_eq!(url("http://127.0.0.1:8080", Some("a b"), "/"), None);
        assert_eq!(
            url("http://127.0.0.1:8080", Some("x.org"), "*").as_deref(),
            Some("http://x.org*")
        );
    }
}
