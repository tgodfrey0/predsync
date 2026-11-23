//! Canonical opaque value representation for hold-last state and hashing.
//!
//! Canonical form:
//! - Scalar/enum/bool: one u64 word = `Slot.0`.
//! - String: bytes, length; hash is over len:u64 + each byte as u64 (legacy parity).
//! - List: len:u64 + one u64 word per element.
//!   Quantized numeric elements store integer q as sign-extended u64 bits.
//!   Unquantized numeric elements store raw wire bits (f64/f32 bits, integer bits).

use crate::hash::{FNV1A64_OFFSET, fnv1a64_update};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpaqueKind {
    Scalar,
    Str,
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpaqueRef<'a> {
    pub kind: OpaqueKind,
    pub words: &'a [u64],
    pub bytes: &'a [u8],
}

impl<'a> OpaqueRef<'a> {
    pub fn scalar(word: &'a u64) -> Self {
        Self {
            kind: OpaqueKind::Scalar,
            words: core::slice::from_ref(word),
            bytes: &[],
        }
    }
    pub fn str(bytes: &'a [u8]) -> Self {
        Self {
            kind: OpaqueKind::Str,
            words: &[],
            bytes,
        }
    }
    pub fn list(words: &'a [u64]) -> Self {
        Self {
            kind: OpaqueKind::List,
            words,
            bytes: &[],
        }
    }
}

pub fn hash_opaque(value: OpaqueRef<'_>) -> u64 {
    let mut hash = fnv1a64_update(FNV1A64_OFFSET, &[1]);
    match value.kind {
        OpaqueKind::Scalar => {
            let w = value.words.first().copied().unwrap_or(0);
            hash = fnv1a64_update(hash, &w.to_le_bytes());
        }
        OpaqueKind::Str => {
            hash = fnv1a64_update(hash, &(value.bytes.len() as u64).to_le_bytes());
            for &byte in value.bytes {
                hash = fnv1a64_update(hash, &u64::from(byte).to_le_bytes());
            }
        }
        OpaqueKind::List => {
            hash = fnv1a64_update(hash, &(value.words.len() as u64).to_le_bytes());
            for &w in value.words {
                hash = fnv1a64_update(hash, &w.to_le_bytes());
            }
        }
    }
    hash
}

pub fn eq_opaque(a: OpaqueRef<'_>, b: OpaqueRef<'_>) -> bool {
    a.kind == b.kind && a.words == b.words && a.bytes == b.bytes
}

#[cfg(feature = "alloc")]
pub fn hash_value(value: &crate::Value) -> u64 {
    let mut hash = fnv1a64_update(FNV1A64_OFFSET, &[1]);
    match value {
        crate::Value::Scalar(slot) => {
            hash = fnv1a64_update(hash, &slot.0.to_le_bytes());
        }
        crate::Value::Str(text) => {
            hash = fnv1a64_update(hash, &(text.len() as u64).to_le_bytes());
            for &byte in text.as_bytes() {
                hash = fnv1a64_update(hash, &u64::from(byte).to_le_bytes());
            }
        }
        crate::Value::List(items) => {
            hash = fnv1a64_update(hash, &(items.len() as u64).to_le_bytes());
            for slot in items {
                hash = fnv1a64_update(hash, &slot.0.to_le_bytes());
            }
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Slot, Value};
    use alloc::{string::String, vec};

    #[test]
    fn canonical_hash_matches_legacy_value_hash() {
        let cases = [
            Value::Scalar(Slot(1)),
            Value::Str(String::from("hi")),
            Value::List(vec![Slot(1), Slot(2)]),
            Value::List(vec![]),
        ];
        for value in cases {
            let legacy = hash_value(&value);
            let canonical = match &value {
                Value::Scalar(s) => hash_opaque(OpaqueRef::scalar(&s.0)),
                Value::Str(s) => hash_opaque(OpaqueRef::str(s.as_bytes())),
                Value::List(items) => {
                    let words: alloc::vec::Vec<u64> = items.iter().map(|s| s.0).collect();
                    hash_opaque(OpaqueRef::list(&words))
                }
            };
            assert_eq!(legacy, canonical, "value {value:?}");
        }
    }

    #[test]
    fn canonical_hash_matches_known_opaque_hashes() {
        assert_eq!(hash_opaque(OpaqueRef::scalar(&1u64)), 0x7194_F3E5_9AE4_7DCD);
        assert_eq!(hash_opaque(OpaqueRef::str(b"hi")), 0x2925_2532_49F8_900F);
        assert_eq!(
            hash_opaque(OpaqueRef::list(&[1u64, 2u64])),
            0x19EE_6800_0340_976D
        );
        assert_eq!(hash_opaque(OpaqueRef::list(&[])), 0x529A_2CDC_8FF5_33AC);
    }
}

/// Pool-backed canonical opaque hold-last state.
/// `words` stores list elements (or one scalar word at index 0).
/// `bytes` stores string bytes.
#[derive(Debug)]
pub struct OpaquePoolState<'a> {
    pub kind: Option<OpaqueKind>,
    pub words: &'a mut [u64],
    pub bytes: &'a mut [u8],
    pub len: usize, // words len for list/scalar, bytes len for str
}

impl<'a> OpaquePoolState<'a> {
    pub fn new(words: &'a mut [u64], bytes: &'a mut [u8]) -> Self {
        Self {
            kind: None,
            words,
            bytes,
            len: 0,
        }
    }

    pub fn reset(&mut self) {
        self.kind = None;
        self.len = 0;
    }

    pub fn is_set(&self) -> bool {
        self.kind.is_some()
    }

    pub fn as_ref(&self) -> Option<OpaqueRef<'_>> {
        let kind = self.kind?;
        Some(match kind {
            OpaqueKind::Scalar => OpaqueRef {
                kind,
                words: &self.words[..self.len.min(1)],
                bytes: &[],
            },
            OpaqueKind::List => OpaqueRef {
                kind,
                words: &self.words[..self.len],
                bytes: &[],
            },
            OpaqueKind::Str => OpaqueRef {
                kind,
                words: &[],
                bytes: &self.bytes[..self.len],
            },
        })
    }

    pub fn hash(&self) -> u64 {
        match self.as_ref() {
            Some(r) => hash_opaque(r),
            None => fnv1a64_update(FNV1A64_OFFSET, &[0]),
        }
    }

    pub fn matches(&self, value: OpaqueRef<'_>) -> bool {
        self.as_ref().is_some_and(|r| eq_opaque(r, value))
    }

    #[allow(clippy::result_unit_err)]
    pub fn set(&mut self, value: OpaqueRef<'_>) -> Result<(), ()> {
        match value.kind {
            OpaqueKind::Scalar => {
                if self.words.is_empty() {
                    return Err(());
                }
                self.words[0] = value.words.first().copied().unwrap_or(0);
                self.len = 1;
                self.kind = Some(OpaqueKind::Scalar);
                Ok(())
            }
            OpaqueKind::List => {
                if value.words.len() > self.words.len() {
                    return Err(());
                }
                self.words[..value.words.len()].copy_from_slice(value.words);
                self.len = value.words.len();
                self.kind = Some(OpaqueKind::List);
                Ok(())
            }
            OpaqueKind::Str => {
                if value.bytes.len() > self.bytes.len() {
                    return Err(());
                }
                self.bytes[..value.bytes.len()].copy_from_slice(value.bytes);
                self.len = value.bytes.len();
                self.kind = Some(OpaqueKind::Str);
                Ok(())
            }
        }
    }
}

/// Canonicalize a scalar/enum/bool slot into a u64 word.
pub fn scalar_word(slot: crate::Slot) -> u64 {
    slot.0
}

/// Canonicalize a numeric list element. Quantized: sign-extended q as u64 bits.
/// Unquantized: raw wire bits as stored in Slot.
pub fn numeric_list_word(value: f64, q: Option<i64>, slot_ty: crate::slot::ScalarType) -> u64 {
    if let Some(q) = q {
        return q as u64;
    }
    match slot_ty {
        crate::slot::ScalarType::Bool => crate::Slot::from_bool(value >= 0.5).0,
        crate::slot::ScalarType::U8 => crate::Slot::from_u8(value as u8).0,
        crate::slot::ScalarType::U16 => crate::Slot::from_u16(value as u16).0,
        crate::slot::ScalarType::U32 => crate::Slot::from_u32(value as u32).0,
        crate::slot::ScalarType::U64 => crate::Slot::from_u64(value as u64).0,
        crate::slot::ScalarType::I8 => crate::Slot::from_i8(value as i8).0,
        crate::slot::ScalarType::I16 => crate::Slot::from_i16(value as i16).0,
        crate::slot::ScalarType::I32 => crate::Slot::from_i32(value as i32).0,
        crate::slot::ScalarType::I64 => crate::Slot::from_i64(value as i64).0,
        crate::slot::ScalarType::F32 => crate::Slot::from_f32(value as f32).0,
        crate::slot::ScalarType::F64 => crate::Slot::from_f64(value).0,
    }
}

impl<'a> OpaquePoolState<'a> {
    pub fn predict_ref(&self) -> Option<OpaqueRef<'_>> {
        self.as_ref()
    }
}
