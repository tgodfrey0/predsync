//! Deterministic encoder and decoder for low-bandwidth predictor-state sync.
//!
//! The crate is `no_std`. With the default `alloc` feature, [`Encoder`] and
//! [`Decoder`] accept owned [`Value`]s and allocate output buffers for you.
//! Disable `alloc` and use `with_storage`/`plan_into`/`decode_into` to supply
//! every scratch buffer yourself. The wire format is identical on both paths.
//!
//! ```
//! use predsync_core::Slot;
//!
//! let slot = Slot::from_f64(1.25);
//! assert_eq!(slot.as_f64(), 1.25);
//! ```
//!
//! See the `predsync-compiler` crate for YAML parsing and typed wrapper
//! generation, and the book in `docs/book` for the protocol contract.

#![no_std]

#[cfg(feature = "alloc")]
extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

pub mod bits;
pub mod crc;
pub mod decoder;
pub mod encoder;
pub mod hash;
pub mod managed;
pub mod opaque;
pub mod predictor;
pub mod quant;
#[cfg(feature = "alloc")]
pub mod registry;
pub mod slot;
pub mod storage;
pub mod tol;
pub mod value;

#[cfg(feature = "alloc")]
pub use decoder::Decoded;
pub use decoder::Decoder;
pub use decoder::{DecodeError, DecoderConfig};
pub use encoder::Encoder;
#[cfg(feature = "alloc")]
pub use encoder::Plan;
pub use encoder::{
    ConfigError, EncodeError, EncodeInfo, EncoderConfig, PredictorBuilder, Presence,
};
#[cfg(feature = "alloc")]
pub use predsync_schema::FieldSchema;
pub use predsync_schema::{self as schema, PredictorKind};
#[cfg(feature = "alloc")]
pub use registry::PredictorRegistry;
pub use slot::{ScalarType, Slot};
#[cfg(feature = "alloc")]
pub use value::Value;
pub use value::{BoundedValue, ValueRef};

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

/// One decoded field and its trust state.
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
