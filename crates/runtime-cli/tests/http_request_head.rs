//! A served request's headers and peer stay in the host until the guest reads
//! them or the response is sent (DECISIONS D216), through the real binary.

use std::process::{Command, Output};

mod common;

fn esrun(code: &str) -> Output {
    Command::new(common::esrun_bin())
        .args(["--allow-listen", "--allow-net", &format!("-e={code}")])
        .output()
        .expect("spawn esrun")
}

fn lines(out: &Output) -> Vec<String> {
    assert!(
        out.status.success(),
        "esrun failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

/// A handler that reads its headers and peer, then answers, can read them again
/// afterwards — from a continuation that outlives the response.
#[test]
fn what_a_handler_read_stays_readable_after_the_response() {
    let out = esrun(
        "import { serve } from 'runtime:http'; \
         let later; \
         const server = serve({ hostname: '127.0.0.1', port: 0 }, (req, info) => { \
           const now = `${req.headers.get('x-probe')} ${info.remoteAddr.hostname}`; \
           later = new Promise((r) => setTimeout(() => \
             r(`${req.headers.get('x-probe')} ${info.remoteAddr.hostname} ${info.peerCertificate}`), 20)); \
           return new Response(now); \
         }); \
         const { port } = await server.addr; \
         const res = await fetch(`http://127.0.0.1:${port}/`, { headers: { 'x-probe': 'p1' } }); \
         console.log(await res.text()); \
         console.log(await later); \
         await server.stop();",
    );
    assert_eq!(lines(&out), ["p1 127.0.0.1", "p1 127.0.0.1 null"]);
}

/// A first read after the response was sent throws, naming why, instead of
/// answering with nothing.
#[test]
fn a_first_read_after_the_response_is_a_type_error() {
    let out = esrun(
        "import { serve } from 'runtime:http'; \
         let later; \
         const attempt = (f) => { try { f(); return 'read'; } catch (e) { return `${e.name}: ${e.message}`; } }; \
         const server = serve({ hostname: '127.0.0.1', port: 0 }, (req, info) => { \
           later = new Promise((r) => setTimeout(() => r([ \
             attempt(() => req.headers.get('x-probe')), \
             attempt(() => info.remoteAddr), \
             attempt(() => req.headers), \
           ]), 20)); \
           return new Response('ok'); \
         }); \
         const { port } = await server.addr; \
         await (await fetch(`http://127.0.0.1:${port}/`, { headers: { 'x-probe': 'p1' } })).text(); \
         for (const line of await later) console.log(line); \
         await server.stop();",
    );
    let got = lines(&out);
    assert_eq!(got.len(), 3, "{got:?}");
    for line in &got {
        assert_eq!(
            line,
            "TypeError: request headers and peer are released once the response is sent; \
             read them before the handler returns"
        );
    }
}

/// The head ops take a request id, and an id is not authority (D50). Guest
/// code cannot call them directly (D253); the ownership check behind them is
/// held in-process (`runtime` crate,
/// `every_handle_op_refuses_an_id_this_agent_did_not_mint`).
#[test]
fn the_head_ops_are_not_reachable_from_guest_code() {
    let out = esrun("console.log(typeof globalThis.__ops);");
    assert_eq!(lines(&out), ["undefined"]);
}

/// Every header arrives, in order, with repeats kept — the conversion moved,
/// its result did not.
#[test]
fn headers_read_on_demand_are_complete_and_in_order() {
    let out = esrun(
        "import { serve } from 'runtime:http'; \
         const server = serve({ hostname: '127.0.0.1', port: 0 }, (req) => \
           new Response(JSON.stringify([req.headers.get('x-a'), req.headers.get('x-b'), \
             [...req.headers].filter(([n]) => n.startsWith('x-')).length]))); \
         const { port } = await server.addr; \
         const headers = new Headers([['x-a', '1'], ['x-b', '2'], ['x-a', '3']]); \
         console.log(await (await fetch(`http://127.0.0.1:${port}/`, { headers })).text()); \
         await server.stop();",
    );
    assert_eq!(lines(&out), [r#"["1, 3","2",2]"#]);
}

/// The connection info serializes with both fields, as the plain object it
/// replaced did.
#[test]
fn connection_info_serializes_with_both_fields() {
    let out = esrun(
        "import { serve } from 'runtime:http'; \
         const server = serve({ hostname: '127.0.0.1', port: 0 }, (req, info) => \
           new Response(JSON.stringify(info))); \
         const { port } = await server.addr; \
         const seen = JSON.parse(await (await fetch(`http://127.0.0.1:${port}/`)).text()); \
         console.log(Object.keys(seen).join(','), seen.remoteAddr.transport, seen.peerCertificate); \
         await server.stop();",
    );
    assert_eq!(lines(&out), ["remoteAddr,peerCertificate tcp null"]);
}

/// Headers built from the host's pairs are ordinary `Headers`: looked up in any
/// case, iterated sorted with repeats combined, and changeable.
#[test]
fn host_built_headers_behave_as_headers() {
    let out = esrun(
        "import { serve } from 'runtime:http'; \
         const server = serve({ hostname: '127.0.0.1', port: 0 }, (req) => { \
           const h = req.headers; \
           const before = [...h].filter(([n]) => n.startsWith('x-')).map(([n, v]) => `${n}=${v}`).join(';'); \
           h.set('x-b', 'changed'); h.delete('x-c'); h.append('x-d', 'new'); \
           return new Response([before, h.get('X-A'), h.get('x-b'), h.has('x-c'), h.get('x-d'), h instanceof Headers].join('|')); \
         }); \
         const { port } = await server.addr; \
         const headers = new Headers([['x-c', '3'], ['x-a', ' 1 '], ['x-b', '2'], ['x-a', '4']]); \
         console.log(await (await fetch(`http://127.0.0.1:${port}/`, { headers })).text()); \
         await server.stop();",
    );
    assert_eq!(
        lines(&out),
        ["x-a=1, 4;x-b=2;x-c=3|1, 4|changed|false|new|true"]
    );
}

/// `req.url` is a parsed URL, as the Fetch standard has it: a request line with
/// dot segments arrives resolved, so a check against `req.url` and a router on
/// `new URL(req.url).pathname` see the same resource. Sent raw over
/// `runtime:net`, since `fetch` would resolve them before sending.
#[test]
fn a_raw_target_with_dot_segments_arrives_as_the_url_it_names() {
    let out = esrun(
        "import { serve } from 'runtime:http'; \
         import { connect } from 'runtime:net'; \
         const seen = []; \
         const server = serve({ hostname: '127.0.0.1', port: 0 }, (req) => { \
           seen.push(`${req.url} ${req.url === new URL(req.url).href}`); \
           return new Response('ok'); \
         }); \
         const { port } = await server.addr; \
         for (const target of ['/public/../admin', '/public/%2e%2E/admin?q=1', '/a/./b']) { \
           const sock = connect({ hostname: '127.0.0.1', port }); \
           const w = sock.writable.getWriter(); \
           await w.write(new TextEncoder().encode( \
             `GET ${target} HTTP/1.1\\r\\nHost: H.test\\r\\nConnection: close\\r\\n\\r\\n`)); \
           await w.close(); \
           for await (const _ of sock.readable) {} \
         } \
         for (const line of seen) console.log(line); \
         await server.stop();",
    );
    assert_eq!(
        lines(&out),
        [
            "http://h.test/admin true",
            "http://h.test/admin?q=1 true",
            "http://h.test/a/b true",
        ]
    );
}

/// `maxRequestBodySize` (D262): a body that declares more is answered `413`
/// before the handler runs; one that streams past it fails the handler's read
/// with `ERR_BODY_TOO_LARGE`; a body within it is untouched; and the option is
/// validated where `serve()` is called.
#[test]
fn a_request_body_is_held_to_max_request_body_size() {
    let out = esrun(
        "import { serve } from 'runtime:http'; \
         let ran = 0; \
         const server = serve({ hostname: '127.0.0.1', port: 0, maxRequestBodySize: 1000 }, async (req) => { \
           ran++; \
           try { return new Response(`got ${(await req.arrayBuffer()).byteLength}`); } \
           catch (e) { return new Response(e.code, { status: 400 }); } \
         }); \
         const { port } = await server.addr; \
         const url = `http://127.0.0.1:${port}/`; \
         const declared = await fetch(url, { method: 'POST', body: new Uint8Array(2000) }); \
         console.log(declared.status, ran); \
         const streamed = new ReadableStream({ start(c) { for (let i = 0; i < 4; i++) c.enqueue(new Uint8Array(500)); c.close(); } }); \
         const chunked = await fetch(url, { method: 'POST', body: streamed, duplex: 'half' }); \
         console.log(chunked.status, await chunked.text()); \
         const small = await fetch(url, { method: 'POST', body: 'hello' }); \
         console.log(small.status, await small.text()); \
         for (const bad of [0, 1.5, '10']) { \
           try { serve({ port: 0, maxRequestBodySize: bad }, () => new Response()); console.log('accepted', bad); } \
           catch (e) { console.log(e.name); } \
         } \
         await server.stop();",
    );
    assert_eq!(
        lines(&out),
        [
            "413 0",
            "400 ERR_BODY_TOO_LARGE",
            "200 got 5",
            "RangeError",
            "RangeError",
            "TypeError"
        ]
    );
}
