//! Tolerance bounds for numeric predictor fields.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tolerance_abs_only() {
        let tol = Tolerance {
            abs: Some(1.0),
            rel: None,
            mode: ToleranceMode::All,
        };
        assert!(within_tol(2.0, 1.0, &tol));
        assert!(!within_tol(2.0, 0.5, &tol));
    }

    #[test]
    fn tolerance_rel_only() {
        let tol = Tolerance {
            abs: None,
            rel: Some(0.1),
            mode: ToleranceMode::All,
        };
        assert!(within_tol(10.0, 9.0, &tol));
        assert!(!within_tol(10.0, 8.0, &tol));
    }

    #[test]
    fn tolerance_both_all() {
        let tol = Tolerance {
            abs: Some(1.0),
            rel: Some(0.1),
            mode: ToleranceMode::All,
        };
        assert!(within_tol(10.0, 9.5, &tol));
        assert!(!within_tol(10.0, 8.0, &tol));
    }

    #[test]
    fn tolerance_both_any() {
        let tol = Tolerance {
            abs: Some(0.5),
            rel: Some(0.1),
            mode: ToleranceMode::Any,
        };
        assert!(within_tol(10.0, 9.0, &tol));
        assert!(!within_tol(10.0, 8.0, &tol));
    }

    #[test]
    fn tolerance_equal_boundary_within() {
        let tol = Tolerance {
            abs: Some(1.0),
            rel: None,
            mode: ToleranceMode::All,
        };
        assert!(within_tol(1.0, 0.0, &tol));
    }

    #[test]
    fn tolerance_zero_truth_exact_match() {
        let tol = Tolerance {
            abs: None,
            rel: Some(0.5),
            mode: ToleranceMode::All,
        };
        assert!(within_tol(0.0, 0.0, &tol));
    }

    #[test]
    fn tolerance_zero_truth_any_difference_fails() {
        let tol = Tolerance {
            abs: None,
            rel: Some(0.5),
            mode: ToleranceMode::All,
        };
        assert!(!within_tol(0.0, 0.1, &tol));
    }
}
