<div align="center">

# ES-Runtime

[Website](https://esrun.opentechf.org) | [Docs](https://esrun.opentechf.org/docs) | [API](https://esrun.opentechf.org/api)

*An [Open Tech Foundation](https://opentechf.org/) project*
</div>

> ### A secure, standards-based JavaScript runtime for the server. V8-based, WinterTC-compliant, deny-by-default.

> [!WARNING]
> **Alpha.** The `runtime:` modules and the command lines of `esrun` and `esdev`
> may change between minor releases, and the runtime has not had an external
> security review: do not run untrusted code with it in production. See
> [SECURITY.md](SECURITY.md) for what is hardened and what is not, and
> [supported platforms](https://esrun.opentechf.org/docs/install#platforms) for
> what each release is tested on.


## Two binaries

- **`esrun`** — the server runtime. Runs your service and does nothing else: no
  inspector port, no watcher, no test runner, nothing that could weaken the
  capability model it exists to enforce. Deny-by-default.
- **`esdev`** — the development toolchain: TypeScript, bundling, tests, watch,
  a debugger. It runs your program on exactly `esrun`'s runtime, and is **not a
  deployment target**.

## Requirements

- **x86-64:** a processor with AVX2 (x86-64-v3) — Intel Core from 2013, AMD from
  2015 — or **ARM:** any 64-bit processor.
- **Linux:** glibc 2.39 or newer (Ubuntu 24.04, Debian 13).

Details, and what each release is tested on:
[Installation](https://esrun.opentechf.org/docs/install#requirements).

## Install

Prebuilt, checksum-verified binaries into `~/.es-runtime/bin` — **`esrun`**, the
server runtime, and **`esdev`**, the development toolchain.

Linux / macOS:

```sh
curl -fsSL https://esrun.opentechf.org/install.sh | bash

# Just one of them — a server or CI image has no use for esdev:
curl -fsSL https://esrun.opentechf.org/install.sh | bash -s -- --only=esrun
```

Windows (PowerShell):

```powershell
irm https://esrun.opentechf.org/install.ps1 | iex

# Just one of them (`irm | iex` cannot pass arguments):
$env:ES_RUNTIME_ONLY = 'esrun'; irm https://esrun.opentechf.org/install.ps1 | iex
```

Each binary is released under its own tag — `esrun@…`, `esdev@…` — and
pins independently with `ESRUN_VERSION` / `ESDEV_VERSION`. On a development
machine, `esdev upgrade` updates both in place; a server re-runs the installer
with the version it pins.

Or build from source — self-contained binaries, no extra files or asset
directory:

```sh
cargo build --release -p es-runtime-cli       # or the alias: cargo build-cli
cargo build --release -p es-runtime-dev-cli   # or: cargo build-dev
```

## Run JavaScript

Run JS files like `node`/`bun`:

```sh
esrun examples/hello.js
esrun --allow-imports examples/modules/main.mjs   # imports a sibling module
esrun -e='console.log(6 * 7)'
esrun --env-file=.env app.mjs     # load env vars from a .env file
esrun --allow-net app.mjs         # grant one capability at a time
esrun --allow-all app.mjs         # or grant everything (files stay in the root)
esrun --help
```

**Nothing is granted by default.** A run reaches what the command line that
started it named, and nothing else — so a program with no flags computes and
reaches nothing, including no module loader. Two modes widen it, and they cannot
be combined:

```sh
esrun --allow-imports --allow-net app.mjs         # nothing, plus these
esrun --allow-net=api.example.com app.mjs         # ...narrowed to a list
esrun --allow-all --deny-run app.mjs              # everything, minus these
```

Names: `read`, `write`, `imports`, `net`, `listen`, `env`, `run`, `signals`,
`workers`, `diagnostics`, `diagnostics-detail`. `--deny-<name>` requires
`--allow-all`. `read`, `write`, `net`, `listen`, `env`, `run` and `signals` also
take a comma-separated list that narrows the grant — paths, addresses, program
names, variable names, signal names. A missing capability throws
`NotAllowedError`; a target outside a narrowed grant or the project root is
refused with its own [error code](https://esrun.opentechf.org/api/errors).
Importing a `runtime:` module always works.

`esdev`, the development binary, is the opposite: it grants everything, so the
inner loop needs no flags. `esdev --trace-permissions app.mjs` prints the
`esrun` line that grants exactly what a run reached for.

Which packages a program is made of is decided when it is built: `esdev build`
can hold a bundle to a dependency policy, and a bundled program needs no
`--allow-imports`, so nothing but the bundle can load. See
[SECURITY.md](SECURITY.md).

## Security

ES-Runtime puts the security boundary in the native host: `esrun` is
deny-by-default, filesystem and module paths are root-jailed, workers receive
attenuated permissions, and remote modules are disabled. The development binary
is intentionally permissive; deploy built artifacts with `esrun` and grant only
what the service needs.

- Report suspected vulnerabilities privately, through a
  [private advisory](https://github.com/Open-Tech-Foundation/ES-Runtime/security/advisories/new) or
  [security@opentechf.org](mailto:security@opentechf.org), following
  [SECURITY.md](SECURITY.md).
- Read the [Security documentation](https://esrun.opentechf.org/docs/security)
  for the model, scope, hardening, and known limitations.
- Follow the [Securing the runtime guide](https://esrun.opentechf.org/docs/guides/securing-runtime)
  to derive a minimal deployment command.

## TypeScript

`esrun` doesn't execute TypeScript, but the `runtime:*` modules have editor types
on npm — [`@opentf/esrun-types`](https://www.npmjs.com/package/@opentf/esrun-types):

```sh
esdev --install-types   # adds the package and wires up tsconfig.json
```

See [esrun.opentechf.org/esdev/typescript](https://esrun.opentechf.org/esdev/typescript).

## Development

Build, test, and benchmark from source:

| Task | Command |
| --- | --- |
| Build everything (lib + CLI) | `cargo build-all` |
| Build just the `esrun` binary | `cargo build-cli` |
| Build the `esdev` binary (local development) | `cargo build-dev` |
| ...with the debugger (`--inspect`) | `ES_RUNTIME_INSPECTOR=1 cargo build-dev` |
| Run tests | `cargo test --workspace` |
| Lints + format check | `cargo clippy --workspace --all-targets -- -D warnings` · `cargo fmt --check` |
| Supply-chain gates | `cargo deny check` · `cargo audit` |
| Startup/throughput microbenchmark | `cargo run --release -p es-runtime-default-providers --example bench` |
| Cross-runtime benchmark | `bench/run.sh` (see [`bench/README.md`](bench/README.md)) |

## Reporting issues

Found a bug? [Open an issue](https://github.com/Open-Tech-Foundation/ES-Runtime/issues/new/choose)
with the output of `esrun --version` (or `esdev --version`), your OS, and the
smallest code that shows it. **Security vulnerabilities go to a
[private advisory](https://github.com/Open-Tech-Foundation/ES-Runtime/security/advisories/new), never a public issue** (see
[SECURITY.md](SECURITY.md)).

## License

Licensed under the [Apache License, Version 2.0](LICENSE). See the [NOTICE](NOTICE) file for attribution.

```
ES-Runtime
Copyright 2026 Open Tech Foundation <https://opentechf.org> and its contributors
```
