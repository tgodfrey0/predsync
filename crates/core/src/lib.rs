#![no_std]

extern crate alloc;

pub mod bits;
pub mod crc;
pub mod hash;
pub mod quant;
pub mod slot;
pub mod tol;

pub use slot::{ScalarType, Slot};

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
