//! CRC-16/IBM-SDLC, the frame checksum used by predsync.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc16_check_value_906e() {
        assert_eq!(crc16(b"123456789"), 0x906E);
    }

    #[test]
    fn crc16_empty() {
        assert_eq!(crc16(b""), 0x0000);
    }

    #[test]
    fn crc16_matches_reference_vectors() {
        let cases: &[(&[u8], u16)] = &[
            (b"", 0x0000),
            (b"123456789", 0x906E),
            (b"\x00", 0xF078),
            (b"hello", 0x34BD),
            (&[0, 0, 0, 7], 0x8861),
            (b"\x00\x00\x00\x03\x02\x00hi", 0xF29B),
        ];
        for (data, expected) in cases {
            assert_eq!(crc16(data), *expected, "data {data:02x?}");
        }
    }
}
