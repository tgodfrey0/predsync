//! CRC-16/IBM-SDLC, the frame checksum used by predsync.

const CRC_INIT: u16 = 0xFFFF;
const CRC_XOROUT: u16 = 0xFFFF;
const CRC_POLY_REFLECTED: u16 = 0x8408;

const fn build_crc_table() -> [u16; 256] {
    let mut table = [0u16; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u16;
        let mut bit = 0usize;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ CRC_POLY_REFLECTED
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const CRC_TABLE: [u16; 256] = build_crc_table();

/// CRC-16/IBM-SDLC (X.25): reflected polynomial 0x1021, init and xorout 0xFFFF.
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc = CRC_INIT;
    for &byte in data {
        crc = (crc >> 8) ^ CRC_TABLE[(crc ^ u16::from(byte)) as usize & 0xFF];
    }
    crc ^ CRC_XOROUT
}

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
