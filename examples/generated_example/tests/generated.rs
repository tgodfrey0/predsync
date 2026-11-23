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
