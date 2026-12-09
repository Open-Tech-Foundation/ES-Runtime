# Conformance results

A curated in-repo conformance suite for the **implemented** WinterTC / Minimum
Common Web API surface. Each `conformance/*.js` file is a set of spec-behaviour
assertions run by the `conformance_suite_passes` test (in `crates/runtime`),
which is part of `cargo test` and therefore a CI gate. The recorded count below
is enforced as a non-regression floor (`BASELINE` in that test).

This is **not** the full Web Platform Tests harness (no `testharness.js`); it is
a focused, gateable suite over the surface we actually ship, and it is meant to
**trend up** as coverage and the implemented surface grow.

## Snapshot

| | |
| --- | --- |
| Assertions passing | **443 / 443** (100%) |
| Known deviations (`todo`) | **0** |
| Files | 25 |
| Last updated | 2026-12-09 |

A file states spec behaviour two ways. `test(...)` is behaviour the runtime
**has** — it is counted above and gated as a non-regression floor. `todo(...)`
is behaviour the spec requires that the runtime **does not have yet**: it is
tallied separately and does not fail the build, but a `todo` that starts passing
*does* fail it, so a fix cannot land without being promoted to `test`. That makes
every known deviation an executable, self-retiring entry rather than prose.

### Coverage by file

| File | Area (SPEC §) | Passing | Deviations |
| --- | --- | --- | --- |
| `encoding.js` | TextEncoder/TextDecoder, all encodings §2.3 | 27 | — |
| `base64.js` | atob/btoa §2.3 | 6 | — |
| `console.js` | console method set §2.2 | 3 | — |
| `url.js` | URL/URLSearchParams §2.4 | 19 | — |
| `urlpattern.js` | URLPattern §2.4 | 18 | — |
| `structured-clone.js` | structuredClone §2.1 | 25 | — |
| `events.js` | Event/EventTarget, ErrorEvent, global failure events §2.7 | 27 | — |
| `abort.js` | AbortController/Signal §2.6 | 8 | — |
| `crypto.js` | crypto/subtle, key wrapping, secure curves, ML-KEM/ML-DSA, hybrid KEMs, `getPublicKey`, `SubtleCrypto.supports` §2.10 | 41 | — |
| `streams.js` | Readable/Writable/Transform + byte/BYOB §2.8 | 26 | — |
| `performance.js` | performance, User Timing §2.11/§2.1 | 11 | — |
| `exceptions.js` | DOMException / error classes §2.1 | 4 | — |
| `navigator.js` | navigator.userAgent §2.1 | 5 | — |
| `timers.js` | setTimeout/setInterval §2.5 | 3 | — |
| `blob.js` | Blob/File/FormData, object URLs §2.9 | 19 | — |
| `channel.js` | MessageChannel/MessagePort/BroadcastChannel | 16 | — |
| `fetch.js` | Headers/Request/Response object surface | 46 | — |
| `webidl.js` | Interface shape: branding, arity, iterators | 31 | — |
| `wasm.js` | WebAssembly JS API | 18 | — |
| `protobuf.js` | `runtime:serialization` Protobuf | 11 | — |
| `serialization_edge.js` | `runtime:serialization` edge cases | 11 | — |
| `serialization.js` | `runtime:serialization` YAML/XML/TOML/CSV/MessagePack/CBOR | 40 | — |
| `jsonl_test.js` | JSONL streams over `runtime:fs` | 1 | — |
| `workers.js` | `Worker`: the constructor's contract and its surface | 14 | — |
| `durable-workers.js` | `runtime:workers`: what a durable worker refuses before it opens a database | 13 | — |

The per-file counts are what `conformance_suite_passes` prints
(`cargo test -p es-runtime --lib conformance_suite_passes -- --nocapture`).

### Known deviations

**None.** Every `todo` recorded by the audit that opened this suite has been
fixed and promoted to `test`. The themes it found were: missing
`Symbol.toStringTag` branding, internal members on public prototypes, absent
argument validation, missing interface members, and outright wrong behaviour —
see the `[Unreleased]` section of [CHANGELOG.md](../../../CHANGELOG.md) for what
each turned out to be.

Some fixes are gated by Rust tests rather than here, because they need a driven
event loop, host I/O, or an outcome this suite cannot survive: `fetch` honouring
`AbortSignal` (tested against a transport that never responds, asserting the
in-flight request future is dropped), `setTimeout`/`setInterval` forwarding their
trailing arguments, and `rejectionhandled` — which requires *leaving* a rejection
unclaimed, and an unclaimed rejection fails the `esrun` runner this suite also
runs under.

`todo(...)` remains available and is the right way to record the next deviation
found: it states what the spec requires, is tallied separately so it does not
fail the build, and fails the build the moment it starts passing — so a fix
cannot land without being promoted and locked in.

### Web Platform Tests

`URLPattern` is additionally checked against the **official WPT suite**, vendored
under [`crates/runtime/wpt/urlpattern/`](../wpt/urlpattern/) — 369 cases, all
passing. It is run on demand rather than from `cargo test`:

```
./target/debug/esrun crates/runtime/wpt/urlpattern/run.js
```

A standard WPT subset is post-1.0 (SPEC §7), so that suite is a reference check
and `conformance/urlpattern.js` remains the gated signal.

### Running the suite

Two runners drive the same files against the same `harness.js`, so they cannot
drift apart:

```
cargo test -p es-runtime conformance_suite_passes   # the gate
./target/debug/esrun crates/runtime/conformance/run.js
```

The **gate** is the `cargo test` one: it is part of `cargo test --workspace` and
enforces the count above as a floor. The `esrun` runner is the second opinion —
the same assertions over a real event loop, a real filesystem and the real CLI,
so anything whose behaviour depends on being driven for real is exercised the
way a user's program would exercise it. It exits non-zero on any failure.

Every file is counted by both. Until 2026-07-29 four of them (`protobuf.js`,
`serialization.js`, `serialization_edge.js`, `jsonl_test.js`) contributed **0**:
each opens with `await import("runtime:serialization")`, which the engine raises
as a pending *dynamic import* — host work resolved in the runtime's async step,
not a microtask — so ticking alone never settled them. The gate gave up after a
fixed tick count and read the tallies anyway, which made those assertions
silently uncounted rather than failing. The gate now drives dynamic imports and
panics if the queue does not settle, and it supplies an in-memory `FileSystem`
so the `runtime:fs` pipeline in `jsonl_test.js` runs without touching a disk.

## Not yet covered

Deferred surface (tracked in SPEC §7) is deliberately untested here. The pure-JS
pending items are: AES-CTR
counter widths other than 32/64/128 bits (§2.10). Surface that needs host I/O — streaming `fetch` request bodies, the
WebSocket and `node_modules` edges — is covered (where covered at all) by the
Rust integration tests; `fetch` itself is exercised there too (it needs a mock
transport, not available in this pure-JS harness). Adding assertions here as
features land is how the pass count grows.

`wasm.js` asserts the synchronous WebAssembly API plus the streaming paths that
reject before reaching V8. The *resolving* async paths (`compile`, `instantiate`,
`compileStreaming`, `instantiateStreaming`) settle only once V8's foreground task
queue is pumped, and are covered by the `async_wasm_compile_*` Rust tests and by
the `esrun` runner.
