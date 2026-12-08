//! Entry points for the fuzz targets under `fuzz/` (SPEC §5).
//!
//! Compiled only with the `fuzzing` feature, which nothing but the fuzz crate
//! enables. It is **not** public API: it exists so a fuzz target can reach the
//! parsers and decoders that ordinarily sit behind the op boundary, without
//! either making them `pub` for everyone or standing up a V8 isolate per
//! iteration (which would cut the iteration rate by orders of magnitude and
//! fuzz V8 rather than this code).
//!
//! What is worth fuzzing here is *our* handling of untrusted bytes: index
//! arithmetic, hand-written framing, and the boundaries around vetted crates —
//! not the vetted crates themselves, which are fuzzed upstream.

/// Parses a URL and reads back every component, exercising the UTF-16 offset
/// remapping the JS side slices with. Wrong offsets there are how a component
/// accessor returns bytes from the middle of a code point.
pub fn url_components(input: &str, base: Option<&str>) {
    crate::url_ops::fuzz_parse(input, base);
}

/// Applies a component setter to an href — the path where a malformed value is
/// specified to be a silent no-op rather than an error.
pub fn url_set(href: &str, component: &str, value: &str) {
    crate::url_ops::fuzz_set(href, component, value);
}

/// Compiles a URLPattern component and reads back its emitted regex source.
pub fn urlpattern(pattern: &str) {
    crate::urlpattern_ops::fuzz_component(pattern);
}

/// Decodes arbitrary bytes under an arbitrary label, in both lossy and fatal
/// modes. The label table and the decoders are `encoding_rs`'; the capacity
/// arithmetic around them is ours.
pub fn decode(label: &str, bytes: &[u8], fatal: bool, ignore_bom: bool) {
    crate::encoding_ops::fuzz_decode(label, bytes, fatal, ignore_bom);
}

/// Feeds arbitrary bytes to a decompressor, in chunks, then finishes it — the
/// shape a `DecompressionStream` sees. Corrupt input, trailing junk and
/// truncation must all come back as errors rather than panics or silent output.
pub fn decompress(format: &str, chunks: &[&[u8]]) {
    crate::compression_ops::fuzz_decompress(format, chunks);
}

/// Parses XML into the runtime's value tree and, when that succeeds, writes it
/// back and reads it again. The input is untrusted, so depth, references and
/// malformed nesting are the interesting cases.
pub fn parse_xml(input: &str) {
    crate::xml::fuzz_round_trip(input);
}

/// Parses YAML with the runtime's own reader and, when that succeeds, writes
/// the value back out and reads it again. The reader is hand-written over an
/// indentation-sensitive grammar, and the writer must never produce text the
/// reader rejects.
pub fn parse_yaml(input: &str) {
    crate::yaml::fuzz_round_trip(input);
}

/// Parses CSV with the runtime's own reader and, when that succeeds, writes the
/// value back out and reads it again. The reader is hand-written over a
/// byte-oriented grammar, so quote- and length-boundary arithmetic is the
/// interesting part.
pub fn parse_csv(input: &str) {
    crate::csv::fuzz_round_trip(input);
}

/// Decodes CSV through the streaming state machine a character at a time and
/// checks it agrees with the one-shot reader — a chunk boundary must be
/// invisible, which is the property the resumable scanner exists to hold.
pub fn stream_csv(input: &str) {
    crate::csv::fuzz_stream_decode(input);
}

/// Decodes CBOR and, when a document decodes, re-encodes the value and decodes
/// it again. The reader and writer both recurse over untrusted bytes, so the
/// interesting cases are length arithmetic, truncation and nesting depth.
pub fn decode_cbor(bytes: &[u8]) {
    crate::cbor::fuzz_round_trip(bytes);
}

/// Decodes MessagePack, checks the fast path's validation agrees with the
/// reader, and round-trips what decodes. Hand-written over untrusted lengths,
/// like CBOR.
pub fn decode_msgpack(bytes: &[u8]) {
    crate::msgpack::fuzz_round_trip(bytes);
}

/// Decodes base64 the way `atob` does, including its stricter-than-usual
/// whitespace and padding rules.
pub fn atob(input: &str) {
    crate::base64_ops::fuzz_decode(input);
}

/// Imports Curve25519 keys from DER. This parser is hand-written against a
/// fixed byte layout, which makes it exactly the kind of code worth fuzzing:
/// every slice index in it is a potential panic on a short or odd input.
pub fn curve25519_der(curve: &str, der: &[u8]) {
    crate::curve25519_ops::fuzz_import(curve, der);
}

/// Lists and reads arbitrary archive bytes under a small budget, then rebuilds
/// whatever was accepted. The reader validates untrusted paths and sizes before
/// use; the writer must never produce an archive the reader refuses.
pub fn archive(bytes: &[u8]) {
    let limits = crate::archive::Limits {
        max_entries: 256,
        max_bytes: 1 << 20,
        bytes_set: true,
    };
    let _ = crate::archive::list(bytes, &limits);
    if let Ok((format, entries)) = crate::archive::read_all(bytes, &limits) {
        let inputs = entries
            .into_iter()
            .map(|entry| crate::archive::InputEntry {
                path: entry.meta.path,
                data: (!entry.meta.directory).then_some(entry.data),
                modified_ms: entry.meta.modified_ms,
            })
            .collect();
        let compress = if format == crate::archive::Format::TarGz {
            crate::archive::Compression::Gzip
        } else {
            crate::archive::Compression::None
        };
        let _ = crate::archive::build(inputs, format, compress, &limits);
    }
}

/// Decodes arbitrary bytes as an image under a small pixel limit, reads its
/// metadata and statistics, and encodes it again in the format it came in.
pub fn image(bytes: &[u8]) {
    crate::image_ops::fuzz_decode(bytes);
}

/// Opens arbitrary bytes as a PDF, reads everything `runtime:pdf` reads, and
/// saves it with edits. Cross-references, page trees, bookmarks and named
/// destinations in a PDF are untrusted, and the runtime walks each of them.
pub fn pdf(bytes: &[u8]) {
    crate::pdf_ops::fuzz_open(bytes);
}

/// Validates BSON and, when it validates, walks every element the way the
/// engine's decoder does. Also parses the input as Decimal128 text and, when
/// that succeeds, checks the canonical text parses back to the same bytes.
/// Lengths, terminators and nesting in a document are untrusted, and so is the
/// exponent arithmetic in Decimal128 text.
pub fn decode_bson(bytes: &[u8]) {
    if es_runtime_bson::validate(bytes).is_ok()
        && let Ok(doc) = es_runtime_bson::Document::new(bytes)
    {
        walk_bson(doc);
    }
    if let Ok(text) = std::str::from_utf8(bytes)
        && let Ok(parsed) = es_runtime_bson::decimal128_from_str(text)
    {
        let canonical = es_runtime_bson::decimal128_to_string(parsed);
        let again = es_runtime_bson::decimal128_from_str(&canonical);
        // NaN's sign is not kept, and that is the only text that changes bytes.
        assert!(
            again == Ok(parsed) || canonical == "NaN",
            "{text:?} printed as {canonical:?}, which does not parse back"
        );
    }
}

fn walk_bson(doc: es_runtime_bson::Document<'_>) {
    for element in doc.iter() {
        match element.expect("a validated document reads").1 {
            es_runtime_bson::Element::Document(inner) | es_runtime_bson::Element::Array(inner) => {
                walk_bson(inner);
            }
            es_runtime_bson::Element::CodeWithScope { scope, .. } => walk_bson(scope),
            es_runtime_bson::Element::Decimal128(bytes) => {
                let _ = es_runtime_bson::decimal128_to_string(bytes);
            }
            _ => {}
        }
    }
}
