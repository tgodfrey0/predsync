//! LSB-first bit packing shared by the encoder, decoder and wire primitives.

/// Errors from reading or writing bit fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitsError {
    /// Widths must be in `0..=64`.
    Width,
    /// The requested range does not fit in the buffer.
    OutOfRange,
}

/// Write the low `width` bits of `value` into `buf` starting at bit `bit_pos`.
pub fn write_bits(buf: &mut [u8], bit_pos: usize, width: u8, value: u64) -> Result<(), BitsError> {
    if width > 64 {
        return Err(BitsError::Width);
    }
    let end = bit_pos
        .checked_add(width as usize)
        .ok_or(BitsError::OutOfRange)?;
    if end > buf.len().saturating_mul(8) {
        return Err(BitsError::OutOfRange);
    }
    let masked = if width == 64 {
        value
    } else {
        value & ((1u64 << width) - 1)
    };
    for i in 0..width as usize {
        if masked & (1u64 << i) != 0 {
            let pos = bit_pos + i;
            buf[pos / 8] |= 1 << (pos % 8);
        }
    }
    Ok(())
}

/// Read `width` bits from `buf` starting at bit `bit_pos`.
pub fn read_bits(buf: &[u8], bit_pos: usize, width: u8) -> Result<u64, BitsError> {
    if width > 64 {
        return Err(BitsError::Width);
    }
    let end = bit_pos
        .checked_add(width as usize)
        .ok_or(BitsError::OutOfRange)?;
    if end > buf.len().saturating_mul(8) {
        return Err(BitsError::OutOfRange);
    }
    let mut value = 0u64;
    for i in 0..width as usize {
        let pos = bit_pos + i;
        value |= u64::from((buf[pos / 8] >> (pos % 8)) & 1) << i;
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn bits_roundtrip_widths_1_to_64() {
        for width in 1u8..=64 {
            let mut buf = vec![0u8; (3 + width as usize).div_ceil(8)];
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
