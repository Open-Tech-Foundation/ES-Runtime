# Rolldown's development runtime

`dev-runtime.js` is `src/runtime/runtime-extra-dev-common.js` of
[rolldown_plugin_hmr](https://crates.io/crates/rolldown_plugin_hmr) 1.5.1 (MIT,
see `LICENSE`), unchanged. It is the module registry a page runs in development;
esdev's hot reload (`crates/dev-cli/src/html.rs`) builds on it.

It is copied because Rolldown leaves a Rust program to supply it, and its crate
does not export it.

## Moving to a new release

Copy the file from the new release of the crate, and set the version above. A
test in `html.rs` fails while it differs from the one in `Cargo.lock`.
