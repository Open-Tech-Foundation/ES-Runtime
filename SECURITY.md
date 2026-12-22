# Security

ES-Runtime is a security-hardened JavaScript runtime for the server. This
document records the project's security posture and any **known, accepted gaps**
that are tracked for revisit. Architectural guarantees are specified in
`docs/SPEC.md` §4 and the rationale in `docs/DECISIONS.md`. A full threat model,
attack-surface enumeration, and residual-risk register is in
[`docs/SECURITY-REVIEW.md`](docs/SECURITY-REVIEW.md).

## Reporting

Report suspected vulnerabilities privately, never in a public issue:
[open a private advisory on GitHub](https://github.com/Open-Tech-Foundation/ES-Runtime/security/advisories/new), or email
[security@opentechf.org](mailto:security@opentechf.org). Please include the affected version, a minimal reproduction, the impact,
and the runtime/platform details.

## Runtime safety status

The resource-limit / FFI-safety spine (SPEC.md §4) is in place as of Phase 9:

- **Heap limit** — a near-limit guard terminates execution before the host OOMs.
- **Execution watchdog** — a thread-safe `InterruptHandle` terminates a runaway
  script; it surfaces as `Error::Terminated`, never a hang (`esrun --timeout`).
- **Stack guard** — V8-native; deep recursion is a catchable `RangeError`.
- **Bounded pending-ops** — adversarial JS can't pile up unbounded host work.
- **Panic containment** — op/timer/reject callbacks are `catch_unwind`-wrapped,
  so a host panic is a JS exception, not an unwind across the FFI (assumes
  `panic = "unwind"`).
- **Deny-by-default capabilities**; deterministic providers for reproducibility.

**Checked in CI:** `cargo-fuzz` over the parsers that read untrusted bytes —
one target each in `fuzz/fuzz_targets/`: the HTTP/1.1 and HTTP/2 framing and
HPACK, WebSocket frames, DNS, URL and URLPattern, `TextDecoder`, JSON, YAML,
XML, CSV, CBOR, BSON, compression, archives, images, PDF and DER key import —
seeded from the committed corpus in `fuzz/seeds/`; Miri over
the crates that do not link V8; the conformance suite; and the supply-chain
gates below. Guest tampering with
intrinsics cannot reach a capability (see
[Intrinsic integrity](#intrinsic-integrity-prototype-pollution--global-tampering)).

**Not yet done:** ASAN over the V8 FFI boundary (Miri cannot execute V8) and an
external security review. **Until those land, do not run hostile/untrusted code
in production** with `esrun`, sandboxed or not.

## Granting an `esrun` run (`--allow-<name>` / `--allow-all`)

**`esrun` grants nothing by default** (DECISIONS D65). A run reaches what the
command line that started it named, and nothing else. There are exactly two
modes, which **cannot be combined**:

```sh
esrun --allow-imports --allow-net app.js    # nothing, plus these
esrun --allow-all --deny-run app.js         # everything, minus these
```

| Mode | Baseline | Direction |
|---|---|---|
| `--allow-<name>` | nothing granted (**the default**) | additive only |
| `--allow-all --deny-<name>` | everything granted | subtractive only |

`--deny-<name>` requires `--allow-all`: with nothing granted there is nothing for
it to take away. Because neither mode mixes directions, **no flag ever overrides
another** — a reader goes top to bottom and the list is the answer.

`--deny-all` is accepted and restates the default. It is worth writing on a
deploy line: a reader should not have to know which way a binary defaults to
know what a service was granted. (`esdev`, the development binary, defaults the
other way — everything granted — and there `--allow-all` is the no-op.)

The names are `read`, `write`, `imports`, `net`, `listen`, `env`, `run`,
`signals`, `workers`, `diagnostics` and `diagnostics-detail` — the same words the
`runtime:process` `permissions` API and the denial message use.
`diagnostics-detail` implies `diagnostics` and adds span attributes — paths,
URLs, SQL text — so it is a grant over the program's data, not only its timings. A denied operation throws `NotAllowedError`
(`ERR_CAPABILITY_DENIED`) **before** the effect, never a partial one.

The parser is strict on purpose: a space-separated value, a permission
flag placed after the script, or an unknown name is an **error**. Each of those, ignored,
would leave a run wider than the command line claims.

Two things the default does *not* do, both deliberate:

- **It still runs the entry file.** That file is read by the CLI before a
  runtime exists, so it is outside the capability system — the user named it,
  and the flags govern what it may then do. Since the default denies `imports`,
  a run with no flags is a **single-file** run; add `--allow-imports` for an
  application with dependencies.
- **It does not revoke `Clock`/`Entropy`/`Timers`/`TaskSpawn`.** No op gates
  them; a denied script still computes, it just reaches nothing.

Reaching the right flag set is one command: `esdev --trace-permissions app.js`
runs the program and prints the `esrun` line that grants exactly what it used.

Importing a `runtime:` module always works, under any policy — the gate is the
op, not the import. A program can ask what it is allowed to do:

```js
import { permissions } from "runtime:process";
permissions.denied;          // ["read", "write", ...]
permissions.has("net");      // false
```

**`read`, `write`, `net`, `listen`, `env`, `run` and `signals` can be scoped to
a list.** The rest are all-or-nothing: `imports`, because what may be *loaded*
has its own mechanism (below); `workers`, because a worker's grant is set at the
spawn; and the two diagnostics grants.

```sh
esrun --allow-imports --allow-env=PORT,DATABASE_URL \
      --allow-net=db.internal:5432 --allow-listen=8080 \
      --allow-read=./data --allow-write=./out --allow-run=git \
      --allow-signals=SIGTERM server.js
```

- `--allow-net=<hosts>` refuses every other address, **on every redirect hop**
  as well as on the request the program wrote — the check that stops a
  compromised dependency exfiltrating over the app's own legitimate network
  access. Hosts are matched as written, before resolution, and exactly:
  `example.com` does not admit `api.example.com`, and there are no wildcards.
- `--allow-listen=<addresses>` refuses every other bind, before the port is
  claimed. A separate list from `net`: reaching out and being reachable are
  separate capabilities.
- `--allow-env=<names>` narrows the environment to those variables — every other
  one is *absent*, so a guest can neither read it nor learn its name.
- `--allow-run=<programs>` refuses to spawn anything else, and refuses to start
  at all if `--allow-write` reaches an allowed program or its directory (D277).
- `--allow-read=<paths>` / `--allow-write=<paths>` refuse every other path.
  Entries are resolved against the working directory and cover their subtree
  (an entry naming a file covers that file alone),
  and the check runs **after canonicalization**, so a symlink inside an allowed
  directory cannot name a file outside it. The two are separate lists, and both
  govern `runtime:fs` and `runtime:wasi` alike.
- `--allow-signals=<names>` refuses to watch anything else, and hides the rest
  from `signals()`. A watch suppresses the default action, so this is the
  privilege to decline to die on request, granted one signal at a time.

A refusal is `ERR_PERMISSION_DENIED` — a scoped denial, distinct from the
`ERR_CAPABILITY_DENIED` a missing capability raises. A scoped grant still
reports `permissions.has("net") === true`: the capability opens the door, the
list is what the provider withholds.

A value on a flag that could not enforce it would still be rejected rather than
ignored — the rule outlives the capabilities it was written for. The filesystem
**root jail** (D25) is always on regardless, for both paths: a path list narrows
it and never widens it, so an entry outside the project root is not a way out of
it.

## Dependencies (what a program is made of)

Which packages a program is made of is decided when it is built, not when it
runs (DECISIONS D193, D194). `esdev build` can hold every bundle to a
dependency policy that a project commits — approved packages, their versions,
and Go `h1:` hashes of their installed files — and fails the build on anything
else. A built bundle has its packages inlined, so at run time there is nothing
left to choose: deploy it **without `--allow-imports`** (esrun grants nothing by
default), and nothing but the file you named can run. Protect the artifact
itself with an image digest and a read-only filesystem.

esrun has no runtime import policy. A runtime check that names packages but
cannot pin what they contain would read as protection it does not give.

## Child processes (`Capability::Run`)

Spawning is the one grant that **ends the sandbox**, and it is treated as such
(DECISIONS D37):

- **`Run` is never implied** by another capability. A child process runs outside
  every confinement here — no capability check, no filesystem root jail, no
  execution watchdog reaches it. Granting `Run` to guest code is granting
  everything the host user can do. Withhold it from anything untrusted.
- **No shell.** `runtime:system` has no `exec`, no `shell: true`, and no
  template form. A command is a program plus an argv, so a guest-supplied
  argument reaches the child as data and can never become a second command. On
  Windows, `.bat`/`.cmd` files are refused rather than run through the command
  interpreter (CVE-2024-27980).
- **No inherited environment.** A child gets exactly the `env` it is passed.
  Inheriting is opt-in (`inheritEnv: true`) and **additionally requires `Env`**,
  so a runtime granted `Run` alone cannot launder the host's environment out
  through a child. A masked `Secret` is unwrapped only on its way into a child's
  environment, never into a log.
- **Policy belongs to the provider.** An embedder that must grant `Run` can
  still bound it: `SystemCommands::with_allowlist(["git", "ffmpeg"])` and
  `with_max_children(n)` are enforced in Rust, below the capability check.
- **No orphans.** Children still running when the runtime is torn down are
  killed, not reparented.

**Not covered:** killing a process *tree*. `kill()` signals the direct child
only, so a child that spawns its own children can leave grandchildren running.

## Workers (`Capability::Worker`)

A worker is a second agent: its own thread, its own V8 isolate, no shared heap.
Starting one is capability-gated, and everything it receives **narrows** from
the agent that started it (DECISIONS D48/D49):

- **A worker starts with nothing.** `new Worker(url)` grants no capability at
  all; each is named at the spawn — `{ permissions: ["net"] }` — and can never
  exceed what the spawning agent holds. `{ permissions: "inherit" }` asks for
  that agent's whole set and is still bounded by it. Nesting re-applies the rule
  at every level, so no chain of spawns widens the original grant. This is
  stricter than Deno, which clones the parent's permissions unmodified.
- **Two grants are needed to spawn at all**, not one: `workers`, and `imports`
  to read the worker's entry module. `--allow-workers` alone is refused. Node requires `--allow-fs-read` alongside `--allow-worker` for the
  same reason; Deno requires `--allow-read`.
- **The entry module is read under the parent's authority, before the worker
  exists**, and the capability set narrows to the worker's own before a line of
  it runs. That is safe for one specific reason: **instantiation runs no guest
  code**. Dynamic `import()` inside a worker is a different matter — it picks
  its specifier at runtime, so it reads *and executes* a file chosen while the
  worker runs, and needs `imports` granted at the spawn.
- **An unknown permission name throws** rather than being skipped. Dropping it
  fails closed, which is quiet in the worst way: the worker takes the degraded
  path forever and the denial surfaces far from the typo.
- **The environment is attenuated, not inherited.** `{ env: { … } }` passes
  precisely those variables and needs no `env` capability, because a parent can
  only pass values it could already read. Node's `SHARE_ENV` has no equivalent
  here: a shared, mutable environment is an undeclared side channel between
  agents, and `postMessage` is the declared one.
- **Memory is bounded per agent.** A worker inherits the heap ceiling of the
  agent that started it (`--max-heap=<mb>`, by default sized from the container
  limit or host memory) and `{ memory: 64 }` may only lower it. Reaching it ends
  that worker alone, reported to the parent as `ERR_WORKER_OUT_OF_MEMORY`.
- **`terminate()` is real.** It interrupts the isolate, so it stops a worker
  spinning in a synchronous loop or parked in `Atomics.wait`, and it takes that
  worker's own workers with it — a nested worker left running would be
  unreachable and would still hold the process open.
- **Process control is not delegated.** `onSignal` is refused inside a worker,
  and `exit()` there ends that worker without setting the process's exit code.

**Not covered:** CPU time per worker — the execution watchdog (`--timeout`) is
per process, not per agent. Message queues between agents are unbounded, so a
producer that outruns its worker grows memory; `worker.queued` is the signal to
pace against, and it is advisory. `SharedArrayBuffer` is genuinely shared
memory: two agents holding one are not isolated from each other's writes, which
is what makes `Atomics` work and what makes it a channel a capability check
cannot see.

## Environment files & secret masking

`.env` support (DECISIONS D30) is built so that **what the guest can read from
the environment is an explicit host decision**, and so that secret values resist
**accidental** disclosure:

- **No implicit disk reads.** A single `.env` file is loaded **only** via an
  explicit `esrun --env-file=<path>`. There is no auto-discovery of a `.env`
  in the working directory or project root — nothing on disk is read into the
  guest's environment unless you ask for it. This is a CLI/host feature; the
  embeddable library never loads env files and never mutates the real process
  environment (the file values are an in-memory overlay on `runtime:process`).
- **OS environment wins by default.** Loaded values fill only keys the OS does
  not already set, so a checked-in `.env` cannot silently clobber a production
  deployment's real configuration. `--env-override` opts into letting file
  values win.
- **Secret masking.** Env entries with a secret-bearing key (case-insensitive)
  — ending in `_KEY(S)`, `_TOKEN(S)`, `_SECRET(S)`, `_PASS`, `_PASSWORD(S)`, or
  containing `CREDENTIAL`/`AUTH` (as an underscore-delimited word) — are exposed
  by `runtime:process` as an opaque
  `Secret` that renders as `"[redacted]"` in `console` output, string coercion /
  template literals, and `JSON.stringify`. The real value is held in a
  module-private `WeakMap` and is obtainable only via the explicit
  `unmask(value)` helper. **Scope:** this defends against *accidental* leakage
  to logs and serialized output — it is **not** a barrier against hostile guest
  code, which can call `unmask` itself (the guest is already trusted with the
  value). Parser errors never include a variable's value.

## Hashing & passwords (`runtime:hashing`)

`runtime:hashing` (DECISIONS D57) carries **no capability**: hashing reads
nothing and reaches nothing, so what it tells a caller is a fact about data they
already hold. Three things about it are security-relevant.

- **A salt is randomness, and randomness has one source.** `password.hash()`
  draws its salt in JavaScript from `crypto.getRandomValues` — the host's
  `Entropy` provider, which no permission gates — like every other random byte
  here: no op helps itself to entropy, so a deterministic provider seeds all of
  it. `password.verify()` reads the salt from the stored string. Either works
  with nothing granted.
- **The parameters live in the stored hash, not in the configuration.**
  Verification reads the algorithm, cost and salt from the string it is given,
  so raising a default never invalidates existing hashes. `needsRehash()` is how
  they are replaced, at the one moment the plaintext is in hand.
- **bcrypt refuses what it would truncate.** bcrypt hashes at most 72 bytes
  including its own NUL, and most implementations silently ignore the rest —
  quietly making two different passwords the same password. Hashing past 71
  bytes is an error here. **Verification still truncates**, deliberately: a
  stored hash may have been written by one of those implementations, and
  verifying it must compute what *that* implementation computed.

`md5` and `sha1` are available for interop (S3 ETags, CRAM-MD5, legacy
protocols) and are broken for signatures; `xxhash*` and `crc32*` are checksums,
are not collision-resistant against an adversary, and are refused by `hmac`.
Password hashing runs on the calling thread and blocks it for the duration — a
public login endpoint wants a queue in front of it, since concurrent calls
compete for the same isolate.

## Intrinsic integrity (prototype pollution / global tampering)

**The security boundary is in Rust, not in JavaScript.** The op table and the
capability set live in the engine's `OpState`; every capability-gated op is
checked there before dispatch. Consequently, no amount of guest JS tampering —
polluting `Object`/`Array.prototype`, reassigning or deleting globals — can
grant a capability or dispatch an op the host did not register and gate.

**Guest code cannot reach the op table at all.** It is held on the global
object under a V8 private key, which no JavaScript can name, enumerate or reach
through a proxy. The prelude receives it as a function parameter, and the
`runtime:` modules import it from `runtime:internal/ops`, which only a module
the runtime compiled from its own source may import (D253). So a dependency
cannot replace an op the standard APIs call — making `crypto.randomUUID()`
predictable, or wrapping `runtime:hashing`'s HMAC to read its key — and cannot
call an op with arguments its API would never pass. Covered by tests
(`guest_code_cannot_reach_or_replace_the_op_table`,
`a_static_import_of_the_op_table_is_refused_too`,
`capability_gate_survives_js_tampering`, `op_dispatch_survives_prototype_pollution`).

As defense-in-depth on the JS surface, `harden.js` (the last prelude fragment)
locks the bindings of the globals the engine calls by name and freezes the
runtime's plain namespace objects (`console`; `crypto`/`performance` are frozen
at definition).

**Deliberately deferred — SES-style primordial hardening.** Freezing the JS
primordials (`Object.prototype`, `Array.prototype`, …) would protect the
*prelude's own* correctness against pollution, but it is an opinionated policy
with real guest-compatibility cost, and it buys nothing against the threat this
runtime is built for: a guest that pollutes primordials can break the
*prelude's* JS behaviour **for itself**, and still cannot escalate privilege
past the Rust boundary, because the capability check is on the op and not in
JavaScript. Revisit if a use case appears where guests in one realm must be
protected from each other.

## Supply-chain gates

Every change must pass `cargo deny check` and `cargo audit` in CI (`docs/SPEC.md`
§5). Advisory exceptions are never silenced globally: each is listed explicitly,
with a rationale, in **both** `deny.toml` and `.cargo/audit.toml`, and is
revisited rather than forgotten.

## Known accepted gaps (revisit list)

### RSA timing sidechannel — RUSTSEC-2023-0071 ("Marvin Attack")

- **Status (2026-11-03): fixed upstream, adopted (DECISIONS D203).** `rsa`
  0.10 does its private-key arithmetic in constant time, blinds
  signing and decryption, and uses implicit rejection for PKCS#1 v1.5
  decryption; the runtime uses the stable 0.10.0 and passes the injected `Entropy` provider to
  every private-key operation. The advisory still lists every version as
  affected, so `deny.toml` and `.cargo/audit.toml` keep their exception until
  RustSec records a patched range. The history below is kept for the record.

- **What.** `crypto.subtle` RSA (RSASSA-PKCS1-v1_5, RSA-PSS, RSA-OAEP) is backed
  by the RustCrypto `rsa` crate (`docs/DECISIONS.md` D9). That crate carries
  RUSTSEC-2023-0071, a medium-severity (5.9) timing sidechannel in RSA
  private-key operations. At the time no fixed upgrade existed — the issue was
  architectural in RustCrypto's RSA and had been open since 2023.
- **Why accepted (maintainer, 2026-06-12).** RSA private-key operations run
  **host-side**; a sandboxed guest does not get a high-resolution local timing
  oracle against them, which lowers practical exploitability. The alternatives
  were weighed and each costs more than it buys for this project:
  - **aws-lc-rs** (constant-time) draws randomness from its own internal OS
    CSPRNG with no hook for the injected `Entropy` provider — breaking the
    runtime's "no ambient authority / all I/O injected" thesis for RSA — and
    adds a C/assembly crypto backend to the otherwise pure-Rust `runtime` crate.
  - **openssl-rs** adds a system OpenSSL dependency, regressing the portable,
    self-contained build goal (SPEC §1, D2).
- **Mitigations in place.** All RSA randomness (key generation, PSS salt,
  PKCS#1 v1.5 blinding, OAEP padding) is routed through the injected `Entropy`
  provider — never ambient `OsRng` — preserving determinism under seeded
  providers. Like the rest of `crypto.subtle`, RSA needs no capability: it
  computes over keys the program already holds and reaches nothing.
- **Revisit when.** RustCrypto ships a constant-time RSA, or the
  `elliptic-curve` 0.14 / `digest` 0.11 generation reshapes the stack such that
  a vetted, constant-time, provider-routable backend becomes available.

### Filesystem jail is path-based on Windows

- **What.** The root jail is descriptor-anchored (DECISIONS D83): a resolved
  path is pinned to the directory it resolved in, and every file operation acts
  relative to that descriptor, so a directory swapped for a symlink between the
  check and the use cannot redirect it. That anchoring is **Unix-only**.
  `default-providers` is `#![forbid(unsafe_code)]`, and the Windows equivalent —
  `NtCreateFile` with `RootDirectory` in its `OBJECT_ATTRIBUTES` — is exposed by
  neither `std` nor `rustix` (D83). On Windows the jail therefore keeps the
  older check-then-use behaviour, and the race the descriptor closes on Unix is
  live there: a `runtime:fs`, `runtime:wasi` or `runtime:db` operation can be
  raced against a directory swap and read or write outside the project root.
- **Reproduced (2026-10-16).** On the Windows build
  (`x86_64-pc-windows-msvc`, run under the project's `winrun`), a `runtime:db`
  connect loop ran while a `Worker` flipped a directory between a real directory
  and a symlink pointing outside the root. The run created `app.db` and
  `app.db-wal` in the outside directory; the identical loop with no swap left it
  empty.
- **Why accepted.** Raising it is an architecture decision, not a local change:
  a raw `NtCreateFile` walk means relaxing the `default-providers` `unsafe` ban
  (D11/D83 keep `unsafe` in `engine` alone) or adding a crate that wraps it.
  Tracked under D83. Reach is bounded in practice by symlink creation: a Windows
  directory symlink needs Developer Mode or `SeCreateSymbolicLinkPrivilege`, so
  a guest's own `runtime:fs.symlink` normally fails there — but any actor that
  *can* create the link (a host process, an elevated child, or a machine with
  Developer Mode on) reaches the escape.
- **Mitigations.** Withhold `FileSystem` — `Write` in particular — from
  untrusted code on Windows rather than relying on the root jail alone; the jail
  still rejects any path that canonicalizes outside the root when no race is
  won. Unix and macOS deployments are unaffected.
- **Revisit when.** The Windows descriptor walk lands — in a scoped `unsafe`
  module, a small dedicated crate, or via a crate such as `cap-std` — and the
  Windows jail gets the anchored-open tests the Unix arm already has.

### `paste` unmaintained — RUSTSEC-2024-0436

Informational (unmaintained, not a vulnerability). Reaches us only transitively
through the `v8` crate; not a direct dependency and not removable without an
upstream v8 change. Revisit when v8 drops it.

### `chrono` unmaintained — RUSTSEC-2026-0543

Informational (unmaintained, not a vulnerability). Reaches us only transitively
through the embedded database (`turso_core` / `turso_ext`), which uses it for
SQL's date and time functions; the runtime's own code does not use it.
Revisit when turso moves off it.
