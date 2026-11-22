//! Quantisation, casting and the final value emitted to the receiver.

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
        assert_eq!(final_value(200.0, ScalarType::U8), 255.0);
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
