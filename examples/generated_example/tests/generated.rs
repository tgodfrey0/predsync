extern crate alloc;

use predsync_compiler::parse_schema;
use predsync_core::{Decoder, DecoderConfig, Encoder, EncoderConfig, Value};
use predsync_generated_example::demo::telemetry::{ID, Mode, Telemetry};

const SCHEMA: &str = include_str!("../schema/telemetry.yaml");

#[test]
fn generated_struct_roundtrips_through_encoder_decoder() {
    let set = parse_schema(SCHEMA).unwrap().set;
    assert_eq!(ID, predsync_core::hash::message_id("demo.telemetry"));

    let original = Telemetry {
        x: 1.25,
        mode: Mode::Active,
        label: alloc::string::String::from("nominal"),
        samples: alloc::vec![7, 8, 9],
    };
    let values = original.to_values();

    let mut encoder = Encoder::new(&set, 0, EncoderConfig::default()).unwrap();
    let mut decoder = Decoder::new(&set, DecoderConfig { resync_n: 1 }).unwrap();

    for tick in 0..3 {
        let plan = encoder.plan(&values, tick * 1_000_000).unwrap();
        let mut frame = vec![0u8; plan.len];
        encoder.commit(plan, &mut frame).unwrap();

        let decoded = decoder.feed(&frame).unwrap();
        assert_eq!(decoded.message_index, 0);
        let decoded_values: Vec<Value> = decoded
            .fields
            .into_iter()
            .map(|field| field.value)
            .collect();
        let recovered = Telemetry::from_values(&decoded_values).unwrap();
        assert_eq!(recovered, original, "tick {tick}");
    }
}

#[test]
fn generated_predictor_set_runs_through_borrowed_storage() {
    use predsync_core::decoder::{
        DecodedBufStorage, DecodedField, DecodedValue, DecoderMessageStorage, DecoderStorage,
        FieldState, ParsedBuf,
    };
    use predsync_core::encoder::{EncoderStorage, FieldInfo};
    use predsync_core::managed::ManagedSlice;
    use predsync_core::{Presence, Slot, Validity, ValueRef};
    use predsync_generated_example::demo::telemetry::{PredictorSet, SCHEMA_REF, STORAGE_LAYOUT};

    const F: usize = STORAGE_LAYOUT.field_count;
    const P: usize = STORAGE_LAYOUT.predictor_count;
    const W: usize = STORAGE_LAYOUT.total_opaque_words();
    const B: usize = STORAGE_LAYOUT.total_opaque_bytes();
    const SW: usize = STORAGE_LAYOUT.staging_words;
    const SB: usize = STORAGE_LAYOUT.staging_bytes;

    let mut enc_fields = [FieldInfo::default(); F];
    let mut enc_pred_indices = [0usize; F];
    let mut enc_field_to_pred = [None; F];
    let mut enc_predictors: [Option<PredictorSet>; P] = core::array::from_fn(|_| None);
    let mut enc_predictor_fields = [0usize; P];
    let mut enc_since_refresh = [0u64; P];
    let mut enc_since_reset = [0u64; P];
    let mut enc_opaque_words = [0u64; W];
    let mut enc_opaque_bytes = [0u8; B];
    let mut encoder = Encoder::<PredictorSet>::with_storage(
        &SCHEMA_REF,
        0,
        EncoderConfig::default(),
        None,
        EncoderStorage::borrowed(
            &mut enc_fields,
            &mut enc_pred_indices,
            &mut enc_field_to_pred,
            &mut enc_predictors,
            &mut enc_predictor_fields,
            &mut enc_since_refresh,
            &mut enc_since_reset,
            &mut enc_opaque_words,
            &mut enc_opaque_bytes,
        ),
    )
    .unwrap();

    let mut dec_fields = [FieldInfo::default(); F];
    let mut dec_pred_indices = [0usize; F];
    let mut dec_field_to_pred = [None; F];
    let mut dec_predictors: [Option<PredictorSet>; P] = core::array::from_fn(|_| None);
    let mut dec_states = [FieldState::Unknown; P];
    let mut dec_opaque_words = [0u64; W];
    let mut dec_opaque_bytes = [0u8; B];
    let mut dec_staging_words = [0u64; SW];
    let mut dec_staging_bytes = [0u8; SB];
    let mut messages = [DecoderMessageStorage::borrowed(
        &mut dec_fields,
        &mut dec_pred_indices,
        &mut dec_field_to_pred,
        &mut dec_predictors,
        &mut dec_states,
        &mut dec_opaque_words,
        &mut dec_opaque_bytes,
        &mut dec_staging_words,
        &mut dec_staging_bytes,
    )];
    let mut decoder = Decoder::<PredictorSet>::with_storage(
        &SCHEMA_REF,
        DecoderConfig { resync_n: 1 },
        None,
        DecoderStorage {
            messages: ManagedSlice::borrowed(&mut messages),
        },
    )
    .unwrap();

    let samples = [Slot::from_u16(7), Slot::from_u16(8), Slot::from_u16(9)];
    let values = [
        ValueRef::Scalar(Slot::from_f64(1.25)),
        ValueRef::Scalar(Slot::from_u64(Mode::Active.index())),
        ValueRef::Str("nominal"),
        ValueRef::List(&samples),
    ];

    for tick in 0..3u64 {
        let mut presence = [Presence::Predicted; P];
        let mut finals = [None; F];
        let mut frame = [0u8; 256];
        let mut plan = predsync_core::encoder::PlanBuf {
            presence: &mut presence,
            finals: &mut finals,
            len: 0,
            t: 0,
            generation: 0,
        };
        encoder
            .plan_into(&values, tick * 1_000_000, &mut plan)
            .unwrap();
        let info = encoder.commit_into(&plan, &mut frame).unwrap();

        let mut parse_presence = [Presence::Predicted; P];
        let mut parse_finals = [None; F];
        let mut decoded_fields = [DecodedField {
            validity: Validity::Unknown,
            value: DecodedValue::Scalar(Slot(0)),
        }; F];
        let mut parsed = ParsedBuf {
            message_index: 0,
            seq: 0,
            wire_ticks: 0,
            presence: &mut parse_presence,
            finals: &mut parse_finals,
        };
        let mut out = DecodedBufStorage {
            fields: &mut decoded_fields,
        };
        let decoded = decoder
            .decode_into(&frame[..info.len], &mut parsed, &mut out)
            .unwrap();

        assert_eq!(
            decoded.fields[1].value,
            DecodedValue::Scalar(Slot::from_u64(1))
        );
        assert_eq!(decoded.fields[2].value, DecodedValue::Str(b"nominal"));
        assert_eq!(decoded.fields[3].value, DecodedValue::ListWords(&[7, 8, 9]));
    }
}
