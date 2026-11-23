//! Shared bodies for the M14 fuzz targets.
//!
//! Keeping the target logic in a library lets ordinary tests replay known
//! inputs before the libFuzzer binaries are run. The libFuzzer entry points
//! are thin wrappers in `fuzz_targets/`.

use predsync_compiler::{generate_python, generate_rust, parse_schema};
use predsync_core::{DecodeError, Decoder, DecoderConfig, Encoder, EncoderConfig, Slot, Value};
use predsync_schema::SchemaSet;

/// Schemas exercised by the decoder target.
///
/// Each document has one message, so state hashes are always queried with
/// message index zero. The selector is the first fuzz byte; the remainder is
/// the candidate frame.
const DECODER_SCHEMAS: [&str; 3] = [
    r#"
name: fuzz_string
fields:
  - name: label
    type: string
    max_len: 16
    predictor: {kind: hold_last}
"#,
    r#"
name: fuzz_numeric
sync:
  refresh: 5
  reset: 25
fields:
  - name: x
    type: f64
    quantise: 0.25
    range: [-10.0, 10.0]
    predictor: {kind: linear, window: 3}
    tolerance: {abs: 0.375}
  - name: y
    type: f64
    quantise: 0.25
    range: [-10.0, 10.0]
    predictor: {kind: linear, window: 3}
    tolerance: {abs: 0.375}
"#,
    r#"
name: fuzz_mixed
enums:
  - name: Status
    variants: [Idle, Moving, Fault]
fields:
  - name: mode
    type: Status
    predictor: {kind: hold_last}
  - name: flag
    type: bool
    predictor: {kind: hold_last}
  - name: samples
    type: "list[u16]"
    max_len: 4
    predictor: {kind: hold_last}
  - name: raw
    type: u32
"#,
];

/// Counters reported by the `decoder_feed` target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoderFeedOutcome {
    /// Number of byte slices passed to `Decoder::feed`.
    pub fed: usize,
    /// Number of rejected frames whose predictor state hashes were checked.
    pub rejections_checked: usize,
}

/// Counters reported by the `schema_parse` target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchemaParseOutcome {
    /// Inputs accepted by the schema parser.
    pub accepted: usize,
    /// Inputs rejected by the schema parser without panicking.
    pub rejected: usize,
}

/// Counters reported by the `yaml_to_schema` target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YamlToSchemaOutcome {
    /// Generated YAML documents accepted by the schema parser.
    pub accepted: usize,
    /// Generated YAML documents rejected by the schema parser.
    pub rejected: usize,
    /// Accepted documents that were also passed to code generation.
    pub generated: usize,
}

/// Parse one of the embedded decoder schemas.
///
/// These strings are compiled into the target, so a failure here is a harness
/// bug rather than a fuzz finding.
fn decoder_schema(index: usize) -> SchemaSet {
    parse_schema(DECODER_SCHEMAS[index])
        .unwrap_or_else(|error| panic!("embedded schema {index} invalid: {error:?}"))
        .set
}

/// Encode one deterministic valid frame for a decoder schema.
///
/// The fuzz target primes a fresh decoder with this frame before offering the
/// fuzz payload. That reaches predictor and opaque-slot paths that an
/// unprimed decoder would reject at the first field.
pub fn seed_frame(index: usize, now_ns: u64) -> Vec<u8> {
    let set = decoder_schema(index);
    let mut encoder = Encoder::new(&set, 0, EncoderConfig::default())
        .expect("embedded schema must produce an encoder");
    let values = match index {
        0 => vec![Value::Str(String::from("hi"))],
        1 => vec![
            Value::Scalar(Slot::from_f64(0.31)),
            Value::Scalar(Slot::from_f64(-0.03)),
        ],
        2 => vec![
            Value::Scalar(Slot::from_u64(1)), // Status::Moving
            Value::Scalar(Slot::from_bool(true)),
            Value::List(vec![Slot::from_u16(1), Slot::from_u16(515)]),
            Value::Scalar(Slot::from_u32(42)),
        ],
        _ => unreachable!("schema index is reduced modulo DECODER_SCHEMAS"),
    };
    let mut out = vec![0u8; 512];
    let info = encoder
        .encode(&values, now_ns, &mut out)
        .expect("seed values must encode");
    out.truncate(info.len);
    out
}

/// Collect predictor hashes before and after one `feed` call.
///
/// This is the explicit M14 invariant: a rejected frame may update error
/// counters, but it must never perturb predictor state.
fn feed_and_check(decoder: &mut Decoder<'_>, frame: &[u8]) -> Result<(), DecodeError> {
    let before = decoder.state_hashes(0).collect::<Vec<_>>();
    let result = decoder.feed(frame);
    if result.is_err() {
        let after = decoder.state_hashes(0).collect::<Vec<_>>();
        assert_eq!(
            before, after,
            "rejected frame changed decoder predictor state"
        );
    }
    result.map(|_| ())
}

/// Exercise `Decoder::feed` with arbitrary frame bytes.
pub fn decoder_feed(data: &[u8]) -> DecoderFeedOutcome {
    let selector = data.first().copied().unwrap_or(0) as usize;
    let index = selector % DECODER_SCHEMAS.len();
    let set = decoder_schema(index);
    let mut decoder = Decoder::new(&set, DecoderConfig { resync_n: 1 })
        .expect("embedded schema must produce a decoder");

    let frame = match data.first() {
        Some(_) => &data[1..],
        None => data,
    };
    let mut outcome = DecoderFeedOutcome {
        fed: 0,
        rejections_checked: 0,
    };
    let seed = seed_frame(index, 0);
    assert!(
        feed_and_check(&mut decoder, &seed).is_ok(),
        "deterministic seed frame was rejected"
    );
    outcome.fed += 1;

    let result = feed_and_check(&mut decoder, frame);
    outcome.fed += 1;
    if result.is_err() {
        outcome.rejections_checked += 1;
    }
    outcome
}

/// Exercise the YAML schema parser with arbitrary bytes.
pub fn schema_parse(data: &[u8]) -> SchemaParseOutcome {
    let text = String::from_utf8_lossy(data);
    let mut outcome = SchemaParseOutcome {
        accepted: 0,
        rejected: 0,
    };
    match parse_schema(&text) {
        Ok(_) => outcome.accepted += 1,
        Err(_) => outcome.rejected += 1,
    }
    outcome
}

/// Byte at `index`, or a fixed default when the input is shorter.
fn byte(data: &[u8], index: usize, default: u8) -> u8 {
    data.get(index).copied().unwrap_or(default)
}

/// Build a candidate YAML document from fuzz bytes.
///
/// The template is always syntactically well formed; fuzz bytes choose
/// identifiers, types and predictor kinds so both the success and validation
/// failure paths are reached. Every emitted string is ASCII.
fn mutate_yaml(data: &[u8]) -> String {
    let name = if byte(data, 0, 1).is_multiple_of(4) {
        "9bad"
    } else {
        "fuzzgen"
    };
    let field_type =
        ["f64", "u16", "Status", "string", "list[u8]", "NoSuchType"][byte(data, 1, 0) as usize % 6];
    let predictor =
        ["hold_last", "linear", "quadratic", "cubic", "missing"][byte(data, 2, 0) as usize % 5];
    let window = 1 + byte(data, 3, 3) % 5;
    let max_len = 1 + byte(data, 4, 4) % 8;
    let quantise = if byte(data, 5, 0).is_multiple_of(8) {
        "bogus"
    } else {
        "0.25"
    };

    let mut yaml = format!(
        "name: {name}\nenums:\n  - name: Status\n    variants: [Idle, Moving, Fault]\nfields:\n  - name: v\n    type: {field_type}\n"
    );
    if matches!(field_type, "string" | "list[u8]") {
        yaml.push_str(&format!("    max_len: {max_len}\n"));
    }
    if matches!(field_type, "f64" | "u16") {
        yaml.push_str(&format!("    quantise: {quantise}\n"));
    }
    yaml.push_str(&format!("    predictor: {{kind: {predictor}"));
    if matches!(predictor, "linear" | "quadratic" | "cubic") {
        yaml.push_str(&format!(", window: {window}"));
    }
    yaml.push_str("}\n");
    if field_type == "f64" {
        yaml.push_str("    range: [-10.0, 10.0]\n    tolerance: {abs: 0.25}\n");
    }
    yaml
}

/// Exercise schema parsing and code generation on byte-driven YAML mutations.
pub fn yaml_to_schema(data: &[u8]) -> YamlToSchemaOutcome {
    let yaml = mutate_yaml(data);
    let mut outcome = YamlToSchemaOutcome {
        accepted: 0,
        rejected: 0,
        generated: 0,
    };
    let set = match parse_schema(&yaml) {
        Ok(parsed) => {
            outcome.accepted += 1;
            parsed.set
        }
        Err(_) => {
            outcome.rejected += 1;
            return outcome;
        }
    };
    let rust = generate_rust(&set).expect("validated schema must generate Rust");
    let python = generate_python(&set, &yaml).expect("validated schema must generate Python");
    assert!(!rust.is_empty() && !python.is_empty());
    outcome.generated += 1;
    outcome
}
