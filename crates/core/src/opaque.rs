//! Canonical opaque value representation for hold-last state and hashing.
//!
//! Canonical form:
//! - Scalar/enum/bool: one u64 word = `Slot.0`.
//! - String: bytes, length; hash is over len:u64 + each byte as u64 (legacy parity).
//! - List: len:u64 + one u64 word per element.
//!   Quantized numeric elements store integer q as sign-extended u64 bits.
//!   Unquantized numeric elements store raw wire bits (f64/f32 bits, integer bits).

use crate::{
    Slot,
    hash::{FNV1A64_OFFSET, fnv1a64_update},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpaqueKind {
    Scalar,
    Str,
    List,
}

/// A borrowed canonical opaque value.
///
/// Lists may arrive either as raw `u64` words or as `Slot`s. The two forms
/// have identical canonical hashing and equality; keeping both avoids an
/// allocation when an encoder is handed a borrowed list of `Slot`s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpaqueRef<'a> {
    Scalar(u64),
    Str(&'a [u8]),
    ListWords(&'a [u64]),
    ListSlots(&'a [Slot]),
}

impl<'a> OpaqueRef<'a> {
    pub fn scalar(word: u64) -> Self {
        Self::Scalar(word)
    }

    pub fn str(bytes: &'a [u8]) -> Self {
        Self::Str(bytes)
    }

    pub fn list(words: &'a [u64]) -> Self {
        Self::ListWords(words)
    }

    pub fn list_slots(slots: &'a [Slot]) -> Self {
        Self::ListSlots(slots)
    }

    pub fn kind(self) -> OpaqueKind {
        match self {
            Self::Scalar(_) => OpaqueKind::Scalar,
            Self::Str(_) => OpaqueKind::Str,
            Self::ListWords(_) | Self::ListSlots(_) => OpaqueKind::List,
        }
    }

    pub fn words(self) -> Option<&'a [u64]> {
        match self {
            Self::ListWords(words) => Some(words),
            _ => None,
        }
    }

    pub fn bytes(self) -> Option<&'a [u8]> {
        match self {
            Self::Str(bytes) => Some(bytes),
            _ => None,
        }
    }

    /// Copy list words into `target`, returning the number copied.
    pub fn copy_words_to(self, target: &mut [u64]) -> Option<usize> {
        match self {
            Self::ListWords(words) => {
                if words.len() > target.len() {
                    return None;
                }
                target[..words.len()].copy_from_slice(words);
                Some(words.len())
            }
            Self::ListSlots(slots) => {
                if slots.len() > target.len() {
                    return None;
                }
                for (cell, slot) in target[..slots.len()].iter_mut().zip(slots) {
                    *cell = slot.0;
                }
                Some(slots.len())
            }
            _ => None,
        }
    }

    pub fn word_iter(self) -> WordIter<'a> {
        WordIter {
            scalar: match self {
                Self::Scalar(word) => Some(word),
                _ => None,
            },
            words: self.words(),
            slots: match self {
                Self::ListSlots(slots) => Some(slots),
                _ => None,
            },
            pos: 0,
        }
    }
}

/// Iterator over the canonical `u64` words of an [`OpaqueRef`].
pub struct WordIter<'a> {
    scalar: Option<u64>,
    words: Option<&'a [u64]>,
    slots: Option<&'a [Slot]>,
    pos: usize,
}

impl Iterator for WordIter<'_> {
    type Item = u64;

    fn next(&mut self) -> Option<u64> {
        if let Some(word) = self.scalar.take() {
            return Some(word);
        }
        if let Some(words) = self.words {
            let value = words.get(self.pos).copied();
            if value.is_some() {
                self.pos += 1;
            }
            return value;
        }
        if let Some(slots) = self.slots {
            let value = slots.get(self.pos).map(|slot| slot.0);
            if value.is_some() {
                self.pos += 1;
            }
            return value;
        }
        None
    }
}

pub fn hash_opaque(value: OpaqueRef<'_>) -> u64 {
    let mut hash = fnv1a64_update(FNV1A64_OFFSET, &[1]);
    match value {
        OpaqueRef::Scalar(word) => {
            hash = fnv1a64_update(hash, &word.to_le_bytes());
        }
        OpaqueRef::Str(bytes) => {
            hash = fnv1a64_update(hash, &(bytes.len() as u64).to_le_bytes());
            for &byte in bytes {
                hash = fnv1a64_update(hash, &u64::from(byte).to_le_bytes());
            }
        }
        OpaqueRef::ListWords(words) => {
            hash = fnv1a64_update(hash, &(words.len() as u64).to_le_bytes());
            for &word in words {
                hash = fnv1a64_update(hash, &word.to_le_bytes());
            }
        }
        OpaqueRef::ListSlots(slots) => {
            hash = fnv1a64_update(hash, &(slots.len() as u64).to_le_bytes());
            for slot in slots {
                hash = fnv1a64_update(hash, &slot.0.to_le_bytes());
            }
        }
    }
    hash
}

pub fn eq_opaque(a: OpaqueRef<'_>, b: OpaqueRef<'_>) -> bool {
    if a.kind() != b.kind() {
        return false;
    }
    match (a, b) {
        (OpaqueRef::Scalar(a), OpaqueRef::Scalar(b)) => a == b,
        (OpaqueRef::Str(a), OpaqueRef::Str(b)) => a == b,
        (
            OpaqueRef::ListWords(_) | OpaqueRef::ListSlots(_),
            OpaqueRef::ListWords(_) | OpaqueRef::ListSlots(_),
        ) => a.word_iter().eq(b.word_iter()),
        _ => false,
    }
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

/// Pool-backed canonical opaque hold-last state.
/// `words` stores list elements (or one scalar word at index 0).
/// `bytes` stores string bytes.
#[derive(Debug)]
pub struct OpaquePoolState<'a> {
    pub kind: Option<OpaqueKind>,
    pub words: &'a mut [u64],
    pub bytes: &'a mut [u8],
    pub len: usize,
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
            OpaqueKind::Scalar => OpaqueRef::Scalar(self.words.first().copied().unwrap_or(0)),
            OpaqueKind::List => OpaqueRef::ListWords(&self.words[..self.len]),
            OpaqueKind::Str => OpaqueRef::Str(&self.bytes[..self.len]),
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
        match value.kind() {
            OpaqueKind::Scalar => {
                if self.words.is_empty() {
                    return Err(());
                }
                self.words[0] = value.word_iter().next().unwrap_or(0);
                self.len = 1;
            }
            OpaqueKind::List => {
                let count = value.word_iter().count();
                if count > self.words.len() {
                    return Err(());
                }
                for (target, word) in self.words[..count].iter_mut().zip(value.word_iter()) {
                    *target = word;
                }
                self.len = count;
            }
            OpaqueKind::Str => {
                let bytes = value.bytes().unwrap_or(&[]);
                if bytes.len() > self.bytes.len() {
                    return Err(());
                }
                self.bytes[..bytes.len()].copy_from_slice(bytes);
                self.len = bytes.len();
            }
        }
        self.kind = Some(value.kind());
        Ok(())
    }

    pub fn predict_ref(&self) -> Option<OpaqueRef<'_>> {
        self.as_ref()
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "alloc")]
    use crate::Value;
    #[cfg(feature = "alloc")]
    use alloc::{string::String, vec};

    #[cfg(feature = "alloc")]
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
                Value::Scalar(s) => hash_opaque(OpaqueRef::Scalar(s.0)),
                Value::Str(s) => hash_opaque(OpaqueRef::Str(s.as_bytes())),
                Value::List(items) => hash_opaque(OpaqueRef::ListSlots(items)),
            };
            assert_eq!(legacy, canonical, "value {value:?}");
        }
    }

    #[test]
    fn canonical_hash_matches_known_opaque_hashes() {
        assert_eq!(hash_opaque(OpaqueRef::Scalar(1)), 0x7194_F3E5_9AE4_7DCD);
        assert_eq!(hash_opaque(OpaqueRef::Str(b"hi")), 0x2925_2532_49F8_900F);
        assert_eq!(
            hash_opaque(OpaqueRef::ListWords(&[1u64, 2u64])),
            0x19EE_6800_0340_976D
        );
        assert_eq!(
            hash_opaque(OpaqueRef::ListWords(&[])),
            0x529A_2CDC_8FF5_33AC
        );
    }

    #[test]
    fn list_words_and_slots_hash_identically() {
        let slots = [Slot(1), Slot(2)];
        assert_eq!(
            hash_opaque(OpaqueRef::ListSlots(&slots)),
            hash_opaque(OpaqueRef::ListWords(&[1, 2]))
        );
        assert!(eq_opaque(
            OpaqueRef::ListSlots(&slots),
            OpaqueRef::ListWords(&[1, 2])
        ));
    }
}
