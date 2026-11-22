//! LSB-first bit packing shared by the encoder, decoder and wire primitives.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_roundtrip_widths_1_to_64() {
        for width in 1u8..=64 {
            let mut buf = vec![0u8; (3 + width as usize + 7) / 8];
            let value = u64::MAX >> (64 - width);
            write_bits(&mut buf, 3, width, value).unwrap();
            assert_eq!(read_bits(&buf, 3, width).unwrap(), value, "width {width}");
        }
    }

    #[test]
    fn bits_lsb_first_layout() {
        let mut buf = [0u8; 2];
        write_bits(&mut buf, 0, 3, 0b101).unwrap();
        assert_eq!(buf, [0b101, 0]);
    }

    #[test]
    fn bits_payload_padded_to_byte() {
        let mut buf = [0u8; 3];
        write_bits(&mut buf, 4, 12, 0xABC).unwrap();
        assert_eq!(buf, [0xC0, 0xAB, 0x00]);
    }

    #[test]
    fn bits_read_past_end_is_error() {
        let buf = [0u8; 1];
        assert_eq!(read_bits(&buf, 4, 5), Err(BitsError::OutOfRange));
        assert_eq!(read_bits(&buf, 0, 65), Err(BitsError::Width));

        let mut out = [0u8; 1];
        assert_eq!(write_bits(&mut out, 4, 5, 0), Err(BitsError::OutOfRange));
        assert_eq!(write_bits(&mut out, 0, 65, 0), Err(BitsError::Width));
    }
}
