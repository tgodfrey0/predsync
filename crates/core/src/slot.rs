//! `Slot` is the uniform scalar representation at the core API boundary.

/// One scalar value: unsigned integer, sign-extended signed integer, float bits or 0/1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot(pub u64);

/// The scalar types that can be carried in a `Slot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarType {
    Bool,
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
}

impl Slot {
    pub fn from_bool(value: bool) -> Self {
        Self(u64::from(value))
    }

    pub fn from_u8(value: u8) -> Self {
        Self(u64::from(value))
    }

    pub fn from_u16(value: u16) -> Self {
        Self(u64::from(value))
    }

    pub fn from_u32(value: u32) -> Self {
        Self(u64::from(value))
    }

    pub fn from_u64(value: u64) -> Self {
        Self(value)
    }

    pub fn from_i8(value: i8) -> Self {
        Self(i64::from(value) as u64)
    }

    pub fn from_i16(value: i16) -> Self {
        Self(i64::from(value) as u64)
    }

    pub fn from_i32(value: i32) -> Self {
        Self(i64::from(value) as u64)
    }

    pub fn from_i64(value: i64) -> Self {
        Self(value as u64)
    }

    pub fn from_f32(value: f32) -> Self {
        Self(u64::from(value.to_bits()))
    }

    pub fn from_f64(value: f64) -> Self {
        Self(value.to_bits())
    }

    pub fn as_bool(self) -> bool {
        self.0 != 0
    }

    pub fn as_u8(self) -> u8 {
        self.0 as u8
    }

    pub fn as_u16(self) -> u16 {
        self.0 as u16
    }

    pub fn as_u32(self) -> u32 {
        self.0 as u32
    }

    pub fn as_u64(self) -> u64 {
        self.0
    }

    pub fn as_i8(self) -> i8 {
        self.0 as i64 as i8
    }

    pub fn as_i16(self) -> i16 {
        self.0 as i64 as i16
    }

    pub fn as_i32(self) -> i32 {
        self.0 as i64 as i32
    }

    pub fn as_i64(self) -> i64 {
        self.0 as i64
    }

    pub fn as_f32(self) -> f32 {
        f32::from_bits(self.0 as u32)
    }

    pub fn as_f64(self) -> f64 {
        f64::from_bits(self.0)
    }

    /// The predictor input representation defined in the protocol.
    pub fn to_f64(self, ty: ScalarType) -> f64 {
        match ty {
            ScalarType::Bool => f64::from(u8::from(self.as_bool())),
            ScalarType::U8 => f64::from(self.as_u8()),
            ScalarType::U16 => f64::from(self.as_u16()),
            ScalarType::U32 => f64::from(self.as_u32()),
            ScalarType::U64 => self.as_u64() as f64,
            ScalarType::I8 => f64::from(self.as_i8()),
            ScalarType::I16 => f64::from(self.as_i16()),
            ScalarType::I32 => f64::from(self.as_i32()),
            ScalarType::I64 => self.as_i64() as f64,
            ScalarType::F32 => f64::from(self.as_f32()),
            ScalarType::F64 => self.as_f64(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_roundtrip_every_type() {
        assert!(!Slot::from_bool(false).as_bool());
        assert!(Slot::from_bool(true).as_bool());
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
        check_int!(
            from_i32,
            as_i32,
            ScalarType::I32,
            [i32::MIN, -1, 0, i32::MAX]
        );
        check_int!(
            from_i64,
            as_i64,
            ScalarType::I64,
            [i64::MIN, -1, 0, i64::MAX]
        );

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
