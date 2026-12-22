# oxc_resolver, as esdev builds it

A copy of [oxc_resolver](https://github.com/oxc-project/oxc-resolver)
11.25.0 from crates.io (MIT, see `LICENSE`), with esdev's tsconfig discovery
rule ([D196](../../../docs/DECISIONS.md)). It is wired in through the
workspace's `[patch.crates-io]`, so rolldown's resolver and the one esdev runs
unbundled modules through are this copy. Every changed line is marked
`esdev (D196)`.

## What is changed

1. **`src/tsconfig_resolver.rs`, `find_tsconfig_auto`**: the nearest
   `tsconfig.json` is searched, with what it references, and is itself the
   answer when none of them lists the file. Upstream walks on to an ancestor
   that lists it, and uses the nearest only when none does. `jsconfig.json` is
   not looked for here; esdev names a root one explicitly (D124).
2. **`src/tsconfig.rs`, `file_matcher`**: a pattern covers the `.js` family
   whatever `allowJs` says.
3. **`src/tsconfig_matcher.rs`, `file_match`**: a pattern covers a file of any
   extension. Upstream asks that the pattern name one TypeScript does not
   compile. The two constants behind 2 and 3 are in `mod esdev`.

## Not carried over

- `src/tests` and the `mod tests;` line in `src/lib.rs`: the tests read
  fixtures the crates.io package does not ship. The rule is tested where it is
  used, in `crates/dev-cli`.
- `examples/`, `benches/`, the dev-dependencies, the lint table and the
  profiles in the published `Cargo.toml`.

## Moving to a new release

Copy the new release's `src/` over this one (keeping the `mod tests;` removal),
re-apply the three changes above, set the version in `Cargo.toml` and in the
workspace's `oxc_resolver` pin together, and run `cargo test -p
es-runtime-dev-cli`. If upstream's discovery has changed shape, the dev-cli
tests named in D196 are the specification.
