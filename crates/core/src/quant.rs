//! Quantisation, casting and the final value emitted to the receiver.

use crate::slot::ScalarType;

/// Quantisation parameters for one field: step, optional declared range and wire width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuantSpec {
    pub step: f64,
    pub range: Option<(f64, f64)>,
    pub wire_width: u8,
}

fn round_to_i64(x: f64) -> i64 {
    let rounded = libm::round(x);
    if rounded >= i64::MAX as f64 {
        i64::MAX
    } else if rounded <= i64::MIN as f64 {
        i64::MIN
    } else {
        rounded as i64
    }
}

fn signed_bounds(width: u8) -> (i64, i64) {
    match width {
        0 => (0, 0),
        64 => (i64::MIN, i64::MAX),
        w => {
            let half = 1i64 << (w - 1);
            (-half, half - 1)
        }
    }
}

/// Quantise a real value to an integer, reporting whether clamping occurred.
pub fn quantise_q(v: f64, spec: &QuantSpec) -> (i64, bool) {
    let q = round_to_i64(v / spec.step);
    let (lo, hi) = match spec.range {
        Some((lo, hi)) => (round_to_i64(lo / spec.step), round_to_i64(hi / spec.step)),
        None => signed_bounds(spec.wire_width),
    };
    let clamped = q.clamp(lo, hi);
    (clamped, clamped != q)
}

fn clamp_f64(x: f64, lo: f64, hi: f64) -> f64 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

/// The value the receiver emits: cast to the field type, rounded and saturated.
pub fn final_value(x: f64, ty: ScalarType) -> f64 {
    match ty {
        ScalarType::F32 => (x as f32) as f64,
        ScalarType::F64 => x,
        ScalarType::Bool => f64::from(u8::from(x >= 0.5)),
        ScalarType::U8 => clamp_f64(libm::round(x), 0.0, u8::MAX as f64),
        ScalarType::U16 => clamp_f64(libm::round(x), 0.0, u16::MAX as f64),
        ScalarType::U32 => clamp_f64(libm::round(x), 0.0, u32::MAX as f64),
        ScalarType::U64 => clamp_f64(libm::round(x), 0.0, u64::MAX as f64),
        ScalarType::I8 => clamp_f64(libm::round(x), i8::MIN as f64, i8::MAX as f64),
        ScalarType::I16 => clamp_f64(libm::round(x), i16::MIN as f64, i16::MAX as f64),
        ScalarType::I32 => clamp_f64(libm::round(x), i32::MIN as f64, i32::MAX as f64),
        ScalarType::I64 => clamp_f64(libm::round(x), i64::MIN as f64, i64::MAX as f64),
    }
}

/// Dequantise a quantised integer with a single multiplication.
pub fn quantised_value(q: i64, spec: &QuantSpec, ty: ScalarType) -> f64 {
    final_value((q as f64) * spec.step, ty)
}

/// Cast an unquantised real sample.
pub fn raw_value(v: f64, ty: ScalarType) -> f64 {
    final_value(v, ty)
}

/// How a predictor output is delivered to the receiver.
pub fn deliver(p: f64, quant: Option<&QuantSpec>, ty: ScalarType) -> f64 {
    match quant {
        Some(spec) => {
            let (q, _) = quantise_q(p, spec);
            quantised_value(q, spec, ty)
        }
        None => raw_value(p, ty),
    }
}

/// The sender's sample as the receiver would emit it, with saturation reported.
pub fn truth_value(v: f64, quant: Option<&QuantSpec>, ty: ScalarType) -> (f64, Option<i64>, bool) {
    match quant {
        Some(spec) => {
            let (q, saturated) = quantise_q(v, spec);
            (quantised_value(q, spec, ty), Some(q), saturated)
        }
        None => (raw_value(v, ty), None, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tol::{Tolerance, ToleranceMode, within_tol};

    #[test]
    fn quantise_half_away_positive_negative() {
        let spec = QuantSpec {
            step: 1.0,
            range: None,
            wire_width: 32,
        };
        assert_eq!(quantise_q(0.5, &spec), (1, false));
        assert_eq!(quantise_q(-0.5, &spec), (-1, false));
        assert_eq!(quantise_q(1.5, &spec), (2, false));
        assert_eq!(quantise_q(-1.5, &spec), (-2, false));
    }

    #[test]
    fn quantise_clamps_to_range_and_reports() {
        let spec = QuantSpec {
            step: 0.5,
            range: Some((0.0, 4.0)),
            wire_width: 8,
        };
        assert_eq!(quantise_q(1.5, &spec), (3, false));
        assert_eq!(quantise_q(10.0, &spec), (8, true));
        assert_eq!(quantise_q(-10.0, &spec), (0, true));
    }

    #[test]
    fn quantise_no_range_clamps_to_type_width() {
        let spec = QuantSpec {
            step: 1.0,
            range: None,
            wire_width: 8,
        };
        assert_eq!(quantise_q(100.0, &spec), (100, false));
        assert_eq!(quantise_q(200.0, &spec), (127, true));
        assert_eq!(quantise_q(-200.0, &spec), (-128, true));
    }

    #[test]
    fn final_value_f32_rounds_to_f32() {
        let x = 1.234_567_890_123_45f64;
        assert_eq!(final_value(x, ScalarType::F32), (x as f32) as f64);
        assert_eq!(final_value(x, ScalarType::F64), x);
    }

    #[test]
    fn final_value_integer_rounds_and_saturates() {
        assert_eq!(final_value(3.6, ScalarType::I8), 4.0);
        assert_eq!(final_value(-3.6, ScalarType::I8), -4.0);
        assert_eq!(final_value(200.0, ScalarType::U8), 200.0);
        assert_eq!(final_value(300.0, ScalarType::U8), 255.0);
        assert_eq!(final_value(-200.0, ScalarType::I8), -128.0);
    }

    #[test]
    fn final_value_bool_threshold() {
        assert_eq!(final_value(0.49, ScalarType::Bool), 0.0);
        assert_eq!(final_value(0.5, ScalarType::Bool), 1.0);
        assert_eq!(final_value(1.0, ScalarType::Bool), 1.0);
    }

    #[test]
    fn integer_field_truth_11_prediction_10_9() {
        let tol = Tolerance {
            abs: Some(0.05),
            rel: None,
            mode: ToleranceMode::All,
        };
        let truth = final_value(11.0, ScalarType::I32);
        let prediction = 10.9;
        let delivered = deliver(prediction, None, ScalarType::I32);
        assert_eq!(delivered, 11.0);
        assert!(!within_tol(truth, prediction, &tol));
        assert!(within_tol(truth, delivered, &tol));
    }
}
