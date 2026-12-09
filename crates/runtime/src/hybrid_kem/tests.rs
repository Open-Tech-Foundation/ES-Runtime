use super::*;

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn field(vector: &serde_json::Value, name: &str) -> Vec<u8> {
    unhex(vector[name].as_str().unwrap_or_else(|| panic!("no {name}")))
}

const ALL: [(&str, Hybrid); 3] = [
    ("MLKEM768-X25519", Hybrid::X25519),
    ("MLKEM768-P256", Hybrid::P256),
    ("MLKEM1024-P384", Hybrid::P384),
];

/// Node 26 (OpenSSL 3.5) made these keys and encapsulations
/// (`node-vectors.mjs`): our keys match its keys, and we recover the shared
/// key it encapsulated.
#[test]
fn keys_and_decapsulation_match_node() {
    let file: serde_json::Value = serde_json::from_str(include_str!("node-vectors.json")).unwrap();
    for (name, hybrid) in ALL {
        let vectors = file["vectors"][name].as_array().unwrap();
        assert!(!vectors.is_empty(), "{name}");
        for vector in vectors {
            let seed = field(vector, "seed");
            let public = field(vector, "encapsulation_key");
            assert_eq!(public_key(hybrid, &seed).unwrap(), public, "{name} key");
            check_public(hybrid, &public).unwrap();
            assert_eq!(
                decapsulate(hybrid, &seed, &field(vector, "ciphertext")).unwrap(),
                field(vector, "shared_secret"),
                "{name} shared key"
            );
        }
    }
}

/// The draft's own vectors (concrete-hybrid-kems-04 Appendix B), every field:
/// key derivation, deterministic encapsulation and decapsulation. Not
/// committed — the draft is the IETF's text — so this runs after
/// `scripts/fetch-hybrid-kem-vectors.sh` (`tsr test:hybrid-kem-vectors`).
#[test]
#[ignore = "needs the draft's vectors: scripts/fetch-hybrid-kem-vectors.sh"]
fn the_draft_vectors_pass() {
    let path = std::env::var("HYBRID_KEM_VECTORS").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/hybrid-kem-vectors.json"
        )
        .to_string()
    });
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let file: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut checked = 0;
    for (name, hybrid) in ALL {
        for vector in file[name].as_array().unwrap() {
            let seed = field(vector, "seed");
            let public = field(vector, "encapsulation_key");
            let ciphertext = field(vector, "ciphertext");
            let shared = field(vector, "shared_secret");
            assert_eq!(
                field(vector, "decapsulation_key"),
                seed,
                "{name} dk is the seed"
            );
            assert_eq!(public_key(hybrid, &seed).unwrap(), public, "{name} key");
            let (ct, ss) = encapsulate(hybrid, &public, &field(vector, "randomness")).unwrap();
            assert_eq!(ct, ciphertext, "{name} ciphertext");
            assert_eq!(ss, shared, "{name} encapsulated key");
            assert_eq!(
                decapsulate(hybrid, &seed, &ciphertext).unwrap(),
                shared,
                "{name} decapsulated key"
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 30);
}

#[test]
fn sizes_are_the_drafts() {
    for (hybrid, ek, ct, random) in [
        (Hybrid::X25519, 1216, 1120, 64),
        (Hybrid::P256, 1249, 1153, 160),
        (Hybrid::P384, 1665, 1665, 80),
    ] {
        assert_eq!(hybrid.public_len(), ek);
        assert_eq!(hybrid.ciphertext_len(), ct);
        assert_eq!(hybrid.random_len(), random);
        let public = public_key(hybrid, &[7; SEED]).unwrap();
        assert_eq!(public.len(), ek);
        let (ciphertext, shared) = encapsulate(hybrid, &public, &vec![9; random]).unwrap();
        assert_eq!(ciphertext.len(), ct);
        assert_eq!(shared.len(), 32);
        assert_eq!(
            decapsulate(hybrid, &[7; SEED], &ciphertext).unwrap(),
            shared
        );
    }
}

#[test]
fn malformed_inputs_are_refused() {
    for (_, hybrid) in ALL {
        assert!(public_key(hybrid, &[0; 31]).is_err());
        let public = public_key(hybrid, &[1; SEED]).unwrap();
        assert!(check_public(hybrid, &public[1..]).is_err());
        let random = vec![3; hybrid.random_len()];
        assert!(encapsulate(hybrid, &public, &random[1..]).is_err());
        let (ciphertext, _) = encapsulate(hybrid, &public, &random).unwrap();
        assert!(decapsulate(hybrid, &[1; SEED], &ciphertext[1..]).is_err());
    }
    // A NIST group half that is not on the curve, or not uncompressed.
    for hybrid in [Hybrid::P256, Hybrid::P384] {
        let mut public = public_key(hybrid, &[1; SEED]).unwrap();
        let at = hybrid.pq_public();
        public[at] = 0x02;
        assert!(check_public(hybrid, &public).is_err());
        public[at] = 0x04;
        let last = public.len() - 1;
        public[last] ^= 1;
        assert!(check_public(hybrid, &public).is_err());
        let mut random = vec![3; hybrid.random_len()];
        assert!(encapsulate(hybrid, &public, &random).is_err());
        // A ciphertext whose group half is off the curve fails, not a wrong key.
        let good = public_key(hybrid, &[1; SEED]).unwrap();
        random[0] = 4;
        let (mut ciphertext, _) = encapsulate(hybrid, &good, &random).unwrap();
        let last = ciphertext.len() - 1;
        ciphertext[last] ^= 1;
        assert!(decapsulate(hybrid, &[1; SEED], &ciphertext).is_err());
    }
}

#[test]
fn a_nist_scalar_window_that_is_out_of_range_is_skipped() {
    // An all-0xff window is above the order, and an all-zero one is zero:
    // both are rejected and the next window used.
    let mut seed = vec![0xff; 32];
    seed.extend([0; 32]);
    seed.extend([0x11; 64]);
    assert_eq!(
        random_scalar(Hybrid::P256, &seed).unwrap().0,
        vec![0x11; 32]
    );
    assert!(random_scalar(Hybrid::P256, &[0xff; 128]).is_err());
}
