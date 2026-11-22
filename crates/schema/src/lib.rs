//! `no_std + alloc` schema types shared by the compiler and the core engine.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Maximum number of fields in one message.
pub const MAX_FIELDS: usize = 64;
/// Maximum predictor window.
pub const MAX_WINDOW: u8 = 64;
/// Maximum number of messages in one schema set.
pub const MAX_MESSAGES: usize = 256;
/// Maximum string or list length.
pub const MAX_LEN: u16 = u16::MAX;
/// Maximum number of variants in one enum.
pub const MAX_ENUM_VARIANTS: usize = 65_536;

/// A parsed schema set with its non-fatal warnings.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSchema {
    pub set: SchemaSet,
    pub warnings: Vec<Warning>,
}

/// All messages that share one wire contract.
#[derive(Debug, Clone, PartialEq)]
pub struct SchemaSet {
    pub messages: Vec<MessageSchema>,
}

impl SchemaSet {
    /// Whether frames carry the optional message-ID byte.
    pub fn id_byte_present(&self) -> bool {
        self.messages.len() > 1
    }
}

/// One message type in a schema set.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageSchema {
    pub namespace: Option<String>,
    pub name: String,
    pub id: u8,
    pub sync: Option<SyncDefaults>,
    pub enums: Vec<EnumDef>,
    pub fields: Vec<FieldSchema>,
}

impl MessageSchema {
    /// The qualified name used to derive the default message ID.
    pub fn qualified_name(&self) -> String {
        match &self.namespace {
            Some(namespace) => {
                let mut name = String::with_capacity(namespace.len() + 1 + self.name.len());
                name.push_str(namespace);
                name.push('.');
                name.push_str(&self.name);
                name
            }
            None => self.name.clone(),
        }
    }
}

/// Message-level recovery defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncDefaults {
    pub refresh: Option<u32>,
    pub reset: Option<u32>,
    pub max_resets_per_frame: Option<u8>,
}

/// An enum declaration; the wire value is the variant index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumDef {
    pub name: String,
    pub variants: Vec<String>,
}

/// One field of a message, in wire order.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldSchema {
    pub name: String,
    pub ty: FieldType,
    pub quantise: Option<f64>,
    pub range: Option<(f64, f64)>,
    pub predictor: Option<PredictorSpec>,
    pub tolerance: Option<ToleranceSpec>,
    pub refresh: Option<u32>,
    pub reset: Option<u32>,
    pub max_len: Option<u16>,
}

/// The wire type of a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldType {
    Scalar(ScalarType),
    String,
    List(ScalarType),
}

impl FieldType {
    /// Whether this field carries a numeric value suitable for extrapolation.
    pub fn is_numeric(&self) -> bool {
        match self {
            Self::Scalar(scalar) | Self::List(scalar) => scalar.is_numeric(),
            Self::String => false,
        }
    }

    /// Whether this field is delivered by exact equality rather than tolerance.
    pub fn is_opaque(&self) -> bool {
        matches!(
            self,
            Self::String | Self::List(_) | Self::Scalar(ScalarType::Bool | ScalarType::Enum(_))
        )
    }

    /// Whether this type requires `max_len`.
    pub fn requires_max_len(&self) -> bool {
        matches!(self, Self::String | Self::List(_))
    }
}

/// A v1 scalar type, including enum references and list element types.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    Enum(String),
}

impl ScalarType {
    /// Whether this scalar is a numeric predictor input.
    pub fn is_numeric(&self) -> bool {
        matches!(
            self,
            Self::U8
                | Self::U16
                | Self::U32
                | Self::U64
                | Self::I8
                | Self::I16
                | Self::I32
                | Self::I64
                | Self::F32
                | Self::F64
        )
    }
}

/// Predictor configuration declared inline on a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PredictorSpec {
    pub kind: PredictorKind,
    pub window: Option<u8>,
}

/// The four built-in predictor kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredictorKind {
    Linear,
    Quadratic,
    Cubic,
    HoldLast,
}

impl PredictorKind {
    /// Minimum window samples required before this predictor can predict.
    pub const fn min_samples(self) -> u8 {
        match self {
            Self::Linear => 2,
            Self::Quadratic => 3,
            Self::Cubic => 4,
            Self::HoldLast => 1,
        }
    }

    /// Whether this predictor needs a `window` parameter.
    pub const fn needs_window(self) -> bool {
        !matches!(self, Self::HoldLast)
    }
}

/// Tolerance bounds on the delivered value of a numeric field.
#[derive(Debug, Clone, PartialEq)]
pub struct ToleranceSpec {
    pub abs: Option<f64>,
    pub rel: Option<f64>,
    pub mode: ToleranceMode,
}

/// How absolute and relative bounds combine when both are present.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToleranceMode {
    All,
    Any,
}

/// A non-fatal schema warning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub kind: WarningKind,
    pub message: String,
}

/// Categories of schema warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarningKind {
    NoRecoveryConfigured,
}

/// Every schema grammar or validation failure.
#[derive(Debug, Clone, PartialEq)]
pub enum SchemaError {
    DuplicateField(usize),
    UnknownType(String),
    UnknownPredictorKind(String),
    MissingPredictorParam(String),
    WindowTooSmall(usize),
    WindowTooLarge(usize),
    PredictorWithoutTolerance(usize),
    ToleranceWithoutPredictor(usize),
    NoToleranceBound(usize),
    ToleranceBelowQuantiseStep(usize),
    RangeWithoutQuantise(usize),
    InvalidRange(usize),
    QuantiseNotPositive(usize),
    QuantiseNotAllowedForType(usize),
    ResetNotMultipleOfRefresh(usize),
    RefreshBelowWindow(usize),
    ZeroPeriod(usize),
    TooManyFields(usize),
    UnknownEnum(usize),
    DuplicateEnum(usize),
    EnumNoVariants(usize),
    DuplicateVariant(usize),
    EnumTooLarge(usize),
    InvalidIdentifier(String),
    MissingMaxLen(usize),
    MaxLenOnFixedType(usize),
    ZeroMaxLen(usize),
    ListElementNotScalar(usize),
    PredictorNotAllowedForType(usize),
    ToleranceNotAllowedForType(usize),
    Unsupported(String),
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

/// Whether a name matches `[A-Za-z_][A-Za-z0-9_]*`.
pub fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Returns a fixed value used by the M0 scaffolding smoke test.
pub fn schema_smoke_value() -> u8 {
    42
}

#[cfg(test)]
mod tests {
    #[test]
    fn smoke_test() {
        assert_eq!(crate::schema_smoke_value(), 42);
    }
}
