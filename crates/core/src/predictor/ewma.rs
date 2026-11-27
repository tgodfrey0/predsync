//! Exponentially weighted moving average predictor for numeric fields.

use super::{Predictor, PredictorError};
use crate::hash::ewma_state_hash;

/// An exponentially weighted moving average (EWMA) predictor.
///
/// The first sample initialises the level exactly. Each later sample updates
/// it in a fixed order with no fused multiply-add:
///
/// ```text
/// level = alpha * x + (1 - alpha) * level
/// ```
///
/// `alpha` must be finite and in `(0, 1]`; a larger value reacts faster to new
/// samples. `alpha = 1` is equivalent to [hold-last](super::HoldLastPredictor)
/// prediction. [`Predictor::predict`] returns the current level for any future
/// tick, so this is a flat forecast. Unlike the polynomial predictors, EWMA
/// needs no window: every accepted sample contributes to the level.
///
/// ```
/// use predsync_core::predictor::{EwmaPredictor, Predictor};
///
/// let mut predictor = EwmaPredictor::new(0.25);
/// assert_eq!(predictor.predict(1), None);
/// predictor.update(0, 4.0).unwrap();
/// predictor.update(1, 8.0).unwrap();
/// assert_eq!(predictor.predict(9), Some(5.0));
/// predictor.update(2, 12.0).unwrap();
/// assert_eq!(predictor.predict(9), Some(6.75));
/// ```
#[derive(Debug, Clone)]
pub struct EwmaPredictor {
    alpha: f64,
    beta: f64,
    level: f64,
    last_t: Option<u64>,
    count: u64,
}

impl EwmaPredictor {
    /// Create a predictor with smoothing factor `alpha`.
    ///
    /// # Panics
    ///
    /// Panics if `alpha` is not finite or is outside `(0, 1]`.
    pub fn new(alpha: f64) -> Self {
        assert!(
            alpha.is_finite() && alpha > 0.0 && alpha <= 1.0,
            "ewma alpha must be finite and in (0, 1]"
        );
        Self {
            alpha,
            beta: 1.0 - alpha,
            level: 0.0,
            last_t: None,
            count: 0,
        }
    }

    /// The smoothing factor supplied to [`Self::new`].
    pub fn alpha(&self) -> f64 {
        self.alpha
    }

    /// The current smoothed level, or `None` before the first sample or when
    /// the level is not finite.
    pub fn level(&self) -> Option<f64> {
        (self.count > 0 && self.level.is_finite()).then_some(self.level)
    }

    /// Number of accepted samples.
    pub fn sample_count(&self) -> u64 {
        self.count
    }

    /// Incorporate a sample at strictly increasing tick `t`.
    pub fn update(&mut self, t: u64, x: f64) -> Result<(), PredictorError> {
        if self.last_t.is_some_and(|last| t <= last) {
            return Err(PredictorError::NonMonotonic);
        }
        if self.count == 0 {
            self.level = x;
        } else {
            self.level = self.alpha * x + self.beta * self.level;
        }
        self.last_t = Some(t);
        self.count += 1;
        Ok(())
    }

    /// Clear the predictor to its initial state.
    pub fn reset(&mut self) {
        self.level = 0.0;
        self.last_t = None;
        self.count = 0;
    }

    /// Deterministic hash of the smoothing factor and current state.
    pub fn state_hash(&self) -> u64 {
        ewma_state_hash(
            self.alpha,
            self.last_t.unwrap_or(0),
            self.count,
            if self.count == 0 { 0.0 } else { self.level },
        )
    }

    /// The current smoothed level, independent of the requested tick.
    pub fn predict(&self, _t: u64) -> Option<f64> {
        self.level()
    }
}

impl Predictor for EwmaPredictor {
    fn reset(&mut self) {
        EwmaPredictor::reset(self);
    }

    fn update(&mut self, t: u64, x: f64) -> Result<(), PredictorError> {
        EwmaPredictor::update(self, t, x)
    }

    fn predict(&self, t: u64) -> Option<f64> {
        EwmaPredictor::predict(self, t)
    }

    fn state_hash(&self) -> u64 {
        EwmaPredictor::state_hash(self)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::predictor::check_predictor;

    #[test]
    fn first_sample_initialises_level() {
        let mut predictor = EwmaPredictor::new(0.25);
        assert_eq!(predictor.predict(0), None);
        predictor.update(3, 7.0).unwrap();
        assert_eq!(predictor.level(), Some(7.0));
        assert_eq!(predictor.sample_count(), 1);
        assert_eq!(predictor.predict(100), Some(7.0));
    }

    #[test]
    fn recurrence_is_bit_exact_and_flat() {
        let mut predictor = EwmaPredictor::new(0.25);
        for &(t, x) in &[(0u64, 4.0f64), (1, 8.0), (2, 12.0)] {
            predictor.update(t, x).unwrap();
        }
        assert_eq!(predictor.level(), Some(6.75));
        for t in [3, 10, 1_000] {
            assert_eq!(predictor.predict(t), Some(6.75));
        }
    }

    #[test]
    fn alpha_one_matches_hold_last() {
        let mut predictor = EwmaPredictor::new(1.0);
        predictor.update(0, 1.25).unwrap();
        predictor.update(7, -3.5).unwrap();
        assert_eq!(predictor.predict(8), Some(-3.5));
    }

    #[test]
    fn irregular_ticks_do_not_change_weighting() {
        let mut predictor = EwmaPredictor::new(0.5);
        predictor.update(0, 0.0).unwrap();
        predictor.update(1_000_000, 8.0).unwrap();
        assert_eq!(predictor.predict(1_000_001), Some(4.0));
    }

    #[test]
    fn reset_returns_initial_state_and_hash() {
        let mut predictor = EwmaPredictor::new(0.3);
        let initial = predictor.state_hash();
        predictor.update(0, 2.0).unwrap();
        assert_ne!(predictor.state_hash(), initial);
        predictor.reset();
        assert_eq!(predictor.state_hash(), initial);
        assert_eq!(predictor.predict(1), None);
        assert_eq!(predictor.sample_count(), 0);
    }

    #[test]
    fn non_monotonic_update_leaves_state_unchanged() {
        let mut predictor = EwmaPredictor::new(0.5);
        predictor.update(0, 2.0).unwrap();
        predictor.update(1, 4.0).unwrap();
        let before = predictor.state_hash();
        assert_eq!(
            predictor.update(1, 100.0),
            Err(PredictorError::NonMonotonic)
        );
        assert_eq!(
            predictor.update(0, 100.0),
            Err(PredictorError::NonMonotonic)
        );
        assert_eq!(predictor.state_hash(), before);
        assert_eq!(predictor.predict(2), Some(3.0));
    }

    #[test]
    fn state_hash_includes_alpha_and_level() {
        let mut left = EwmaPredictor::new(0.25);
        let mut right = EwmaPredictor::new(0.5);
        left.update(0, 1.0).unwrap();
        right.update(0, 1.0).unwrap();
        assert_ne!(left.state_hash(), right.state_hash());

        let mut same = EwmaPredictor::new(0.25);
        same.update(0, 1.0).unwrap();
        assert_eq!(left.state_hash(), same.state_hash());
        right.update(1, 2.0).unwrap();
        assert_ne!(left.state_hash(), right.state_hash());
    }

    #[test]
    fn state_hash_matches_reference_model() {
        let mut predictor = EwmaPredictor::new(0.25);
        assert_eq!(predictor.state_hash(), 0x49A8_D931_C63A_2DF8);
        for &(t, x) in &[(0u64, 4.0f64), (1, 8.0), (2, 12.0)] {
            predictor.update(t, x).unwrap();
        }
        assert_eq!(predictor.state_hash(), 0xC3F8_0FA9_9A5A_E526);
    }

    #[test]
    fn conformance_helper_accepts_ewma() {
        let trace = std::concat!(
            "{\"name\":\"ewma\",\"kind\":\"ewma\",\"alpha\":0.25,",
            "\"samples\":[[0,4.0],[1,8.0]],",
            "\"queries\":[{\"t\":2,\"expect\":5.0}]}"
        );
        let mut predictor = EwmaPredictor::new(0.25);
        check_predictor(&mut predictor, trace).unwrap();
    }

    #[test]
    #[should_panic(expected = "ewma alpha must be finite and in (0, 1]")]
    fn invalid_alpha_panics() {
        let _ = EwmaPredictor::new(0.0);
    }
}
