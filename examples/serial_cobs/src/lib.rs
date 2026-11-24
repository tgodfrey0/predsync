//! COBS framing for predsync frames on a byte stream.
//!
//! This crate is `no_std` and allocation-free unless the `host` feature is
//! enabled. The QEMU scenario supplies predsync frames through a callback;
//! [`bridge`] turns each frame into a COBS block terminated by a `0x00`
//! delimiter.

#![no_std]

#[cfg(feature = "host")]
extern crate std;

mod cobs;

#[cfg(feature = "host")]
#[path = "../../common/stats.rs"]
pub mod stats;

pub use cobs::{decode_into, encode_into, max_encoded_len};

/// Maximum framed size used by [`bridge`].
pub const WIRE_CAPACITY: usize = 320;

/// Encode every frame from the shared QEMU scenario into a serial byte stream.
///
/// The callback receives one complete framed packet, including its trailing
/// delimiter. No allocator or standard library is used.
pub fn bridge<F: FnMut(&[u8])>(mut on_packet: F) -> Result<(), &'static str> {
    let mut wire = [0u8; WIRE_CAPACITY];
    let mut failure = None;
    predsync_qemu_scenario::run(|frame| {
        if failure.is_some() {
            return;
        }
        match encode_into(frame, &mut wire) {
            Some(len) => on_packet(&wire[..len]),
            None => failure = Some("COBS output capacity exceeded"),
        }
    })?;
    match failure {
        Some(message) => Err(message),
        None => Ok(()),
    }
}

/// Host-side helpers for the deterministic self-test and optional real port.
#[cfg(feature = "host")]
pub mod host {
    use std::{
        format,
        fs::OpenOptions,
        io::{Read, Write},
        process::Command,
        string::{String, ToString},
        vec,
        vec::Vec,
    };

    use predsync_compiler::parse_schema;
    use predsync_core::{Decoder, DecoderConfig, Encoder, EncoderConfig, Slot, Value};

    use crate::{decode_into, encode_into, max_encoded_len};

    /// The schema used by the host side of the example.
    pub const SCHEMA: &str = include_str!("../../generated_example/schema/telemetry.yaml");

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

    /// Run the encode/COBS/decode/COBS/feed path entirely in memory.
    pub fn self_test(frames: usize) -> Result<Vec<Value>, String> {
        let set = parse_schema(SCHEMA).map_err(|e| format!("{e:?}"))?.set;
        let mut encoder =
            Encoder::new(&set, 0, EncoderConfig::default()).map_err(|e| format!("{e:?}"))?;
        let mut decoder =
            Decoder::new(&set, DecoderConfig { resync_n: 1 }).map_err(|e| format!("{e:?}"))?;
        let values = sample_values();
        let mut recovered = Vec::new();

        for tick in 0..frames as u64 {
            let plan = encoder
                .plan(&values, tick * 1_000_000)
                .map_err(|e| format!("{e:?}"))?;
            let mut frame = vec![0u8; plan.len];
            let info = encoder
                .commit(plan, &mut frame)
                .map_err(|e| format!("{e:?}"))?;
            frame.truncate(info.len);

            let mut framed = vec![0u8; max_encoded_len(frame.len()).ok_or("frame too long")?];
            let framed_len = encode_into(&frame, &mut framed).ok_or("COBS capacity")?;
            let mut restored = vec![0u8; frame.len()];
            let restored_len =
                decode_into(&framed[..framed_len], &mut restored).ok_or("COBS decode failed")?;
            if restored_len != frame.len() {
                return Err(String::from("COBS round-trip changed the frame length"));
            }

            let decoded = decoder
                .feed(&restored[..restored_len])
                .map_err(|e| format!("{e:?}"))?;
            recovered = decoded
                .fields
                .into_iter()
                .map(|field| field.value)
                .collect();
        }
        Ok(recovered)
    }

    /// Configure a POSIX serial device with `stty` before opening it.
    pub fn configure_port(path: &str, baud: u32) -> Result<(), String> {
        #[cfg(unix)]
        {
            let status = Command::new("stty")
                .args(["-F", path, &baud.to_string(), "raw", "-echo"])
                .status()
                .map_err(|e| format!("failed to run stty: {e}"))?;
            if !status.success() {
                return Err(format!("stty could not configure {path}"));
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = (path, baud);
            Err(String::from(
                "automatic serial configuration is only available on POSIX hosts",
            ))
        }
    }

    /// Send the deterministic example sequence to a serial port.
    ///
    /// A fresh baseline encoder measures the cost of sending every true value
    /// in every frame. Ctrl-C stops the loop and still prints the summary.
    pub fn send_port(path: &str, baud: u32, frames: usize) -> Result<(), String> {
        configure_port(path, baud)?;
        let set = parse_schema(SCHEMA).map_err(|e| format!("{e:?}"))?.set;
        let mut encoder =
            Encoder::new(&set, 0, EncoderConfig::default()).map_err(|e| format!("{e:?}"))?;
        let values = sample_values();
        let baseline_len = |tick: u64| -> Result<usize, String> {
            let mut baseline =
                Encoder::new(&set, 0, EncoderConfig::default()).map_err(|e| format!("{e:?}"))?;
            let plan = baseline
                .plan(&values, tick * 1_000_000)
                .map_err(|e| format!("{e:?}"))?;
            let mut buffer = vec![0u8; plan.len];
            let info = baseline
                .commit(plan, &mut buffer)
                .map_err(|e| format!("{e:?}"))?;
            Ok(info.len)
        };
        let mut port = OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|e| format!("cannot open {path}: {e}"))?;
        let mut recorded = crate::stats::EncodeStats::new();

        crate::stats::interrupt::install();
        for tick in 0..frames as u64 {
            if crate::stats::interrupt::received() {
                break;
            }
            let plan = encoder
                .plan(&values, tick * 1_000_000)
                .map_err(|e| format!("{e:?}"))?;
            let mut frame = vec![0u8; plan.len];
            let info = encoder
                .commit(plan, &mut frame)
                .map_err(|e| format!("{e:?}"))?;
            let mut framed = vec![0u8; max_encoded_len(info.len).ok_or("frame too long")?];
            let framed_len = encode_into(&frame[..info.len], &mut framed).ok_or("COBS capacity")?;
            port.write_all(&framed[..framed_len])
                .map_err(|e| format!("{e:?}"))?;
            recorded.record(info.n_predicted, info.len, baseline_len(tick)?);
        }
        if crate::stats::interrupt::received() {
            std::println!("\nInterrupted after {} frames.", recorded.frames());
        }
        recorded.report();
        port.flush().map_err(|e| e.to_string())
    }

    /// Receive and decode framed packets from a serial port.
    pub fn receive_port(path: &str, baud: u32, mut frames: usize) -> Result<(), String> {
        configure_port(path, baud)?;
        let set = parse_schema(SCHEMA).map_err(|e| format!("{e:?}"))?.set;
        let mut decoder =
            Decoder::new(&set, DecoderConfig { resync_n: 1 }).map_err(|e| format!("{e:?}"))?;
        let mut port = OpenOptions::new()
            .read(true)
            .open(path)
            .map_err(|e| format!("cannot open {path}: {e}"))?;
        let mut packet = Vec::new();
        let mut byte = [0u8; 1];

        while frames > 0 {
            let read = port.read(&mut byte).map_err(|e| format!("{e:?}"))?;
            if read == 0 {
                return Err(String::from("serial port closed before all frames arrived"));
            }
            if byte[0] == 0 {
                if packet.is_empty() {
                    continue;
                }
                packet.push(0);
                let mut frame = vec![0u8; packet.len()];
                let frame_len = decode_into(&packet, &mut frame).ok_or("malformed COBS packet")?;
                match decoder.feed(&frame[..frame_len]) {
                    Ok(decoded) => std::println!(
                        "message={} missed={} values={:?}",
                        decoded.message_index,
                        decoded.missed,
                        decoded
                            .fields
                            .into_iter()
                            .map(|field| field.value)
                            .collect::<Vec<_>>()
                    ),
                    Err(error) => std::println!("dropped frame: {error:?}"),
                }
                packet.clear();
                frames -= 1;
            } else {
                packet.push(byte[0]);
                if packet.len() > 1024 {
                    return Err(String::from("COBS packet exceeded 1024 bytes"));
                }
            }
        }
        Ok(())
    }
}
