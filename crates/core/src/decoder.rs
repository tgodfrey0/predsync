//! Decoder implementation.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DecodeError, Decoded, Decoder, DecoderConfig, Encoder, EncoderConfig, FieldOut, Presence,
        Slot, Validity, Value,
        bits::write_bits,
        crc::crc16,
        encoder::tests::{Json, json, schema, schema_set, value_for, values_for, vector_paths},
    };
    use alloc::{format, string::String, vec, vec::Vec};
    use predsync_schema::SchemaSet;
    use std::fs;

    const RESYNC_N: u8 = 3;

    fn cfg() -> DecoderConfig {
        DecoderConfig { resync_n: RESYNC_N }
    }

    fn decoder(set: &SchemaSet) -> Decoder {
        Decoder::new(set, cfg()).unwrap()
    }

    fn one_f64(name: &str) -> SchemaSet {
        schema(&[
            &format!("name: {name}"),
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ])
    }

    fn two_f64(name: &str) -> SchemaSet {
        schema(&[
            &format!("name: {name}"),
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: y",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ])
    }

    fn build_frame(
        id: Option<u8>,
        seq: u8,
        ticks: u16,
        presence: &[Presence],
        payload: &[u8],
    ) -> Vec<u8> {
        let mut frame = Vec::new();
        if let Some(id) = id {
            frame.push(id);
        }
        frame.push(seq);
        frame.extend_from_slice(&ticks.to_le_bytes());
        let presence_bytes = (2 * presence.len()).div_ceil(8);
        let mut codes = vec![0u8; presence_bytes];
        for (slot, code) in presence.iter().enumerate() {
            write_bits(&mut codes, slot * 2, 2, *code as u64).unwrap();
        }
        frame.extend_from_slice(&codes);
        frame.extend_from_slice(payload);
        let crc = crc16(&frame);
        frame.extend_from_slice(&crc.to_le_bytes());
        frame
    }

    fn rewrite(frame: &[u8], id_present: bool, seq: u8, ticks: u16) -> Vec<u8> {
        let mut out = frame.to_vec();
        let offset = usize::from(id_present);
        out[offset] = seq;
        out[offset + 1..offset + 3].copy_from_slice(&ticks.to_le_bytes());
        let crc_at = out.len() - 2;
        let crc = crc16(&out[..crc_at]);
        out[crc_at..].copy_from_slice(&crc.to_le_bytes());
        out
    }

    fn corrupt_crc(frame: &[u8]) -> Vec<u8> {
        let mut out = frame.to_vec();
        let last = out.len() - 1;
        out[last] ^= 0xFF;
        out
    }

    fn f64_bytes(value: f64) -> [u8; 8] {
        value.to_bits().to_le_bytes()
    }

    fn str_bytes(text: &str) -> Vec<u8> {
        let mut out = (text.len() as u16).to_le_bytes().to_vec();
        out.extend_from_slice(text.as_bytes());
        out
    }

    fn list_bytes(items: &[u16]) -> Vec<u8> {
        let mut out = (items.len() as u16).to_le_bytes().to_vec();
        for item in items {
            out.extend_from_slice(&item.to_le_bytes());
        }
        out
    }

    fn number(field: &FieldOut) -> f64 {
        match field.value {
            Value::Scalar(slot) => slot.as_f64(),
            _ => panic!("expected numeric field"),
        }
    }

    fn text(field: &FieldOut) -> &str {
        match &field.value {
            Value::Str(value) => value,
            _ => panic!("expected string field"),
        }
    }

    fn hashes(decoder: &Decoder, message_index: usize) -> Vec<u64> {
        decoder.state_hashes(message_index).collect()
    }

    fn encode_series(
        set: &SchemaSet,
        cfg: EncoderConfig,
        samples: &[(u64, Vec<Value>)],
    ) -> Vec<Vec<u8>> {
        let mut encoder = Encoder::new(set, 0, cfg).unwrap();
        let mut out = vec![0u8; 4096];
        samples
            .iter()
            .map(|(ns, values)| {
                let info = encoder.encode(values, *ns, &mut out).unwrap();
                out[..info.len].to_vec()
            })
            .collect()
    }

    #[test]
    fn too_short() {
        let set = one_f64("too_short");
        let mut decoder = decoder(&set);
        assert_eq!(decoder.feed(&[]), Err(DecodeError::TooShort));
        assert_eq!(decoder.feed(&[1, 2, 3]), Err(DecodeError::TooShort));
        assert_eq!(decoder.feed(&[0, 0, 0, 0]), Err(DecodeError::TooShort));
        assert_eq!(decoder.crc_fail_streak(), 0);
    }

    #[test]
    fn crc_mismatch_state_unchanged() {
        let set = one_f64("crc_state");
        let frame = build_frame(None, 0, 1, &[Presence::Reset], &f64_bytes(1.0));
        let mut decoder = decoder(&set);
        decoder.feed(&frame).unwrap();
        let before = hashes(&decoder, 0);
        assert_eq!(
            decoder.feed(&corrupt_crc(&frame)),
            Err(DecodeError::CrcMismatch)
        );
        assert_eq!(hashes(&decoder, 0), before);
        assert_eq!(decoder.crc_fail_streak(), 1);
    }

    #[test]
    fn crc_fail_streak_counts_and_clears() {
        let set = one_f64("crc_streak");
        let frame = build_frame(None, 0, 1, &[Presence::Reset], &f64_bytes(1.0));
        let mut decoder = decoder(&set);
        let bad = corrupt_crc(&frame);
        assert_eq!(decoder.feed(&bad), Err(DecodeError::CrcMismatch));
        assert_eq!(decoder.feed(&bad), Err(DecodeError::CrcMismatch));
        assert_eq!(decoder.crc_fail_streak(), 2);
        decoder.feed(&frame).unwrap();
        assert_eq!(decoder.crc_fail_streak(), 0);
    }

    #[test]
    fn unknown_message_id() {
        let set = schema_set(
            "messages:\n  - name: one\n    id: 10\n    fields:\n      - name: a\n        type: u8\n  - name: two\n    id: 20\n    fields:\n      - name: b\n        type: u8\n",
        );
        let mut decoder = decoder(&set);
        let frame = build_frame(Some(99), 0, 1, &[], &[7]);
        assert_eq!(decoder.feed(&frame), Err(DecodeError::UnknownMessage));
        assert!(hashes(&decoder, 0).is_empty());
        let valid = build_frame(Some(set.messages[0].id), 0, 1, &[], &[7]);
        assert_eq!(decoder.feed(&valid).unwrap().message_index, 0);
    }

    #[test]
    fn malformed_payload_length() {
        let set = one_f64("bad_length");
        let mut decoder = decoder(&set);
        let short = build_frame(None, 0, 1, &[Presence::Reset], &f64_bytes(1.0)[..7]);
        assert_eq!(decoder.feed(&short), Err(DecodeError::Malformed));
        assert!(hashes(&decoder, 0).is_empty());
    }

    #[test]
    fn malformed_out_of_range_value() {
        let set = schema(&[
            "name: bad_enum",
            "enums:",
            "  - name: Status",
            "    variants: [Idle, Moving, Fault]",
            "fields:",
            "  - name: state",
            "    type: Status",
            "    predictor: {kind: hold_last}",
        ]);
        let mut decoder = decoder(&set);
        let frame = build_frame(None, 0, 1, &[Presence::Reset], &[3]);
        assert_eq!(decoder.feed(&frame), Err(DecodeError::Malformed));
        assert!(hashes(&decoder, 0).is_empty());
    }

    #[test]
    fn stale_frame_rejected_state_unchanged_except_counters() {
        let set = one_f64("stale_state");
        let samples = vec![
            (1_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
            (2_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
        ];
        let frames = encode_series(&set, EncoderConfig::default(), &samples);
        let mut decoder = decoder(&set);
        decoder.feed(&frames[0]).unwrap();
        let before = hashes(&decoder, 0);
        let stale = rewrite(&frames[1], false, 0, 3);
        assert_eq!(decoder.feed(&stale), Err(DecodeError::StaleFrame));
        assert_eq!(hashes(&decoder, 0), before);
        let stale_again = rewrite(&frames[1], false, 0, 4);
        assert_eq!(decoder.feed(&stale_again), Err(DecodeError::StaleFrame));
        assert_eq!(hashes(&decoder, 0), before);
        let resync = rewrite(&frames[1], false, 0, 5);
        assert_eq!(decoder.feed(&resync).unwrap().missed, 0);
    }

    #[test]
    fn duplicate_frame_rejected() {
        let set = one_f64("duplicate");
        let frame = build_frame(None, 0, 1, &[Presence::Reset], &f64_bytes(2.0));
        let mut decoder = decoder(&set);
        decoder.feed(&frame).unwrap();
        let before = hashes(&decoder, 0);
        assert_eq!(decoder.feed(&frame), Err(DecodeError::StaleFrame));
        assert_eq!(hashes(&decoder, 0), before);
        assert_eq!(decoder.crc_fail_streak(), 0);
    }

    #[test]
    fn dt_zero_rejected_state_unchanged() {
        let set = one_f64("dt_zero");
        let samples = vec![
            (1_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
            (2_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
        ];
        let frames = encode_series(&set, EncoderConfig::default(), &samples);
        let mut decoder = decoder(&set);
        decoder.feed(&frames[0]).unwrap();
        let before = hashes(&decoder, 0);
        let zero_dt = rewrite(&frames[1], false, 1, 1);
        assert_eq!(decoder.feed(&zero_dt), Err(DecodeError::Malformed));
        assert_eq!(hashes(&decoder, 0), before);
        let decoded = decoder.feed(&frames[1]).unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Predicted);
        assert_eq!(number(&decoded.fields[0]), 1.0);
    }

    #[test]
    fn gap_1_to_127_accepted_as_missed() {
        let set = one_f64("gap_small");
        let samples = vec![
            (1_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
            (2_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
        ];
        let frames = encode_series(&set, EncoderConfig::default(), &samples);
        let mut decoder = decoder(&set);
        decoder.feed(&frames[0]).unwrap();
        let gap = rewrite(&frames[1], false, 2, 3);
        let decoded = decoder.feed(&gap).unwrap();
        assert_eq!(decoded.missed, 2);
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
    }

    #[test]
    fn gap_128_to_255_resyncs_after_resync_n() {
        let set = one_f64("gap_large");
        let frame = build_frame(None, 0, 1, &[Presence::Reset], &f64_bytes(1.0));
        let mut decoder = decoder(&set);
        decoder.feed(&frame).unwrap();
        assert_eq!(
            decoder.feed(&rewrite(&frame, false, 254, 2)),
            Err(DecodeError::StaleFrame)
        );
        assert_eq!(
            decoder.feed(&rewrite(&frame, false, 255, 3)),
            Err(DecodeError::StaleFrame)
        );
        let decoded = decoder.feed(&rewrite(&frame, false, 0, 4)).unwrap();
        assert!(!decoded.resynced);
        assert_eq!(decoded.missed, 0);
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
    }

    #[test]
    fn gap_256_blind_spot_documented() {
        let set = one_f64("blind_spot");
        let samples = vec![
            (1_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
            (2_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
        ];
        let frames = encode_series(&set, EncoderConfig::default(), &samples);
        let mut decoder = decoder(&set);
        decoder.feed(&frames[0]).unwrap();
        // Exactly 256 missed frames wrap the sequence number back to the expected
        // value. The gap is invisible; this is the documented blind spot.
        let blind = rewrite(&frames[1], false, 0, 2);
        let decoded = decoder.feed(&blind).unwrap();
        assert_eq!(decoded.missed, 0);
        assert_eq!(decoded.fields[0].validity, Validity::Predicted);
    }

    #[test]
    fn silence_beyond_tick_wrap_marks_unknown_and_reset_recovers() {
        let set = one_f64("tick_wrap");
        let mut decoder = decoder(&set);
        let first = build_frame(None, 0, u16::MAX, &[Presence::Reset], &f64_bytes(1.0));
        decoder.feed(&first).unwrap();
        let gap = build_frame(None, 10, 0, &[Presence::Predicted], &[]);
        let decoded = decoder.feed(&gap).unwrap();
        assert_eq!(decoded.missed, 10);
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        let recovered = build_frame(None, 11, 1, &[Presence::Reset], &f64_bytes(3.0));
        let decoded = decoder.feed(&recovered).unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        assert_eq!(number(&decoded.fields[0]), 3.0);
    }

    #[test]
    fn first_frame_all_unknown_then_reset_makes_trusted() {
        let set = one_f64("unknown_first");
        let mut decoder = decoder(&set);
        let predicted = build_frame(None, 0, 1, &[Presence::Predicted], &[]);
        let decoded = decoder.feed(&predicted).unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        let decoded = decoder
            .feed(&build_frame(
                None,
                1,
                2,
                &[Presence::Reset],
                &f64_bytes(4.0),
            ))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        let decoded = decoder
            .feed(&build_frame(None, 2, 3, &[Presence::Predicted], &[]))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Predicted);
        assert_eq!(number(&decoded.fields[0]), 4.0);
    }

    #[test]
    fn gap_marks_all_fields_unknown() {
        let set = two_f64("gap_all_unknown");
        let mut decoder = decoder(&set);
        let mut payload = f64_bytes(1.0).to_vec();
        payload.extend_from_slice(&f64_bytes(2.0));
        decoder
            .feed(&build_frame(
                None,
                0,
                1,
                &[Presence::Reset, Presence::Reset],
                &payload,
            ))
            .unwrap();
        let decoded = decoder
            .feed(&build_frame(
                None,
                2,
                2,
                &[Presence::Predicted, Presence::Predicted],
                &[],
            ))
            .unwrap();
        assert_eq!(decoded.missed, 2);
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        assert_eq!(decoded.fields[1].validity, Validity::Unknown);
    }

    #[test]
    fn predicted_never_emitted_from_untrusted_field() {
        let set = one_f64("no_untrusted_prediction");
        let mut decoder = decoder(&set);
        let predicted = build_frame(None, 0, 1, &[Presence::Predicted], &[]);
        assert_eq!(
            decoder.feed(&predicted).unwrap().fields[0].validity,
            Validity::Unknown
        );
        let predicted = build_frame(None, 1, 2, &[Presence::Predicted], &[]);
        assert_eq!(
            decoder.feed(&predicted).unwrap().fields[0].validity,
            Validity::Unknown
        );
    }

    #[test]
    fn refresh_mismatch_marks_resync() {
        let set = one_f64("refresh_resync");
        let mut decoder = decoder(&set);
        decoder
            .feed(&build_frame(
                None,
                0,
                1,
                &[Presence::Reset],
                &f64_bytes(1.0),
            ))
            .unwrap();
        let decoded = decoder
            .feed(&build_frame(
                None,
                1,
                2,
                &[Presence::Refresh],
                &f64_bytes(5.0),
            ))
            .unwrap();
        assert!(decoded.resynced);
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        assert_eq!(number(&decoded.fields[0]), 5.0);
        let decoded = decoder
            .feed(&build_frame(None, 2, 3, &[Presence::Predicted], &[]))
            .unwrap();
        assert!(!decoded.resynced);
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        let decoded = decoder
            .feed(&build_frame(
                None,
                3,
                4,
                &[Presence::Reset],
                &f64_bytes(6.0),
            ))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
    }

    #[test]
    fn reset_restores_equal_state_hash() {
        let set = schema(&[
            "name: reset_hash",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    quantise: 0.25",
            "    predictor: {kind: linear, window: 3}",
            "    tolerance: {abs: 0.5}",
        ]);
        let mut decoder = decoder(&set);
        let reset = build_frame(None, 0, 7, &[Presence::Reset], &f64_bytes(2.0));
        decoder.feed(&reset).unwrap();
        let mut encoder = Encoder::new(&set, 0, EncoderConfig::default()).unwrap();
        let mut out = vec![0u8; 64];
        encoder
            .encode(&[Value::Scalar(Slot::from_f64(2.0))], 7_000_000, &mut out)
            .unwrap();
        assert_eq!(
            hashes(&decoder, 0),
            encoder.state_hashes().collect::<Vec<_>>()
        );
        let bad_refresh = build_frame(None, 1, 8, &[Presence::Refresh], &f64_bytes(9.0));
        decoder.feed(&bad_refresh).unwrap();
        assert_ne!(
            hashes(&decoder, 0),
            encoder.state_hashes().collect::<Vec<_>>()
        );
        decoder
            .feed(&build_frame(
                None,
                2,
                9,
                &[Presence::Reset],
                &f64_bytes(2.0),
            ))
            .unwrap();
        let mut fresh = Encoder::new(&set, 0, EncoderConfig::default()).unwrap();
        fresh
            .encode(&[Value::Scalar(Slot::from_f64(2.0))], 9_000_000, &mut out)
            .unwrap();
        assert_eq!(
            hashes(&decoder, 0),
            fresh.state_hashes().collect::<Vec<_>>()
        );
    }

    #[test]
    fn included_after_gap_delivers_value_but_stays_unknown() {
        let set = one_f64("included_after_gap");
        let mut decoder = decoder(&set);
        decoder
            .feed(&build_frame(
                None,
                0,
                1,
                &[Presence::Reset],
                &f64_bytes(1.0),
            ))
            .unwrap();
        let decoded = decoder
            .feed(&build_frame(
                None,
                2,
                2,
                &[Presence::Included],
                &f64_bytes(7.0),
            ))
            .unwrap();
        assert_eq!(decoded.missed, 2);
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        assert_eq!(number(&decoded.fields[0]), 7.0);
        let decoded = decoder
            .feed(&build_frame(None, 3, 3, &[Presence::Predicted], &[]))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
    }

    #[test]
    fn transition_table_covers_every_presence_and_prior_state() {
        #[derive(Clone, Copy)]
        enum Prior {
            Trusted,
            Unknown,
            ReSync,
        }

        let set = one_f64("transition_table");
        for prior in [Prior::Trusted, Prior::Unknown, Prior::ReSync] {
            for presence in [
                Presence::Predicted,
                Presence::Included,
                Presence::Refresh,
                Presence::Reset,
            ] {
                let mut decoder = decoder(&set);
                let (mut seq, mut ticks) = (0u8, 1u16);
                match prior {
                    Prior::Trusted => {
                        decoder
                            .feed(&build_frame(
                                None,
                                0,
                                1,
                                &[Presence::Reset],
                                &f64_bytes(1.0),
                            ))
                            .unwrap();
                        seq = 1;
                        ticks = 2;
                    }
                    Prior::Unknown => {
                        decoder
                            .feed(&build_frame(None, 0, 1, &[Presence::Predicted], &[]))
                            .unwrap();
                        seq = 1;
                        ticks = 2;
                    }
                    Prior::ReSync => {
                        decoder
                            .feed(&build_frame(
                                None,
                                0,
                                1,
                                &[Presence::Reset],
                                &f64_bytes(1.0),
                            ))
                            .unwrap();
                        decoder
                            .feed(&build_frame(
                                None,
                                1,
                                2,
                                &[Presence::Refresh],
                                &f64_bytes(8.0),
                            ))
                            .unwrap();
                        seq = 2;
                        ticks = 3;
                    }
                }
                let payload = if presence == Presence::Predicted {
                    &[][..]
                } else {
                    &f64_bytes(2.0)[..]
                };
                let decoded = decoder
                    .feed(&build_frame(None, seq, ticks, &[presence], payload))
                    .unwrap();
                let expected_resync =
                    matches!(prior, Prior::Trusted) && presence == Presence::Refresh;
                assert_eq!(decoded.resynced, expected_resync, "{presence:?} {prior:?}");
                let expected_validity = match presence {
                    Presence::Predicted => {
                        if matches!(prior, Prior::Trusted) {
                            Validity::Predicted
                        } else {
                            Validity::Unknown
                        }
                    }
                    _ => Validity::Valid,
                };
                assert_eq!(
                    decoded.fields[0].validity, expected_validity,
                    "{presence:?} {prior:?}"
                );
                let probe = decoder
                    .feed(&build_frame(
                        None,
                        seq + 1,
                        ticks + 1,
                        &[Presence::Predicted],
                        &[],
                    ))
                    .unwrap();
                let state_is_trusted = matches!(presence, Presence::Reset)
                    || (matches!(prior, Prior::Trusted) && presence == Presence::Included);
                let expected_probe = if state_is_trusted {
                    Validity::Predicted
                } else {
                    Validity::Unknown
                };
                assert_eq!(
                    probe.fields[0].validity, expected_probe,
                    "{presence:?} {prior:?}"
                );
            }
        }
    }

    #[test]
    fn multi_message_dispatch_by_id() {
        let set = schema_set(
            "messages:\n  - name: one\n    id: 10\n    fields:\n      - name: a\n        type: u8\n  - name: two\n    id: 20\n    fields:\n      - name: b\n        type: u8\n",
        );
        let mut decoder = decoder(&set);
        let first = build_frame(Some(10), 0, 1, &[], &[7]);
        let decoded = decoder.feed(&first).unwrap();
        assert_eq!(decoded.message_index, 0);
        assert_eq!(number(&decoded.fields[0]), 7.0);
        let second = build_frame(Some(20), 0, 1, &[], &[9]);
        let decoded = decoder.feed(&second).unwrap();
        assert_eq!(decoded.message_index, 1);
        assert_eq!(number(&decoded.fields[0]), 9.0);
        let third = build_frame(Some(10), 1, 2, &[], &[8]);
        let decoded = decoder.feed(&third).unwrap();
        assert_eq!(decoded.message_index, 0);
        assert_eq!(number(&decoded.fields[0]), 8.0);
    }

    #[test]
    fn fields_without_predictor_always_valid() {
        let set = schema(&[
            "name: mixed_fields",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: raw",
            "    type: u16",
        ]);
        let mut decoder = decoder(&set);
        let mut payload = 42u16.to_le_bytes().to_vec();
        decoder
            .feed(&build_frame(None, 0, 1, &[Presence::Reset], &payload))
            .unwrap();
        payload = 43u16.to_le_bytes().to_vec();
        let decoded = decoder
            .feed(&build_frame(None, 2, 2, &[Presence::Predicted], &payload))
            .unwrap();
        assert_eq!(decoded.missed, 2);
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        assert_eq!(decoded.fields[1].validity, Validity::Valid);
        assert_eq!(number(&decoded.fields[1]), 43.0);
    }

    #[test]
    fn output_independent_of_encoder_tick_ns() {
        let set = schema(&[
            "name: tick_scale",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    quantise: 0.25",
            "    predictor: {kind: linear, window: 3}",
            "    tolerance: {abs: 0.25}",
        ]);
        let inputs = [
            (1_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
            (2_000_000, vec![Value::Scalar(Slot::from_f64(2.0))]),
            (3_000_000, vec![Value::Scalar(Slot::from_f64(3.0))]),
            (4_000_000, vec![Value::Scalar(Slot::from_f64(4.0))]),
        ];
        let slow = EncoderConfig {
            tick_ns: 1_000_000,
            max_resets_per_frame: None,
        };
        let fast = EncoderConfig {
            tick_ns: 1_000,
            max_resets_per_frame: None,
        };
        let slow_frames = encode_series(&set, slow, &inputs);
        let fast_frames = encode_series(&set, fast, &inputs);
        let mut slow_decoder = decoder(&set);
        let mut fast_decoder = decoder(&set);
        for (slow_frame, fast_frame) in slow_frames.iter().zip(&fast_frames) {
            let a = slow_decoder.feed(slow_frame).unwrap();
            let b = fast_decoder.feed(fast_frame).unwrap();
            assert_eq!(a.fields, b.fields);
            assert_eq!(a.missed, b.missed);
            assert_eq!(a.resynced, b.resynced);
        }
    }

    fn decode_error_kind(error: &DecodeError) -> &'static str {
        match error {
            DecodeError::TooShort => "TooShort",
            DecodeError::CrcMismatch => "CrcMismatch",
            DecodeError::UnknownMessage => "UnknownMessage",
            DecodeError::Malformed => "Malformed",
            DecodeError::StaleFrame => "StaleFrame",
        }
    }

    fn hex_bytes(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
            .collect()
    }

    fn check_vector_field(
        message: &predsync_schema::MessageSchema,
        expected: &Json,
        actual: &FieldOut,
        index: usize,
    ) {
        let validity = match expected.get("validity").unwrap() {
            Json::Str(text) => text.as_str(),
            _ => panic!("invalid validity"),
        };
        assert_eq!(
            actual.validity,
            match validity {
                "Valid" => Validity::Valid,
                "Predicted" => Validity::Predicted,
                "Unknown" => Validity::Unknown,
                "ReSync" => Validity::ReSync,
                other => panic!("unknown validity {other}"),
            },
            "field {index}"
        );
        let expected_value = expected.get("value").unwrap();
        if matches!(expected_value, Json::Null) {
            assert_eq!(actual.value, Value::Scalar(Slot(0)));
            return;
        }
        let wanted = value_for(message, index, expected_value);
        assert_eq!(actual.value, wanted, "field {index}");
    }

    #[test]
    fn decoded_values_match_reference_vectors() {
        for path in vector_paths() {
            let name = path.file_name().unwrap().to_string_lossy();
            if name.starts_with("predictor_") || name == "message_ids.json" {
                continue;
            }
            let vector = json(&fs::read_to_string(&path).unwrap());
            let yaml = vector.get("schema_yaml").unwrap().as_str();
            let set = schema_set(yaml);
            let encoder_cfg = {
                let cfg = vector.get("encoder").unwrap();
                let max_resets = match cfg.get("max_resets_per_frame").unwrap() {
                    Json::Null => None,
                    value => Some(value.as_u64() as u8),
                };
                EncoderConfig {
                    tick_ns: cfg.get("tick_ns").unwrap().as_u64(),
                    max_resets_per_frame: max_resets,
                }
            };
            let decoder_cfg = DecoderConfig {
                resync_n: vector
                    .get("decoder")
                    .unwrap()
                    .get("resync_n")
                    .unwrap()
                    .as_u64() as u8,
            };
            let mut encoder = Encoder::new(&set, 0, encoder_cfg).unwrap();
            let mut decoder = Decoder::new(&set, decoder_cfg).unwrap();
            let mut frames: Vec<Option<Vec<u8>>> = Vec::new();
            let mut last_decoded: Option<Decoded> = None;
            let mut last_error: Option<DecodeError> = None;
            let mut out = vec![0u8; 4096];

            for (step_index, step) in vector.get("steps").unwrap().as_array().iter().enumerate() {
                let op = step.get("op").unwrap().as_str();
                let expect = step.get("expect");
                match op {
                    "encode" => {
                        last_decoded = None;
                        last_error = None;
                        let values =
                            values_for(&set.messages[0], step.get("values").unwrap().as_array());
                        let result =
                            encoder.encode(&values, step.get("now_ns").unwrap().as_u64(), &mut out);
                        match result {
                            Ok(info) => {
                                frames.push(Some(out[..info.len].to_vec()));
                            }
                            Err(_) => frames.push(None),
                        }
                        if let Some(wanted) = expect.and_then(|e| e.get("error")) {
                            assert!(
                                frames.last().unwrap().is_none(),
                                "{name} step {step_index}: expected encode error {}",
                                wanted.as_str()
                            );
                        }
                    }
                    "deliver" | "feed_hex" => {
                        last_decoded = None;
                        last_error = None;
                        let frame = if op == "deliver" {
                            let from = step.get("from_step").unwrap().as_u64() as usize;
                            frames[from].clone().unwrap()
                        } else {
                            hex_bytes(step.get("hex").unwrap().as_str())
                        };
                        match decoder.feed(&frame) {
                            Ok(decoded) => last_decoded = Some(decoded),
                            Err(error) => last_error = Some(error),
                        }
                        if let Some(wanted) = expect.and_then(|e| e.get("error")) {
                            let actual = last_error.as_ref().unwrap_or_else(|| {
                                panic!(
                                    "{name} step {step_index}: expected error {}",
                                    wanted.as_str()
                                )
                            });
                            assert_eq!(
                                decode_error_kind(actual),
                                wanted.as_str(),
                                "{name} step {step_index}"
                            );
                        }
                    }
                    "expect_decoded" => {
                        assert!(
                            last_error.is_none(),
                            "{name} step {step_index}: decoded after error"
                        );
                        let decoded = last_decoded.as_ref().unwrap_or_else(|| {
                            panic!("{name} step {step_index}: no decoded result")
                        });
                        let message = &set.messages[decoded.message_index];
                        let step_expect = expect.unwrap_or(step);
                        for (index, expected) in step_expect
                            .get("fields")
                            .unwrap()
                            .as_array()
                            .iter()
                            .enumerate()
                        {
                            check_vector_field(message, expected, &decoded.fields[index], index);
                        }
                        if let Some(missed) = step_expect.get("missed") {
                            assert_eq!(
                                i128::from(decoded.missed),
                                missed.as_f64() as i128,
                                "{name} step {step_index}"
                            );
                        }
                        if let Some(resynced) = step_expect.get("resynced") {
                            assert_eq!(
                                decoded.resynced,
                                resynced.as_bool(),
                                "{name} step {step_index}"
                            );
                        }
                    }
                    "drop" => {}
                    other => panic!("unknown vector op {other}"),
                }
            }
        }
    }

    #[test]
    fn length_above_max_len_rejected_before_allocation() {
        let set = schema(&[
            "name: long_string",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 2",
        ]);
        let mut decoder = decoder(&set);
        let mut payload = 3u16.to_le_bytes().to_vec();
        payload.extend_from_slice(b"abc");
        assert_eq!(
            decoder.feed(&build_frame(None, 0, 1, &[], &payload)),
            Err(DecodeError::Malformed)
        );
    }

    #[test]
    fn length_exceeding_remaining_bits_rejected() {
        let set = schema(&[
            "name: short_string",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
        ]);
        let mut decoder = decoder(&set);
        let mut payload = 5u16.to_le_bytes().to_vec();
        payload.extend_from_slice(b"ab");
        assert_eq!(
            decoder.feed(&build_frame(None, 0, 1, &[], &payload)),
            Err(DecodeError::Malformed)
        );
    }

    #[test]
    fn trailing_or_missing_payload_bits_rejected() {
        let set = schema(&[
            "name: payload_length",
            "fields:",
            "  - name: raw",
            "    type: u8",
        ]);
        let mut decoder = decoder(&set);
        assert_eq!(
            decoder.feed(&build_frame(None, 0, 1, &[], &[])),
            Err(DecodeError::Malformed)
        );
        assert_eq!(
            decoder.feed(&build_frame(None, 0, 1, &[], &[7, 8])),
            Err(DecodeError::Malformed)
        );
    }

    #[test]
    fn invalid_utf8_rejected_state_unchanged() {
        let set = schema(&[
            "name: bad_utf8",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
        ]);
        let mut decoder = decoder(&set);
        let mut valid = f64_bytes(1.0).to_vec();
        valid.extend_from_slice(&str_bytes("ok"));
        decoder
            .feed(&build_frame(None, 0, 1, &[Presence::Reset], &valid))
            .unwrap();
        let before = hashes(&decoder, 0);
        let mut bad = 1u16.to_le_bytes().to_vec();
        bad.push(0xFF);
        assert_eq!(
            decoder.feed(&build_frame(None, 1, 2, &[Presence::Predicted], &bad,)),
            Err(DecodeError::Malformed)
        );
        assert_eq!(hashes(&decoder, 0), before);
    }

    #[test]
    fn enum_index_out_of_range_rejected_state_unchanged() {
        let set = schema(&[
            "name: bad_enum_after_reset",
            "enums:",
            "  - name: Status",
            "    variants: [Idle, Moving, Fault]",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: state",
            "    type: Status",
        ]);
        let mut decoder = decoder(&set);
        let mut valid = f64_bytes(1.0).to_vec();
        valid.push(1);
        decoder
            .feed(&build_frame(None, 0, 1, &[Presence::Reset], &valid))
            .unwrap();
        let before = hashes(&decoder, 0);
        assert_eq!(
            decoder.feed(&build_frame(None, 1, 2, &[Presence::Predicted], &[3],)),
            Err(DecodeError::Malformed)
        );
        assert_eq!(hashes(&decoder, 0), before);
    }

    #[test]
    fn opaque_predicted_emits_last_value() {
        let set = schema(&[
            "name: opaque_predicted",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
            "    predictor: {kind: hold_last}",
        ]);
        let mut decoder = decoder(&set);
        decoder
            .feed(&build_frame(
                None,
                0,
                1,
                &[Presence::Reset],
                &str_bytes("alpha"),
            ))
            .unwrap();
        let decoded = decoder
            .feed(&build_frame(None, 1, 2, &[Presence::Predicted], &[]))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Predicted);
        assert_eq!(text(&decoded.fields[0]), "alpha");
    }

    #[test]
    fn opaque_refresh_mismatch_marks_resync() {
        let set = schema(&[
            "name: opaque_refresh",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
            "    predictor: {kind: hold_last}",
        ]);
        let mut decoder = decoder(&set);
        decoder
            .feed(&build_frame(
                None,
                0,
                1,
                &[Presence::Reset],
                &str_bytes("alpha"),
            ))
            .unwrap();
        let decoded = decoder
            .feed(&build_frame(
                None,
                1,
                2,
                &[Presence::Refresh],
                &str_bytes("beta"),
            ))
            .unwrap();
        assert!(decoded.resynced);
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        assert_eq!(text(&decoded.fields[0]), "beta");
        let decoded = decoder
            .feed(&build_frame(None, 2, 3, &[Presence::Predicted], &[]))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
    }

    #[test]
    fn opaque_unknown_after_gap_until_reset() {
        let set = schema(&[
            "name: opaque_gap",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
            "    predictor: {kind: hold_last}",
        ]);
        let mut decoder = decoder(&set);
        decoder
            .feed(&build_frame(
                None,
                0,
                1,
                &[Presence::Reset],
                &str_bytes("alpha"),
            ))
            .unwrap();
        let decoded = decoder
            .feed(&build_frame(None, 2, 2, &[Presence::Predicted], &[]))
            .unwrap();
        assert_eq!(decoded.missed, 2);
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        let decoded = decoder
            .feed(&build_frame(None, 3, 3, &[Presence::Predicted], &[]))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        let decoded = decoder
            .feed(&build_frame(
                None,
                4,
                4,
                &[Presence::Reset],
                &str_bytes("beta"),
            ))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        assert_eq!(text(&decoded.fields[0]), "beta");
    }

    #[test]
    fn list_and_string_roundtrip_through_loss() {
        let set = schema(&[
            "name: list_roundtrip",
            "fields:",
            "  - name: ids",
            "    type: list[u16]",
            "    max_len: 4",
            "    predictor: {kind: hold_last}",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
        ]);
        let mut decoder = decoder(&set);
        let mut payload = list_bytes(&[1, 2, 3]);
        payload.extend_from_slice(&str_bytes("first"));
        decoder
            .feed(&build_frame(None, 0, 1, &[Presence::Reset], &payload))
            .unwrap();
        let mut payload = list_bytes(&[4, 5]);
        payload.extend_from_slice(&str_bytes("second"));
        let decoded = decoder
            .feed(&build_frame(None, 2, 2, &[Presence::Included], &payload))
            .unwrap();
        assert_eq!(decoded.missed, 2);
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        match &decoded.fields[0].value {
            Value::List(items) => assert_eq!(items, &vec![Slot::from_u16(4), Slot::from_u16(5)]),
            _ => panic!("expected list"),
        }
        assert_eq!(text(&decoded.fields[1]), "second");
        let mut payload = str_bytes("third");
        let decoded = decoder
            .feed(&build_frame(None, 3, 3, &[Presence::Predicted], &payload))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        assert_eq!(text(&decoded.fields[1]), "third");
    }
}
