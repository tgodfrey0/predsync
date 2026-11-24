//! Shared encode statistics for the long-running example senders.
//!
//! Every sender records predicted field counts, byte savings, percentage size
//! reduction and message sizes against a baseline fresh encoder. The same
//! seeded bootstrap is used here and in the Python example so the numbers are
//! comparable.

use std::{println, vec::Vec};

const BOOTSTRAP_RESAMPLES: usize = 2000;
const BOOTSTRAP_SEED: u64 = 20261124;

#[derive(Clone, Copy)]
struct Sample {
    predicted: f64,
    frame_len: usize,
    baseline_len: usize,
    saving: f64,
    reduction: f64,
}

/// Collected per-frame encode statistics.
#[derive(Default)]
pub struct EncodeStats {
    samples: Vec<Sample>,
}

impl EncodeStats {
    /// Create an empty collector.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one encoded frame and its full-value baseline.
    pub fn record(&mut self, predicted: u8, frame_len: usize, baseline_len: usize) {
        let saving = baseline_len as f64 - frame_len as f64;
        let reduction = if baseline_len == 0 {
            0.0
        } else {
            100.0 * saving / baseline_len as f64
        };
        self.samples.push(Sample {
            predicted: f64::from(predicted),
            frame_len,
            baseline_len,
            saving,
            reduction,
        });
    }

    /// Number of recorded frames.
    pub fn frames(&self) -> usize {
        self.samples.len()
    }

    /// Print the median, mean and 95% CI for each metric.
    pub fn report(&self) {
        if self.samples.is_empty() {
            println!("\nNo frames encoded; no statistics to report.");
            return;
        }

        report_column(
            "Fields predicted",
            &column(&self.samples, |sample| sample.predicted),
            "fields/frame",
        );
        report_column(
            "Byte savings vs a full-value frame",
            &column(&self.samples, |sample| sample.saving),
            "bytes/frame",
        );
        report_column(
            "Size reduction vs a full-value frame",
            &column(&self.samples, |sample| sample.reduction),
            "%",
        );

        let max_len = self
            .samples
            .iter()
            .map(|sample| sample.frame_len)
            .max()
            .unwrap_or(0);
        let mean_len = self
            .samples
            .iter()
            .map(|sample| sample.frame_len as f64)
            .sum::<f64>()
            / self.samples.len() as f64;
        println!("\nMax message size: {max_len}B, mean message size: {mean_len:.2}B");

        let saved: f64 = self.samples.iter().map(|sample| sample.saving).sum();
        let baseline: f64 = self
            .samples
            .iter()
            .map(|sample| sample.baseline_len as f64)
            .sum();
        if baseline > 0.0 {
            println!(
                "\nOverall: {:.2}% fewer bytes ({} B saved of {} B baseline)",
                100.0 * saved / baseline,
                saved.round() as usize,
                baseline.round() as usize
            );
        }
    }
}

fn column(samples: &[Sample], select: impl Fn(&Sample) -> f64) -> Vec<f64> {
    samples.iter().map(select).collect()
}

fn report_column(title: &str, values: &[f64], unit: &str) {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let (ci_low, ci_high) = bootstrap_ci(values);

    println!("\n{title} over {} encoded frames ({unit}):", values.len());
    println!("  median  {:8.2}", median(&sorted));
    println!("  mean    {:8.2}", mean);
    println!(
        "  95% CI  {:8.2} .. {:8.2} (bootstrap of the mean, seed={BOOTSTRAP_SEED})",
        ci_low, ci_high
    );
}

fn median(sorted: &[f64]) -> f64 {
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[middle]
    } else {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    }
}

// xorshift64*: deterministic and dependency-free, matching the Python example's
// seeded bootstrap approach.
fn next_random(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

fn bootstrap_ci(values: &[f64]) -> (f64, f64) {
    let n = values.len();
    let mut state = BOOTSTRAP_SEED;
    let mut means = Vec::with_capacity(BOOTSTRAP_RESAMPLES);

    for _ in 0..BOOTSTRAP_RESAMPLES {
        let mut total = 0.0;
        for _ in 0..n {
            let index = (next_random(&mut state) as usize) % n;
            total += values[index];
        }
        means.push(total / n as f64);
    }
    means.sort_by(f64::total_cmp);

    let low = (0.025 * BOOTSTRAP_RESAMPLES as f64) as usize;
    let high = (0.975 * BOOTSTRAP_RESAMPLES as f64) as usize - 1;
    (means[low], means[high])
}

/// Ctrl-C flag used by the long-running senders.
#[cfg(unix)]
pub mod interrupt {
    use std::sync::atomic::{AtomicBool, Ordering};

    static INTERRUPTED: AtomicBool = AtomicBool::new(false);

    extern "C" fn on_signal(_signal: i32) {
        // Atomic store is safe from a signal handler.
        INTERRUPTED.store(true, Ordering::SeqCst);
    }

    /// Install a minimal SIGINT handler.
    pub fn install() {
        unsafe {
            signal(2, on_signal as *const () as usize);
        }
    }

    /// Whether SIGINT has been received.
    pub fn received() -> bool {
        INTERRUPTED.load(Ordering::SeqCst)
    }

    unsafe extern "C" {
        fn signal(signal: i32, handler: usize) -> usize;
    }
}

#[cfg(not(unix))]
pub mod interrupt {
    /// No-op on hosts without POSIX signals.
    pub fn install() {}

    /// Always false without POSIX signals.
    pub fn received() -> bool {
        false
    }
}
