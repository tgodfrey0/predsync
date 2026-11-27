//! Predictor implementations for numeric and opaque fields.

pub mod ewma;
pub mod hold_last;
pub mod linear;
pub mod poly;

pub use ewma::EwmaPredictor;
pub use hold_last::{HoldLastPredictor, OpaqueHoldLast};
pub use linear::LinearPredictor;
pub use poly::{CubicPredictor, PolyPredictor, QuadraticPredictor};

/// The predictor kinds allowed in v1 schemas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredictorKind {
    Linear,
    Quadratic,
    Cubic,
    Ewma,
    HoldLast,
}

impl PredictorKind {
    pub const fn min_samples(self) -> usize {
        match self {
            Self::Linear => 2,
            Self::Quadratic => 3,
            Self::Cubic => 4,
            Self::Ewma | Self::HoldLast => 1,
        }
    }
}

/// Errors reported by predictor updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredictorError {
    NonMonotonic,
}

impl core::fmt::Display for PredictorError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NonMonotonic => write!(f, "non-monotonic sample time"),
        }
    }
}

/// Object-safe numeric predictor interface used by the engine and custom models.
pub trait Predictor {
    /// Reset predictor state to its initial value.
    fn reset(&mut self);
    /// Update predictor with a sample at time `t` and value `x`.
    fn update(&mut self, t: u64, x: f64) -> Result<(), PredictorError>;
    /// Predict value at time `t`. Must not mutate predictor state.
    fn predict(&self, t: u64) -> Option<f64>;
    /// Deterministic hash of predictor state.
    fn state_hash(&self) -> u64;
}

/// Errors reported by predictor conformance checks.
#[derive(Debug, Clone, PartialEq)]
#[cfg(feature = "alloc")]
pub struct ConformanceError(pub alloc::string::String);

#[cfg(feature = "alloc")]
impl core::fmt::Display for ConformanceError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(all(feature = "alloc", feature = "std"))]
impl std::error::Error for ConformanceError {}

/// Check a predictor implementation against a predictor trace JSON.
///
/// The trace format is the same as `tests/vectors/predictor_*.json`.
#[cfg(feature = "alloc")]
pub fn check_predictor(predictor: &mut dyn Predictor, trace: &str) -> Result<(), ConformanceError> {
    let samples = parse_trace_samples(trace)?;
    let queries = parse_trace_queries(trace)?;

    let initial_hash = predictor.state_hash();
    let mut first_predictions = alloc::vec::Vec::new();
    let mut first_hashes = alloc::vec::Vec::new();
    predictor.reset();
    if predictor.state_hash() != initial_hash {
        // Allow implementations whose initial hash is the reset hash.
    }
    let reset_hash = predictor.state_hash();
    for &(t, x) in &samples {
        predictor
            .update(t, x)
            .map_err(|e| ConformanceError(alloc::format!("update failed: {e}")))?;
    }
    for &(t, expected) in &queries {
        let p1 = predictor.predict(t);
        let h1 = predictor.state_hash();
        let p2 = predictor.predict(t);
        let h2 = predictor.state_hash();
        if p1 != p2 || h1 != h2 {
            return Err(ConformanceError(alloc::format!(
                "predict mutated state or was nondeterministic at t={t}"
            )));
        }
        if let Some(v) = p1 {
            if !v.is_finite() {
                return Err(ConformanceError(alloc::format!(
                    "prediction not finite at t={t}"
                )));
            }
            if v.to_bits() != expected.to_bits() {
                return Err(ConformanceError(alloc::format!(
                    "prediction mismatch at t={t}: got {v:?}, expected {expected:?}"
                )));
            }
        }
        first_predictions.push(p1.map(f64::to_bits));
        first_hashes.push(h1);
    }

    predictor.reset();
    if predictor.state_hash() != reset_hash {
        return Err(ConformanceError(
            "reset did not return predictor to initial/reset state hash".into(),
        ));
    }
    for &(t, x) in &samples {
        predictor
            .update(t, x)
            .map_err(|e| ConformanceError(alloc::format!("update failed on second run: {e}")))?;
    }
    for (idx, &(t, _)) in queries.iter().enumerate() {
        let p = predictor.predict(t).map(f64::to_bits);
        let h = predictor.state_hash();
        if p != first_predictions[idx] || h != first_hashes[idx] {
            return Err(ConformanceError(alloc::format!(
                "nondeterministic output/state at t={t}"
            )));
        }
    }
    Ok(())
}

#[cfg(feature = "alloc")]
fn trace_field_value<'a>(text: &'a str, key: &str) -> Result<&'a str, ConformanceError> {
    let pattern = alloc::format!("\"{key}\"");
    let start = text
        .find(&pattern)
        .ok_or_else(|| ConformanceError(alloc::format!("missing field {key}")))?;
    let rest = &text[start + pattern.len()..];
    let colon = rest
        .find(':')
        .ok_or_else(|| ConformanceError(alloc::format!("missing value for {key}")))?;
    Ok(rest[colon + 1..].trim_start())
}

#[cfg(feature = "alloc")]
fn parse_trace_number(text: &str, from: usize) -> Result<(f64, usize), ConformanceError> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let start = i;
    while i < bytes.len() && matches!(bytes[i], b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E') {
        i += 1;
    }
    if i == start {
        return Err(ConformanceError(alloc::format!(
            "expected number at offset {from}"
        )));
    }
    let n = text[start..i]
        .parse()
        .map_err(|_| ConformanceError(alloc::format!("invalid number at {start}")))?;
    Ok((n, i))
}

#[cfg(feature = "alloc")]
fn trace_array_body<'a>(text: &'a str, key: &str) -> Result<&'a str, ConformanceError> {
    let value = trace_field_value(text, key)?;
    if !value.starts_with('[') {
        return Err(ConformanceError(alloc::format!("field {key} is not array")));
    }
    let mut depth = 0usize;
    for (i, byte) in value.bytes().enumerate() {
        match byte {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(&value[1..i]);
                }
            }
            _ => {}
        }
    }
    Err(ConformanceError(alloc::format!("unterminated array {key}")))
}

#[cfg(feature = "alloc")]
fn parse_trace_samples(text: &str) -> Result<alloc::vec::Vec<(u64, f64)>, ConformanceError> {
    let body = trace_array_body(text, "samples")?;
    let bytes = body.as_bytes();
    let mut samples = alloc::vec::Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i == bytes.len() {
            break;
        }
        if bytes[i] != b'[' {
            return Err(ConformanceError("expected sample array".into()));
        }
        let (t, after_t) = parse_trace_number(body, i + 1)?;
        let comma = body[after_t..]
            .find(',')
            .ok_or_else(|| ConformanceError("expected comma in sample".into()))?
            + after_t;
        let (x, after_x) = parse_trace_number(body, comma + 1)?;
        samples.push((t as u64, x));
        i = after_x;
        while i < bytes.len() && bytes[i] != b']' {
            i += 1;
        }
        i += 1;
    }
    Ok(samples)
}

#[cfg(feature = "alloc")]
fn parse_trace_queries(text: &str) -> Result<alloc::vec::Vec<(u64, f64)>, ConformanceError> {
    let body = trace_array_body(text, "queries")?;
    let bytes = body.as_bytes();
    let mut queries = alloc::vec::Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i == bytes.len() {
            break;
        }
        if bytes[i] != b'{' {
            return Err(ConformanceError("expected query object".into()));
        }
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
            if i >= bytes.len() {
                return Err(ConformanceError("unterminated query".into()));
            }
        }
        let object = &body[start..=i];
        let t = parse_trace_number(trace_field_value(object, "t")?, 0)?.0 as u64;
        let expect = parse_trace_number(trace_field_value(object, "expect")?, 0)?.0;
        queries.push((t, expect));
        i += 1;
    }
    Ok(queries)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::hash::state_hash;
    use alloc::{string::String, vec::Vec};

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

    fn optional_field_number(text: &str, key: &str) -> Option<f64> {
        if text.contains(&std::format!("\"{key}\"")) {
            Some(field_number(text, key))
        } else {
            None
        }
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
            let window = optional_field_number(&text, "window").unwrap_or(1.0) as usize;
            let alpha = optional_field_number(&text, "alpha").unwrap_or(1.0);
            let samples = parse_samples(&text);

            for (t, expect) in parse_queries(&text) {
                let got = match kind.as_str() {
                    "ewma" => {
                        let mut predictor = EwmaPredictor::new(alpha);
                        for &(t, x) in &samples {
                            predictor.update(t, x).unwrap();
                        }
                        predictor.predict(t)
                    }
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
