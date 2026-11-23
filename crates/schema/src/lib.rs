#![no_std]

//! Schema types shared by the compiler and the core engine.

pub mod ref_;

#[cfg(feature = "alloc")]
extern crate alloc;

#[cfg(feature = "alloc")]
use alloc::string::String;
#[cfg(feature = "alloc")]
use alloc::vec::Vec;
use core::fmt;

/// Maximum number of fields in one message.
pub const MAX_FIELDS: usize = 64;
/// Maximum predictor window.
pub const MAX_WINDOW: u8 = 64;
/// Maximum number of messages in one schema set.
pub const MAX_MESSAGES: usize = 256;

/// Storage layout for no-alloc engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StorageLayout {
    pub field_count: usize,
    pub predictor_count: usize,
    pub opaque_words_per_state: usize,
    pub opaque_bytes_per_state: usize,
    pub staging_words: usize,
    pub staging_bytes: usize,
    pub presence_bytes: usize,
}
impl StorageLayout {
    pub fn total_opaque_words(&self) -> usize {
        self.opaque_words_per_state
            .saturating_add(self.staging_words)
    }
    pub fn total_opaque_bytes(&self) -> usize {
        self.opaque_bytes_per_state
            .saturating_add(self.staging_bytes)
    }
}
/// Maximum string or list length.
pub const MAX_LEN: u16 = u16::MAX;
/// Maximum number of variants in one enum.
pub const MAX_ENUM_VARIANTS: usize = 65_536;

#[cfg(feature = "alloc")]
/// A parsed schema set with its non-fatal warnings.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSchema {
    pub set: SchemaSet,
    pub warnings: Vec<Warning>,
}

#[cfg(feature = "alloc")]
/// All messages that share one wire contract.
#[derive(Debug, Clone, PartialEq)]
pub struct SchemaSet {
    pub messages: Vec<MessageSchema>,
}

#[cfg(feature = "alloc")]
impl SchemaSet {
    /// Whether frames carry the optional message-ID byte.
    pub fn id_byte_present(&self) -> bool {
        self.messages.len() > 1
    }

    /// Borrow as SchemaRef (empty messages placeholder; full conversion requires nested backing storage).
    /// For generated no-alloc schemas, prefer generated const SchemaRef.
    pub fn as_schema_ref(&self) -> ref_::SchemaRef<'_> {
        // Best-effort: empty for now; callers should use storage_layout on SchemaSet.
        // Full borrowed conversion requires mapping owned FieldType to FieldTypeRef.
        ref_::SchemaRef { messages: &[] }
    }

    /// Compute storage layout for a message (alloc convenience).
    pub fn storage_layout(&self, message_index: usize) -> Option<StorageLayout> {
        let msg = self.messages.get(message_index)?;
        let mut layout = StorageLayout {
            field_count: msg.fields.len(),
            ..Default::default()
        };
        for field in &msg.fields {
            let is_opaque = matches!(
                field.ty,
                FieldType::String
                    | FieldType::List(_)
                    | FieldType::Scalar(ScalarType::Bool | ScalarType::Enum(_))
            );
            if field.predictor.is_some() {
                layout.predictor_count += 1;
                if is_opaque {
                    match &field.ty {
                        FieldType::String => {
                            layout.opaque_bytes_per_state += field.max_len.unwrap_or(0) as usize
                        }
                        FieldType::List(_) => {
                            layout.opaque_words_per_state += field.max_len.unwrap_or(0) as usize
                        }
                        _ => layout.opaque_words_per_state += 1,
                    }
                }
            }
        }
        layout.staging_words = layout.opaque_words_per_state;
        layout.staging_bytes = layout.opaque_bytes_per_state;
        layout.presence_bytes = layout.predictor_count.saturating_mul(2).div_ceil(8);
        Some(layout)
    }

    /// A deterministic fingerprint of custom predictor declarations.
    ///
    /// It includes custom name, window, ordered params and version so both ends
    /// cannot silently disagree about which model they run.
    #[cfg(feature = "alloc")]
    pub fn predictor_fingerprint(&self) -> u64 {
        fn write_u64(hash: &mut u64, value: u64) {
            for byte in value.to_le_bytes() {
                *hash ^= u64::from(byte);
                *hash = hash.wrapping_mul(0x100000001b3);
            }
        }
        fn write_bytes(hash: &mut u64, bytes: &[u8]) {
            write_u64(hash, bytes.len() as u64);
            for byte in bytes {
                *hash ^= u64::from(*byte);
                *hash = hash.wrapping_mul(0x100000001b3);
            }
        }
        let mut hash = 0xcbf29ce484222325u64;
        for message in &self.messages {
            write_bytes(&mut hash, message.qualified_name().as_bytes());
            for field in &message.fields {
                if let Some(spec) = &field.predictor {
                    write_bytes(&mut hash, field.name.as_bytes());
                    match &spec.kind {
                        PredictorKind::Custom(name) => {
                            write_bytes(&mut hash, b"custom");
                            write_bytes(&mut hash, name.as_bytes());
                        }
                        PredictorKind::Linear => write_bytes(&mut hash, b"linear"),
                        PredictorKind::Quadratic => write_bytes(&mut hash, b"quadratic"),
                        PredictorKind::Cubic => write_bytes(&mut hash, b"cubic"),
                        PredictorKind::HoldLast => write_bytes(&mut hash, b"hold_last"),
                    }
                    write_u64(&mut hash, spec.window.map(u64::from).unwrap_or(u64::MAX));
                    write_u64(&mut hash, spec.params.len() as u64);
                    for (name, value) in &spec.params {
                        write_bytes(&mut hash, name.as_bytes());
                        match value {
                            PredictorParamValue::Int(v) => {
                                write_bytes(&mut hash, b"i");
                                write_u64(&mut hash, *v as u64);
                            }
                            PredictorParamValue::Float(v) => {
                                write_bytes(&mut hash, b"f");
                                write_u64(&mut hash, v.to_bits());
                            }
                        }
                    }
                    match spec.version {
                        Some(version) => {
                            write_bytes(&mut hash, b"v");
                            write_u64(&mut hash, version);
                        }
                        None => write_bytes(&mut hash, b"none"),
                    }
                }
            }
        }
        hash
    }
}

#[cfg(feature = "alloc")]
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

#[cfg(feature = "alloc")]
impl MessageSchema {
    /// The qualified name used to derive the default message ID.
    #[cfg(feature = "alloc")]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncDefaults {
    pub refresh: Option<u32>,
    pub reset: Option<u32>,
    pub max_resets_per_frame: Option<u8>,
}

#[cfg(feature = "alloc")]
/// An enum declaration; the wire value is the variant index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumDef {
    pub name: String,
    pub variants: Vec<String>,
}

#[cfg(feature = "alloc")]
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

#[cfg(feature = "alloc")]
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
    #[cfg(feature = "alloc")]
    Enum(String),
    #[cfg(not(feature = "alloc"))]
    Enum,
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

/// A numeric parameter value for a custom predictor.
#[derive(Debug, Clone, PartialEq)]
pub enum PredictorParamValue {
    Int(i64),
    Float(f64),
}

impl Eq for PredictorParamValue {}

#[cfg(feature = "alloc")]
/// Predictor configuration declared inline on a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PredictorSpec {
    pub kind: PredictorKind,
    pub window: Option<u8>,
    /// Ordered custom-predictor parameters; insertion order is preserved.
    #[cfg(feature = "alloc")]
    pub params: Vec<(String, PredictorParamValue)>,
    /// Optional custom-predictor version, folded into schema fingerprint.
    pub version: Option<u64>,
}

/// Predictor kinds supported by the schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PredictorKind {
    Linear,
    Quadratic,
    Cubic,
    HoldLast,
    #[cfg(feature = "alloc")]
    Custom(String),
}

impl PredictorKind {
    /// Minimum window samples required before this predictor can predict.
    pub const fn min_samples(&self) -> u8 {
        match self {
            Self::Linear => 2,
            Self::Quadratic => 3,
            Self::Cubic => 4,
            Self::HoldLast => 1,
            #[cfg(feature = "alloc")]
            Self::Custom(_) => 1,
        }
    }

    /// Whether this predictor needs a `window` parameter.
    pub const fn needs_window(&self) -> bool {
        !matches!(self, Self::HoldLast)
    }

    /// Whether this is a user-registered custom predictor.
    pub fn is_custom(&self) -> bool {
        #[cfg(feature = "alloc")]
        {
            matches!(self, Self::Custom(_))
        }
        #[cfg(not(feature = "alloc"))]
        {
            false
        }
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

#[cfg(feature = "alloc")]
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
#[cfg(feature = "alloc")]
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

#[cfg(not(feature = "alloc"))]
#[derive(Debug, Clone, PartialEq)]
pub enum SchemaError {
    Invalid,
}

#[cfg(feature = "alloc")]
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
