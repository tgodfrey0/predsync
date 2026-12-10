//! Public Rust API for predsync.
//!
//! This is the user-facing crate. It re-exports the schema, codec and compiler
//! crates under namespace modules and also surfaces the most common types at
//! the root. The command-line tool is installed with `cargo install predsync`.
//!
//! ```
//! #[cfg(feature = "compiler")]
//! fn main() {
//! use predsync::{parse_schema, Decoder, DecoderConfig, Encoder, EncoderConfig, Slot, Value};
//!
//! let set = parse_schema(
//!     "name: telemetry\nsync: { refresh: 8, reset: 32 }\nfields:\n  - name: x\n    type: f64\n    quantise: 0.01\n    range: [-100.0, 100.0]\n",
//! )
//! .unwrap()
//! .set;
//! let mut encoder = Encoder::new(&set, 0, EncoderConfig::default()).unwrap();
//! let mut decoder = Decoder::new(&set, DecoderConfig { resync_n: 1 }).unwrap();
//!
//! let values = [Value::Scalar(Slot::from_f64(1.25))];
//! let plan = encoder.plan(&values, 0).unwrap();
//! let mut frame = vec![0u8; plan.len];
//! let info = encoder.commit(plan, &mut frame).unwrap();
//! frame.truncate(info.len);
//! assert_eq!(decoder.feed(&frame).unwrap().fields[0].value, values[0]);
//! }
//! #[cfg(not(feature = "compiler"))]
//! fn main() {}
//! ```
//!
//! Embedded users should disable defaults. `compiler` implies `std`, so a
//! `no_std` build needs `default-features = false` and, if allocation is
//! available, the `alloc` feature alone.

#![cfg_attr(not(feature = "std"), no_std)]

#[cfg(feature = "compiler")]
pub use predsync_compiler as compiler;
pub use predsync_core as core;
pub use predsync_schema as schema;

pub use predsync_core::ScalarType;
pub use predsync_core::{
    BoundedValue, ConfigError, DecodeError, Decoder, DecoderConfig, EncodeError, EncodeInfo,
    Encoder, EncoderConfig, PredictorBuilder, Presence, Slot, Validity, ValueRef,
};
#[cfg(feature = "alloc")]
pub use predsync_core::{Decoded, FieldOut, Plan, PredictorRegistry, Value};

#[cfg(feature = "alloc")]
pub use predsync_schema::{
    EnumDef, FieldSchema, MessageSchema, ParsedSchema, PredictorSpec, SchemaSet, Warning,
};
pub use predsync_schema::{
    FieldType, PredictorKind, PredictorParamValue, SchemaError, StorageLayout, SyncDefaults,
    ToleranceMode, ToleranceSpec, WarningKind,
};

#[cfg(feature = "compiler")]
pub use predsync_compiler::{
    Builder, CodegenError, GeneratedC, generate_c, generate_python, generate_rust,
    generate_rust_with_options, parse_schema, parse_schemas,
};

/// Create an encoder/decoder pair for one message in a schema set.
///
/// This is convenience sugar over `Encoder::new` and `Decoder::new`; the two
/// engines remain independent and can be moved or configured separately.
#[cfg(feature = "alloc")]
pub fn codec_pair(
    set: &predsync_schema::SchemaSet,
    message: usize,
    enc: EncoderConfig,
    dec: DecoderConfig,
) -> Result<(Encoder<'static>, Decoder<'static>), ConfigError> {
    Ok((Encoder::new(set, message, enc)?, Decoder::new(set, dec)?))
}

/// Alias for [`codec_pair`].
#[cfg(feature = "alloc")]
pub fn create_encoder_decoder(
    set: &predsync_schema::SchemaSet,
    message: usize,
    enc: EncoderConfig,
    dec: DecoderConfig,
) -> Result<(Encoder<'static>, Decoder<'static>), ConfigError> {
    codec_pair(set, message, enc, dec)
}

/// Returns the facade version marker used by the workspace smoke tests.
pub fn version_marker() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(all(test, feature = "compiler"))]
mod tests {
    #[test]
    fn facade_reexports_compiler() {
        let set = super::parse_schema(
            "name: telemetry\nsync: { refresh: 8, reset: 32 }\nfields:\n  - name: x\n    type: f64\n    quantise: 0.01\n    range: [-100.0, 100.0]\n",
        )
        .unwrap()
        .set;
        assert_eq!(set.messages.len(), 1);
    }
}
