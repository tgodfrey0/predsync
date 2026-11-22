//! Predictor implementations for numeric and opaque fields.

pub mod hold_last;
pub mod linear;
pub mod poly;

pub use hold_last::{HoldLastPredictor, OpaqueHoldLast};
pub use linear::LinearPredictor;
pub use poly::{CubicPredictor, PolyPredictor, QuadraticPredictor};

/// The predictor kinds allowed in v1 schemas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredictorKind {
    Linear,
    Quadratic,
    Cubic,
    HoldLast,
}

impl PredictorKind {
    pub const fn min_samples(self) -> usize {
        match self {
            Self::Linear => 2,
            Self::Quadratic => 3,
            Self::Cubic => 4,
            Self::HoldLast => 1,
        }
    }
}

/// Errors reported by predictor updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredictorError {
    NonMonotonic,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::state_hash;
    use alloc::string::String;
    use alloc::vec::Vec;

    fn field_value<'a>(text: &'a str, key: &str) -> &'a str {
        let pattern = std::format!("\"{key}\"");
        let start = text
            .find(&pattern)
            .unwrap_or_else(|| panic!("missing field {key}"));
        let rest = &text[start + pattern.len()..];
        let colon = rest
            .find(':')
            .unwrap_or_else(|| panic!("missing value for {key}"));
        rest[colon + 1..].trim_start()
    }

    fn field_string(text: &str, key: &str) -> String {
        let value = field_value(text, key);
        assert!(value.starts_with('"'), "field {key} is not a string");
        let rest = &value[1..];
        let end = rest
            .find('"')
            .unwrap_or_else(|| panic!("unterminated {key}"));
        String::from(&rest[..end])
    }

    fn parse_number(text: &str, from: usize) -> (f64, usize) {
        let bytes = text.as_bytes();
        let mut i = from;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && matches!(bytes[i], b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
        {
            i += 1;
        }
        assert!(i > start, "expected number at offset {from}");
        (text[start..i].parse().unwrap(), i)
    }

    fn field_number(text: &str, key: &str) -> f64 {
        parse_number(field_value(text, key), 0).0
    }

    fn array_body<'a>(text: &'a str, key: &str) -> &'a str {
        let value = field_value(text, key);
        assert!(value.starts_with('['), "field {key} is not an array");
        let mut depth = 0usize;
        for (i, byte) in value.bytes().enumerate() {
            match byte {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        return &value[1..i];
                    }
                }
                _ => {}
            }
        }
        panic!("unterminated array for {key}");
    }

    fn parse_samples(text: &str) -> Vec<(u64, f64)> {
        let body = array_body(text, "samples");
        let bytes = body.as_bytes();
        let mut samples = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
                i += 1;
            }
            if i == bytes.len() {
                break;
            }
            assert_eq!(bytes[i], b'[', "expected sample array");
            let (t, after_t) = parse_number(body, i + 1);
            let comma = after_t
                + body[after_t..]
                    .find(',')
                    .unwrap_or_else(|| panic!("expected comma in sample"));
            let (x, after_x) = parse_number(body, comma + 1);
            samples.push((t as u64, x));
            i = after_x;
            while i < bytes.len() && bytes[i] != b']' {
                i += 1;
            }
            i += 1;
        }
        samples
    }

    fn parse_queries(text: &str) -> Vec<(u64, f64)> {
        let body = array_body(text, "queries");
        let bytes = body.as_bytes();
        let mut queries = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
                i += 1;
            }
            if i == bytes.len() {
                break;
            }
            assert_eq!(bytes[i], b'{', "expected query object");
            let start = i;
            let mut depth = 0usize;
            loop {
                match bytes[i] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            let object = &body[start..=i];
            queries.push((
                field_number(object, "t") as u64,
                field_number(object, "expect"),
            ));
            i += 1;
        }
        queries
    }

    #[test]
    fn min_samples_none_below_threshold() {
        let mut linear = LinearPredictor::new(2);
        assert_eq!(linear.predict(1), None);
        linear.update(0, 0.0).unwrap();
        assert_eq!(linear.predict(1), None);
        linear.update(1, 1.0).unwrap();
        assert_eq!(linear.predict(2), Some(2.0));

        let mut quadratic = QuadraticPredictor::new(3);
        quadratic.update(0, 0.0).unwrap();
        quadratic.update(1, 1.0).unwrap();
        assert_eq!(quadratic.predict(2), None);
        quadratic.update(2, 4.0).unwrap();
        assert_eq!(quadratic.predict(3), Some(9.0));

        let mut cubic = CubicPredictor::new(4);
        for t in 0..3 {
            cubic.update(t, (t * t * t) as f64).unwrap();
        }
        assert_eq!(cubic.predict(3), None);
        cubic.update(3, 27.0).unwrap();
        assert!(cubic.predict(4).is_some());
    }

    #[test]
    fn exact_polynomial_recovered() {
        let mut linear = LinearPredictor::new(3);
        for t in 0..3 {
            linear.update(t, 2.0 * t as f64 - 1.0).unwrap();
        }
        let got = linear.predict(10).unwrap();
        assert!((got - 19.0).abs() <= 1e-9 * 19.0);

        let mut quadratic = QuadraticPredictor::new(5);
        for t in 0..5 {
            quadratic.update(t, (t * t + 3 * t + 1) as f64).unwrap();
        }
        let got = quadratic.predict(5).unwrap();
        assert!((got - 41.0).abs() <= 1e-9 * 41.0);

        let mut cubic = CubicPredictor::new(6);
        for t in 0..6u64 {
            let tf = t as f64;
            cubic.update(t, tf * tf * tf - 2.0 * tf + 5.0).unwrap();
        }
        let got = cubic.predict(6).unwrap();
        assert!((got - 209.0).abs() <= 1e-9 * 209.0);
    }

    #[test]
    fn known_trace_matches_hand_computed() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/vectors");
        let mut checked = 0usize;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy();
            if !name.starts_with("predictor_") || path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let kind = field_string(&text, "kind");
            let window = field_number(&text, "window") as usize;
            let samples = parse_samples(&text);

            for (t, expect) in parse_queries(&text) {
                let got = match kind.as_str() {
                    "linear" => {
                        let mut predictor = LinearPredictor::new(window);
                        for &(t, x) in &samples {
                            predictor.update(t, x).unwrap();
                        }
                        predictor.predict(t)
                    }
                    "quadratic" => {
                        let mut predictor = QuadraticPredictor::new(window);
                        for &(t, x) in &samples {
                            predictor.update(t, x).unwrap();
                        }
                        predictor.predict(t)
                    }
                    "cubic" => {
                        let mut predictor = CubicPredictor::new(window);
                        for &(t, x) in &samples {
                            predictor.update(t, x).unwrap();
                        }
                        predictor.predict(t)
                    }
                    "hold_last" => {
                        let mut predictor = HoldLastPredictor::new(window);
                        for &(t, x) in &samples {
                            predictor.update(t, x).unwrap();
                        }
                        predictor.predict(t)
                    }
                    other => panic!("unknown predictor kind {other}"),
                };
                assert_eq!(got, Some(expect), "trace {}", path.display());
                checked += 1;
            }
        }
        assert!(checked >= 8, "expected at least eight trace queries");
    }

    #[test]
    fn window_slides_at_capacity() {
        let mut predictor = LinearPredictor::new(2);
        predictor.update(0, 0.0).unwrap();
        predictor.update(1, 1.0).unwrap();
        predictor.update(2, 4.0).unwrap();
        assert_eq!(predictor.samples().len(), 2);
        assert_eq!(predictor.samples()[0].0, 1);
        assert_eq!(predictor.predict(3), Some(7.0));
    }

    #[test]
    fn reset_clears_window() {
        let mut predictor = QuadraticPredictor::new(3);
        predictor.update(0, 0.0).unwrap();
        predictor.update(1, 1.0).unwrap();
        predictor.update(2, 4.0).unwrap();
        predictor.reset();
        assert!(predictor.samples().is_empty());
        assert_eq!(predictor.predict(3), None);
        assert_eq!(predictor.state_hash(), state_hash(&[]));
    }

    #[test]
    fn update_non_monotonic_rejected_state_unchanged() {
        let mut predictor = LinearPredictor::new(2);
        predictor.update(0, 0.0).unwrap();
        predictor.update(1, 1.0).unwrap();
        let before = predictor.state_hash();
        assert_eq!(predictor.update(1, 5.0), Err(PredictorError::NonMonotonic));
        assert_eq!(predictor.update(0, 5.0), Err(PredictorError::NonMonotonic));
        assert_eq!(predictor.state_hash(), before);
        assert_eq!(predictor.samples().len(), 2);
        assert_eq!(predictor.predict(2), Some(2.0));
    }

    #[test]
    fn two_instances_identical_outputs_and_hashes() {
        let mut left = CubicPredictor::new(5);
        let mut right = CubicPredictor::new(5);
        for t in 0..5 {
            let x = (t * t * t) as f64;
            left.update(t, x).unwrap();
            right.update(t, x).unwrap();
        }
        assert_eq!(left.predict(100), right.predict(100));
        assert_eq!(left.state_hash(), right.state_hash());
    }

    #[test]
    fn state_hash_equal_iff_windows_equal() {
        let mut left = LinearPredictor::new(3);
        let mut right = LinearPredictor::new(3);
        for t in 0..3 {
            left.update(t, (t * t) as f64).unwrap();
            right.update(t, (t * t) as f64).unwrap();
        }
        assert_eq!(left.state_hash(), right.state_hash());
        right.update(3, 9.0).unwrap();
        assert_ne!(left.state_hash(), right.state_hash());

        let mut other = LinearPredictor::new(3);
        for t in 0..2 {
            other.update(t, (t * t) as f64).unwrap();
        }
        other.update(3, 4.0).unwrap();
        assert_ne!(left.state_hash(), other.state_hash());
    }

    #[test]
    fn singular_pivot_returns_none() {
        let mut quadratic = QuadraticPredictor::new(3);
        let base = 1_000_000_000_000u64;
        for (t, x) in [(0, 0.0), (base, 1.0), (base + 1, 2.0)] {
            quadratic.update(t, x).unwrap();
        }
        assert_eq!(quadratic.predict(base + 2), None);

        let mut cubic = CubicPredictor::new(4);
        for (t, x) in [(0, 0.0), (base, 1.0), (base + 1, 2.0), (base + 2, 3.0)] {
            cubic.update(t, x).unwrap();
        }
        assert_eq!(cubic.predict(base + 3), None);
    }

    #[test]
    fn cubic_large_absolute_times_still_accurate() {
        let base = 1_000_000_000_000u64;
        let mut predictor = CubicPredictor::new(5);
        for k in 0..5u64 {
            predictor.update(base + k, (k * k * k) as f64).unwrap();
        }
        let got = predictor.predict(base + 5).unwrap();
        assert!((got - 125.0).abs() <= 1e-6 * 125.0);

        let mut spaced = CubicPredictor::new(5);
        for k in 0..5u64 {
            spaced.update(base + 2 * k, (k * k * k) as f64).unwrap();
        }
        let got = spaced.predict(base + 10).unwrap();
        assert!((got - 125.0).abs() <= 1e-6 * 125.0);
    }
}
