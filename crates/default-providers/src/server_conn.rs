//! `runtime:http`'s connections, served by `otf-http-server` (HTTP/1.1 and
//! HTTP/2 on one port, WebSocket upgrades), and its requests turned into the
//! provider's.
//!
//! The library hands over each request with what answers it. What stays here
//! is the runtime's reading of it: the URL is built from the scheme, the
//! authority and the bound address (D20 of OTF HTTP), header names are
//! lower-cased and a value that is not visible ASCII reads as empty, the peer's
//! certificate is described as Node does, and a `101` the program answers an
//! upgrade with becomes the upgraded stream.

use std::net::SocketAddr;
use std::sync::Arc;

use es_runtime_providers::{
    ByteStream, HttpRequestHeaders, HttpServerBody, HttpServerRequest, HttpServerResponse,
    ProviderError, UpgradedIo,
};
use futures_util::StreamExt;
use otf_http_server::{Body, Connection, Exchange, Response};
use tokio::sync::{mpsc, oneshot};
use tokio_util::compat::TokioAsyncReadCompatExt;

use crate::prefixed::Prefixed;
use crate::system_http::{Pending, PendingUpgrade, served_url, valid_authority};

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

/// Turns every exchange the library hands over into a [`Pending`] on `tx`,
/// until either channel closes. `origin` is `scheme://bound-address`, the
/// authority a request without one is taken to have.
pub(crate) async fn bridge(
    mut exchanges: mpsc::Receiver<Exchange>,
    tx: mpsc::Sender<Pending>,
    origin: Arc<str>,
) {
    while let Some(exchange) = exchanges.recv().await {
        // A request with nowhere to go — the program stopped taking requests,
        // as a drain does — is answered at once rather than left to wait.
        let Ok(permit) = tx.reserve().await else {
            let _ = exchange
                .responder
                .respond(Response::new(503).with_header("connection", "close"));
            continue;
        };
        let Some((pending, answer)) = pending(exchange, &origin) else {
            continue;
        };
        permit.send(pending);
        tokio::spawn(answer);
    }
}

/// The provider's request for `exchange`, and the task that carries the
/// program's answer back. `None` when no URL can be made of the request, which
/// has then been answered 400.
fn pending(
    exchange: Exchange,
    origin: &str,
) -> Option<(Pending, impl Future<Output = ()> + Send + 'static)> {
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
    let (response_tx, response_rx) = oneshot::channel::<HttpServerResponse>();
    let (delivered_tx, delivered_rx) = oneshot::channel::<()>();
    let (upgraded_tx, upgraded_rx) = oneshot::channel::<UpgradedIo>();
    let pending_upgrade = upgrade.as_ref().map(|upgrade| PendingUpgrade {
        on: upgraded_rx,
        accept: upgrade.accept().to_string(),
    });
    let answer = async move {
        let response = tokio::select! {
            response = response_rx => response,
            true = disconnected => {
                // The client went away first: dropping `delivered_tx` is how
                // `request_disconnected` learns it.
                drop(delivered_tx);
                return;
            }
        };
        // The program dropped its answer: the library answers 500.
        let Ok(response) = response else { return };
        match upgrade {
            Some(upgrade) if response.status == 101 => {
                let mut answer = upgrade.response();
                for (name, value) in response.headers {
                    if !answer
                        .headers
                        .iter()
                        .any(|(n, _)| n.eq_ignore_ascii_case(&name))
                    {
                        answer.headers.push((name, value.into_bytes()));
                    }
                }
                if responder.respond(answer).is_err() {
                    return;
                }
                let _ = delivered_tx.send(());
                if let Ok(upgraded) = upgrade.stream().await {
                    let (io, leftover) = upgraded.into_parts();
                    let stream: UpgradedIo = Box::new(Prefixed::new(io, leftover).compat());
                    let _ = upgraded_tx.send(stream);
                }
            }
            _ => {
                if responder.respond(answer_of(response)).is_ok() {
                    let _ = delivered_tx.send(());
                }
            }
        }
    };
    Some((
        (provider_request, response_tx, delivered_rx, pending_upgrade),
        answer,
    ))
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
fn answer_of(response: HttpServerResponse) -> Response {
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
