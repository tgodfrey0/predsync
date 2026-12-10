//! YAML parsing, validation and deterministic code generation.
//!
//! [`parse_schema`] turns one YAML document into a [`ParsedSchema`] and runs
//! the same validation as the compiler. [`Builder`] additionally checks a set
//! of schemas for message-ID collisions before emitting Rust wrappers.
//!
//! ```
//! use predsync_compiler::parse_schema;
//! use predsync_core::{Decoder, DecoderConfig, Encoder, EncoderConfig, Slot, Value};
//!
//! const SCHEMA: &str = r#"
//! name: telemetry
//! sync: { refresh: 8, reset: 32 }
//! fields:
//!   - name: x
//!     type: f64
//!     quantise: 0.01
//!     range: [-100.0, 100.0]
//!     predictor: { type: linear, window: 4 }
//!     tolerance: { abs: 0.01 }
//! "#;
//!
//! let set = parse_schema(SCHEMA).unwrap().set;
//! let mut encoder = Encoder::new(&set, 0, EncoderConfig::default()).unwrap();
//! let mut decoder = Decoder::new(&set, DecoderConfig { resync_n: 1 }).unwrap();
//!
//! for tick in 0..3u64 {
//!     let values = [Value::Scalar(Slot::from_f64(1.25))];
//!     let plan = encoder.plan(&values, tick * 1_000_000).unwrap();
//!     let mut frame = vec![0u8; plan.len];
//!     encoder.commit(plan, &mut frame).unwrap();
//!     let decoded = decoder.feed(&frame).unwrap();
//!     assert_eq!(decoded.fields[0].value, values[0]);
//! }
//! ```

pub mod builder;
pub mod c_codegen;
pub mod check;
pub mod codegen;
pub mod validate;
pub mod yaml;

pub use builder::Builder;
pub use c_codegen::{GeneratedC, generate_c};
pub use codegen::{CodegenError, generate_python, generate_rust, generate_rust_with_options};
pub use predsync_schema::{
    EnumDef, FieldSchema, FieldType, MessageSchema, ParsedSchema, PredictorKind,
    PredictorParamValue, PredictorSpec, ScalarType, SchemaError, SchemaSet, SyncDefaults,
    ToleranceMode, ToleranceSpec, Warning, WarningKind,
};
pub use yaml::{parse_schema, parse_schemas};

/// Returns a fixed value used by the M0 scaffolding smoke test.
pub fn compiler_smoke_value() -> u8 {
    42
}

#[cfg(test)]
mod tests {
    #[test]
    fn smoke_test() {
        assert_eq!(crate::compiler_smoke_value(), 42);
    }
}
