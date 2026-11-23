//! M13b: runtime predictor registry red tests.

use predsync_core::predictor::{Predictor, PredictorError};
use predsync_core::{
    Decoder, DecoderConfig, Encoder, EncoderConfig, PredictorRegistry, Slot, Value,
};
use predsync_schema::{
    FieldSchema, MessageSchema, PredictorKind, PredictorSpec, SchemaSet, SyncDefaults,
};

fn custom_schema() -> SchemaSet {
    let yaml = r#"
name: custom
fields:
  - name: x
    type: f64
    predictor:
      kind: my_model
      window: 4
    tolerance: { abs: 0.1 }
    refresh: 4
    reset: 8
"#;
    predsync_compiler::parse_schema(yaml).unwrap().set
}

#[derive(Debug, Default)]
struct MyModel {
    last: Option<f64>,
}
impl Predictor for MyModel {
    fn reset(&mut self) {
        self.last = None;
    }
    fn update(&mut self, _t: u64, x: f64) -> Result<(), PredictorError> {
        self.last = Some(x);
        Ok(())
    }
    fn predict(&self, _t: u64) -> Option<f64> {
        self.last
    }
    fn state_hash(&self) -> u64 {
        self.last.map(f64::to_bits).unwrap_or(0)
    }
}

#[test]
fn registry_unknown_name_fails_at_construction() {
    let set = custom_schema();
    let registry = PredictorRegistry::new();
    let err = Encoder::with_registry(
        &set,
        0,
        EncoderConfig {
            tick_ns: 1,
            max_resets_per_frame: None,
        },
        &registry,
    )
    .err()
    .unwrap();
    let msg = format!("{err:?}").to_lowercase();
    assert!(
        msg.contains("my_model") || msg.contains("unknown") || msg.contains("registry"),
        "{err:?}"
    );
}

#[test]
fn registry_registered_model_roundtrips() {
    let set = custom_schema();
    let mut registry = PredictorRegistry::new();
    registry.register_model("my_model", |_spec, _field| Box::new(MyModel::default()));
    let mut enc = Encoder::with_registry(
        &set,
        0,
        EncoderConfig {
            tick_ns: 1,
            max_resets_per_frame: None,
        },
        &registry,
    )
    .unwrap();
    let mut dec = Decoder::with_registry(&set, DecoderConfig { resync_n: 3 }, &registry).unwrap();
    let mut buf = vec![0u8; 256];
    let info = enc
        .encode(&[Value::Scalar(Slot::from_f64(1.0))], 1, &mut buf)
        .unwrap();
    let decoded = dec.feed(&buf[..info.len]).unwrap();
    assert_eq!(decoded.fields[0].value, Value::Scalar(Slot::from_f64(1.0)));
}
