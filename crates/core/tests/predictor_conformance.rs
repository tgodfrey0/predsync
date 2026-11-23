//! M13a: predictor trait and conformance helper red tests.

use predsync_core::predictor::{LinearPredictor, Predictor, check_predictor};

fn sample_trace_json() -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/vectors/predictor_linear_1.json"),
    )
    .unwrap()
}

#[test]
fn conformance_helper_detects_nondeterminism() {
    let trace = sample_trace_json();
    let mut predictor = LinearPredictor::new(2);
    // Baseline: a deterministic predictor passes.
    check_predictor(&mut predictor, &trace).unwrap();

    // Bad impl: predict mutates state and is not deterministic/stable.
    struct BadPredictor {
        calls: std::cell::Cell<u64>,
    }
    impl Predictor for BadPredictor {
        fn reset(&mut self) {
            self.calls.set(0);
        }
        fn update(
            &mut self,
            _t: u64,
            _x: f64,
        ) -> Result<(), predsync_core::predictor::PredictorError> {
            self.calls.set(self.calls.get() + 1);
            Ok(())
        }
        fn predict(&self, t: u64) -> Option<f64> {
            self.calls.set(self.calls.get() + 1);
            Some(t as f64 + self.calls.get() as f64)
        }
        fn state_hash(&self) -> u64 {
            self.calls.get()
        }
    }

    let mut bad = BadPredictor {
        calls: std::cell::Cell::new(0),
    };
    let err = check_predictor(&mut bad, &trace).unwrap_err();
    let msg = err.to_string().to_lowercase();
    assert!(
        msg.contains("nondetermin")
            || msg.contains("state")
            || msg.contains("finite")
            || msg.contains("reset")
            || msg.contains("predict"),
        "expected nondeterminism/state/finite/reset/predict failure, got: {err}"
    );
}
