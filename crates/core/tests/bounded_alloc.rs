//! M13c: byte-identical alloc/bounded differential test.

#![cfg(feature = "alloc")]

use predsync_core::{Decoder, DecoderConfig, Encoder, EncoderConfig, Value, Slot};
use predsync_compiler::parse_schema;

const YAML: &str = r#"
name: telem
fields:
  - name: x
    type: f64
    predictor: { kind: linear, window: 4 }
    tolerance: { abs: 0.1 }
    refresh: 4
    reset: 8
  - name: label
    type: string
    predictor: hold_last
    refresh: 4
    reset: 8
"#;

#[test]
fn alloc_and_bounded_frames_are_byte_identical() {
    let set = parse_schema(YAML).unwrap().set;
    let mut enc_alloc = Encoder::new(&set, 0, EncoderConfig { tick_ns: 1, max_resets_per_frame: None }).unwrap();
    let mut dec_alloc = Decoder::new(&set, DecoderConfig { resync_n: 3 }).unwrap();

    let mut enc_buf = [0u8; 256];
    let mut dec_buf = [0u8; 256];
    let mut field_storage = predsync_core::bounded::BoundedFieldStorage::<8, 4, 32>::new();
    let mut enc_bounded = predsync_core::bounded::BoundedEncoder::new(&set, 0, EncoderConfig { tick_ns: 1, max_resets_per_frame: None }, &mut field_storage).unwrap();
    let mut dec_field_storage = predsync_core::bounded::BoundedDecodedStorage::<8, 4, 32>::new();
    let mut dec_bounded = predsync_core::bounded::BoundedDecoder::new(&set, DecoderConfig { resync_n: 3 }, &mut dec_field_storage).unwrap();

    for t in 0u64..20 {
        let values = [Value::Scalar(Slot::from_f64(t as f64)), Value::Str(format!("s{t}"))];
        let mut out_alloc = [0u8; 256];
        let info_a = enc_alloc.encode(&values, t, &mut out_alloc).unwrap();
        let frame_a = &out_alloc[..info_a.len];

        let bounded_values: [predsync_core::bounded::BoundedValue<4, 32>; 2] = [
            predsync_core::bounded::BoundedValue::Scalar(Slot::from_f64(t as f64)),
            predsync_core::bounded::BoundedValue::from_str(&format!("s{t}")).unwrap(),
        ];
        let mut out_b = [0u8; 256];
        let info_b = enc_bounded.encode(&bounded_values, t, &mut out_b).unwrap();
        let frame_b = &out_b[..info_b.len];
        assert_eq!(frame_a, frame_b, "frame mismatch at t={t}");

        let da = dec_alloc.feed(frame_a).unwrap();
        let db = dec_bounded.feed(frame_b).unwrap();
        assert_eq!(da.message_index, db.message_index);
        assert_eq!(da.missed, db.missed);
        assert_eq!(da.resynced, db.resynced);
        assert_eq!(da.fields.len(), db.field_count());
    }
}
