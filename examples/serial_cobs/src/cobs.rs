//! A small, allocation-free Consistent Overhead Byte Stuffing (COBS) codec.
//!
//! Encoded packets are terminated with a single `0x00` delimiter. The library
//! never scans streams for delimiters; callers split their byte stream first.

/// Output bytes needed for an input of `len` bytes, including the delimiter.
pub const fn max_encoded_len(len: usize) -> Option<usize> {
    match len.checked_add(len / 254) {
        Some(total) => total.checked_add(2),
        None => None,
    }
}

/// COBS-encode `input` into `output` and append a `0x00` delimiter.
///
/// Returns the number of bytes written, or `None` when `output` is too small.
pub fn encode_into(input: &[u8], output: &mut [u8]) -> Option<usize> {
    let needed = max_encoded_len(input.len())?;
    if output.len() < needed {
        return None;
    }

    let mut code_index = 0usize;
    let mut code = 1u8;
    let mut out = 1usize;
    output[0] = 0;

    for &byte in input {
        if byte == 0 {
            output[code_index] = code;
            code = 1;
            code_index = out;
            output[out] = 0;
            out += 1;
        } else {
            output[out] = byte;
            out += 1;
            code = code.wrapping_add(1);
            if code == 0xff {
                output[code_index] = 0xff;
                code = 1;
                code_index = out;
                output[out] = 0;
                out += 1;
            }
        }
    }

    output[code_index] = code;
    output[out] = 0;
    Some(out + 1)
}

/// Decode one COBS packet from `stream` into `output`.
///
/// The first `0x00` byte terminates the packet. Bytes after that delimiter or a
/// second delimiter inside the encoded portion make the input malformed.
pub fn decode_into(stream: &[u8], output: &mut [u8]) -> Option<usize> {
    let delimiter = stream.iter().position(|byte| *byte == 0)?;
    if delimiter + 1 != stream.len() {
        return None;
    }
    let encoded = &stream[..delimiter];
    let mut input = 0usize;
    let mut out = 0usize;

    while input < encoded.len() {
        let code = encoded[input] as usize;
        input += 1;
        if code == 0 || input + code - 1 > encoded.len() {
            return None;
        }
        for _ in 1..code {
            if out >= output.len() {
                return None;
            }
            output[out] = encoded[input];
            out += 1;
            input += 1;
        }
        if code < 0xff && input < encoded.len() {
            if out >= output.len() {
                return None;
            }
            output[out] = 0;
            out += 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::{decode_into, encode_into, max_encoded_len};
    use std::{vec, vec::Vec};

    fn roundtrip(input: &[u8]) -> Option<Vec<u8>> {
        let mut framed = vec![0u8; max_encoded_len(input.len())?];
        let framed_len = encode_into(input, &mut framed)?;
        assert_eq!(
            framed[framed_len - 1],
            0,
            "packet must end with a delimiter"
        );
        assert_eq!(
            framed[..framed_len - 1]
                .iter()
                .filter(|byte| **byte == 0)
                .count(),
            0,
            "encoded bytes must not contain zero"
        );
        let mut decoded = vec![0u8; input.len()];
        let decoded_len = decode_into(&framed[..framed_len], &mut decoded)?;
        decoded.truncate(decoded_len);
        Some(decoded)
    }

    #[test]
    fn roundtrips_zero_bytes_and_empty_payloads() {
        assert_eq!(roundtrip(&[]), Some(vec![]));
        assert_eq!(roundtrip(&[0]), Some(vec![0]));
        assert_eq!(roundtrip(&[1, 0, 2, 0, 0]), Some(vec![1, 0, 2, 0, 0]));
    }

    #[test]
    fn roundtrips_full_and_partial_blocks() {
        let block = [7u8; 254];
        assert_eq!(roundtrip(&block), Some(block.to_vec()));
        let mut two_blocks = Vec::from(block);
        two_blocks.extend_from_slice(&block);
        assert_eq!(roundtrip(&two_blocks), Some(two_blocks.clone()));
        two_blocks.push(9);
        assert_eq!(roundtrip(&two_blocks), Some(two_blocks));
    }

    #[test]
    fn rejects_malformed_packets() {
        let output = &mut [0u8; 16];
        assert_eq!(decode_into(&[0], output), Some(0));
        assert_eq!(decode_into(&[1, 0, 0], output), None); // trailing byte
        assert_eq!(decode_into(&[0, 1, 0], output), None); // zero inside packet
        assert_eq!(decode_into(&[4, 1, 2], output), None); // truncated chunk
        assert_eq!(encode_into(&[1, 2, 3], &mut [0u8; 3]), None); // too small
    }
}
