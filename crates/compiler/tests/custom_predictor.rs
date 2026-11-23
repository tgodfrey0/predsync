//! M13a: custom predictor schema and builder red tests.

use std::{fs, path::PathBuf};

use predsync_compiler::{builder::Builder, parse_schema};
use predsync_schema::{PredictorKind, SchemaError};

struct TempDir {
    root: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("predsync-custom-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn custom_schema() -> String {
    r#"name: custom
fields:
  - name: x
    type: f64
    predictor:
      kind: my_model
      window: 4
      params:
        alpha: 1.0
        beta: 2
      version: 7
    tolerance: { abs: 0.1 }
    refresh: 4
    reset: 8
"#
    .to_string()
}

#[test]
fn parse_custom_predictor_kind_params_and_version() {
    let parsed = parse_schema(&custom_schema()).unwrap();
    let field = &parsed.set.messages[0].fields[0];
    let predictor = field.predictor.as_ref().unwrap();
    match &predictor.kind {
        PredictorKind::Custom(name) => assert_eq!(name, "my_model"),
        other => panic!("expected custom predictor, got {other:?}"),
    }
    assert_eq!(predictor.window, Some(4));
    let params = &predictor.params;
    let names: Vec<_> = params.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, vec!["alpha", "beta"], "params must preserve order");
    assert_eq!(predictor.version, Some(7));
}

#[test]
fn custom_predictor_fingerprint_includes_name_window_params_and_version() {
    let base = parse_schema(&custom_schema()).unwrap().set;
    let renamed = parse_schema(&custom_schema().replace("my_model", "other_model"))
        .unwrap()
        .set;
    let window = parse_schema(
        &custom_schema()
            .replace("window: 4", "window: 5")
            .replace("refresh: 4", "refresh: 5")
            .replace("reset: 8", "reset: 10"),
    )
    .unwrap()
    .set;
    let params = parse_schema(&custom_schema().replace("beta: 2", "beta: 3"))
        .unwrap()
        .set;
    let version = parse_schema(&custom_schema().replace("version: 7", "version: 8"))
        .unwrap()
        .set;
    let base_fp = base.predictor_fingerprint();
    assert_ne!(base_fp, renamed.predictor_fingerprint());
    assert_ne!(base_fp, window.predictor_fingerprint());
    assert_ne!(base_fp, params.predictor_fingerprint());
    assert_ne!(base_fp, version.predictor_fingerprint());
}

#[test]
fn unknown_predictor_name_fails_build() {
    let temp = TempDir::new("unknown");
    let schema_path = temp.root.join("schema.yaml");
    fs::write(&schema_path, custom_schema()).unwrap();
    let out = temp.root.join("out.rs");
    let err = Builder::new()
        .set(&schema_path)
        .generate_to(&out)
        .unwrap_err()
        .to_string();
    assert!(
        err.to_lowercase().contains("unknown") && err.contains("my_model"),
        "{err}"
    );
}

#[test]
fn custom_predictor_roundtrip_via_build_rs() {
    let temp = TempDir::new("roundtrip");
    let schema_path = temp.root.join("schema.yaml");
    fs::write(&schema_path, custom_schema()).unwrap();
    let out = temp.root.join("out.rs");
    Builder::new()
        .custom_predictor("my_model", "crate::test_predictors::MyModel")
        .set(&schema_path)
        .generate_to(&out)
        .unwrap();
    let generated = fs::read_to_string(out).unwrap();
    assert!(generated.contains("PredictorSet") || generated.contains("MyModel"));
}

#[test]
fn custom_predictor_requires_window() {
    let yaml = custom_schema().replace("      window: 4\n", "");
    let err = parse_schema(&yaml).unwrap_err();
    assert!(matches!(
        err,
        SchemaError::MissingPredictorParam(_) | SchemaError::Unsupported(_)
    ));
}
