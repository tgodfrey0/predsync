//! Hold-last predictors for numeric and opaque fields.

use super::{Predictor, PredictorError};
#[cfg(feature = "alloc")]
use crate::Value;
use crate::hash::{FNV1A64_OFFSET, fnv1a64_update, state_hash_u64_pair_slice};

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
        self.samples.push((t, x));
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

    fn predict(&self, _t: u64) -> Option<f64> {
        HoldLastPredictor::predict(self, _t)
    }

    fn state_hash(&self) -> u64 {
        HoldLastPredictor::state_hash(self)
    }
}

/// Hold-last predictor for bool, enum, string and list fields.
#[derive(Debug)]
pub struct OpaqueHoldLast {
    #[cfg(feature = "alloc")]
    value: Option<Value>,
    kind: Option<crate::opaque::OpaqueKind>,
    word_off: usize,
    byte_off: usize,
    len: usize,
}

#[cfg(feature = "alloc")]
fn opaque_hash(value: &Value) -> u64 {
    let mut hash = fnv1a64_update(FNV1A64_OFFSET, &[1]);
    match value {
        Value::Scalar(slot) => hash = fnv1a64_update(hash, &slot.0.to_le_bytes()),
        Value::Str(text) => {
            hash = fnv1a64_update(hash, &(text.len() as u64).to_le_bytes());
            for &byte in text.as_bytes() {
                hash = fnv1a64_update(hash, &u64::from(byte).to_le_bytes());
            }
        }
        Value::List(items) => {
            hash = fnv1a64_update(hash, &(items.len() as u64).to_le_bytes());
            for slot in items {
                hash = fnv1a64_update(hash, &slot.0.to_le_bytes());
            }
        }
    }
    hash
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
        { self.value = None; }
        self.kind = None; self.word_off = 0; self.byte_off = 0; self.len = 0;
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
        {
            match &self.value {
                Some(value) => crate::opaque::hash_value(value),
                None => fnv1a64_update(FNV1A64_OFFSET, &[0]),
            }
        }
        #[cfg(not(feature = "alloc"))]
        {
            fnv1a64_update(FNV1A64_OFFSET, &[0])
        }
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

impl Default for OpaqueHoldLast {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(all(test, feature = "alloc"))]
mod tests {
    use super::*;
    use crate::{Slot, Value};
    use alloc::{string::String, vec, vec::Vec};

    fn scalar(slot: u64) -> Value {
        Value::Scalar(Slot(slot))
    }

    fn hash_of(value: Value) -> u64 {
        let mut predictor = OpaqueHoldLast::new();
        predictor.update(value);
        predictor.state_hash()
    }

    #[test]
    fn hold_last_min_samples_none_below_threshold() {
        let mut predictor = HoldLastPredictor::new(1);
        assert_eq!(predictor.predict(1), None);
        predictor.update(0, 3.5).unwrap();
        assert_eq!(predictor.predict(10), Some(3.5));
    }

    #[test]
    fn hold_last_predict_newest_value() {
        let mut predictor = HoldLastPredictor::new(2);
        predictor.update(0, -2.0).unwrap();
        predictor.update(1, 7.0).unwrap();
        assert_eq!(predictor.predict(5), Some(7.0));
    }

    #[test]
    fn hold_last_window_slides_at_capacity() {
        let mut predictor = HoldLastPredictor::new(2);
        predictor.update(0, 1.0).unwrap();
        predictor.update(1, 2.0).unwrap();
        predictor.update(2, 3.0).unwrap();
        assert_eq!(predictor.samples().len(), 2);
        assert_eq!(predictor.samples()[0].0, 1);
        assert_eq!(predictor.predict(3), Some(3.0));
    }

    #[test]
    fn hold_last_reset_clears_window() {
        let mut predictor = HoldLastPredictor::new(2);
        predictor.update(0, 1.0).unwrap();
        predictor.reset();
        assert!(predictor.samples().is_empty());
        assert_eq!(predictor.predict(1), None);
    }

    #[test]
    fn hold_last_update_non_monotonic_rejected_state_unchanged() {
        let mut predictor = HoldLastPredictor::new(2);
        predictor.update(0, 1.0).unwrap();
        let before = predictor.state_hash();
        assert_eq!(predictor.update(0, 9.0), Err(PredictorError::NonMonotonic));
        assert_eq!(predictor.state_hash(), before);
        assert_eq!(predictor.predict(1), Some(1.0));
    }

    #[test]
    fn hold_last_two_instances_identical_outputs_and_hashes() {
        let mut left = HoldLastPredictor::new(3);
        let mut right = HoldLastPredictor::new(3);
        for t in 0..3 {
            left.update(t, (t * t) as f64).unwrap();
            right.update(t, (t * t) as f64).unwrap();
        }
        assert_eq!(left.predict(10), right.predict(10));
        assert_eq!(left.state_hash(), right.state_hash());
    }

    #[test]
    fn hold_last_state_hash_equal_iff_windows_equal() {
        let mut left = HoldLastPredictor::new(2);
        let mut right = HoldLastPredictor::new(2);
        left.update(0, 1.0).unwrap();
        right.update(0, 1.0).unwrap();
        assert_eq!(left.state_hash(), right.state_hash());
        right.update(1, 2.0).unwrap();
        assert_ne!(left.state_hash(), right.state_hash());
    }

    #[test]
    fn enum_exact_equality() {
        let mut predictor = OpaqueHoldLast::new();
        let moving = scalar(1);
        predictor.update(moving.clone());
        assert!(predictor.matches(&moving));
        assert!(!predictor.matches(&scalar(0)));
        assert!(!predictor.matches(&scalar(2)));
    }

    #[test]
    fn bool_exact_equality() {
        let mut predictor = OpaqueHoldLast::new();
        let yes = scalar(1);
        predictor.update(yes.clone());
        assert!(predictor.matches(&yes));
        assert!(!predictor.matches(&scalar(0)));
    }

    #[test]
    fn string_equal_and_unequal() {
        let mut predictor = OpaqueHoldLast::new();
        let hi = Value::Str(String::from("hi"));
        predictor.update(hi.clone());
        assert!(predictor.matches(&hi));
        assert!(!predictor.matches(&Value::Str(String::from("ho"))));
        assert!(!predictor.matches(&Value::Str(String::from("hi!"))));
    }

    #[test]
    fn list_length_difference_is_inequality() {
        let mut predictor = OpaqueHoldLast::new();
        let list = Value::List(vec![Slot(1), Slot(2)]);
        predictor.update(list.clone());
        assert!(predictor.matches(&list));
        assert!(!predictor.matches(&Value::List(vec![Slot(1)])));
    }

    #[test]
    fn list_element_difference_is_inequality() {
        let mut predictor = OpaqueHoldLast::new();
        let list = Value::List(vec![Slot(1), Slot(2)]);
        predictor.update(list.clone());
        assert!(predictor.matches(&list));
        assert!(!predictor.matches(&Value::List(vec![Slot(1), Slot(3)])));
    }

    #[test]
    fn empty_state_predicts_none() {
        let predictor: OpaqueHoldLast = OpaqueHoldLast::new();
        assert_eq!(predictor.predict(), None);
        assert!(!predictor.matches(&scalar(0)));
    }

    #[test]
    fn reset_clears_value() {
        let mut predictor = OpaqueHoldLast::new();
        predictor.update(scalar(1));
        predictor.reset();
        assert_eq!(predictor.predict(), None);
        assert!(!predictor.matches(&scalar(1)));
    }

    #[test]
    fn opaque_state_hash_equal_iff_values_equal() {
        assert_eq!(hash_of(scalar(1)), 0x7194_F3E5_9AE4_7DCD);
        assert_eq!(
            hash_of(Value::Str(String::from("hi"))),
            0x2925_2532_49F8_900F
        );
        assert_eq!(
            hash_of(Value::List(vec![Slot(1), Slot(2)])),
            0x19EE_6800_0340_976D
        );
        assert_eq!(hash_of(Value::List(Vec::new())), 0x529A_2CDC_8FF5_33AC);
        let empty: OpaqueHoldLast = OpaqueHoldLast::new();
        assert_eq!(empty.state_hash(), 0xAF63_BD4C_8601_B7DF);

        assert_eq!(hash_of(scalar(1)), hash_of(scalar(1)));
        assert_ne!(hash_of(scalar(1)), hash_of(scalar(2)));
        assert_ne!(
            hash_of(Value::List(vec![Slot(1), Slot(2)])),
            hash_of(Value::List(vec![Slot(1)]))
        );
    }
}

/// Pool-backed hold-last predictor for opaque fields (no-alloc).
#[derive(Debug)]
pub struct OpaqueHoldLastPool<'a> {
    state: crate::opaque::OpaquePoolState<'a>,
}

impl<'a> OpaqueHoldLastPool<'a> {
    pub fn new(words: &'a mut [u64], bytes: &'a mut [u8]) -> Self {
        Self {
            state: crate::opaque::OpaquePoolState::new(words, bytes),
        }
    }

    pub fn reset(&mut self) {
        self.state.reset();
    }

    pub fn predict_ref(&self) -> Option<crate::opaque::OpaqueRef<'_>> {
        self.state.as_ref()
    }

    pub fn matches_ref(&self, value: crate::opaque::OpaqueRef<'_>) -> bool {
        self.state.matches(value)
    }

    pub fn update_ref(&mut self, value: crate::opaque::OpaqueRef<'_>) -> Result<(), ()> {
        self.state.set(value)
    }

    pub fn state_hash(&self) -> u64 {
        self.state.hash()
    }
}
