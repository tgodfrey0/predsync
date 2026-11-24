//! ROS-independent codec for the predsync ROS 2 example.
//!
//! The `r2r` nodes in `src/bin` own the transport. This library owns exactly
//! one encoder or decoder and can be tested without a sourced ROS 2 install.

use predsync_compiler::parse_schema;
use predsync_core::{
    Decoder, DecoderConfig, EncodeInfo, Encoder, EncoderConfig, schema::SchemaSet,
};
use predsync_generated_example::demo::telemetry::{Mode, Telemetry};

#[path = "../../common/stats.rs"]
pub mod stats;

/// Topic carrying one predsync frame per `UInt8MultiArray` message.
pub const TOPIC: &str = "predsync_frames";

/// Fixed interval between example frames.
pub const TICK_NS: u64 = 1_000_000;

/// The shared telemetry schema used by the Rust examples.
pub const SCHEMA: &str = include_str!("../../generated_example/schema/telemetry.yaml");

/// Parse the schema once for use by an encoder or decoder.
pub fn schema_set() -> Result<SchemaSet, String> {
    parse_schema(SCHEMA)
        .map(|parsed| parsed.set)
        .map_err(|error| format!("{error:?}"))
}

/// Create the single encoder owned by the example talker.
pub fn make_encoder(set: &SchemaSet) -> Result<Encoder<'static>, String> {
    Encoder::new(set, 0, EncoderConfig::default()).map_err(|error| format!("{error:?}"))
}

/// Create the single decoder owned by the example listener.
pub fn make_decoder(set: &SchemaSet) -> Result<Decoder<'static>, String> {
    Decoder::new(set, DecoderConfig { resync_n: 1 }).map_err(|error| format!("{error:?}"))
}

/// Return a deterministic telemetry sample for one tick.
pub fn sample(index: u64) -> Telemetry {
    Telemetry {
        x: 1.25 + (index % 3) as f64,
        mode: Mode::Active,
        label: String::from("nominal"),
        samples: vec![7, 8, 9],
    }
}

/// Encode one frame at a fixed tick interval, with commit statistics.
pub fn encode_frame_with_info(
    encoder: &mut Encoder<'_>,
    index: u64,
) -> Result<(Vec<u8>, EncodeInfo), String> {
    let values = sample(index).to_values();
    let plan = encoder
        .plan(&values, index * TICK_NS)
        .map_err(|error| format!("{error:?}"))?;
    let mut frame = vec![0u8; plan.len];
    let info = encoder
        .commit(plan, &mut frame)
        .map_err(|error| format!("{error:?}"))?;
    frame.truncate(info.len);
    Ok((frame, info))
}

/// Encode one frame at a fixed tick interval.
pub fn encode_frame(encoder: &mut Encoder<'_>, index: u64) -> Result<Vec<u8>, String> {
    Ok(encode_frame_with_info(encoder, index)?.0)
}

/// Frame length when a fresh encoder sends every true value at this tick.
pub fn full_value_frame_len(set: &SchemaSet, index: u64) -> Result<usize, String> {
    let mut encoder = make_encoder(set)?;
    Ok(encode_frame(&mut encoder, index)?.len())
}

/// Decode exactly one complete frame, dropping rejected frames.
pub fn decode_frame(decoder: &mut Decoder<'_>, frame: &[u8]) -> Option<Telemetry> {
    let decoded = decoder.feed(frame).ok()?;
    let values: Vec<_> = decoded
        .fields
        .into_iter()
        .map(|field| field.value)
        .collect();
    Telemetry::from_values(&values)
}

/// Best-effort, volatile QoS with a short queue, matching both nodes.
#[cfg(feature = "ros2")]
pub fn qos_profile() -> r2r::QosProfile {
    r2r::QosProfile::default()
        .keep_last(5)
        .best_effort()
        .volatile()
}

#[cfg(test)]
mod tests {
    use super::*;
    use predsync_core::hash::message_id;
    use predsync_generated_example::demo::telemetry::ID;

    #[test]
    fn roundtrip_three_frames() {
        let set = schema_set().unwrap();
        let mut encoder = make_encoder(&set).unwrap();
        let mut decoder = make_decoder(&set).unwrap();

        for index in 0..3 {
            let frame = encode_frame(&mut encoder, index).unwrap();
            assert_eq!(decode_frame(&mut decoder, &frame), Some(sample(index)));
        }
    }

    #[test]
    fn rejected_frame_is_dropped() {
        let set = schema_set().unwrap();
        let mut decoder = make_decoder(&set).unwrap();
        assert_eq!(decode_frame(&mut decoder, &[0, 1]), None);
    }

    #[test]
    fn schema_matches_generated_message_id() {
        assert_eq!(ID, message_id("demo.telemetry"));
    }
}
