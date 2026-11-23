#![no_std]

#[cfg(feature = "alloc")]
extern crate alloc;

#[cfg(test)]
extern crate std;

#[cfg(feature = "alloc")]
use alloc::{string::String, vec::Vec};

pub mod bits;
pub mod crc;
#[cfg(feature = "alloc")]
pub mod decoder;
#[cfg(feature = "alloc")]
pub mod encoder;
pub mod hash;
#[cfg(feature = "alloc")]
pub mod predictor;
pub mod quant;
#[cfg(feature = "alloc")]
pub mod registry;
pub mod slot;
pub mod tol;

#[cfg(feature = "alloc")]
pub use decoder::{DecodeError, Decoded, Decoder, DecoderConfig};
#[cfg(feature = "alloc")]
pub use encoder::{
    ConfigError, EncodeError, EncodeInfo, Encoder, EncoderConfig, Plan, PredictorBuilder, Presence,
};
pub use predsync_schema::{FieldSchema, PredictorKind};
#[cfg(feature = "alloc")]
pub use registry::PredictorRegistry;
pub use slot::{ScalarType, Slot};
pub mod value;
pub use value::{BoundedValue, ValueRef};
#[cfg(feature = "alloc")]
pub use value::Value;

/// The trust state of one decoded field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Validity {
    /// The value was received or checked this frame.
    Valid,
    /// The value came from the receiver's predictor.
    Predicted,
    /// No trustworthy value is available.
    Unknown,
    /// A refresh did not match the receiver's prediction.
    ReSync,
}

/// One decoded field and its trust state (alloc).
#[cfg(feature = "alloc")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldOut {
    pub validity: Validity,
    pub value: Value,
}

/// Returns a fixed value used by the M0 scaffolding smoke test.
pub fn core_smoke_value() -> u8 {
    42
}

#[cfg(test)]
mod tests {
    #[test]
    fn smoke_test() {
        assert_eq!(crate::core_smoke_value(), 42);
    }
}
