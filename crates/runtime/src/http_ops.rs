//! Host ops backing `runtime:http` (the `serve((req) => res)` shape), routed
//! through the [`HttpServerProvider`]. `http_serve` is gated on
//! `Capability::NetListen` (binding a listening socket, like `runtime:net`
//! `listen`) — the security boundary is the op (D7). `http_next_request`,
//! `http_body_read`, and `http_respond` operate by server/request id, so they
//! need no capability of their own — but they do check that the id is **this
//! agent's** (D50, [`crate::handles`]). The provider is shared across agents
//! and mints ids from one counter, so without that check a worker holding no
//! capability could answer its parent's in-flight requests: `http_respond(2,
//! …)` reaching a real request is a response hijack, not a guess that fails.
//! All ops are async unless noted.
//!
//! Bodies stream in both directions (mirroring the `fetch` ops):
//!
//! **Request** bodies: `http_next_request` stashes each request's body stream
//! under the request id and returns flat metadata (with `hasBody`); the prelude
//! pulls chunks via `http_body_read` (one chunk per call, `null` at end) into a
//! JS `ReadableStream`.
//!
//! **Response** bodies: a buffered body crosses inline on `http_respond`. For a
//! `ReadableStream` body the prelude first calls `http_response_body_new`
//! (allocating a bounded channel — NetListen-gated, since it mints a resource
//! not derived from an authorized id), passes the id to `http_respond` (whose
//! [`HttpServerResponse`] then carries the receiver as its body stream), and
//! pumps chunks through `http_response_body_push` — each push awaits the
//! bounded sender, giving download backpressure — ending with
//! `http_response_body_close`. Push/close are id-scoped, so ungated like
//! `http_respond`.
//!
//! **Request heads** (D216): `http_next_request` hands over only what routing
//! needs — id, method, URL, whether there is a body. The headers and the peer
//! stay here, keyed by request id, until the guest asks (`http_request_headers`,
//! `http_request_peer`, both sync) or the response is handed to `http_respond`,
//! which drops them. A first read after that is a `TypeError`: a released id is
//! never reissued (D50), so it can only mean the guest read too late.
//!
//! A request body the handler never drained is dropped once its response can no
//! longer echo it: on a buffered `http_respond` immediately, or at
//! `http_response_body_close` for a streamed response (a streaming handler may
//! still be pumping the request body into the response — the proxy/echo shape).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use es_runtime_common::{Capability, ErrorCode, ExceptionClass, IntoException};
use es_runtime_engine::{Engine, OpDecl, OpError, Value};
use es_runtime_providers::{
    ByteStream, FileSystem, HttpRequestHeaders, HttpServeOptions, HttpServerBody,
    HttpServerProvider, HttpServerResponse, HttpServerTls, HttpTimeouts, PeerCertificate,
    ProviderError, SocketInfo,
};
use futures_channel::mpsc;
use futures_util::{SinkExt, StreamExt};

use crate::Result;
use crate::handles::Handles;

/// Bounded response-body channel capacity — same rationale as the `fetch`
/// request-body buffer: the pump awaits each push, so at most this many chunks
/// sit between the guest `ReadableStream` and the provider.
const RESPONSE_BODY_BUFFER: usize = 8;

type BodyItem = std::result::Result<Vec<u8>, ProviderError>;

/// What a request carried beyond what routing needs, held until the guest reads
/// it or the response is handed over (D216).
struct RequestHead {
    /// Taken by the one read the prelude makes.
    headers: Option<HttpRequestHeaders>,
    remote_address: String,
    remote_port: u16,
    peer_certificate: Option<Arc<PeerCertificate>>,
    /// What the connection's TLS handshake agreed (D281), for the request span.
    tls: Option<Arc<es_runtime_providers::TlsFacts>>,
}

/// Why a head read failed when the id is the agent's own but its head is gone.
const HEAD_RELEASED: &str = "request headers and peer are released once the response is sent; \
     read them before the handler returns";
type Trailers = Vec<(String, String)>;

/// Trailer name/value pairs from a flat `[name, value, …]` JS array.
fn trailer_pairs(items: Vec<Value>) -> Trailers {
    let mut out = Vec::with_capacity(items.len() / 2);
    let mut it = items.into_iter();
    while let (Some(Value::String(name)), Some(Value::String(value))) = (it.next(), it.next()) {
        out.push((name, value));
    }
    out
}

pub(crate) fn install(
    engine: &mut dyn Engine,
    http: Option<Arc<dyn HttpServerProvider>>,
    fs: Option<Arc<dyn FileSystem>>,
    requests: Handles,
    inventory: &crate::handles::Inventory,
) -> Result<()> {
    // Inbound request-body streams, keyed by request id: `http_next_request`
    // inserts, `http_body_read` pulls chunks, response completion drops leftovers.
    let req_bodies: Rc<RefCell<HashMap<u64, ByteStream>>> = Rc::new(RefCell::new(HashMap::new()));
    // Request heads, keyed by request id (D216; see module docs).
    let req_heads: Rc<RefCell<HashMap<u64, RequestHead>>> = Rc::new(RefCell::new(HashMap::new()));

    // Streaming response bodies, keyed by body-stream id.
    // `http_response_body_new` creates the channel (storing both ends);
    // `http_respond` takes the receiver as the response body;
    // `http_response_body_push`/`_close` drive the sender. The rid map lets
    // `_close` drop the request's un-drained body stream (see module docs).
    let resp_senders: Rc<RefCell<HashMap<u64, mpsc::Sender<BodyItem>>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let resp_receivers: Rc<RefCell<HashMap<u64, mpsc::Receiver<BodyItem>>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let resp_rids: Rc<RefCell<HashMap<u64, u64>>> = Rc::new(RefCell::new(HashMap::new()));
    // Trailers for a *streamed* response are not known when the head goes out —
    // that is what trailers are for — so `http_respond` parks a sender here,
    // keyed by body-stream id, and `http_response_body_close` delivers them.
    let resp_trailers: Rc<RefCell<HashMap<u64, futures_channel::oneshot::Sender<Trailers>>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let resp_id_gen = Rc::new(Cell::new(1u64));

    // The servers this agent bound, and the requests it has been handed. Both
    // come from the shared provider's id space; these are the halves of it this
    // agent may name. A request is released when it is answered — an id past
    // that names a response already on the wire.
    let servers = inventory.track(Handles::new("HTTP server"));

    let h = http.clone();
    let owned = servers.clone();
    engine.register_op(
        // Args: [host, port, cert?, key?, handshakeMs?, headerReadMs?,
        // h2KeepAliveMs?, bodyReadMs?, bodyMinRate?, maxConnections?,
        // maxConnectionsPerIp?, maxRequestBodySize?, reusePort?, requestCert?,
        // ca?, crl?, alpn0, alpn1, …]. A cert *and* key (both non-empty)
        // turn on TLS termination; the cert/key travel inline because reading a
        // file is the filesystem's privilege, so serving HTTPS needs no grant
        // beyond NetListen. Each timeout is `null` for the provider default or
        // `0` to disable (see [`arg_timeout`]); the ALPN list stays last so it
        // can keep taking the whole tail.
        OpDecl::r#async("http_serve", move |args| {
            let h = h.clone();
            let owned = owned.clone();
            let host = arg_str(&args, 0);
            let port = arg_u16(&args, 1);
            let cert = arg_bytes(&args, 2);
            let key = arg_bytes(&args, 3);
            // The defaults live in the provider, not here and not in JS: the
            // prelude sends `null` for "the guest said nothing", so there is
            // one copy of the numbers to keep true.
            let fallback = HttpTimeouts::default();
            let timeouts = HttpTimeouts {
                handshake: arg_timeout(&args, 4, fallback.handshake),
                header_read: arg_timeout(&args, 5, fallback.header_read),
                h2_keep_alive: arg_timeout(&args, 6, fallback.h2_keep_alive),
                body_read: arg_timeout(&args, 7, fallback.body_read),
                // A rate, not a duration, so it reads its own way: absent means
                // the provider's default, and any finite non-negative number is
                // taken as given — `0` is the guest saying a slow body earns
                // nothing, which makes `bodyRead` a flat cap.
                body_min_rate: args
                    .get(8)
                    .and_then(Value::as_number)
                    .filter(|n| *n >= 0.0 && n.is_finite())
                    .map_or(fallback.body_min_rate, |n| n as u64),
            };
            // `null`/absent ⇒ no limit, which is the default: the right
            // number follows from a deployment's descriptor budget, and a cap
            // guessed here would throttle real traffic silently.
            let max_connections = args
                .get(9)
                .and_then(Value::as_number)
                .filter(|n| *n >= 1.0 && n.is_finite())
                .map(|n| n as usize);
            // Also `null`/absent ⇒ no limit, and for a sharper reason: the count
            // is per address, so a deployment behind a proxy or a NAT would see
            // all of its traffic as one peer. Only the deployment knows.
            let max_connections_per_ip = args
                .get(10)
                .and_then(Value::as_number)
                .filter(|n| *n >= 1.0 && n.is_finite())
                .map(|n| n as usize);
            // `maxRequestBodySize` (D262), as a timeout reads: `null` for the
            // provider's default, `0` for no limit.
            let max_request_body_size = match args.get(11).and_then(Value::as_number) {
                None => Some(es_runtime_providers::DEFAULT_MAX_REQUEST_BODY_SIZE),
                Some(0.0) => None,
                Some(n) => Some(n as u64),
            };
            // `SO_REUSEPORT`: several processes sharing one listening port.
            // Ahead of the ALPN tail, which must stay last.
            let reuse_port = matches!(args.get(12), Some(Value::Bool(true)));
            // Client certificates (D201, D202): required, the CA they must
            // chain to, and the CRLs that revoke them.
            let request_cert = matches!(args.get(13), Some(Value::Bool(true)));
            let client_ca = arg_bytes(&args, 14).unwrap_or_default();
            let crl = arg_bytes(&args, 15).unwrap_or_default();
            let alpn: Vec<String> = args
                .iter()
                .skip(16)
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            Box::pin(async move {
                let tls = match (cert, key) {
                    (Some(cert), Some(key)) if !cert.is_empty() && !key.is_empty() => {
                        Some(HttpServerTls {
                            cert,
                            key,
                            // The server speaks both versions, so it offers
                            // both, h2 first — ALPN order is the server's
                            // preference. A guest that wants one of them only
                            // says so with an explicit `alpn`.
                            alpn: if alpn.is_empty() {
                                vec!["h2".to_string(), "http/1.1".to_string()]
                            } else {
                                alpn
                            },
                            request_cert,
                            client_ca,
                            crl,
                        })
                    }
                    _ => None,
                };
                let options = HttpServeOptions {
                    host,
                    port,
                    tls,
                    timeouts,
                    max_connections,
                    max_connections_per_ip,
                    max_request_body_size,
                    reuse_port,
                };
                let (id, info) = require(&h)?.serve(options).await.map_err(map_err)?;
                Ok(server_value(owned.own(id), &info))
            })
        })
        .requires(Capability::NetListen),
    )?;

    // How many already-queued requests one `http_next_request` crossing may
    // drain. Amortizes the op dispatch + promise resolution + microtask
    // checkpoint over a batch; bounded so responses still flush promptly.
    const MAX_BATCH: usize = 64;

    let h = http.clone();
    let bodies_for_next = req_bodies.clone();
    let heads_for_next = req_heads.clone();
    let owned_servers = servers.clone();
    let owned_requests = requests.clone();
    engine.register_op(OpDecl::typed_async("http_next_request", move |id: u64| {
        let h = h.clone();
        let bodies = bodies_for_next.clone();
        let heads = heads_for_next.clone();
        let owned_servers = owned_servers.clone();
        let owned_requests = owned_requests.clone();
        async move {
            let id = owned_servers.check(id)?;
            let reqs = require(&h)?
                .next_requests(id, MAX_BATCH)
                .await
                .map_err(map_err)?;
            if reqs.is_empty() {
                return Ok(Value::Null); // server closed
            }
            // A flat array to avoid recursive v8::Array allocations.
            // Format: [requestId, method, url, hasBody, ...] — what routing
            // needs. The rest stays in `heads` until it is read (D216).
            let mut flat = Vec::with_capacity(reqs.len() * 4);
            let mut heads = heads.borrow_mut();
            for (rid, req) in reqs {
                let has_body = !req.body.is_empty();
                if has_body {
                    bodies.borrow_mut().insert(rid, into_stream(req.body));
                }
                heads.insert(
                    rid,
                    RequestHead {
                        headers: Some(req.headers),
                        remote_address: req.remote_address,
                        remote_port: req.remote_port,
                        peer_certificate: req.peer_certificate,
                        tls: req.tls,
                    },
                );
                flat.push(Value::Number(owned_requests.own(rid) as f64));
                flat.push(Value::String(req.method));
                flat.push(Value::String(req.url));
                flat.push(Value::Bool(has_body));
            }
            Ok(Value::Array(flat))
        }
    }))?;

    // ---- http_request_headers / http_request_peer (sync, D216) ---------------
    // The headers as a flat [name, value, …] list. Handed over once and moved,
    // not copied: the prelude keeps what it was given, so it never asks twice.
    let heads = req_heads.clone();
    let owned = requests.clone();
    engine.register_op(OpDecl::typed("http_request_headers", move |rid: u64| {
        let rid = owned.check(rid)?;
        let mut heads = heads.borrow_mut();
        let headers = heads
            .get_mut(&rid)
            .ok_or_else(|| OpError::type_error(HEAD_RELEASED))?
            .headers
            .take()
            .ok_or_else(|| OpError::type_error("request headers were already read"))?;
        let pairs = headers.into_pairs();
        let mut flat = Vec::with_capacity(pairs.len() * 2);
        for (name, value) in pairs {
            let (name, value) = host_header(name, value)?;
            flat.push(Value::String(name));
            flat.push(Value::String(value));
        }
        Ok(Value::Array(flat))
    }))?;
    // [host, port, certificate | null]. An empty host means the provider has no
    // peer to report, which the prelude turns into a null `remoteAddr` rather
    // than an address-shaped object full of blanks.
    let heads = req_heads.clone();
    let owned = requests.clone();
    engine.register_op(OpDecl::typed("http_request_peer", move |rid: u64| {
        let rid = owned.check(rid)?;
        let heads = heads.borrow();
        let head = heads
            .get(&rid)
            .ok_or_else(|| OpError::type_error(HEAD_RELEASED))?;
        Ok(Value::Array(vec![
            Value::String(head.remote_address.clone()),
            Value::Number(f64::from(head.remote_port)),
            // The verified client certificate (D201), or null.
            head.peer_certificate
                .as_deref()
                .map_or(Value::Null, crate::net_ops::peer_certificate_value),
        ]))
    }))?;

    // The connection's TLS as span attributes (D281): a flat
    // `[key, value, …]`, empty over cleartext. Asked for only by a request
    // span that is recording, so a program without telemetry never calls it.
    // Named `diagnostics_*` so it is not itself recorded: it exists only
    // because something is watching.
    let heads = req_heads.clone();
    let owned = requests.clone();
    engine.register_op(OpDecl::typed(
        "diagnostics_http_request_tls",
        move |rid: u64| {
            let rid = owned.check(rid)?;
            let heads = heads.borrow();
            let head = heads
                .get(&rid)
                .ok_or_else(|| OpError::type_error(HEAD_RELEASED))?;
            let attributes = head
                .tls
                .as_deref()
                .map(es_runtime_providers::TlsFacts::span_attributes)
                .unwrap_or_default();
            let mut flat = Vec::with_capacity(attributes.len() * 2);
            for (key, value) in attributes {
                flat.push(Value::String(key.to_string()));
                flat.push(Value::String(value));
            }
            Ok(Value::Array(flat))
        },
    ))?;

    let bodies_for_read = req_bodies.clone();
    let owned = requests.clone();
    engine.register_op(OpDecl::typed_async("http_body_read", move |rid: u64| {
        let bodies = bodies_for_read.clone();
        let owned = owned.clone();
        async move {
            let rid = owned.check(rid)?;
            // Take the stream out so no RefCell borrow is held across the await.
            let stream = bodies.borrow_mut().remove(&rid);
            let Some(mut stream) = stream else {
                return Ok(None); // unknown id, drained, or dropped
            };
            match stream.next().await {
                Some(Ok(chunk)) => {
                    bodies.borrow_mut().insert(rid, stream);
                    Ok(Some(chunk))
                }
                Some(Err(e)) => Err(OpError::new(e.exception_class(), e.exception_message())
                    .with_code_opt(e.code())),
                None => Ok(None), // end of stream; not reinserted
            }
        }
    }))?;

    // ---- http_response_body_new ---------------------------------------------
    {
        let resp_senders = resp_senders.clone();
        let resp_receivers = resp_receivers.clone();
        engine.register_op(
            OpDecl::typed("http_response_body_new", move || {
                let id = resp_id_gen.get();
                resp_id_gen.set(id + 1);
                let (tx, rx) = mpsc::channel::<BodyItem>(RESPONSE_BODY_BUFFER);
                resp_senders.borrow_mut().insert(id, tx);
                resp_receivers.borrow_mut().insert(id, rx);
                Ok(id as f64)
            })
            .requires(Capability::NetListen),
        )?;
    }

    // ---- http_respond ---------------------------------------------------------
    // Args: [requestId, status, body, bodyStreamId, trailers, name0, value0, …]
    // — `body` is the buffered payload (string/bytes, or null), `bodyStreamId`
    // the id from http_response_body_new (or null) whose receiver becomes the
    // stream. `trailers` is `null` for none, a flat `[name, value, …]` array for
    // trailers already in hand, or `true` for "they will arrive with the body's
    // close" — the streamed case, where their values depend on the body that has
    // not been produced yet.
    //
    // ---- http_respond_file ----------------------------------------------------
    // The same arguments, with `body` a path: `new Response(file(path))`. The
    // file is read here, host-side, and goes to the provider without ever
    // becoming a JS `ArrayBuffer` (D145). That is the point: a buffer handed to
    // JS lives until V8 collects it, and one that outlives a young-generation
    // collection — as a response body awaited across a read does — waits for a
    // full one, so a busy static server held hundreds of megabytes of dead
    // bodies. Reading a file is FileRead's to grant, so this op requires it at
    // dispatch, as `fs_read` does. A read that fails answers the request with
    // an empty 500 and rejects, so the guest reports the error — the contract a
    // thrown handler has.
    for file_body in [false, true] {
        let h = http.clone();
        let fs = fs.clone();
        let req_bodies = req_bodies.clone();
        let req_heads = req_heads.clone();
        let resp_receivers = resp_receivers.clone();
        let resp_rids = resp_rids.clone();
        let resp_trailers = resp_trailers.clone();
        let owned = requests.clone();
        let name = if file_body {
            "http_respond_file"
        } else {
            "http_respond"
        };
        let decl = OpDecl::r#async(name, move |args| {
            let h = h.clone();
            let fs = fs.clone();
            let resp_trailers_for_respond = resp_trailers.clone();
            let mut it = args.into_iter();
            let rid = it.next().and_then(|v| v.as_number()).unwrap_or(0.0) as u64;
            let status = it.next().and_then(|v| v.as_number()).unwrap_or(0.0) as u16;

            // Checked here, in the synchronous half, so a refused id never
            // reaches the registries below it. Given up further down rather than
            // in one step with the check: a *streamed* response may still be
            // echoing the request body, so the rid outlives the respond that
            // started it and is released with the body instead.
            let rid = match owned.check(rid) {
                Ok(rid) => rid,
                Err(e) => return Box::pin(std::future::ready(Err(e))),
            };
            // The response is handed over, so the head goes with it (D216),
            // streamed or not: a later first read is too late either way.
            req_heads.borrow_mut().remove(&rid);

            let (buffered, file_path) = match (file_body, it.next()) {
                (true, Some(Value::String(path))) => (None, Some(path)),
                (true, _) => (None, Some(String::new())),
                (false, Some(Value::String(s))) => (Some(s.into_bytes()), None),
                (false, Some(Value::Bytes(b))) => (Some(b), None),
                (false, Some(Value::Other(s))) => (Some(s.into_bytes()), None),
                (false, _) => (None, None),
            };
            let stream_id = it.next().and_then(|v| v.as_number()).map(|n| n as u64);
            let trailers_arg = it.next();

            let body = match (buffered, stream_id) {
                (_, Some(sid)) => match resp_receivers.borrow_mut().remove(&sid) {
                    Some(rx) => {
                        // The streamed response may still be echoing the request
                        // body; defer its cleanup to http_response_body_close.
                        resp_rids.borrow_mut().insert(sid, rid);
                        HttpServerBody::Stream(Box::pin(rx))
                    }
                    None => HttpServerBody::Empty, // id already consumed
                },
                (Some(bytes), None) => HttpServerBody::Bytes(bytes),
                (None, None) => HttpServerBody::Empty,
            };
            // A buffered response is fully materialized, so nothing can still be
            // reading the request body — drop it if the handler left it behind,
            // and with it the request itself.
            if stream_id.is_none() {
                req_bodies.borrow_mut().remove(&rid);
                owned.release(rid);
            }

            let mut headers = Vec::new();
            while let (Some(name_val), Some(value_val)) = (it.next(), it.next()) {
                if let (Value::String(name), Value::String(value)) = (name_val, value_val) {
                    headers.push((name, value));
                }
            }

            let trailers: Option<es_runtime_providers::BoxFuture<Trailers>> = match trailers_arg {
                // Already in hand: a buffered body, so the guest could await
                // them before responding.
                Some(Value::Array(items)) => {
                    let pairs = trailer_pairs(items);
                    Some(Box::pin(std::future::ready(pairs)))
                }
                // Promised: park a sender for `http_response_body_close`. If it
                // is dropped instead — the guest closed without trailers, or the
                // response was torn down — the receiver resolves to none, which
                // is exactly "no trailers".
                Some(Value::Bool(true)) => {
                    let (tx, rx) = futures_channel::oneshot::channel::<Trailers>();
                    if let Some(sid) = stream_id {
                        resp_trailers_for_respond.borrow_mut().insert(sid, tx);
                    }
                    Some(Box::pin(async move { rx.await.unwrap_or_default() }))
                }
                _ => None,
            };

            Box::pin(async move {
                let server = require(&h)?;
                let body = match file_path {
                    None => body,
                    Some(path) => match read_file_body(&fs, path).await {
                        Ok(bytes) => HttpServerBody::Bytes(bytes),
                        Err(e) => {
                            // The request was given up above; answer it rather
                            // than leave the client waiting, then report.
                            let failed = HttpServerResponse {
                                status: 500,
                                headers: Vec::new(),
                                body: HttpServerBody::Empty,
                                trailers: None,
                            };
                            let _ = server.respond(rid, failed).await;
                            return Err(e);
                        }
                    },
                };
                let response = HttpServerResponse {
                    status,
                    headers,
                    body,
                    trailers,
                };
                server.respond(rid, response).await.map_err(map_err)?;
                Ok(Value::Undefined)
            })
        });
        let decl = if file_body {
            decl.requires(Capability::FileRead)
        } else {
            decl
        };
        engine.register_op(decl)?;
    }

    // ---- http_response_body_push ---------------------------------------------
    {
        let resp_senders = resp_senders.clone();
        engine.register_op(OpDecl::typed_async(
            "http_response_body_push",
            move |id: u64, chunk: Vec<u8>| {
                let resp_senders = resp_senders.clone();
                // The chunk is the one copy of the JS view; it moves into the
                // response channel as it is.
                async move {
                    // Take the sender out so no borrow is held across the send
                    // await; the guest pump is sequential per id, so there is no
                    // contention.
                    let Some(mut tx) = resp_senders.borrow_mut().remove(&id) else {
                        return Ok(false); // unknown/closed id
                    };
                    match tx.send(Ok(chunk)).await {
                        // Accepted (channel had room or the provider drained
                        // one): put the sender back for the next chunk.
                        Ok(()) => {
                            resp_senders.borrow_mut().insert(id, tx);
                            Ok(true)
                        }
                        // Receiver gone (client disconnected) — stop pumping.
                        Err(_) => Ok(false),
                    }
                }
            },
        ))?;
    }

    // ---- http_response_body_close --------------------------------------------
    // Args: [bodyStreamId, error?, trailers?] — `trailers` is a flat
    // `[name, value, …]` array when the guest promised them at respond time.
    {
        let resp_senders = resp_senders;
        let req_bodies = req_bodies;
        let resp_trailers_for_close = resp_trailers;
        let owned_requests_for_close = requests.clone();
        engine.register_op(OpDecl::typed_async(
            "http_response_body_close",
            move |id: u64, err: Option<String>, trailers: Option<Value>| {
                let resp_senders = resp_senders.clone();
                let req_bodies = req_bodies.clone();
                let resp_rids = resp_rids.clone();
                let owned_requests_for_close = owned_requests_for_close.clone();
                let resp_trailers = resp_trailers_for_close.clone();
                // Trailers the guest promised at `http_respond` time, now that the
                // body they describe has been produced.
                let trailers = match trailers {
                    Some(Value::Array(items)) => Some(trailer_pairs(items)),
                    _ => None,
                };
                async move {
                    // Deliver (or drop) the promised trailers before the body ends,
                    // so the provider's trailer future is already settled by the
                    // time it is polled. Dropping the sender means "none", which is
                    // what a close with no trailers should look like.
                    if let Some(tx) = resp_trailers.borrow_mut().remove(&id)
                        && let Some(trailers) = trailers
                    {
                        let _ = tx.send(trailers);
                    }
                    // The response is over — drop the request's body stream too, if
                    // the handler never finished (or started) draining it, and give
                    // up the request id, which `http_respond` held onto for exactly
                    // this moment.
                    if let Some(rid) = resp_rids.borrow_mut().remove(&id) {
                        req_bodies.borrow_mut().remove(&rid);
                        owned_requests_for_close.release(rid);
                    }
                    // Take the sender out (dropping the borrow before any await);
                    // letting it drop ends the response body cleanly at its next
                    // `None`.
                    let tx = resp_senders.borrow_mut().remove(&id);
                    if let (Some(mut tx), Some(err)) = (tx, err) {
                        // Surface a guest-side stream error to the provider as an
                        // aborting item; best-effort (the receiver may be gone).
                        let _ = tx.send(Err(ProviderError::Other(err))).await;
                    }
                    Ok(())
                }
            },
        ))?;
    }

    // ---- http_request_disconnected -------------------------------------------
    // Resolves `true` if request `requestId`'s client went away before its
    // response was handed over, `false` once the response was delivered. Backs
    // the handler's `request.signal`. It always settles, so awaiting it cannot
    // hold the driven loop open past the request it belongs to.
    {
        let h = http.clone();
        let owned = requests;
        engine.register_op(OpDecl::typed_async(
            "http_request_disconnected",
            move |rid: u64| {
                let h = h.clone();
                let owned = owned.clone();
                async move {
                    let rid = owned.check(rid)?;
                    Ok(require(&h)?.request_disconnected(rid).await)
                }
            },
        ))?;
    }

    // Checked, not released — see `net_ops`' note on `net_close_listener`: a
    // server id is low-cardinality, and keeping it lets a `next_request` that
    // races the stop end the way it always did.
    let owned = servers;
    // Replaces a TLS server's credentials for connections it accepts from now
    // on (D200). No capability: the server is already this agent's, and the
    // material is inline, as at bind.
    let h = http.clone();
    let owned_for_context = owned.clone();
    engine.register_op(OpDecl::sync("http_set_secure_context", move |args| {
        let id = owned_for_context.check(arg_u64(&args, 0))?;
        require(&h)?
            .set_secure_context(id, crate::net_ops::secure_context(&args, 1))
            .map_err(map_err)?;
        Ok(Value::Undefined)
    }))?;

    engine.register_op(OpDecl::r#async("http_close", move |args| {
        let h = http.clone();
        let owned = owned.clone();
        let id = arg_u64(&args, 0);
        Box::pin(async move {
            require(&h)?
                .close(owned.check(id)?)
                .await
                .map_err(map_err)?;
            Ok(Value::Undefined)
        })
    }))?;

    Ok(())
}

/// Widens a non-empty [`HttpServerBody`] into the one shape `http_body_read`
/// pulls from — buffered provider bytes become a one-chunk stream.
fn into_stream(body: HttpServerBody) -> ByteStream {
    match body {
        HttpServerBody::Stream(s) => s,
        HttpServerBody::Bytes(b) => Box::pin(futures_util::stream::iter([Ok(b)])),
        HttpServerBody::Empty => Box::pin(futures_util::stream::empty()),
    }
}

fn arg_str(args: &[Value], i: usize) -> String {
    args.get(i)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn arg_u16(args: &[Value], i: usize) -> u16 {
    args.get(i).and_then(Value::as_number).unwrap_or(0.0) as u16
}

/// Bytes at `i`, accepting either a typed array or a string (PEM is text, and
/// reading a cert file gives either shape depending on how the guest read it).
fn arg_bytes(args: &[Value], i: usize) -> Option<Vec<u8>> {
    match args.get(i) {
        Some(Value::Bytes(b)) => Some(b.clone()),
        Some(Value::String(s)) => Some(s.as_bytes().to_vec()),
        _ => None,
    }
}

/// One timeout from the prelude, in the three states the guest can express:
/// nothing said (`null`/absent) keeps `default`, `0` disables it, and a positive
/// number is that many milliseconds. The prelude has already rejected anything
/// that is not one of those, so a stray value here falls back rather than
/// failing a bind.
fn arg_timeout(
    args: &[Value],
    i: usize,
    default: Option<std::time::Duration>,
) -> Option<std::time::Duration> {
    match args.get(i).and_then(Value::as_number) {
        None => default,
        Some(ms) if ms <= 0.0 || !ms.is_finite() => None,
        Some(ms) => Some(std::time::Duration::from_millis(ms as u64)),
    }
}

/// One request header as the guest's `Headers` stores it: the name lowercased,
/// the value with surrounding HTTP whitespace removed. The prelude builds
/// `request.headers` from these without validating them again (D216), so this
/// is where the Fetch rules are enforced — whatever the provider was. A pair
/// that breaks them is refused as `Headers` itself would refuse it.
fn host_header(mut name: String, value: String) -> std::result::Result<(String, String), OpError> {
    let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    if name.is_empty() || !name.bytes().all(token) {
        return Err(OpError::type_error(format!(
            "Invalid header name: \"{name}\""
        )));
    }
    name.make_ascii_lowercase();
    let trimmed = value.trim_matches(['\t', '\n', '\r', ' ']);
    if trimmed.bytes().any(|b| matches!(b, b'\0' | b'\n' | b'\r')) {
        return Err(OpError::type_error(
            "Invalid header value: contains NUL, CR or LF",
        ));
    }
    let value = if trimmed.len() == value.len() {
        value
    } else {
        trimmed.to_string()
    };
    Ok((name, value))
}

fn arg_u64(args: &[Value], i: usize) -> u64 {
    args.get(i).and_then(Value::as_number).unwrap_or(0.0) as u64
}

/// A `http_respond_file` body: the whole file, read through the jailed
/// [`FileSystem`] provider exactly as `fs_read` reads it.
async fn read_file_body(
    fs: &Option<Arc<dyn FileSystem>>,
    path: String,
) -> std::result::Result<Vec<u8>, OpError> {
    let fs = fs.clone().ok_or_else(|| {
        OpError::new(
            ExceptionClass::Error,
            "filesystem is unavailable (no FileSystem provider configured)",
        )
        .with_code(ErrorCode::ProviderUnavailable)
    })?;
    fs.read(path).await.map_err(map_err)
}

fn require(
    http: &Option<Arc<dyn HttpServerProvider>>,
) -> std::result::Result<Arc<dyn HttpServerProvider>, OpError> {
    http.clone().ok_or_else(|| {
        OpError::new(
            ExceptionClass::Error,
            "HTTP serving is unavailable (no HttpServerProvider configured)",
        )
        .with_code(ErrorCode::ProviderUnavailable)
    })
}

fn map_err(e: ProviderError) -> OpError {
    OpError::new(e.exception_class(), e.exception_message()).with_code_opt(e.code())
}

fn server_value(id: u64, info: &SocketInfo) -> Value {
    Value::Object(vec![
        ("id".to_string(), Value::Number(id as f64)),
        (
            "localAddress".to_string(),
            Value::String(info.local_address.clone()),
        ),
        (
            "localPort".to_string(),
            Value::Number(info.local_port as f64),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::host_header;

    #[test]
    fn a_host_header_is_stored_as_headers_would_store_it() {
        assert_eq!(
            host_header("X-Probe".into(), " \tv a l \t".into()).unwrap(),
            ("x-probe".to_string(), "v a l".to_string())
        );
        assert_eq!(
            host_header("host".into(), "a.test".into()).unwrap(),
            ("host".to_string(), "a.test".to_string())
        );
    }

    #[test]
    fn a_host_header_headers_would_refuse_is_refused() {
        for name in ["", "bad name", "bad:name", "bad\nname", "é"] {
            assert!(host_header(name.into(), "v".into()).is_err(), "{name:?}");
        }
        for value in ["a\nb", "a\rb", "a\0b"] {
            assert!(host_header("x".into(), value.into()).is_err(), "{value:?}");
        }
    }
}
