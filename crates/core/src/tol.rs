//! Tolerance bounds for numeric predictor fields.

/// How absolute and relative bounds combine when both are present.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToleranceMode {
    All,
    Any,
}

/// Tolerance bounds on the delivered value of a predictor field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tolerance {
    pub abs: Option<f64>,
    pub rel: Option<f64>,
    pub mode: ToleranceMode,
}

/// Whether `pred` is within `tol` of `truth`; both arguments are final values.
pub fn within_tol(truth: f64, pred: f64, tol: &Tolerance) -> bool {
    let delta = (truth - pred).abs();
    let abs_ok = tol.abs.is_none_or(|bound| delta <= bound);
    let rel_ok = tol.rel.is_none_or(|bound| delta <= bound * truth.abs());
    match (tol.abs, tol.rel) {
        (Some(_), Some(_)) if tol.mode == ToleranceMode::Any => abs_ok || rel_ok,
        _ => abs_ok && rel_ok,
    }
}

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
