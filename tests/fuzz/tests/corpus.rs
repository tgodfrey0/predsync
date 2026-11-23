//! Regenerator for the checked-in fuzz corpus.
//!
//! Run with:
//! `cargo test --manifest-path tests/fuzz/Cargo.toml --test corpus -- --ignored`

use std::{fs, path::PathBuf};

use predsync_fuzz::seed_frame;

const TELEMETRY: &str = include_str!("../../../examples/generated_example/schema/telemetry.yaml");

fn write(corpus: &str, name: &str, data: &[u8]) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("corpus");
    let dir = root.join(corpus);
    fs::create_dir_all(&dir).expect("create corpus directory");
    fs::write(dir.join(name), data).expect("write corpus file");
}

#[test]
#[ignore = "regenerates checked-in fuzz corpus"]
fn write_fuzz_corpus() {
    for (index, name) in ["string", "numeric", "mixed"].into_iter().enumerate() {
        let mut input = vec![index as u8];
        input.extend_from_slice(&seed_frame(index, 1_000_000));
        write("decoder_feed", &format!("{name}_valid"), &input);

        let mut corrupted = input.clone();
        if let Some(last) = corrupted.last_mut() {
            *last ^= 0x80;
        }
        write("decoder_feed", &format!("{name}_bad_crc"), &corrupted);
    }

    write("schema_parse", "telemetry.yaml", TELEMETRY.as_bytes());
    write(
        "schema_parse",
        "unterminated.yaml",
        b"fields: [unterminated\n",
    );
    write("schema_parse", "empty.yaml", b"");

    let yaml_seeds: [(&str, [u8; 8]); 5] = [
        ("valid", [1, 0x5a, 0xa5, 0x11, 0x22, 0x33, 0x44, 0x55]),
        ("bad_name", [0, 0x5a, 0xa5, 0x11, 0x22, 0x33, 0x44, 0x55]),
        ("bad_type", [1, 5, 0xa5, 0x11, 0x22, 0x33, 0x44, 0x55]),
        ("bad_predictor", [1, 0x5a, 4, 0x11, 0x22, 0x33, 0x44, 0x55]),
        ("linear", [1, 0, 1, 3, 4, 0x33, 0x44, 0x55]),
    ];
    for (name, data) in yaml_seeds {
        write("yaml_to_schema", name, &data);
    }
}
