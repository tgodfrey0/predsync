//! Deterministic replay tests for the fuzz target bodies.
//!
//! libFuzzer reports panics as crashes, but these tests also pin down the
//! target behaviour so an accidentally empty target cannot silently pass CI.

use std::{fs, path::PathBuf};

use predsync_fuzz::{decoder_feed, schema_parse, seed_frame, yaml_to_schema};

const TELEMETRY: &str = include_str!("../../../examples/generated_example/schema/telemetry.yaml");

#[test]
fn decoder_feed_target_feeds_and_checks_rejections() {
    // Select the string schema, then supply a frame with a corrupted CRC.
    let mut data = vec![0u8];
    data.extend_from_slice(&[0, 0, 0, 3, 2, b'h', b'i', 0, 0]);
    let outcome = decoder_feed(&data);

    assert!(outcome.fed > 0, "target did not feed any frames");
    assert!(
        outcome.rejections_checked > 0,
        "target did not verify predictor state on a rejected frame"
    );
}

#[test]
fn decoder_feed_target_accepts_corpus_frames_after_priming() {
    for index in 0..3 {
        let mut data = vec![index as u8];
        data.extend_from_slice(&seed_frame(index, 1_000_000));
        let outcome = decoder_feed(&data);
        assert_eq!(
            outcome.rejections_checked, 0,
            "valid corpus frame for schema {index} was rejected"
        );
    }
}

#[test]
fn schema_parse_target_accepts_and_rejects_without_panicking() {
    let accepted = schema_parse(TELEMETRY.as_bytes());
    let rejected = schema_parse(b"fields: [unterminated\n");

    assert!(accepted.accepted > 0, "valid schema was not parsed");
    assert!(rejected.rejected > 0, "malformed schema was not rejected");
}

#[test]
fn committed_corpus_replays_without_panics() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("corpus");
    for directory in ["decoder_feed", "schema_parse", "yaml_to_schema"] {
        let path = root.join(directory);
        let mut files = fs::read_dir(&path)
            .unwrap_or_else(|error| panic!("missing {directory} corpus: {error}"));
        let mut count = 0;
        while let Some(Ok(entry)) = files.next() {
            let data = fs::read(entry.path()).expect("read corpus file");
            match directory {
                "decoder_feed" => assert!(decoder_feed(&data).fed > 0),
                "schema_parse" => {
                    let outcome = schema_parse(&data);
                    assert!(outcome.accepted + outcome.rejected > 0);
                }
                "yaml_to_schema" => {
                    let outcome = yaml_to_schema(&data);
                    assert!(outcome.accepted + outcome.rejected > 0);
                }
                _ => unreachable!(),
            }
            count += 1;
        }
        assert!(count > 0, "{directory} corpus is empty");
    }
}

#[test]
fn yaml_to_schema_target_generates_from_byte_driven_mutations() {
    let mut accepted = 0;
    let mut rejected = 0;
    let mut generated = 0;
    for seed in 0..32u8 {
        let data = [seed, 0x5a, 0xa5, 0x11, 0x22, 0x33, 0x44, 0x55];
        let outcome = yaml_to_schema(&data);
        accepted += outcome.accepted;
        rejected += outcome.rejected;
        generated += outcome.generated;
    }

    assert!(accepted > 0, "no generated schema was accepted");
    assert!(rejected > 0, "no generated schema was rejected");
    assert!(generated > 0, "no accepted schema reached code generation");
}
