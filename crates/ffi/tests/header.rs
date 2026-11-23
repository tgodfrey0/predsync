//! The checked-in C header must be exactly what cbindgen produces from the FFI crate.

use std::{fs, path::PathBuf};

#[test]
fn c_header_matches_generated_output() {
    let generated = PathBuf::from(env!("OUT_DIR")).join("predsync.h");
    let generated =
        fs::read_to_string(&generated).expect("build script did not generate predsync.h");
    let checked_in = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("include/predsync.h");
    let checked_in = fs::read_to_string(&checked_in).expect("checked-in predsync.h is missing");
    assert_eq!(generated, checked_in, "regenerate with `pixi run c-header`");

    assert!(checked_in.contains("typedef enum PredsyncStatus"));
    assert!(checked_in.contains("typedef struct PredsyncValue"));
    assert!(checked_in.contains("predsync_encode("));
    assert!(checked_in.contains("demo_telemetry_pack("));
}
