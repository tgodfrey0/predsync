//! Polynomial extrapolation for linear, quadratic and cubic predictors.

use super::{Predictor, PredictorError};
use crate::hash::state_hash_u64_pair_slice;

/// A least-squares polynomial predictor of degree `D` over a sliding time window.
#[derive(Debug, Clone)]
pub struct PolyPredictor<const D: usize> {
    window: usize,
    samples: heapless::Vec<(u64, f64), { predsync_schema::MAX_WINDOW as usize }>,
}

/// Degree-1 predictor.
pub type LinearPredictor = PolyPredictor<1>;
/// Degree-2 predictor.
pub type QuadraticPredictor = PolyPredictor<2>;
/// Degree-3 predictor.
pub type CubicPredictor = PolyPredictor<3>;

impl<const D: usize> PolyPredictor<D> {
    /// Minimum number of samples before a prediction is possible.
    pub const MIN_SAMPLES: usize = D + 1;

    pub fn new(window: usize) -> Self {
        assert!(D <= 3, "polynomial degree above 3 is not supported");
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
        while self.samples.len() > self.window {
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

    /// Fit the current window and evaluate the polynomial at `t`.
    pub fn predict(&self, t: u64) -> Option<f64> {
        self.predict_at(t)
    }

    fn predict_at(&self, t: u64) -> Option<f64> {
        let n = self.samples.len();
        let m = Self::MIN_SAMPLES;
        if n < m {
            return None;
        }
        let t0 = self.samples[0].0;
        let span = (self.samples[n - 1].0 - t0) as f64;
        if span == 0.0 {
            return None;
        }

        let mut b = [0.0f64; 7];
        let mut s = [0.0f64; 7];
        for &(ti, xi) in &self.samples {
            let u = (ti - t0) as f64 / span;
            let mut pw = 1.0f64;
            for k in 0..=2 * D {
                if k <= D {
                    b[k] += xi * pw;
                }
                s[k] += pw;
                pw *= u;
            }
        }

        let mut a = [[0.0f64; 4]; 4];
        for row in 0..m {
            a[row][..m].copy_from_slice(&s[row..row + m]);
        }
        let mut rhs = [0.0f64; 4];
        rhs[..m].copy_from_slice(&b[..m]);

        for col in 0..m {
            let mut pivot = col;
            let mut best = a[col][col].abs();
            for (row, values) in a.iter().enumerate().take(m).skip(col + 1) {
                let candidate = values[col].abs();
                if candidate > best {
                    best = candidate;
                    pivot = row;
                }
            }
            if best < 1e-12 {
                return None;
            }
            a.swap(col, pivot);
            rhs.swap(col, pivot);
            let (_, rows) = a.split_at_mut(col);
            let (pivot_row, lower) = rows.split_first_mut()?;
            let (_, rhs_lower) = rhs.split_at_mut(col);
            let (pivot_rhs, lower_rhs) = rhs_lower.split_first_mut()?;
            for (row, rhs) in lower.iter_mut().zip(lower_rhs.iter_mut()) {
                let factor = row[col] / pivot_row[col];
                for (value, pivot_value) in row[col..].iter_mut().zip(pivot_row[col..].iter()) {
                    *value -= factor * pivot_value;
                }
                *rhs -= factor * *pivot_rhs;
            }
        }

        let mut coef = [0.0f64; 4];
        for row in (0..m).rev() {
            let mut sum = rhs[row];
            for col in row + 1..m {
                sum -= a[row][col] * coef[col];
            }
            coef[row] = sum / a[row][row];
        }

        let u = (t - t0) as f64 / span;
        let mut result = coef[D];
        for k in (0..D).rev() {
            result = result * u + coef[k];
        }
        result.is_finite().then_some(result)
    }
}

impl<const D: usize> Predictor for PolyPredictor<D> {
    fn reset(&mut self) {
        PolyPredictor::reset(self);
    }

    fn update(&mut self, t: u64, x: f64) -> Result<(), PredictorError> {
        PolyPredictor::update(self, t, x)
    }

    fn predict(&self, t: u64) -> Option<f64> {
        self.predict_at(t)
    }

    fn state_hash(&self) -> u64 {
        PolyPredictor::state_hash(self)
    }
}
