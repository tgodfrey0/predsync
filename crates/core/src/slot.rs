//! `Slot` is the uniform scalar representation at the core API boundary.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_roundtrip_every_type() {
        assert_eq!(Slot::from_bool(false).as_bool(), false);
        assert_eq!(Slot::from_bool(true).as_bool(), true);
        assert_eq!(Slot::from_bool(true).to_f64(ScalarType::Bool), 1.0);
        assert_eq!(Slot::from_bool(false).to_f64(ScalarType::Bool), 0.0);

        macro_rules! check_int {
            ($from:ident, $get:ident, $ty:expr, $values:expr) => {
                for value in $values {
                    let slot = Slot::$from(value);
                    assert_eq!(slot.$get(), value);
                    assert_eq!(slot.to_f64($ty), value as f64);
                }
            };
        }
        check_int!(from_u8, as_u8, ScalarType::U8, [0u8, 1, 127, 255]);
        check_int!(from_u16, as_u16, ScalarType::U16, [0u16, 1, 32767, 65535]);
        check_int!(from_u32, as_u32, ScalarType::U32, [0u32, 1, u32::MAX]);
        check_int!(from_u64, as_u64, ScalarType::U64, [0u64, 1, u64::MAX]);
        check_int!(from_i8, as_i8, ScalarType::I8, [-128i8, -1, 0, 127]);
        check_int!(from_i16, as_i16, ScalarType::I16, [-32768i16, -1, 0, 32767]);
        check_int!(from_i32, as_i32, ScalarType::I32, [i32::MIN, -1, 0, i32::MAX]);
        check_int!(from_i64, as_i64, ScalarType::I64, [i64::MIN, -1, 0, i64::MAX]);

        assert_eq!(Slot::from_i8(-1).0, u64::MAX);
        assert_eq!(Slot::from_i64(-2).0, (-2i64) as u64);

        for value in [0.0f32, -0.0, 1.5, -2.25, f32::MIN, f32::MAX] {
            let slot = Slot::from_f32(value);
            assert_eq!(slot.as_f32().to_bits(), value.to_bits());
            assert_eq!(slot.to_f64(ScalarType::F32), value as f64);
        }
        for value in [0.0f64, -0.0, 1.5, -2.25, f64::MIN, f64::MAX] {
            let slot = Slot::from_f64(value);
            assert_eq!(slot.as_f64().to_bits(), value.to_bits());
            assert_eq!(slot.to_f64(ScalarType::F64), value);
        }
    }
}
