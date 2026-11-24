use predsync_core::Value;
use predsync_udp_example::{run_loopback_self_test, sample_values};

/// Presence bits and payload, with the sequence, tick and CRC bytes removed.
fn stable_part(frame: &[u8]) -> &[u8] {
    &frame[3..frame.len() - 2]
}

#[test]
fn loopback_recovers_every_frame_and_is_byte_deterministic() {
    let first = run_loopback_self_test(4).expect("loopback self-test");
    let second = run_loopback_self_test(4).expect("repeated loopback self-test");
    assert_eq!(first.len(), 4);
    assert_eq!(first, second);

    let expected = sample_values();
    for (tick, round_trip) in first.iter().enumerate() {
        assert_eq!(round_trip.message_index, 0, "tick {tick}");
        assert_eq!(round_trip.values, expected, "tick {tick}");
        assert_eq!(round_trip.missed, 0, "tick {tick}");
        assert!(!round_trip.resynced, "tick {tick}");
    }

    assert_ne!(
        first[0].frame, first[1].frame,
        "first frame must be a reset"
    );

    // Ignore the sequence number, tick count and CRC: what remains is the
    // presence bits and payload. The linear predictor needs two samples, so
    // the second frame still carries the learned value; from the third frame
    // onward a constant signal is fully predicted and stable.
    assert_ne!(
        stable_part(&first[1].frame),
        stable_part(&first[2].frame),
        "the second frame still carries a learned value"
    );
    assert_eq!(
        stable_part(&first[2].frame),
        stable_part(&first[3].frame),
        "a constant signal should produce stable predicted frames"
    );
    assert!(
        first
            .iter()
            .all(|r| r.values[0] == Value::Scalar(predsync_core::Slot::from_f64(1.25)))
    );
}
