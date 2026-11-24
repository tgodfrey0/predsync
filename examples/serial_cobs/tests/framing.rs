use predsync_core::Value;
use predsync_serial_cobs_example::{bridge, decode_into, encode_into, host, max_encoded_len};

#[test]
fn bridge_packets_roundtrip_through_cobs() {
    let mut packets = Vec::new();
    bridge(|packet| packets.push(packet.to_vec())).expect("bridge scenario");
    assert_eq!(packets.len(), 24, "the shared scenario emits 24 frames");

    for (index, packet) in packets.iter().enumerate() {
        let mut frame = vec![0u8; packet.len()];
        let frame_len = decode_into(packet, &mut frame)
            .unwrap_or_else(|| panic!("packet {index} did not decode"));
        frame.truncate(frame_len);

        let mut again = vec![0u8; max_encoded_len(frame.len()).unwrap()];
        let again_len = encode_into(&frame, &mut again)
            .unwrap_or_else(|| panic!("decoded frame {index} did not re-encode"));
        assert_eq!(&again[..again_len], packet.as_slice(), "packet {index}");
    }
}

#[test]
fn host_roundtrip_recovers_the_expected_values() {
    let values = host::self_test(4).expect("host self-test");
    assert_eq!(values, host::sample_values());
    assert!(
        values[0] == Value::Scalar(predsync_core::Slot::from_f64(1.25)),
        "numeric field should survive COBS framing"
    );
}

#[test]
fn cobs_capacity_helper_bounds_output() {
    assert_eq!(max_encoded_len(0), Some(2));
    assert_eq!(max_encoded_len(254), Some(257));
    assert_eq!(max_encoded_len(255), Some(258));
    let input = [0u8; 300];
    let mut framed = vec![0u8; max_encoded_len(input.len()).unwrap()];
    let length = encode_into(&input, &mut framed).expect("300 zero bytes fit");
    assert!(length <= framed.len());
    let mut restored = vec![0u8; input.len()];
    assert_eq!(
        decode_into(&framed[..length], &mut restored),
        Some(input.len())
    );
    assert_eq!(restored, input);
}
