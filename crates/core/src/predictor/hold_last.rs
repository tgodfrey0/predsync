//! Hold-last predictors for numeric and opaque fields.

use super::{Predictor, PredictorError};
#[cfg(feature = "alloc")]
use crate::Value;
use crate::hash::{FNV1A64_OFFSET, fnv1a64_update, state_hash_u64_pair_slice};
use crate::opaque::{OpaqueKind, OpaqueRef, eq_opaque, hash_opaque};

/// Hold-last predictor for numeric fields.
#[derive(Debug, Clone)]
pub struct HoldLastPredictor {
    window: usize,
    samples: heapless::Vec<(u64, f64), { predsync_schema::MAX_WINDOW as usize }>,
}

impl HoldLastPredictor {
    pub const MIN_SAMPLES: usize = 1;

    pub fn new(window: usize) -> Self {
        Self {
            window,
            samples: heapless::Vec::new(),
        }
    }

    pub fn update(&mut self, t: u64, x: f64) -> Result<(), PredictorError> {
        if let Some(&(last_t, _)) = self.samples.last()
            && t <= last_t
        {
            return Err(PredictorError::NonMonotonic);
        }
        let _ = self.samples.push((t, x));
        if self.samples.len() > self.window {
            self.samples.remove(0);
        }
        Ok(())
    }

    pub fn reset(&mut self) {
        self.samples.clear();
    }
    pub fn samples(&self) -> &[(u64, f64)] {
        &self.samples
    }
    pub fn state_hash(&self) -> u64 {
        state_hash_u64_pair_slice(&self.samples)
    }
    pub fn predict(&self, _t: u64) -> Option<f64> {
        self.samples.last().map(|&(_, x)| x)
    }
}

impl Predictor for HoldLastPredictor {
    fn reset(&mut self) {
        HoldLastPredictor::reset(self);
    }
    fn update(&mut self, t: u64, x: f64) -> Result<(), PredictorError> {
        HoldLastPredictor::update(self, t, x)
    }
    fn predict(&self, t: u64) -> Option<f64> {
        HoldLastPredictor::predict(self, t)
    }
    fn state_hash(&self) -> u64 {
        HoldLastPredictor::state_hash(self)
    }
}

/// Hold-last predictor for bool, enum, string and list fields.
/// Alloc mode keeps owned Value for compatibility; pool fields enable no-alloc migration.
#[derive(Debug)]
pub struct OpaqueHoldLast {
    #[cfg(feature = "alloc")]
    value: Option<Value>,
    pub kind: Option<OpaqueKind>,
    pub word_off: usize,
    pub byte_off: usize,
    pub len: usize,
}

impl OpaqueHoldLast {
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "alloc")]
            value: None,
            kind: None,
            word_off: 0,
            byte_off: 0,
            len: 0,
        }
    }

    #[cfg(feature = "alloc")]
    pub fn update(&mut self, value: Value) {
        self.value = Some(value);
    }

    pub fn reset(&mut self) {
        #[cfg(feature = "alloc")]
        {
            self.value = None;
        }
        self.kind = None;
        self.len = 0;
        // word_off/byte_off are fixed slot configuration
    }

    #[cfg(feature = "alloc")]
    pub fn predict(&self) -> Option<&Value> {
        self.value.as_ref()
    }

    #[cfg(feature = "alloc")]
    pub fn matches(&self, value: &Value) -> bool {
        self.value.as_ref() == Some(value)
    }

    pub fn state_hash(&self) -> u64 {
        #[cfg(feature = "alloc")]
        if let Some(value) = &self.value {
            return crate::opaque::hash_value(value);
        }
        fnv1a64_update(FNV1A64_OFFSET, &[0])
    }

    /// Configure the fixed pool slot used by this predictor instance.
    pub fn configure_opaque_pool(&mut self, word_off: usize, byte_off: usize) {
        self.word_off = word_off;
        self.byte_off = byte_off;
        self.kind = None;
        self.len = 0;
    }

    // Pool-backed API
    pub fn as_ref<'a>(&self, words: &'a [u64], bytes: &'a [u8]) -> Option<OpaqueRef<'a>> {
        let kind = self.kind?;
        Some(match kind {
            OpaqueKind::Scalar => OpaqueRef::Scalar(words.get(self.word_off).copied()?),
            OpaqueKind::List => {
                OpaqueRef::ListWords(words.get(self.word_off..self.word_off + self.len)?)
            }
            OpaqueKind::Str => OpaqueRef::Str(bytes.get(self.byte_off..self.byte_off + self.len)?),
        })
    }

    pub fn matches_ref(&self, value: OpaqueRef<'_>, words: &[u64], bytes: &[u8]) -> bool {
        self.as_ref(words, bytes)
            .is_some_and(|r| eq_opaque(r, value))
    }

    pub fn update_ref(
        &mut self,
        value: OpaqueRef<'_>,
        words: &mut [u64],
        bytes: &mut [u8],
    ) -> bool {
        match value.kind() {
            OpaqueKind::Scalar => {
                let Some(end) = self.word_off.checked_add(1) else {
                    return false;
                };
                if end > words.len() {
                    return false;
                }
                words[self.word_off] = value.word_iter().next().unwrap_or(0);
                self.len = 1;
            }
            OpaqueKind::List => {
                let Some(end) = self.word_off.checked_add(value.word_iter().count()) else {
                    return false;
                };
                if end > words.len() {
                    return false;
                }
                let Some(len) = value.copy_words_to(&mut words[self.word_off..end]) else {
                    return false;
                };
                self.len = len;
            }
            OpaqueKind::Str => {
                let value_bytes = value.bytes().unwrap_or(&[]);
                let Some(end) = self.byte_off.checked_add(value_bytes.len()) else {
                    return false;
                };
                if end > bytes.len() {
                    return false;
                }
                bytes[self.byte_off..end].copy_from_slice(value_bytes);
                self.len = value_bytes.len();
            }
        }
        self.kind = Some(value.kind());
        #[cfg(feature = "alloc")]
        {
            self.value = None;
        }
        true
    }

    pub fn state_hash_pool(&self, words: &[u64], bytes: &[u8]) -> u64 {
        match self.as_ref(words, bytes) {
            Some(r) => hash_opaque(r),
            None => self.state_hash(),
        }
    }

    #[cfg(feature = "alloc")]
    pub fn predict_value(&self, words: &[u64], bytes: &[u8]) -> Option<Value> {
        let r = self.as_ref(words, bytes)?;
        Some(match r {
            OpaqueRef::Scalar(word) => Value::Scalar(crate::Slot(word)),
            OpaqueRef::Str(bytes) => {
                Value::Str(alloc::string::String::from_utf8_lossy(bytes).into_owned())
            }
            OpaqueRef::ListWords(words) => {
                Value::List(words.iter().map(|&w| crate::Slot(w)).collect())
            }
            OpaqueRef::ListSlots(slots) => Value::List(slots.to_vec()),
        })
    }

    #[cfg(feature = "alloc")]
    pub fn update_value(&mut self, value: &Value, words: &mut [u64], bytes: &mut [u8]) {
        match value {
            Value::Scalar(s) => {
                let w = [s.0];
                let _ = self.update_ref(OpaqueRef::Scalar(w[0]), words, bytes);
            }
            Value::Str(s) => {
                let _ = self.update_ref(OpaqueRef::Str(s.as_bytes()), words, bytes);
            }
            Value::List(items) => {
                let _ = self.update_ref(OpaqueRef::ListSlots(items), words, bytes);
            }
        }
    }
}

impl Default for OpaqueHoldLast {
    fn default() -> Self {
        Self::new()
    }
}

impl Predictor for OpaqueHoldLast {
    fn reset(&mut self) {
        OpaqueHoldLast::reset(self);
    }
    fn update(&mut self, _t: u64, _x: f64) -> Result<(), PredictorError> {
        Ok(())
    }
    fn predict(&self, _t: u64) -> Option<f64> {
        None
    }
    fn state_hash(&self) -> u64 {
        OpaqueHoldLast::state_hash(self)
    }
}

#[cfg(all(test, feature = "alloc"))]
mod tests {
    use super::*;

    #[test]
    fn hold_last_predict_newest_value() {
        let mut predictor = HoldLastPredictor::new(2);
        predictor.update(0, 1.0).unwrap();
        predictor.update(1, 2.0).unwrap();
        assert_eq!(predictor.predict(9), Some(2.0));
    }

    #[test]
    fn opaque_pool_state_hash_matches_legacy() {
        let mut words = [0u64; 8];
        let mut bytes = [0u8; 8];
        let mut p = OpaqueHoldLast::new();
        let w = [1u64];
        assert!(p.update_ref(OpaqueRef::Scalar(w[0]), &mut words, &mut bytes,));
        assert_eq!(p.state_hash_pool(&words, &bytes), 0x7194_F3E5_9AE4_7DCD);

        let mut p = OpaqueHoldLast::new();
        assert!(p.update_ref(OpaqueRef::Str(b"hi"), &mut words, &mut bytes,));
        assert_eq!(p.state_hash_pool(&words, &bytes), 0x2925_2532_49F8_900F);
    }
}
