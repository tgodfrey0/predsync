//! Deterministic signal families used by the guarantee tests.

use predsync_core::{Slot, Value};

use crate::channel::Rng;

/// Schema covering every v1 field family with periodic refresh and reset.
pub const GUARANTEE_SCHEMA: &str = "name: guarantees
sync:
  refresh: 8
  reset: 32
enums:
  - name: Mode
    variants: [Idle, Moving, Fault]
fields:
  - name: piecewise
    type: f64
    quantise: 0.25
    range: [-20.0, 20.0]
    predictor: {kind: linear, window: 3}
    tolerance: {abs: 0.5}
  - name: smooth
    type: f64
    quantise: 0.25
    range: [-20.0, 20.0]
    predictor: {kind: quadratic, window: 4}
    tolerance: {abs: 0.5}
  - name: noisy
    type: f64
    quantise: 0.25
    range: [-20.0, 20.0]
    predictor: {kind: hold_last}
    tolerance: {abs: 0.5}
  - name: constant
    type: f64
    quantise: 0.25
    range: [-20.0, 20.0]
    predictor: {kind: hold_last}
    tolerance: {abs: 0.5}
  - name: zero
    type: f64
    quantise: 0.25
    range: [-20.0, 20.0]
    predictor: {kind: hold_last}
    tolerance: {abs: 0.5}
  - name: mode
    type: Mode
    predictor: {kind: hold_last}
  - name: label
    type: string
    max_len: 8
    predictor: {kind: hold_last}
  - name: samples
    type: \"list[u16]\"
    max_len: 4
    predictor: {kind: hold_last}
";

pub fn guarantee_schema() -> &'static str {
    GUARANTEE_SCHEMA
}

/// Stateful deterministic generator for one seed.
pub struct Signal {
    rng: Rng,
    label: &'static str,
}

pub fn guarantee_signal(seed: u64) -> Signal {
    Signal {
        rng: Rng::new(seed ^ 0xD1B5_4A32_D192_ED03),
        label: "alpha",
    }
}

fn quantise(value: f64) -> f64 {
    ((value / 0.25).round() * 0.25).clamp(-20.0, 20.0)
}

impl Signal {
    /// The value vector for one encoder tick.
    pub fn values(&mut self, index: u64) -> Vec<Value> {
        let piecewise = {
            let slopes = [1.0, -2.0, 0.5, 3.0, -1.0, 0.25];
            let bases = [-16.0, -6.0, 8.0, -12.0, 14.0, 0.0];
            let segment = (index / 7) % slopes.len() as u64;
            let within = index % 7;
            quantise(bases[segment as usize] + slopes[segment as usize] * within as f64)
        };
        let smooth = quantise(6.0 * (index as f64 / 9.0).sin() + index as f64 * 0.1 - 3.0);
        let noisy = quantise(self.rng.below(161) as f64 * 0.25 - 20.0);
        let mode = (index / 5) % 3;
        if index.is_multiple_of(7) {
            self.label = ["alpha", "beta", "gamma"][self.rng.below(3) as usize];
        }
        let length = 1 + (index % 4) as usize;
        let list = (0..length)
            .map(|_| Slot::from_u16(self.rng.below(100) as u16))
            .collect();

        vec![
            Value::Scalar(Slot::from_f64(piecewise)),
            Value::Scalar(Slot::from_f64(smooth)),
            Value::Scalar(Slot::from_f64(noisy)),
            Value::Scalar(Slot::from_f64(3.25)),
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_u64(mode)),
            Value::Str(self.label.to_owned()),
            Value::List(list),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_is_deterministic_per_seed() {
        let mut left = guarantee_signal(11);
        let mut right = guarantee_signal(11);
        assert_eq!(
            (0..20).map(|i| left.values(i)).collect::<Vec<_>>(),
            (0..20).map(|i| right.values(i)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn signal_has_all_families() {
        let mut signal = guarantee_signal(2);
        let values = signal.values(0);
        assert_eq!(values.len(), 8);
        assert!(matches!(values[6], Value::Str(_)));
        assert!(matches!(values[7], Value::List(_)));
    }
}
