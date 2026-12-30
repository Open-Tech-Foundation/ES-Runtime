//! What the binaries are compiled for.

/// x86-64 builds are for x86-64-v3, the processors the install page names. The
/// option is in `.cargo/config.toml`, which any `RUSTFLAGS` variable replaces
/// without a word, so a workflow that sets one is caught here.
#[test]
#[cfg(target_arch = "x86_64")]
fn x86_64_builds_are_for_x86_64_v3() {
    let missing: Vec<&str> = [
        ("avx2", cfg!(target_feature = "avx2")),
        ("bmi1", cfg!(target_feature = "bmi1")),
        ("bmi2", cfg!(target_feature = "bmi2")),
        ("fma", cfg!(target_feature = "fma")),
        ("lzcnt", cfg!(target_feature = "lzcnt")),
    ]
    .into_iter()
    .filter_map(|(name, on)| (!on).then_some(name))
    .collect();
    assert!(
        missing.is_empty(),
        "built without {missing:?}: RUSTFLAGS is set and lacks -C target-cpu=x86-64-v3"
    );
}
