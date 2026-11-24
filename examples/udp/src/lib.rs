//! UDP host example for predsync.
//!
//! UDP already preserves datagram boundaries, so one received datagram is one
//! frame. The library does not scan byte streams or add a length prefix.

use std::{net::UdpSocket, time::Duration};

use predsync_compiler::parse_schema;
use predsync_core::{Decoder, DecoderConfig, EncodeInfo, Encoder, EncoderConfig, Slot, Value};

#[path = "../../common/stats.rs"]
pub mod stats;

/// The schema used by both sides of the example.
pub const SCHEMA: &str = include_str!("../../generated_example/schema/telemetry.yaml");

/// One deterministic round trip through a UDP loopback socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundTrip {
    /// Bytes sent in the datagram.
    pub frame: Vec<u8>,
    /// Message selected by the frame header.
    pub message_index: usize,
    /// Values recovered by the decoder.
    pub values: Vec<Value>,
    /// Sequence gap reported by the decoder.
    pub missed: u32,
    /// Whether the decoder reported a resynchronisation.
    pub resynced: bool,
}

/// The fixed telemetry value used by the example.
pub fn sample_values() -> Vec<Value> {
    vec![
        Value::Scalar(Slot::from_f64(1.25)),
        Value::Scalar(Slot::from_u64(1)),
        Value::Str(String::from("nominal")),
        Value::List(vec![
            Slot::from_u16(7),
            Slot::from_u16(8),
            Slot::from_u16(9),
        ]),
    ]
}

/// Encode one frame for the example schema and signal, with commit statistics.
pub fn encode_frame_with_info(
    encoder: &mut Encoder<'_>,
    tick: u64,
    values: &[Value],
) -> Result<(Vec<u8>, EncodeInfo), String> {
    let plan = encoder
        .plan(values, tick * 1_000_000)
        .map_err(|e| format!("{e:?}"))?;
    let mut frame = vec![0u8; plan.len];
    let info = encoder
        .commit(plan, &mut frame)
        .map_err(|e| format!("{e:?}"))?;
    frame.truncate(info.len);
    Ok((frame, info))
}

/// Encode one frame for the example schema and signal.
pub fn encode_frame(
    encoder: &mut Encoder<'_>,
    tick: u64,
    values: &[Value],
) -> Result<Vec<u8>, String> {
    Ok(encode_frame_with_info(encoder, tick, values)?.0)
}

/// Run a deterministic loopback exchange and return one record per frame.
pub fn run_loopback_self_test(frames: usize) -> Result<Vec<RoundTrip>, String> {
    let set = parse_schema(SCHEMA).map_err(|e| format!("{e:?}"))?.set;
    let mut encoder =
        Encoder::new(&set, 0, EncoderConfig::default()).map_err(|e| format!("{e:?}"))?;
    let mut decoder =
        Decoder::new(&set, DecoderConfig { resync_n: 1 }).map_err(|e| format!("{e:?}"))?;

    let receiver = UdpSocket::bind("127.0.0.1:0").map_err(|e| format!("{e:?}"))?;
    receiver
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| format!("{e:?}"))?;
    let sender = UdpSocket::bind("127.0.0.1:0").map_err(|e| format!("{e:?}"))?;
    sender
        .connect(receiver.local_addr().map_err(|e| format!("{e:?}"))?)
        .map_err(|e| format!("{e:?}"))?;

    let expected = sample_values();
    let mut results = Vec::with_capacity(frames);
    for tick in 0..frames as u64 {
        let frame = encode_frame(&mut encoder, tick, &expected)?;
        sender.send(&frame).map_err(|e| format!("{e:?}"))?;

        let mut buffer = [0u8; 1500];
        let received = receiver.recv(&mut buffer).map_err(|e| format!("{e:?}"))?;
        let decoded = decoder
            .feed(&buffer[..received])
            .map_err(|e| format!("{e:?}"))?;
        results.push(RoundTrip {
            frame,
            message_index: decoded.message_index,
            values: decoded
                .fields
                .into_iter()
                .map(|field| field.value)
                .collect(),
            missed: decoded.missed,
            resynced: decoded.resynced,
        });
    }
    Ok(results)
}

/// Send the deterministic example sequence to a UDP address.
///
/// A baseline fresh encoder measures the cost of sending every true value in
/// every frame. Ctrl-C stops the loop and still prints the summary.
pub fn send_frames(address: &str, frames: usize) -> Result<(), String> {
    let set = parse_schema(SCHEMA).map_err(|e| format!("{e:?}"))?.set;
    let mut encoder =
        Encoder::new(&set, 0, EncoderConfig::default()).map_err(|e| format!("{e:?}"))?;
    let socket = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("{e:?}"))?;
    let values = sample_values();
    let baseline_len = |tick: u64| -> Result<usize, String> {
        let mut baseline =
            Encoder::new(&set, 0, EncoderConfig::default()).map_err(|e| format!("{e:?}"))?;
        Ok(encode_frame(&mut baseline, tick, &values)?.len())
    };
    let mut recorded = stats::EncodeStats::new();

    stats::interrupt::install();
    for tick in 0..frames as u64 {
        if stats::interrupt::received() {
            break;
        }
        let (frame, info) = encode_frame_with_info(&mut encoder, tick, &values)?;
        socket
            .send_to(&frame, address)
            .map_err(|e| format!("{e:?}"))?;
        recorded.record(info.n_predicted, frame.len(), baseline_len(tick)?);
    }
    if stats::interrupt::received() {
        println!("\nInterrupted after {} frames.", recorded.frames());
    }
    recorded.report();
    Ok(())
}

/// Receive and decode a deterministic example sequence from a UDP address.
pub fn receive_frames(address: &str, frames: usize) -> Result<(), String> {
    let set = parse_schema(SCHEMA).map_err(|e| format!("{e:?}"))?.set;
    let mut decoder =
        Decoder::new(&set, DecoderConfig { resync_n: 1 }).map_err(|e| format!("{e:?}"))?;
    let socket = UdpSocket::bind(address).map_err(|e| format!("{e:?}"))?;
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| format!("{e:?}"))?;
    let mut buffer = [0u8; 1500];
    for _ in 0..frames {
        let received = socket.recv(&mut buffer).map_err(|e| format!("{e:?}"))?;
        match decoder.feed(&buffer[..received]) {
            Ok(decoded) => println!(
                "message={} missed={} resynced={} values={:?}",
                decoded.message_index,
                decoded.missed,
                decoded.resynced,
                decoded
                    .fields
                    .into_iter()
                    .map(|field| field.value)
                    .collect::<Vec<_>>()
            ),
            Err(error) => eprintln!("dropped frame: {error:?}"),
        }
    }
    Ok(())
}
