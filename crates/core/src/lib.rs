#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::{string::String, vec::Vec};

pub mod bits;
pub mod crc;
pub mod encoder;
pub mod hash;
pub mod predictor;
pub mod quant;
pub mod slot;
pub mod tol;

pub use slot::{ScalarType, Slot};

/// A field value at the core API boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Scalar(Slot),
    List(Vec<Slot>),
    Str(String),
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
