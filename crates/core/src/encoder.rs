//! Two-phase encoder: `plan` is pure and `commit` writes one frame.

#[cfg(feature = "alloc")]
use crate::managed::ManagedSlice;
#[cfg(feature = "alloc")]
use alloc::{string::String, vec::Vec};
use predsync_schema::{
    ScalarType as SchemaScalar,
    ref_::{FieldRef, FieldTypeRef, SchemaRef},
};

#[cfg(feature = "alloc")]
use crate::Value;
use crate::opaque::OpaqueRef;
use crate::{
    bits::write_bits,
    crc::crc16,
    predictor::{
        CubicPredictor, EwmaPredictor, HoldLastPredictor, LinearPredictor, OpaqueHoldLast,
        PredictorError, QuadraticPredictor,
    },
    quant::{QuantSpec, deliver, truth_value},
    slot::{ScalarType as SlotScalar, Slot},
    tol::{Tolerance, ToleranceMode, within_tol},
};

/// The two-bit state written for one predictor field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Presence {
    /// The value is omitted; the receiver predicts it.
    Predicted = 0,
    /// The true value is sent because prediction failed or was unavailable.
    Included = 1,
    /// The true value is sent so the receiver can check its own prediction.
    Refresh = 2,
    /// Predictor state is cleared and reseeded from the true value.
    Reset = 3,
}

/// Encoder configuration: tick duration and the optional reset budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderConfig {
    /// Nanoseconds per unwrapped tick. Must not be zero.
    pub tick_ns: u64,
    /// Maximum non-startup resets per frame; `None` uses the schema-derived default.
    pub max_resets_per_frame: Option<u8>,
}

impl Default for EncoderConfig {
    fn default() -> Self {
        Self {
            tick_ns: 1_000_000,
            max_resets_per_frame: None,
        }
    }
}

/// Configuration errors detected when constructing an encoder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// The requested message does not exist in the schema set.
    InvalidMessageIndex,
    /// `tick_ns` was zero.
    ZeroTickInterval,
    /// A schema reference could not be resolved by the allocator-backed API.
    #[cfg(feature = "alloc")]
    InvalidSchema(String),
    /// A schema reference could not be resolved by the no-alloc engine.
    #[cfg(not(feature = "alloc"))]
    InvalidSchema,
}

#[cfg(feature = "alloc")]
pub(crate) fn schema_error(message: &str) -> ConfigError {
    ConfigError::InvalidSchema(String::from(message))
}

#[cfg(not(feature = "alloc"))]
pub(crate) fn schema_error(_message: &str) -> ConfigError {
    ConfigError::InvalidSchema
}

#[cfg(feature = "alloc")]
fn is_enum_scalar(scalar: &SchemaScalar) -> bool {
    matches!(scalar, SchemaScalar::Enum(_))
}

#[cfg(not(feature = "alloc"))]
fn is_enum_scalar(scalar: &SchemaScalar) -> bool {
    matches!(scalar, SchemaScalar::Enum)
}

/// Errors returned by encoding operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    /// The output buffer is smaller than `Plan::len`.
    TooLarge,
    /// The plan was created by an earlier generation of the encoder.
    StalePlan,
    /// The tick count did not strictly increase.
    TimeNotAdvancing,
    /// The wrong number of values was supplied.
    WrongValueCount,
    /// A numeric sample was not finite.
    NonFinite(usize),
    /// A string or list exceeded `max_len`.
    TooLong(usize),
    /// A value had the wrong kind or an out-of-range enum index.
    InvalidValue(usize),
}

/// Borrowed plan buffer for no-alloc encoding.
pub struct PlanBuf<'p, 'v> {
    pub presence: &'p mut [Presence],
    pub finals: &'p mut [Option<FinalValue<'v>>],
    pub len: usize,
    pub t: u64,
    pub generation: u64,
}

/// A pure encoding decision; feed it to `Encoder::commit` to write a frame.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone, PartialEq)]
pub struct Plan<'a> {
    /// Presence code for each predictor field, in schema order among those fields.
    pub presence: Vec<Presence>,
    /// Unwrapped tick count derived from `now_ns / tick_ns`.
    pub t: u64,
    /// Exact frame length in bytes.
    pub len: usize,
    /// Encoder generation; committing invalidates older plans.
    pub generation: u64,
    finals: Vec<Option<FinalValue<'a>>>,
}

/// Statistics and saturation flags returned by a successful commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodeInfo {
    /// Number of bytes written.
    pub len: usize,
    /// Number of predicted (omitted) fields.
    pub n_predicted: u8,
    /// Number of included fields.
    pub n_included: u8,
    /// Number of refresh fields.
    pub n_refresh: u8,
    /// Number of reset fields.
    pub n_reset: u8,
    /// Number of schema fields represented by the bitset.
    pub field_count: usize,
    /// Fixed `u64` bitset: one flag per schema field, false when saturated.
    pub bound_applies_bits: u64,
}

impl EncodeInfo {
    /// Whether the field's configured bound applied.
    pub fn bound_applies(&self, index: usize) -> bool {
        index < self.field_count && index < 64 && (self.bound_applies_bits & (1u64 << index)) != 0
    }

    /// Allocator-backed copy of the bound flags for convenience/reporting.
    #[cfg(feature = "alloc")]
    pub fn bound_applies_vec(&self) -> Vec<bool> {
        (0..self.field_count)
            .map(|index| self.bound_applies(index))
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NumericFinal {
    pub value: f64,
    pub q: Option<i64>,
    pub saturated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FinalValue<'a> {
    Numeric(NumericFinal),
    Bool(bool),
    Enum(u64),
    Str(&'a str),
    List(&'a [Slot]),
}

impl<'a> FinalValue<'a> {
    #[allow(dead_code)]
    pub(crate) fn is_saturated(&self, field: &FieldInfo) -> bool {
        match self {
            Self::Numeric(value) => value.saturated,
            Self::List(items) => {
                let Some(elem) = field.element else {
                    return false;
                };
                items.iter().any(|slot| {
                    normalise_typed_list_elem(elem, *slot, 0)
                        .is_ok_and(|f| matches!(f, FinalValue::Numeric(n) if n.saturated))
                })
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FieldKind {
    #[default]
    Numeric,
    Bool,
    Enum,
    Str,
    List,
}

impl FieldKind {
    pub(crate) fn is_opaque(self) -> bool {
        self != Self::Numeric
    }
}

/// Scalar descriptor used for list elements and scalar metadata.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ScalarDesc {
    pub kind: FieldKind,
    pub width: u8,
    pub quant: Option<QuantSpec>,
    pub slot_ty: Option<SlotScalar>,
    pub enum_variants: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FieldInfo {
    pub kind: FieldKind,
    pub width: u8,
    pub quant: Option<QuantSpec>,
    pub tolerance: Option<Tolerance>,
    pub slot_ty: Option<SlotScalar>,
    pub enum_variants: u16,
    pub predictor_slot: Option<usize>,
    pub element: Option<ScalarDesc>,
    pub refresh: Option<u32>,
    pub reset: Option<u32>,
    pub max_len: Option<u16>,
}

pub enum PredictorState {
    Linear(LinearPredictor),
    Quadratic(QuadraticPredictor),
    Cubic(CubicPredictor),
    Ewma(EwmaPredictor),
    HoldLast(HoldLastPredictor),
    Opaque(OpaqueHoldLast),
    #[cfg(feature = "alloc")]
    Custom(alloc::boxed::Box<dyn crate::predictor::Predictor>),
}

impl PredictorState {
    pub(crate) fn predict_numeric(&self, t: u64) -> Option<f64> {
        match self {
            Self::Linear(predictor) => crate::predictor::Predictor::predict(predictor, t),
            Self::Quadratic(predictor) => crate::predictor::Predictor::predict(predictor, t),
            Self::Cubic(predictor) => crate::predictor::Predictor::predict(predictor, t),
            Self::Ewma(predictor) => crate::predictor::Predictor::predict(predictor, t),
            Self::HoldLast(predictor) => crate::predictor::Predictor::predict(predictor, t),
            Self::Opaque(_) => None,
            #[cfg(feature = "alloc")]
            Self::Custom(predictor) => predictor.predict(t),
        }
    }

    #[cfg(feature = "alloc")]
    pub(crate) fn predict_opaque(&self) -> Option<&Value> {
        match self {
            Self::Opaque(predictor) => predictor.predict(),
            _ => None,
        }
    }

    #[cfg(feature = "alloc")]
    pub(crate) fn matches_opaque(&self, value: &Value) -> bool {
        match self {
            Self::Opaque(predictor) => predictor.matches(value),
            #[cfg(feature = "alloc")]
            Self::Custom(_) => false,
            _ => false,
        }
    }

    pub(crate) fn update_numeric(&mut self, t: u64, x: f64) -> Result<(), PredictorError> {
        match self {
            Self::Linear(predictor) => crate::predictor::Predictor::update(predictor, t, x),
            Self::Quadratic(predictor) => crate::predictor::Predictor::update(predictor, t, x),
            Self::Cubic(predictor) => crate::predictor::Predictor::update(predictor, t, x),
            Self::Ewma(predictor) => crate::predictor::Predictor::update(predictor, t, x),
            Self::HoldLast(predictor) => crate::predictor::Predictor::update(predictor, t, x),
            Self::Opaque(_) => Ok(()),
            #[cfg(feature = "alloc")]
            Self::Custom(predictor) => predictor.update(t, x),
        }
    }

    #[cfg(feature = "alloc")]
    pub(crate) fn update_opaque(&mut self, value: Value) {
        if let Self::Opaque(predictor) = self {
            predictor.update(value);
        }
    }

    pub(crate) fn reset(&mut self) {
        match self {
            Self::Linear(predictor) => crate::predictor::Predictor::reset(predictor),
            Self::Quadratic(predictor) => crate::predictor::Predictor::reset(predictor),
            Self::Cubic(predictor) => crate::predictor::Predictor::reset(predictor),
            Self::Ewma(predictor) => crate::predictor::Predictor::reset(predictor),
            Self::HoldLast(predictor) => crate::predictor::Predictor::reset(predictor),
            Self::Opaque(predictor) => predictor.reset(),
            #[cfg(feature = "alloc")]
            Self::Custom(predictor) => predictor.reset(),
        }
    }

    pub(crate) fn state_hash(&self) -> u64 {
        match self {
            Self::Linear(predictor) => crate::predictor::Predictor::state_hash(predictor),
            Self::Quadratic(predictor) => crate::predictor::Predictor::state_hash(predictor),
            Self::Cubic(predictor) => crate::predictor::Predictor::state_hash(predictor),
            Self::Ewma(predictor) => crate::predictor::Predictor::state_hash(predictor),
            Self::HoldLast(predictor) => crate::predictor::Predictor::state_hash(predictor),
            Self::Opaque(predictor) => predictor.state_hash(),
            #[cfg(feature = "alloc")]
            Self::Custom(predictor) => predictor.state_hash(),
        }
    }
}

impl crate::predictor::Predictor for PredictorState {
    fn reset(&mut self) {
        PredictorState::reset(self);
    }

    fn update(&mut self, t: u64, x: f64) -> Result<(), PredictorError> {
        self.update_numeric(t, x)
    }

    fn predict(&self, t: u64) -> Option<f64> {
        PredictorState::predict_numeric(self, t)
    }

    fn state_hash(&self) -> u64 {
        PredictorState::state_hash(self)
    }
}

/// Build-time context for predictor construction.
#[derive(Clone, Copy, Default)]
pub struct BuildCtx<'a> {
    #[cfg(feature = "alloc")]
    pub registry: Option<&'a crate::registry::PredictorRegistry>,
    #[cfg(not(feature = "alloc"))]
    pub _marker: core::marker::PhantomData<&'a ()>,
}
pub trait PredictorBuilder: crate::predictor::Predictor + Sized {
    fn build(
        spec: &FieldRef<'_>,
        field: &FieldInfo,
        ctx: &BuildCtx<'_>,
    ) -> Result<Self, ConfigError>;

    #[cfg(feature = "alloc")]
    #[cfg(feature = "alloc")]
    fn predict_opaque(&self) -> Option<&Value> {
        None
    }
    #[cfg(feature = "alloc")]
    fn matches_opaque(&self, _value: &Value) -> bool {
        false
    }
    #[cfg(feature = "alloc")]
    fn update_opaque(&mut self, _value: Value) {}
    fn configure_opaque_pool(&mut self, _word_off: usize, _byte_off: usize) {}
    fn opaque_state_hash(&self, _words: &[u64], _bytes: &[u8]) -> u64 {
        crate::predictor::Predictor::state_hash(self)
    }
    fn predict_opaque_ref<'o>(
        &self,
        _words: &'o [u64],
        _bytes: &'o [u8],
    ) -> Option<crate::opaque::OpaqueRef<'o>> {
        None
    }
    fn matches_opaque_ref(
        &self,
        _value: crate::opaque::OpaqueRef<'_>,
        _words: &[u64],
        _bytes: &[u8],
    ) -> bool {
        false
    }
    fn update_opaque_ref(
        &mut self,
        _value: crate::opaque::OpaqueRef<'_>,
        _words: &mut [u64],
        _bytes: &mut [u8],
    ) -> bool {
        true
    }
    #[cfg(feature = "alloc")]
    fn predict_opaque_value(&self, _words: &[u64], _bytes: &[u8]) -> Option<Value> {
        None
    }
}

#[cfg(feature = "alloc")]
fn borrowed_spec_to_owned(spec: &FieldRef<'_>) -> predsync_schema::FieldSchema {
    use predsync_schema::{FieldType, PredictorKind, PredictorSpec, ToleranceSpec};
    let ty = match &spec.ty {
        FieldTypeRef::Scalar(scalar) => FieldType::Scalar(scalar.clone()),
        FieldTypeRef::String => FieldType::String,
        FieldTypeRef::List(scalar) => FieldType::List(scalar.clone()),
        FieldTypeRef::Enum { .. } => FieldType::Scalar(SchemaScalar::Enum(String::new())),
        FieldTypeRef::EnumNamed(name) => FieldType::Scalar(SchemaScalar::Enum(String::from(*name))),
    };
    let predictor = spec.predictor.as_ref().map(|p| PredictorSpec {
        kind: match p.kind {
            predsync_schema::ref_::PredictorKindRef::Linear => PredictorKind::Linear,
            predsync_schema::ref_::PredictorKindRef::Quadratic => PredictorKind::Quadratic,
            predsync_schema::ref_::PredictorKindRef::Cubic => PredictorKind::Cubic,
            predsync_schema::ref_::PredictorKindRef::Ewma => PredictorKind::Ewma,
            predsync_schema::ref_::PredictorKindRef::HoldLast => PredictorKind::HoldLast,
            predsync_schema::ref_::PredictorKindRef::Custom(name) => {
                PredictorKind::Custom(String::from(name))
            }
        },
        window: p.window,
        alpha: p.alpha,
        params: Vec::new(),
        version: None,
    });
    let tolerance = if spec.tolerance_abs.is_none() && spec.tolerance_rel.is_none() {
        None
    } else {
        Some(ToleranceSpec {
            abs: spec.tolerance_abs,
            rel: spec.tolerance_rel,
            mode: spec.tolerance_mode,
        })
    };
    predsync_schema::FieldSchema {
        name: String::from(spec.name),
        ty,
        quantise: spec.quantise,
        range: spec.range,
        predictor,
        tolerance,
        refresh: spec.refresh.map(u32::from),
        reset: spec.reset.map(u32::from),
        max_len: spec.max_len,
    }
}

fn make_predictor(spec: &FieldRef<'_>, field: &FieldInfo) -> Result<PredictorState, ConfigError> {
    use predsync_schema::ref_::PredictorKindRef;
    let Some(predictor) = spec.predictor.as_ref() else {
        return Err(schema_error("missing predictor"));
    };
    if field.kind.is_opaque() {
        if predictor.kind != PredictorKindRef::HoldLast {
            return Err(schema_error("opaque predictor"));
        }
        return Ok(PredictorState::Opaque(OpaqueHoldLast::new()));
    }
    let window = predictor.window.unwrap_or(1) as usize;
    match predictor.kind {
        PredictorKindRef::Linear => Ok(PredictorState::Linear(LinearPredictor::new(window))),
        PredictorKindRef::Quadratic => {
            Ok(PredictorState::Quadratic(QuadraticPredictor::new(window)))
        }
        PredictorKindRef::Cubic => Ok(PredictorState::Cubic(CubicPredictor::new(window))),
        PredictorKindRef::Ewma => {
            let alpha = predictor
                .alpha
                .ok_or_else(|| schema_error("ewma predictor requires alpha"))?;
            if !alpha.is_finite() || alpha <= 0.0 || alpha > 1.0 {
                return Err(schema_error("ewma alpha must be finite and in (0, 1]"));
            }
            Ok(PredictorState::Ewma(EwmaPredictor::new(alpha)))
        }
        PredictorKindRef::HoldLast => Ok(PredictorState::HoldLast(HoldLastPredictor::new(window))),
        #[cfg(feature = "alloc")]
        PredictorKindRef::Custom(name) => Err(schema_error(&alloc::format!(
            "custom predictor {name} requires a registry or generated PredictorSet"
        ))),
        #[cfg(not(feature = "alloc"))]
        PredictorKindRef::Custom(_) => Err(schema_error("custom predictor requires alloc")),
    }
}

impl PredictorBuilder for PredictorState {
    fn build(
        spec: &FieldRef<'_>,
        field: &FieldInfo,
        #[cfg_attr(not(feature = "alloc"), allow(unused_variables))] ctx: &BuildCtx<'_>,
    ) -> Result<Self, ConfigError> {
        if let Some(predsync_schema::ref_::PredictorKindRef::Custom(name)) =
            spec.predictor.as_ref().map(|p| &p.kind)
        {
            #[cfg(feature = "alloc")]
            {
                let reg = ctx.registry.ok_or_else(|| {
                    ConfigError::InvalidSchema(alloc::format!(
                        "custom predictor '{name}' requires an explicit PredictorRegistry"
                    ))
                })?;
                let owned_spec = borrowed_spec_to_owned(spec);
                let boxed = reg.build(name, &owned_spec, field)?;
                return Ok(PredictorState::Custom(boxed));
            }
            #[cfg(not(feature = "alloc"))]
            {
                let _ = name;
                return Err(schema_error("custom predictor requires alloc registry"));
            }
        }
        make_predictor(spec, field)
    }
    #[cfg(feature = "alloc")]
    fn predict_opaque(&self) -> Option<&Value> {
        PredictorState::predict_opaque(self)
    }
    #[cfg(feature = "alloc")]
    fn matches_opaque(&self, value: &Value) -> bool {
        PredictorState::matches_opaque(self, value)
    }
    #[cfg(feature = "alloc")]
    fn update_opaque(&mut self, value: Value) {
        PredictorState::update_opaque(self, value)
    }
    fn configure_opaque_pool(&mut self, word_off: usize, byte_off: usize) {
        if let PredictorState::Opaque(op) = self {
            op.word_off = word_off;
            op.byte_off = byte_off;
            op.len = 0;
            op.kind = None;
        }
    }
    fn opaque_state_hash(&self, words: &[u64], bytes: &[u8]) -> u64 {
        match self {
            PredictorState::Opaque(op) => op.state_hash_pool(words, bytes),
            _ => crate::predictor::Predictor::state_hash(self),
        }
    }
    fn predict_opaque_ref<'o>(
        &self,
        words: &'o [u64],
        bytes: &'o [u8],
    ) -> Option<crate::opaque::OpaqueRef<'o>> {
        match self {
            PredictorState::Opaque(op) => op.as_ref(words, bytes),
            _ => None,
        }
    }
    fn matches_opaque_ref(
        &self,
        value: crate::opaque::OpaqueRef<'_>,
        words: &[u64],
        bytes: &[u8],
    ) -> bool {
        match self {
            PredictorState::Opaque(op) => op.matches_ref(value, words, bytes),
            _ => false,
        }
    }
    fn update_opaque_ref(
        &mut self,
        value: crate::opaque::OpaqueRef<'_>,
        words: &mut [u64],
        bytes: &mut [u8],
    ) -> bool {
        match self {
            PredictorState::Opaque(op) => op.update_ref(value, words, bytes),
            _ => true,
        }
    }
    #[cfg(feature = "alloc")]
    fn predict_opaque_value(&self, words: &[u64], bytes: &[u8]) -> Option<Value> {
        match self {
            PredictorState::Opaque(op) => op.predict_value(words, bytes),
            _ => self.predict_opaque().cloned(),
        }
    }
}

/// Borrowed storage for one encoder instance.
///
/// All slices must be sized from [`crate::storage::StorageLayout`]. They are
/// zeroed by the engine during construction; no allocation occurs afterwards.
pub struct EncoderStorage<'a, P> {
    pub fields: crate::managed::ManagedSlice<'a, FieldInfo>,
    pub pred_indices: crate::managed::ManagedSlice<'a, usize>,
    pub field_to_pred: crate::managed::ManagedSlice<'a, Option<usize>>,
    pub predictors: crate::managed::ManagedSlice<'a, Option<P>>,
    pub predictor_fields: crate::managed::ManagedSlice<'a, usize>,
    pub since_refresh: crate::managed::ManagedSlice<'a, u64>,
    pub since_reset: crate::managed::ManagedSlice<'a, u64>,
    pub opaque_words: crate::managed::ManagedSlice<'a, u64>,
    pub opaque_bytes: crate::managed::ManagedSlice<'a, u8>,
}

impl<'a, P> EncoderStorage<'a, P> {
    /// Build borrowed storage from caller-provided slices.
    #[allow(clippy::too_many_arguments)]
    pub fn borrowed(
        fields: &'a mut [FieldInfo],
        pred_indices: &'a mut [usize],
        field_to_pred: &'a mut [Option<usize>],
        predictors: &'a mut [Option<P>],
        predictor_fields: &'a mut [usize],
        since_refresh: &'a mut [u64],
        since_reset: &'a mut [u64],
        opaque_words: &'a mut [u64],
        opaque_bytes: &'a mut [u8],
    ) -> Self {
        use crate::managed::ManagedSlice;
        Self {
            fields: ManagedSlice::borrowed(fields),
            pred_indices: ManagedSlice::borrowed(pred_indices),
            field_to_pred: ManagedSlice::borrowed(field_to_pred),
            predictors: ManagedSlice::borrowed(predictors),
            predictor_fields: ManagedSlice::borrowed(predictor_fields),
            since_refresh: ManagedSlice::borrowed(since_refresh),
            since_reset: ManagedSlice::borrowed(since_reset),
            opaque_words: ManagedSlice::borrowed(opaque_words),
            opaque_bytes: ManagedSlice::borrowed(opaque_bytes),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MessageInfo {
    pub(crate) id: u8,
    pub(crate) id_byte_present: bool,
}

/// Encoder for one message of a schema set.
pub struct Encoder<'a, P: PredictorBuilder = PredictorState> {
    message: MessageInfo,
    fields: crate::managed::ManagedSlice<'a, FieldInfo>,
    pred_indices: crate::managed::ManagedSlice<'a, usize>,
    field_to_pred: crate::managed::ManagedSlice<'a, Option<usize>>,
    predictors: crate::managed::ManagedSlice<'a, Option<P>>,
    since_refresh: crate::managed::ManagedSlice<'a, u64>,
    since_reset: crate::managed::ManagedSlice<'a, u64>,
    opaque_words: crate::managed::ManagedSlice<'a, u64>,
    opaque_bytes: crate::managed::ManagedSlice<'a, u8>,
    seq: u8,
    last_t: Option<u64>,
    started: bool,
    generation: u64,
    tick_ns: u64,
    max_resets_per_frame: u8,
}

impl Encoder<'static, PredictorState> {
    /// Construct an encoder for `message_index` in `set`.
    #[cfg(feature = "alloc")]
    pub fn new(
        set: &predsync_schema::SchemaSet,
        message_index: usize,
        cfg: EncoderConfig,
    ) -> Result<Self, ConfigError> {
        Self::with_predictors(set, message_index, cfg)
    }
}

impl Encoder<'static> {
    /// Construct an encoder using an explicit runtime registry for custom models.
    #[cfg(feature = "alloc")]
    pub fn with_registry(
        set: &predsync_schema::SchemaSet,
        message_index: usize,
        cfg: EncoderConfig,
        registry: &crate::registry::PredictorRegistry,
    ) -> Result<Self, ConfigError> {
        Self::with_predictors_and_registry(set, message_index, cfg, Some(registry))
    }
}

impl<P: PredictorBuilder + 'static> Encoder<'static, P> {
    /// Construct an encoder with a custom predictor builder/set.
    #[cfg(feature = "alloc")]
    pub fn with_predictors(
        set: &predsync_schema::SchemaSet,
        message_index: usize,
        cfg: EncoderConfig,
    ) -> Result<Self, ConfigError> {
        Self::with_predictors_and_registry(set, message_index, cfg, None)
    }

    #[cfg(feature = "alloc")]
    fn with_predictors_and_registry(
        set: &predsync_schema::SchemaSet,
        message_index: usize,
        cfg: EncoderConfig,
        registry: Option<&crate::registry::PredictorRegistry>,
    ) -> Result<Self, ConfigError> {
        let schema = set.as_schema_ref();
        let layout = crate::storage::try_required_storage(&schema, message_index)
            .map_err(|_| schema_error("invalid storage layout"))?;
        let storage = EncoderStorage {
            fields: ManagedSlice::owned(alloc::vec![FieldInfo::default(); layout.field_count]),
            pred_indices: ManagedSlice::owned(alloc::vec![0usize; layout.field_count]),
            field_to_pred: ManagedSlice::owned(alloc::vec![None; layout.field_count]),
            predictors: ManagedSlice::owned((0..layout.predictor_count).map(|_| None).collect()),
            predictor_fields: ManagedSlice::owned(alloc::vec![0usize; layout.predictor_count]),
            since_refresh: ManagedSlice::owned(alloc::vec![0u64; layout.predictor_count]),
            since_reset: ManagedSlice::owned(alloc::vec![0u64; layout.predictor_count]),
            opaque_words: ManagedSlice::owned(alloc::vec![0u64; layout.opaque_words_per_state]),
            opaque_bytes: ManagedSlice::owned(alloc::vec![0u8; layout.opaque_bytes_per_state]),
        };
        Self::with_storage(&schema, message_index, cfg, registry, storage)
    }
}

impl<'a, P: PredictorBuilder + 'static> Encoder<'a, P> {
    /// Construct an encoder from a borrowed schema and caller-provided storage.
    ///
    /// This is the single engine used by every allocator-backed convenience
    /// constructor. No allocation occurs after construction.
    #[allow(clippy::too_many_arguments)]
    pub fn with_storage(
        schema: &SchemaRef<'_>,
        message_index: usize,
        cfg: EncoderConfig,
        #[cfg(feature = "alloc")] registry: Option<&crate::registry::PredictorRegistry>,
        mut storage: EncoderStorage<'a, P>,
    ) -> Result<Self, ConfigError> {
        if cfg.tick_ns == 0 {
            return Err(ConfigError::ZeroTickInterval);
        }
        let messages = schema.messages.as_slice();
        let Some(message) = messages.get(message_index) else {
            return Err(ConfigError::InvalidMessageIndex);
        };
        let specs = message.fields.as_slice();
        if storage.fields.len() < specs.len()
            || storage.pred_indices.len() < specs.len()
            || storage.field_to_pred.len() < specs.len()
        {
            return Err(schema_error("storage slices too small"));
        }
        let n_pred = build_message_descriptors(
            message,
            storage.fields.as_mut_slice(),
            storage.pred_indices.as_mut_slice(),
            storage.field_to_pred.as_mut_slice(),
        )?;
        if storage.predictors.len() < n_pred
            || storage.predictor_fields.len() < n_pred
            || storage.since_refresh.len() < n_pred
            || storage.since_reset.len() < n_pred
        {
            return Err(schema_error("predictor storage too small"));
        }

        let mut opaque_words_len = 0usize;
        let mut opaque_bytes_len = 0usize;
        for slot in 0..n_pred {
            let field_index = storage.pred_indices[slot];
            let spec = &specs[field_index];
            let ctx = BuildCtx {
                #[cfg(feature = "alloc")]
                registry,
                #[cfg(not(feature = "alloc"))]
                _marker: core::marker::PhantomData,
            };
            let mut state = P::build(spec, &storage.fields[field_index], &ctx)?;
            match &spec.ty {
                FieldTypeRef::String => {
                    state.configure_opaque_pool(0, opaque_bytes_len);
                    let cap = usize::from(
                        spec.max_len
                            .ok_or_else(|| schema_error("missing max_len"))?,
                    );
                    if opaque_bytes_len.saturating_add(cap) > storage.opaque_bytes.len() {
                        return Err(schema_error("opaque byte pool too small"));
                    }
                    opaque_bytes_len += cap;
                }
                FieldTypeRef::List(_) => {
                    state.configure_opaque_pool(opaque_words_len, 0);
                    let cap = usize::from(
                        spec.max_len
                            .ok_or_else(|| schema_error("missing max_len"))?,
                    );
                    if opaque_words_len.saturating_add(cap) > storage.opaque_words.len() {
                        return Err(schema_error("opaque word pool too small"));
                    }
                    opaque_words_len += cap;
                }
                FieldTypeRef::Enum { .. }
                | FieldTypeRef::EnumNamed(_)
                | FieldTypeRef::Scalar(SchemaScalar::Bool) => {
                    state.configure_opaque_pool(opaque_words_len, 0);
                    if opaque_words_len >= storage.opaque_words.len() {
                        return Err(schema_error("opaque word pool too small"));
                    }
                    opaque_words_len += 1;
                }
                _ => {}
            }
            storage.predictors[slot] = Some(state);
            storage.predictor_fields[slot] = field_index;
            let refresh = refresh_period(message, spec).unwrap_or(0);
            let reset = reset_period(message, spec).unwrap_or(0);
            let divider = n_pred as u64;
            storage.since_refresh[slot] = if refresh == 0 || divider == 0 {
                0
            } else {
                slot as u64 * u64::from(refresh) / divider
            };
            storage.since_reset[slot] = if reset == 0 || divider == 0 {
                0
            } else {
                slot as u64 * u64::from(reset) / divider
            };
        }
        let default_cap = default_reset_cap(
            &storage.pred_indices.as_slice()[..n_pred],
            storage.fields.as_slice(),
            n_pred,
        );
        Ok(Self {
            message: MessageInfo {
                id: message.id,
                id_byte_present: messages.len() > 1,
            },
            fields: storage.fields,
            pred_indices: storage.pred_indices.into_sliced(n_pred),
            field_to_pred: storage.field_to_pred,
            predictors: storage.predictors.into_sliced(n_pred),
            since_refresh: storage.since_refresh.into_sliced(n_pred),
            since_reset: storage.since_reset.into_sliced(n_pred),
            opaque_words: storage.opaque_words.into_sliced(opaque_words_len),
            opaque_bytes: storage.opaque_bytes.into_sliced(opaque_bytes_len),
            seq: 0,
            last_t: None,
            started: false,
            generation: 0,
            tick_ns: cfg.tick_ns,
            max_resets_per_frame: cfg.max_resets_per_frame.unwrap_or(default_cap),
        })
    }

    /// Decide how the next frame would be encoded without changing any state.
    #[cfg(feature = "alloc")]
    pub fn plan<'v>(&self, values: &'v [Value], now_ns: u64) -> Result<Plan<'v>, EncodeError> {
        let refs: Vec<crate::ValueRef<'_>> = values.iter().map(Value::as_ref).collect();
        self.plan_ref(&refs, now_ns)
    }

    /// Decide how the next frame would be encoded from borrowed values.
    #[cfg(feature = "alloc")]
    pub fn plan_ref<'v>(
        &self,
        values: &[crate::ValueRef<'v>],
        now_ns: u64,
    ) -> Result<Plan<'v>, EncodeError> {
        let mut presence = alloc::vec![Presence::Included; self.pred_indices.len()];
        let mut finals_opt = alloc::vec![None; self.fields.len()];
        let (t, len, generation) = {
            let mut buf = PlanBuf {
                presence: &mut presence,
                finals: &mut finals_opt,
                len: 0,
                t: 0,
                generation: 0,
            };
            self.plan_into(values, now_ns, &mut buf)?;
            (buf.t, buf.len, buf.generation)
        };
        let finals = finals_opt;
        Ok(Plan {
            presence,
            t,
            len,
            generation,
            finals,
        })
    }

    pub fn plan_into<'v>(
        &self,
        values: &[crate::ValueRef<'v>],
        now_ns: u64,
        out: &mut PlanBuf<'_, 'v>,
    ) -> Result<(), EncodeError> {
        if values.len() != self.fields.len() || out.finals.len() != self.fields.len() {
            return Err(EncodeError::WrongValueCount);
        }
        let n_pred = self.pred_indices.len();
        if out.presence.len() < n_pred {
            return Err(EncodeError::WrongValueCount);
        }
        let t = now_ns / self.tick_ns;
        if self.last_t.is_some_and(|last| t <= last) {
            return Err(EncodeError::TimeNotAdvancing);
        }
        for (index, value) in values.iter().enumerate() {
            out.finals[index] = Some(normalise_ref(&self.fields[index], value.clone(), index)?);
        }
        let mut resets_left = u32::from(self.max_resets_per_frame);
        for (slot, &field_index) in self.pred_indices.as_slice().iter().enumerate() {
            let field = &self.fields[field_index];
            let predictor = self.predictors[slot]
                .as_ref()
                .ok_or(EncodeError::InvalidValue(field_index))?;
            let final_value = out.finals[field_index]
                .as_ref()
                .ok_or(EncodeError::InvalidValue(field_index))?;
            let reset_due = field
                .reset
                .is_some_and(|period| self.since_reset[slot] >= u64::from(period));
            let refresh_due = field
                .refresh
                .is_some_and(|period| self.since_refresh[slot] >= u64::from(period));
            if !self.started {
                out.presence[slot] = Presence::Reset;
            } else if reset_due && resets_left > 0 {
                out.presence[slot] = Presence::Reset;
                resets_left -= 1;
            } else {
                let good = Self::prediction_good_static(
                    predictor,
                    field,
                    final_value,
                    t,
                    self.opaque_words.as_slice(),
                    self.opaque_bytes.as_slice(),
                );
                out.presence[slot] = if good {
                    if refresh_due {
                        Presence::Refresh
                    } else {
                        Presence::Predicted
                    }
                } else {
                    Presence::Included
                };
            }
        }
        let mut payload_bits = 0usize;
        for (field_index, field) in self.fields.iter().enumerate() {
            let pred_slot = self.field_to_pred[field_index];
            if pred_slot.is_none_or(|slot| out.presence[slot] != Presence::Predicted) {
                let fv = out.finals[field_index]
                    .as_ref()
                    .ok_or(EncodeError::InvalidValue(field_index))?;
                payload_bits = payload_bits.saturating_add(wire_bits(field, fv));
            }
        }
        let header_len: usize = if self.message.id_byte_present { 1 } else { 0 } + 1 + 2;
        let presence_bytes = (2 * n_pred).div_ceil(8);
        let payload_bytes = payload_bits.div_ceil(8);
        out.len = header_len
            .saturating_add(presence_bytes)
            .saturating_add(payload_bytes)
            .saturating_add(2);
        out.t = t;
        out.generation = self.generation;
        Ok(())
    }

    /// Write a borrowed plan and advance encoder state without allocating.
    pub fn commit_into(
        &mut self,
        plan: &PlanBuf<'_, '_>,
        out: &mut [u8],
    ) -> Result<EncodeInfo, EncodeError> {
        self.commit_parts(
            plan.presence,
            plan.finals,
            plan.t,
            plan.len,
            plan.generation,
            out,
        )
    }

    /// Write a planned frame and advance encoder state.
    #[cfg(feature = "alloc")]
    pub fn commit(&mut self, plan: Plan<'_>, out: &mut [u8]) -> Result<EncodeInfo, EncodeError> {
        self.commit_parts(
            &plan.presence,
            &plan.finals,
            plan.t,
            plan.len,
            plan.generation,
            out,
        )
    }

    fn commit_parts(
        &mut self,
        presence: &[Presence],
        finals: &[Option<FinalValue<'_>>],
        t: u64,
        len: usize,
        generation: u64,
        out: &mut [u8],
    ) -> Result<EncodeInfo, EncodeError> {
        if generation != self.generation {
            return Err(EncodeError::StalePlan);
        }
        if len > out.len() {
            return Err(EncodeError::TooLarge);
        }
        if presence.len() != self.predictors.len() || finals.len() != self.fields.len() {
            return Err(EncodeError::WrongValueCount);
        }

        if len < 5 {
            return Err(EncodeError::TooLarge);
        }
        let frame = &mut out[..len];
        frame.fill(0);
        let mut offset = 0usize;
        if self.message.id_byte_present {
            frame[offset] = self.message.id;
            offset += 1;
        }
        frame[offset] = self.seq;
        offset += 1;
        let wire_ticks = (t & 0xFFFF) as u16;
        frame[offset..offset + 2].copy_from_slice(&wire_ticks.to_le_bytes());
        offset += 2;
        let n_pred = self.pred_indices.len();
        for (slot, &code) in presence.iter().take(n_pred).enumerate() {
            put_bits(frame, offset * 8 + slot * 2, 2, code as u64)?;
        }
        offset += (2 * n_pred).div_ceil(8);

        let mut bit_pos = offset * 8;
        for (field_index, field) in self.fields.iter().enumerate() {
            if self.field_to_pred[field_index]
                .is_none_or(|slot| presence.get(slot).copied() != Some(Presence::Predicted))
            {
                let final_value = finals[field_index]
                    .as_ref()
                    .ok_or(EncodeError::InvalidValue(field_index))?;
                bit_pos = write_final(frame, bit_pos, field, final_value)?;
            }
        }
        let crc_len = bit_pos.div_ceil(8);
        if crc_len != len - 2 {
            return Err(EncodeError::TooLarge);
        }
        let crc = crc16(&frame[..crc_len]);
        frame[crc_len..].copy_from_slice(&crc.to_le_bytes());

        let mut bound_applies_bits = 0u64;
        for (i, final_value) in finals.iter().enumerate() {
            let saturated = final_value
                .as_ref()
                .is_some_and(|f| f.is_saturated(&self.fields[i]));
            if !saturated && i < 64 {
                bound_applies_bits |= 1u64 << i;
            }
        }
        let mut info = EncodeInfo {
            len,
            n_predicted: 0,
            n_included: 0,
            n_refresh: 0,
            n_reset: 0,
            field_count: self.fields.len(),
            bound_applies_bits,
        };
        let Self {
            fields,
            pred_indices,
            predictors,
            since_refresh,
            since_reset,
            opaque_words,
            opaque_bytes,
            ..
        } = self;
        for (slot, &field_index) in pred_indices.as_slice().iter().enumerate() {
            let presence = presence[slot];
            let field = &fields[field_index];
            let final_value = finals[field_index]
                .as_ref()
                .ok_or(EncodeError::InvalidValue(field_index))?;
            let state = predictors[slot]
                .as_mut()
                .ok_or(EncodeError::InvalidValue(field_index))?;
            match presence {
                Presence::Predicted => {
                    info.n_predicted += 1;
                    since_refresh[slot] = since_refresh[slot].saturating_add(1);
                    since_reset[slot] = since_reset[slot].saturating_add(1);
                }
                Presence::Included => {
                    update_predictor(
                        state,
                        field,
                        final_value,
                        t,
                        opaque_words.as_mut_slice(),
                        opaque_bytes.as_mut_slice(),
                    )?;
                    info.n_included += 1;
                    since_refresh[slot] = since_refresh[slot].saturating_add(1);
                    since_reset[slot] = since_reset[slot].saturating_add(1);
                }
                Presence::Refresh => {
                    update_predictor(
                        state,
                        field,
                        final_value,
                        t,
                        opaque_words.as_mut_slice(),
                        opaque_bytes.as_mut_slice(),
                    )?;
                    since_refresh[slot] = 1;
                    since_reset[slot] = since_reset[slot].saturating_add(1);
                    info.n_refresh += 1;
                }
                Presence::Reset => {
                    state.reset();
                    update_predictor(
                        state,
                        field,
                        final_value,
                        t,
                        opaque_words.as_mut_slice(),
                        opaque_bytes.as_mut_slice(),
                    )?;
                    since_refresh[slot] = 0;
                    since_reset[slot] = 1;
                    info.n_reset += 1;
                }
            }
        }
        self.seq = self.seq.wrapping_add(1);
        self.last_t = Some(t);
        self.started = true;
        self.generation = self.generation.wrapping_add(1);
        Ok(info)
    }

    /// Plan and commit in one call.
    #[cfg(feature = "alloc")]
    pub fn encode(
        &mut self,
        values: &[Value],
        now_ns: u64,
        out: &mut [u8],
    ) -> Result<EncodeInfo, EncodeError> {
        let plan = self.plan(values, now_ns)?;
        self.commit(plan, out)
    }

    /// Plan and commit borrowed values in one call.
    #[cfg(feature = "alloc")]
    pub fn encode_ref(
        &mut self,
        values: &[crate::ValueRef<'_>],
        now_ns: u64,
        out: &mut [u8],
    ) -> Result<EncodeInfo, EncodeError> {
        let plan = self.plan_ref(values, now_ns)?;
        self.commit(plan, out)
    }

    /// Nanoseconds per tick configured for this encoder.
    pub fn tick_ns(&self) -> u64 {
        self.tick_ns
    }

    /// Last accepted encoder time, if any.
    pub fn last_t(&self) -> Option<u64> {
        self.last_t
    }

    /// Plan at a tick index, converting it with `tick_ns`.
    #[cfg(feature = "alloc")]
    pub fn plan_tick<'v>(&self, values: &'v [Value], tick: u64) -> Result<Plan<'v>, EncodeError> {
        self.plan(values, tick.saturating_mul(self.tick_ns))
    }

    /// Plan using an automatically advancing tick (`last_t + tick_ns`).
    #[cfg(feature = "alloc")]
    pub fn plan_auto<'v>(&self, values: &'v [Value]) -> Result<Plan<'v>, EncodeError> {
        let now_ns = self.last_t.map_or(0, |t| t.saturating_add(self.tick_ns));
        self.plan(values, now_ns)
    }

    /// Plan borrowed values at a tick index.
    #[cfg(feature = "alloc")]
    pub fn plan_ref_tick<'v>(
        &self,
        values: &'v [crate::ValueRef<'_>],
        tick: u64,
    ) -> Result<Plan<'v>, EncodeError> {
        self.plan_ref(values, tick.saturating_mul(self.tick_ns))
    }

    /// Plan borrowed values using an automatically advancing tick.
    #[cfg(feature = "alloc")]
    pub fn plan_ref_auto<'v>(
        &self,
        values: &'v [crate::ValueRef<'_>],
    ) -> Result<Plan<'v>, EncodeError> {
        let now_ns = self.last_t.map_or(0, |t| t.saturating_add(self.tick_ns));
        self.plan_ref(values, now_ns)
    }

    /// Encode at a tick index, converting it with `tick_ns`.
    #[cfg(feature = "alloc")]
    pub fn encode_tick(
        &mut self,
        values: &[Value],
        tick: u64,
        out: &mut [u8],
    ) -> Result<EncodeInfo, EncodeError> {
        self.encode(values, tick.saturating_mul(self.tick_ns), out)
    }

    /// Encode using an automatically advancing tick (`last_t + tick_ns`).
    #[cfg(feature = "alloc")]
    pub fn encode_auto(
        &mut self,
        values: &[Value],
        out: &mut [u8],
    ) -> Result<EncodeInfo, EncodeError> {
        let now_ns = self.last_t.map_or(0, |t| t.saturating_add(self.tick_ns));
        self.encode(values, now_ns, out)
    }

    /// Encode borrowed values at a tick index.
    #[cfg(feature = "alloc")]
    pub fn encode_ref_tick(
        &mut self,
        values: &[crate::ValueRef<'_>],
        tick: u64,
        out: &mut [u8],
    ) -> Result<EncodeInfo, EncodeError> {
        self.encode_ref(values, tick.saturating_mul(self.tick_ns), out)
    }

    /// Encode borrowed values using an automatically advancing tick.
    #[cfg(feature = "alloc")]
    pub fn encode_ref_auto(
        &mut self,
        values: &[crate::ValueRef<'_>],
        out: &mut [u8],
    ) -> Result<EncodeInfo, EncodeError> {
        let now_ns = self.last_t.map_or(0, |t| t.saturating_add(self.tick_ns));
        self.encode_ref(values, now_ns, out)
    }

    /// State hash of each predictor, in predictor-field order.
    pub fn state_hashes(&self) -> impl Iterator<Item = u64> + '_ {
        self.predictors.as_slice().iter().map(move |state| {
            state
                .as_ref()
                .map(|state| {
                    state.opaque_state_hash(
                        self.opaque_words.as_slice(),
                        self.opaque_bytes.as_slice(),
                    )
                })
                .unwrap_or(0)
        })
    }

    fn prediction_good_static(
        state: &P,
        field: &FieldInfo,
        final_value: &FinalValue<'_>,
        t: u64,
        opaque_words: &[u64],
        opaque_bytes: &[u8],
    ) -> bool {
        if field.kind.is_opaque() {
            return match final_value {
                FinalValue::Str(s) => state.matches_opaque_ref(
                    crate::opaque::OpaqueRef::Str(s.as_bytes()),
                    opaque_words,
                    opaque_bytes,
                ),
                FinalValue::Bool(b) => {
                    let w = [u64::from(*b)];
                    state.matches_opaque_ref(OpaqueRef::Scalar(w[0]), opaque_words, opaque_bytes)
                }
                FinalValue::Enum(e) => {
                    let w = [*e];
                    state.matches_opaque_ref(OpaqueRef::Scalar(w[0]), opaque_words, opaque_bytes)
                }
                FinalValue::List(items) => state.matches_opaque_ref(
                    crate::opaque::OpaqueRef::ListSlots(items),
                    opaque_words,
                    opaque_bytes,
                ),
                _ => false,
            };
        }
        let Some(guess) = state.predict(t) else {
            return false;
        };
        let Some(number) = numeric_final(final_value) else {
            return false;
        };
        let Some(slot_ty) = field.slot_ty else {
            return false;
        };
        let Some(tolerance) = field.tolerance.as_ref() else {
            return false;
        };
        let delivered = deliver(guess, field.quant.as_ref(), slot_ty);
        within_tol(number.value, delivered, tolerance)
    }
}

fn put_bits(out: &mut [u8], bit_pos: usize, width: u8, value: u64) -> Result<(), EncodeError> {
    write_bits(out, bit_pos, width, value).map_err(|_| EncodeError::TooLarge)
}

fn scalar_type_width(ty: &SchemaScalar) -> Option<u8> {
    match ty {
        SchemaScalar::Bool => Some(1),
        SchemaScalar::U8 | SchemaScalar::I8 => Some(8),
        SchemaScalar::U16 | SchemaScalar::I16 => Some(16),
        SchemaScalar::U32 | SchemaScalar::I32 | SchemaScalar::F32 => Some(32),
        SchemaScalar::U64 | SchemaScalar::I64 | SchemaScalar::F64 => Some(64),
        #[cfg(feature = "alloc")]
        SchemaScalar::Enum(_) => None,
        #[cfg(not(feature = "alloc"))]
        SchemaScalar::Enum => None,
    }
}

fn ceil_log2(count: u128) -> u8 {
    if count <= 1 {
        1
    } else {
        (128 - (count - 1).leading_zeros()) as u8
    }
}

fn signed_bounds(width: u8) -> (i64, i64) {
    if width == 64 {
        (i64::MIN, i64::MAX)
    } else {
        let half = 1i64 << (width - 1);
        (-half, half - 1)
    }
}

fn round_to_i64(x: f64) -> i64 {
    let rounded = libm::round(x);
    if rounded >= i64::MAX as f64 {
        i64::MAX
    } else if rounded <= i64::MIN as f64 {
        i64::MIN
    } else {
        rounded as i64
    }
}

pub(crate) fn round_q(value: f64, step: f64) -> i64 {
    round_to_i64(value / step)
}

pub(crate) fn quant_bounds(spec: &QuantSpec) -> Option<(i64, i64)> {
    spec.range.map_or_else(
        || Some(signed_bounds(spec.wire_width)),
        |(low, high)| Some((round_q(low, spec.step), round_q(high, spec.step))),
    )
}

pub(crate) fn slot_scalar(ty: &SchemaScalar) -> Option<SlotScalar> {
    match ty {
        SchemaScalar::Bool => Some(SlotScalar::Bool),
        SchemaScalar::U8 => Some(SlotScalar::U8),
        SchemaScalar::U16 => Some(SlotScalar::U16),
        SchemaScalar::U32 => Some(SlotScalar::U32),
        SchemaScalar::U64 => Some(SlotScalar::U64),
        SchemaScalar::I8 => Some(SlotScalar::I8),
        SchemaScalar::I16 => Some(SlotScalar::I16),
        SchemaScalar::I32 => Some(SlotScalar::I32),
        SchemaScalar::I64 => Some(SlotScalar::I64),
        SchemaScalar::F32 => Some(SlotScalar::F32),
        SchemaScalar::F64 => Some(SlotScalar::F64),
        #[cfg(feature = "alloc")]
        SchemaScalar::Enum(_) => None,
        #[cfg(not(feature = "alloc"))]
        SchemaScalar::Enum => None,
    }
}

fn quant_spec(ty: &SchemaScalar, spec: &FieldRef<'_>) -> Option<QuantSpec> {
    spec.quantise.map(|step| QuantSpec {
        step,
        range: spec.range,
        wire_width: scalar_type_width(ty).unwrap_or(64),
    })
}

fn value_width(
    ty: &FieldTypeRef<'_>,
    quantise: Option<f64>,
    range: Option<(f64, f64)>,
) -> Result<u8, ConfigError> {
    match ty {
        FieldTypeRef::Enum { variant_count } => Ok(ceil_log2(u128::from(*variant_count))),
        FieldTypeRef::EnumNamed(_) => Err(schema_error("named enum needs variant count")),
        FieldTypeRef::Scalar(SchemaScalar::Bool) => Ok(1),
        FieldTypeRef::Scalar(scalar) => {
            if let Some(step) = quantise {
                let spec = QuantSpec {
                    step,
                    range,
                    wire_width: scalar_type_width(scalar).unwrap_or(64),
                };
                if let Some((low, high)) = spec.range {
                    let lo = round_q(low, spec.step);
                    let hi = round_q(high, spec.step);
                    let count = (i128::from(hi) - i128::from(lo) + 1) as u128;
                    let width = ceil_log2(count);
                    if width > 64 {
                        return Err(schema_error("range too wide"));
                    }
                    return Ok(width);
                }
                scalar_type_width(scalar).ok_or_else(|| schema_error("unsupported numeric type"))
            } else {
                scalar_type_width(scalar).ok_or_else(|| schema_error("unsupported type"))
            }
        }
        FieldTypeRef::String | FieldTypeRef::List(_) => {
            Err(schema_error("value width for opaque field"))
        }
    }
}

fn field_kind(ty: &FieldTypeRef<'_>) -> FieldKind {
    match ty {
        FieldTypeRef::Scalar(SchemaScalar::Bool) => FieldKind::Bool,
        FieldTypeRef::Enum { .. } | FieldTypeRef::EnumNamed(_) => FieldKind::Enum,
        FieldTypeRef::Scalar(scalar) if is_enum_scalar(scalar) => FieldKind::Enum,
        _ => FieldKind::Numeric,
    }
}

fn refresh_period(
    message: &predsync_schema::ref_::MessageRef<'_>,
    spec: &FieldRef<'_>,
) -> Option<u32> {
    spec.refresh
        .map(u32::from)
        .or_else(|| message.sync.and_then(|sync| sync.refresh))
}

fn reset_period(
    message: &predsync_schema::ref_::MessageRef<'_>,
    spec: &FieldRef<'_>,
) -> Option<u32> {
    spec.reset
        .map(u32::from)
        .or_else(|| message.sync.and_then(|sync| sync.reset))
}

fn tolerance(spec: &FieldRef<'_>) -> Option<Tolerance> {
    if spec.tolerance_abs.is_none() && spec.tolerance_rel.is_none() {
        return None;
    }
    let mode = match spec.tolerance_mode {
        predsync_schema::ToleranceMode::All => ToleranceMode::All,
        predsync_schema::ToleranceMode::Any => ToleranceMode::Any,
    };
    Some(Tolerance {
        abs: spec.tolerance_abs,
        rel: spec.tolerance_rel,
        mode,
    })
}

pub fn make_field_info(
    message: &predsync_schema::ref_::MessageRef<'_>,
    spec: &FieldRef<'_>,
) -> Result<FieldInfo, ConfigError> {
    let width = match &spec.ty {
        FieldTypeRef::String => 0,
        FieldTypeRef::List(_) => 0,
        other => value_width(other, spec.quantise, spec.range)?,
    };
    let (kind, slot_ty, enum_variants, element) = match &spec.ty {
        FieldTypeRef::String => (FieldKind::Str, None, 0, None),
        FieldTypeRef::List(scalar) => {
            let desc = make_scalar_desc(scalar, spec)?;
            (FieldKind::List, None, 0, Some(desc))
        }
        FieldTypeRef::Enum { variant_count } => (FieldKind::Enum, None, *variant_count, None),
        other => (
            field_kind(other),
            match other {
                FieldTypeRef::Scalar(s) => slot_scalar(s),
                _ => None,
            },
            match other {
                FieldTypeRef::EnumNamed(_) => 0,
                _ => 0,
            },
            None,
        ),
    };
    let quant = match &spec.ty {
        FieldTypeRef::Scalar(scalar) => quant_spec(scalar, spec),
        _ => None,
    };
    Ok(FieldInfo {
        kind,
        width,
        quant,
        tolerance: tolerance(spec),
        slot_ty,
        enum_variants,
        predictor_slot: None,
        element,
        refresh: refresh_period(message, spec),
        reset: reset_period(message, spec),
        max_len: spec.max_len,
    })
}

fn make_scalar_desc(scalar: &SchemaScalar, spec: &FieldRef<'_>) -> Result<ScalarDesc, ConfigError> {
    let kind = match scalar {
        SchemaScalar::Bool => FieldKind::Bool,
        scalar if is_enum_scalar(scalar) => FieldKind::Enum,
        _ => FieldKind::Numeric,
    };
    let width = value_width(
        &FieldTypeRef::Scalar(scalar.clone()),
        spec.quantise,
        spec.range,
    )?;
    Ok(ScalarDesc {
        kind,
        width,
        quant: quant_spec(scalar, spec),
        slot_ty: slot_scalar(scalar),
        enum_variants: 0,
    })
}

pub(crate) fn build_message_descriptors(
    message: &predsync_schema::ref_::MessageRef<'_>,
    fields: &mut [FieldInfo],
    pred_indices: &mut [usize],
    field_to_pred: &mut [Option<usize>],
) -> Result<usize, ConfigError> {
    let specs = message.fields.as_slice();
    if fields.len() < specs.len() || pred_indices.len() < specs.len() {
        return Err(schema_error("storage slices too small"));
    }
    for slot in fields.iter_mut() {
        *slot = FieldInfo::default();
    }
    for slot in field_to_pred.iter_mut() {
        *slot = None;
    }
    let mut count = 0usize;
    for (index, spec) in specs.iter().enumerate() {
        fields[index] = make_field_info(message, spec)?;
        if spec.predictor.is_some() {
            pred_indices[count] = index;
            field_to_pred[index] = Some(count);
            fields[index].predictor_slot = Some(count);
            count += 1;
        }
    }
    Ok(count)
}

fn default_reset_cap(pred_indices: &[usize], fields: &[FieldInfo], n: usize) -> u8 {
    let mut minimum: Option<u32> = None;
    for &index in pred_indices.iter().take(n) {
        if let Some(period) = fields[index].reset
            && period > 0
        {
            minimum = Some(minimum.map_or(period, |current| current.min(period)));
        }
    }
    let Some(minimum) = minimum else {
        return 1;
    };
    (n.div_ceil(minimum as usize).max(1).min(u8::MAX as usize)) as u8
}

fn normalise_typed_list_elem(
    elem: ScalarDesc,
    item: Slot,
    index: usize,
) -> Result<FinalValue<'static>, EncodeError> {
    match elem.kind {
        FieldKind::Enum => {
            if item.0 >= u64::from(elem.enum_variants) {
                return Err(EncodeError::InvalidValue(index));
            }
            Ok(FinalValue::Enum(item.0))
        }
        FieldKind::Bool => {
            if item.0 > 1 {
                return Err(EncodeError::InvalidValue(index));
            }
            Ok(FinalValue::Bool(item.0 == 1))
        }
        FieldKind::Numeric => {
            let slot_ty = elem.slot_ty.ok_or(EncodeError::InvalidValue(index))?;
            let sample = item.to_f64(slot_ty);
            if !sample.is_finite() {
                return Err(EncodeError::NonFinite(index));
            }
            let (value, q, saturated) = truth_value(sample, elem.quant.as_ref(), slot_ty);
            Ok(FinalValue::Numeric(NumericFinal {
                value,
                q,
                saturated,
            }))
        }
        FieldKind::Str | FieldKind::List => Err(EncodeError::InvalidValue(index)),
    }
}

fn normalise_ref<'a>(
    field: &FieldInfo,
    input: crate::ValueRef<'a>,
    index: usize,
) -> Result<FinalValue<'a>, EncodeError> {
    match field.kind {
        FieldKind::Str => match input {
            crate::ValueRef::Str(text) => {
                let limit = usize::from(field.max_len.unwrap_or(0));
                if text.len() > limit {
                    return Err(EncodeError::TooLong(index));
                }
                Ok(FinalValue::Str(text))
            }
            _ => Err(EncodeError::InvalidValue(index)),
        },
        FieldKind::List => {
            let crate::ValueRef::List(items) = input else {
                return Err(EncodeError::InvalidValue(index));
            };
            let limit = usize::from(field.max_len.unwrap_or(0));
            if items.len() > limit {
                return Err(EncodeError::TooLong(index));
            }
            let elem_desc = field.element.ok_or(EncodeError::InvalidValue(index))?;
            for item in items {
                let _ = normalise_typed_list_elem(elem_desc, *item, index)?;
            }
            Ok(FinalValue::List(items))
        }
        _ => {
            let crate::ValueRef::Scalar(slot) = input else {
                return Err(EncodeError::InvalidValue(index));
            };
            match field.kind {
                FieldKind::Enum => {
                    if slot.0 >= u64::from(field.enum_variants) {
                        return Err(EncodeError::InvalidValue(index));
                    }
                    Ok(FinalValue::Enum(slot.0))
                }
                FieldKind::Bool => {
                    if slot.0 > 1 {
                        return Err(EncodeError::InvalidValue(index));
                    }
                    Ok(FinalValue::Bool(slot.0 == 1))
                }
                _ => {
                    let slot_ty = field.slot_ty.ok_or(EncodeError::InvalidValue(index))?;
                    let sample = slot.to_f64(slot_ty);
                    if !sample.is_finite() {
                        return Err(EncodeError::NonFinite(index));
                    }
                    let (value, q, saturated) = truth_value(sample, field.quant.as_ref(), slot_ty);
                    Ok(FinalValue::Numeric(NumericFinal {
                        value,
                        q,
                        saturated,
                    }))
                }
            }
        }
    }
}

pub(crate) fn numeric_final<'a>(value: &'a FinalValue<'a>) -> Option<&'a NumericFinal> {
    match value {
        FinalValue::Numeric(number) => Some(number),
        _ => None,
    }
}

fn wire_bits(field: &FieldInfo, value: &FinalValue) -> usize {
    match value {
        FinalValue::Str(text) => 16 + 8 * text.len(),
        FinalValue::List(items) => {
            let per = field.element.map_or(0, |child| usize::from(child.width));
            16 + per * items.len()
        }
        _ => usize::from(field.width),
    }
}

fn numeric_bits(value: f64, ty: Option<SlotScalar>) -> u64 {
    match ty {
        Some(SlotScalar::F32) => u64::from((value as f32).to_bits()),
        Some(SlotScalar::F64) => value.to_bits(),
        Some(SlotScalar::I8) => (value as i8 as i64) as u64,
        Some(SlotScalar::I16) => (value as i16 as i64) as u64,
        Some(SlotScalar::I32) => (value as i32 as i64) as u64,
        Some(SlotScalar::I64) => value as i64 as u64,
        _ => value as u64,
    }
}

fn slot_to_final_scalar(item: Slot, child: &ScalarDesc) -> FinalValue<'static> {
    match child.kind {
        FieldKind::Bool => FinalValue::Bool(item.0 == 1),
        FieldKind::Enum => FinalValue::Enum(item.0),
        FieldKind::Numeric => {
            let slot_ty = child.slot_ty.unwrap_or(SlotScalar::F64);
            let sample = item.to_f64(slot_ty);
            let (value, q, saturated) = if let Some(qs) = child.quant.as_ref() {
                truth_value(sample, Some(qs), slot_ty)
            } else {
                (crate::quant::final_value(sample, slot_ty), None, false)
            };
            FinalValue::Numeric(NumericFinal {
                value,
                q,
                saturated,
            })
        }
        FieldKind::Str | FieldKind::List => FinalValue::Enum(0),
    }
}
fn write_scalar_info(
    out: &mut [u8],
    bit_pos: usize,
    field: &FieldInfo,
    value: &FinalValue<'_>,
) -> Result<usize, EncodeError> {
    write_scalar_raw(
        out,
        bit_pos,
        field.width,
        field.quant.as_ref(),
        field.slot_ty,
        value,
    )
}
fn write_scalar_desc(
    out: &mut [u8],
    bit_pos: usize,
    field: &ScalarDesc,
    value: &FinalValue<'_>,
) -> Result<usize, EncodeError> {
    write_scalar_raw(
        out,
        bit_pos,
        field.width,
        field.quant.as_ref(),
        field.slot_ty,
        value,
    )
}
fn write_scalar_raw(
    out: &mut [u8],
    bit_pos: usize,
    width_u8: u8,
    quant: Option<&QuantSpec>,
    slot_ty: Option<SlotScalar>,
    value: &FinalValue<'_>,
) -> Result<usize, EncodeError> {
    let width = usize::from(width_u8);
    match value {
        FinalValue::Bool(flag) => put_bits(out, bit_pos, 1, u64::from(*flag))?,
        FinalValue::Enum(index) => put_bits(out, bit_pos, width_u8, *index)?,
        FinalValue::Numeric(number) => {
            let bits = if let (Some(q), Some(quantisation)) = (number.q, quant) {
                if quantisation.range.is_some()
                    && let Some((low, _)) = quant_bounds(quantisation)
                {
                    (q - low) as u64
                } else {
                    q as u64
                }
            } else {
                numeric_bits(number.value, slot_ty)
            };
            put_bits(out, bit_pos, width_u8, bits)?;
        }
        FinalValue::Str(_) | FinalValue::List(_) => return Err(EncodeError::InvalidValue(0)),
    }
    bit_pos.checked_add(width).ok_or(EncodeError::TooLarge)
}

fn write_final(
    out: &mut [u8],
    bit_pos: usize,
    field: &FieldInfo,
    value: &FinalValue<'_>,
) -> Result<usize, EncodeError> {
    match value {
        FinalValue::Str(text) => {
            let mut position = bit_pos;
            put_bits(out, position, 16, text.len() as u64)?;
            position = position.checked_add(16).ok_or(EncodeError::TooLarge)?;
            for byte in text.as_bytes() {
                put_bits(out, position, 8, u64::from(*byte))?;
                position = position.checked_add(8).ok_or(EncodeError::TooLarge)?;
            }
            Ok(position)
        }
        FinalValue::List(items) => {
            let child = field.element.ok_or(EncodeError::InvalidValue(0))?;
            let mut position = bit_pos;
            put_bits(out, position, 16, items.len() as u64)?;
            position = position.checked_add(16).ok_or(EncodeError::TooLarge)?;
            for item in *items {
                let fv = slot_to_final_scalar(*item, &child);
                position = write_scalar_desc(out, position, &child, &fv)?;
            }
            Ok(position)
        }
        _ => write_scalar_info(out, bit_pos, field, value),
    }
}

pub(crate) fn update_predictor<P: PredictorBuilder>(
    state: &mut P,
    field: &FieldInfo,
    value: &FinalValue<'_>,
    t: u64,
    opaque_words: &mut [u64],
    opaque_bytes: &mut [u8],
) -> Result<(), EncodeError> {
    if field.kind.is_opaque() {
        match value {
            FinalValue::Str(s) => {
                let ok = state.update_opaque_ref(
                    crate::opaque::OpaqueRef::Str(s.as_bytes()),
                    opaque_words,
                    opaque_bytes,
                );
                if !ok {
                    return Err(EncodeError::InvalidValue(0));
                }
            }
            FinalValue::Bool(b) => {
                let w = [u64::from(*b)];
                let ok =
                    state.update_opaque_ref(OpaqueRef::Scalar(w[0]), opaque_words, opaque_bytes);
                if !ok {
                    return Err(EncodeError::InvalidValue(0));
                }
            }
            FinalValue::Enum(e) => {
                let w = [*e];
                let ok =
                    state.update_opaque_ref(OpaqueRef::Scalar(w[0]), opaque_words, opaque_bytes);
                if !ok {
                    return Err(EncodeError::InvalidValue(0));
                }
            }
            FinalValue::List(items) => {
                let ok = state.update_opaque_ref(
                    crate::opaque::OpaqueRef::ListSlots(items),
                    opaque_words,
                    opaque_bytes,
                );
                if !ok {
                    return Err(EncodeError::InvalidValue(0));
                }
            }
            _ => return Err(EncodeError::InvalidValue(0)),
        }
        Ok(())
    } else {
        let number = numeric_final(value).ok_or(EncodeError::InvalidValue(0))?;
        state
            .update(t, number.value)
            .map_err(|_| EncodeError::TimeNotAdvancing)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;
    use super::*;
    use alloc::{
        collections::BTreeMap,
        format,
        string::{String, ToString},
        vec,
        vec::Vec,
    };
    use predsync_compiler::parse_schema;
    use predsync_schema::{FieldType, MessageSchema, ScalarType as SchemaScalar, SchemaSet};
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    #[derive(Debug, Clone, PartialEq)]
    pub(crate) enum Json {
        Null,
        Bool(bool),
        Num(f64),
        Str(String),
        Arr(Vec<Json>),
        Obj(BTreeMap<String, Json>),
    }

    impl Json {
        pub(crate) fn get(&self, key: &str) -> Option<&Json> {
            match self {
                Json::Obj(map) => map.get(key),
                _ => None,
            }
        }

        pub(crate) fn as_str(&self) -> &str {
            match self {
                Json::Str(text) => text,
                _ => panic!("expected JSON string"),
            }
        }

        pub(crate) fn as_bool(&self) -> bool {
            match self {
                Json::Bool(value) => *value,
                _ => panic!("expected JSON bool"),
            }
        }

        pub(crate) fn as_f64(&self) -> f64 {
            match self {
                Json::Num(value) => *value,
                _ => panic!("expected JSON number"),
            }
        }

        pub(crate) fn as_u64(&self) -> u64 {
            self.as_f64() as u64
        }

        pub(crate) fn as_array(&self) -> &[Json] {
            match self {
                Json::Arr(items) => items,
                _ => panic!("expected JSON array"),
            }
        }
    }

    struct JsonParser<'a> {
        bytes: &'a [u8],
        pos: usize,
    }

    impl<'a> JsonParser<'a> {
        fn new(text: &'a str) -> Self {
            Self {
                bytes: text.as_bytes(),
                pos: 0,
            }
        }

        fn skip_whitespace(&mut self) {
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
        }

        fn parse(mut self) -> Json {
            let value = self.value();
            self.skip_whitespace();
            assert_eq!(self.pos, self.bytes.len(), "trailing JSON data");
            value
        }

        fn value(&mut self) -> Json {
            self.skip_whitespace();
            match self.bytes[self.pos] {
                b'{' => self.object(),
                b'[' => self.array(),
                b'"' => Json::Str(self.string()),
                b't' => {
                    self.literal(b"true");
                    Json::Bool(true)
                }
                b'f' => {
                    self.literal(b"false");
                    Json::Bool(false)
                }
                b'n' => {
                    self.literal(b"null");
                    Json::Null
                }
                b'-' | b'0'..=b'9' => self.number(),
                other => panic!("unexpected JSON byte {other}"),
            }
        }

        fn literal(&mut self, text: &[u8]) {
            assert_eq!(&self.bytes[self.pos..self.pos + text.len()], text);
            self.pos += text.len();
        }

        fn number(&mut self) -> Json {
            let start = self.pos;
            while self.pos < self.bytes.len()
                && matches!(
                    self.bytes[self.pos],
                    b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'
                )
            {
                self.pos += 1;
            }
            let text = core::str::from_utf8(&self.bytes[start..self.pos]).unwrap();
            Json::Num(text.parse().unwrap())
        }

        fn string(&mut self) -> String {
            assert_eq!(self.bytes[self.pos], b'"');
            self.pos += 1;
            let mut out = String::new();
            loop {
                let byte = self.bytes[self.pos];
                self.pos += 1;
                match byte {
                    b'"' => return out,
                    b'\\' => {
                        let escaped = self.bytes[self.pos];
                        self.pos += 1;
                        match escaped {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'b' => out.push('\u{0008}'),
                            b'f' => out.push('\u{000C}'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'u' => {
                                let code = self.hex4();
                                out.push(char::from_u32(code).unwrap());
                            }
                            other => panic!("unsupported JSON escape {other}"),
                        }
                    }
                    _ => out.push(byte as char),
                }
            }
        }

        fn hex4(&mut self) -> u32 {
            let mut value = 0u32;
            for _ in 0..4 {
                let byte = self.bytes[self.pos];
                self.pos += 1;
                value = value * 16 + (byte as char).to_digit(16).unwrap();
            }
            value
        }

        fn object(&mut self) -> Json {
            assert_eq!(self.bytes[self.pos], b'{');
            self.pos += 1;
            let mut map = BTreeMap::new();
            loop {
                self.skip_whitespace();
                if self.bytes[self.pos] == b'}' {
                    self.pos += 1;
                    return Json::Obj(map);
                }
                let key = self.string();
                self.skip_whitespace();
                assert_eq!(self.bytes[self.pos], b':');
                self.pos += 1;
                let value = self.value();
                map.insert(key, value);
                self.skip_whitespace();
                if self.bytes[self.pos] == b',' {
                    self.pos += 1;
                }
            }
        }

        fn array(&mut self) -> Json {
            assert_eq!(self.bytes[self.pos], b'[');
            self.pos += 1;
            let mut items = Vec::new();
            loop {
                self.skip_whitespace();
                if self.bytes[self.pos] == b']' {
                    self.pos += 1;
                    return Json::Arr(items);
                }
                items.push(self.value());
                self.skip_whitespace();
                if self.bytes[self.pos] == b',' {
                    self.pos += 1;
                }
            }
        }
    }

    pub(crate) fn json(text: &str) -> Json {
        JsonParser::new(text).parse()
    }

    pub(crate) fn schema_set(yaml: &str) -> SchemaSet {
        parse_schema(yaml).unwrap().set
    }

    pub(crate) fn schema(lines: &[&str]) -> SchemaSet {
        let mut yaml = String::new();
        for line in lines {
            yaml.push_str(line);
            yaml.push('\n');
        }
        schema_set(&yaml)
    }

    fn config() -> EncoderConfig {
        EncoderConfig {
            tick_ns: 1_000_000,
            max_resets_per_frame: None,
        }
    }

    fn make_encoder(set: &SchemaSet, cfg: EncoderConfig) -> Encoder<'_> {
        Encoder::new(set, 0, cfg).unwrap()
    }

    #[test]
    fn borrowed_ewma_alpha_is_validated() {
        use predsync_schema::{
            ScalarType, ToleranceMode,
            ref_::{
                FieldRef, FieldTypeRef, MessageRef, PredictorKindRef, PredictorRef, RefList,
                SchemaRef,
            },
        };

        let error = |alpha| {
            let fields = [FieldRef {
                name: "x",
                ty: FieldTypeRef::Scalar(ScalarType::F64),
                quantise: None,
                range: None,
                predictor: Some(PredictorRef {
                    kind: PredictorKindRef::Ewma,
                    window: None,
                    alpha,
                }),
                tolerance_abs: Some(1.0),
                tolerance_rel: None,
                tolerance_mode: ToleranceMode::All,
                refresh: None,
                reset: None,
                max_len: None,
            }];
            let messages = [MessageRef {
                name: "m",
                id: 0,
                sync: None,
                fields: RefList::borrowed(&fields),
            }];
            let schema = SchemaRef {
                messages: RefList::borrowed(&messages),
            };
            let storage: EncoderStorage<'_, PredictorState> = EncoderStorage {
                fields: ManagedSlice::owned(vec![FieldInfo::default()]),
                pred_indices: ManagedSlice::owned(vec![0]),
                field_to_pred: ManagedSlice::owned(vec![Some(0)]),
                predictors: ManagedSlice::owned(vec![None]),
                predictor_fields: ManagedSlice::owned(vec![0]),
                since_refresh: ManagedSlice::owned(vec![0]),
                since_reset: ManagedSlice::owned(vec![0]),
                opaque_words: ManagedSlice::owned(Vec::new()),
                opaque_bytes: ManagedSlice::owned(Vec::new()),
            };
            Encoder::with_storage(&schema, 0, config(), None, storage)
                .err()
                .expect("expected invalid schema")
        };
        assert!(matches!(
            error(None),
            ConfigError::InvalidSchema(message) if message.contains("requires alpha")
        ));
        for alpha in [0.0, -0.5, 1.5, f64::NAN] {
            assert!(matches!(
                error(Some(alpha)),
                ConfigError::InvalidSchema(message) if message.contains("in (0, 1]")
            ));
        }
    }

    pub(crate) fn enum_index(message: &MessageSchema, name: &str, value: &Json) -> u64 {
        let variants = &message
            .enums
            .iter()
            .find(|definition| definition.name == name)
            .unwrap()
            .variants;
        match value {
            Json::Str(text) => variants.iter().position(|variant| variant == text).unwrap() as u64,
            Json::Num(number) => *number as u64,
            _ => panic!("invalid enum value"),
        }
    }

    pub(crate) fn scalar(ty: &SchemaScalar, message: &MessageSchema, value: &Json) -> Slot {
        match ty {
            SchemaScalar::Bool => Slot::from_bool(match value {
                Json::Bool(flag) => *flag,
                Json::Num(number) => *number != 0.0,
                _ => panic!("invalid bool value"),
            }),
            SchemaScalar::Enum(name) => Slot::from_u64(enum_index(message, name, value)),
            SchemaScalar::U8 => Slot::from_u8(value.as_f64() as u8),
            SchemaScalar::U16 => Slot::from_u16(value.as_f64() as u16),
            SchemaScalar::U32 => Slot::from_u32(value.as_f64() as u32),
            SchemaScalar::U64 => Slot::from_u64(value.as_u64()),
            SchemaScalar::I8 => Slot::from_i8(value.as_f64() as i8),
            SchemaScalar::I16 => Slot::from_i16(value.as_f64() as i16),
            SchemaScalar::I32 => Slot::from_i32(value.as_f64() as i32),
            SchemaScalar::I64 => Slot::from_i64(value.as_f64() as i64),
            SchemaScalar::F32 => Slot::from_f32(value.as_f64() as f32),
            SchemaScalar::F64 => Slot::from_f64(value.as_f64()),
        }
    }

    pub(crate) fn value_for(message: &MessageSchema, field_index: usize, input: &Json) -> Value {
        match &message.fields[field_index].ty {
            FieldType::Scalar(ty) => Value::Scalar(scalar(ty, message, input)),
            FieldType::String => Value::Str(input.as_str().to_string()),
            FieldType::List(ty) => Value::List(
                input
                    .as_array()
                    .iter()
                    .map(|item| scalar(ty, message, item))
                    .collect(),
            ),
        }
    }

    pub(crate) fn values_for(message: &MessageSchema, inputs: &[Json]) -> Vec<Value> {
        inputs
            .iter()
            .enumerate()
            .map(|(index, input)| value_for(message, index, input))
            .collect()
    }

    fn frame_has_prefix(frame: &[u8], prefix: &[u8]) -> bool {
        frame.len() >= prefix.len() && &frame[..prefix.len()] == prefix
    }

    pub(crate) fn vector_paths() -> Vec<PathBuf> {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/vectors");
        let mut paths = fs::read_dir(directory)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                let name = path.file_name().unwrap().to_string_lossy();
                path.extension()
                    .is_some_and(|extension| extension == "json")
                    && !name.starts_with("predictor_")
                    && name != "traces.manifest.json"
                    && name != "message_ids.json"
            })
            .collect::<Vec<_>>();
        paths.sort();
        paths
    }

    fn encode_steps(vector: &Json) -> (SchemaSet, Vec<(usize, Json)>) {
        let yaml = vector.get("schema_yaml").unwrap().as_str();
        let set = schema_set(yaml);
        let steps = vector
            .get("steps")
            .unwrap()
            .as_array()
            .iter()
            .enumerate()
            .filter(|(_, step)| step.get("op").unwrap().as_str() == "encode")
            .map(|(index, step)| (index, step.clone()))
            .collect();
        (set, steps)
    }

    #[test]
    fn plan_changes_nothing() {
        let set = schema(&[
            "name: plan",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    quantise: 1.0",
            "    predictor: {type: linear, window: 2}",
            "    tolerance: {abs: 1.0}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let before = encoder.state_hashes().collect::<Vec<_>>();
        let __v_first = [Value::Scalar(Slot::from_f64(1.0))];
        let first = encoder.plan(&__v_first, 0).unwrap();
        assert_eq!(first.generation, 0);
        let __v_second = [Value::Scalar(Slot::from_f64(2.0))];
        let second = encoder.plan(&__v_second, 1_000_000).unwrap();
        assert_eq!(second.generation, 0);
        assert_eq!(second.t, 1);
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), before);
        let mut out = vec![0u8; second.len];
        encoder.commit(second, &mut out).unwrap();
    }

    #[test]
    fn stale_plan_rejected() {
        let set = schema(&[
            "name: stale",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let __v_stale = [Value::Scalar(Slot::from_f64(0.0))];
        let stale = encoder.plan(&__v_stale, 0).unwrap();
        let __v_fresh = [Value::Scalar(Slot::from_f64(1.0))];
        let fresh = encoder.plan(&__v_fresh, 1_000_000).unwrap();
        let mut out = vec![0u8; fresh.len];
        encoder.commit(fresh, &mut out).unwrap();
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        let mut stale_out = vec![0u8; stale.len];
        assert_eq!(
            encoder.commit(stale, &mut stale_out),
            Err(EncodeError::StalePlan)
        );
        assert!(stale_out.iter().all(|&byte| byte == 0));
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn commit_too_large_leaves_state_unchanged() {
        let set = schema(&[
            "name: large",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let __v_plan = [Value::Scalar(Slot::from_f64(3.0))];
        let plan = encoder.plan(&__v_plan, 0).unwrap();
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        let mut small = vec![0u8; plan.len - 1];
        assert_eq!(
            encoder.commit(plan.clone(), &mut small),
            Err(EncodeError::TooLarge)
        );
        assert!(small.iter().all(|&byte| byte == 0));
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
        let mut out = vec![0u8; plan.len];
        assert!(encoder.commit(plan, &mut out).is_ok());
    }

    #[test]
    fn first_frame_all_predictor_fields_reset() {
        let set = schema(&[
            "name: startup",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: linear, window: 2}",
            "    tolerance: {abs: 0.1}",
            "  - name: y",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: z",
            "    type: u16",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let values = vec![
            Value::Scalar(Slot::from_f64(1.0)),
            Value::Scalar(Slot::from_f64(2.0)),
            Value::Scalar(Slot::from_u16(3)),
        ];
        let plan = encoder.plan(&values, 0).unwrap();
        assert_eq!(
            plan.presence,
            vec![Presence::Reset, Presence::Reset, Presence::Reset]
        );
        let mut out = vec![0u8; plan.len];
        let info = encoder.commit(plan, &mut out).unwrap();
        assert_eq!(info.n_reset, 3);
        assert_eq!(info.n_predicted, 0);
        assert_eq!(info.n_included, 0);
        assert_eq!(info.n_refresh, 0);
        assert_eq!(out[3], 0x3F);
    }

    #[test]
    fn no_predictor_fields_always_in_payload_without_presence_bits() {
        let set = schema(&[
            "name: fixed",
            "fields:",
            "  - name: flags",
            "    type: u8",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let values = vec![
            Value::Scalar(Slot::from_u8(5)),
            Value::Scalar(Slot::from_f64(1.0)),
        ];
        let plan = encoder.plan(&values, 0).unwrap();
        assert_eq!(plan.len, 15);
        let mut out = vec![0u8; plan.len];
        encoder.commit(plan, &mut out).unwrap();
        assert_eq!(out[3], 0x03);
        assert_eq!(out[4], 5);

        let mut out = vec![0u8; 32];
        let info = encoder.encode(&values, 1_000_000, &mut out).unwrap();
        assert_eq!(info.len, 7);
        assert_eq!(info.n_predicted, 1);
        assert_eq!(out[3], 0x00);
        assert_eq!(out[4], 5);
    }

    #[test]
    fn presence_bits_layout_matches_worked_example() {
        let set = schema(&[
            "name: presence",
            "fields:",
            "  - name: a",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
            "    reset: 5",
            "  - name: b",
            "    type: f64",
            "    predictor: {type: linear, window: 2}",
            "    tolerance: {abs: 0.1}",
            "  - name: c",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(&set, config());
        for t in 253u64..258 {
            let values = vec![
                Value::Scalar(Slot::from_f64(0.0)),
                Value::Scalar(Slot::from_f64(0.0)),
                Value::Scalar(Slot::from_f64(0.0)),
            ];
            let mut out = vec![0u8; 128];
            encoder.encode(&values, t * 1_000_000, &mut out).unwrap();
        }
        encoder.since_reset[0] = 5;
        let values = vec![
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_f64(1000.0)),
            Value::Scalar(Slot::from_f64(0.0)),
        ];
        let plan = encoder.plan(&values, 258 * 1_000_000).unwrap();
        assert_eq!(
            plan.presence,
            vec![Presence::Reset, Presence::Included, Presence::Predicted]
        );
        let mut out = vec![0u8; plan.len];
        let info = encoder.commit(plan, &mut out).unwrap();
        assert_eq!(info.n_reset, 1);
        assert_eq!(info.n_included, 1);
        assert_eq!(info.n_predicted, 1);
        assert!(frame_has_prefix(&out, &[0x05, 0x02, 0x01, 0x07]));
    }

    #[test]
    fn included_when_prediction_fails_or_unavailable() {
        let failed = schema(&[
            "name: failed",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: linear, window: 2}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(&failed, config());
        let mut out = vec![0u8; 64];
        encoder
            .encode(&[Value::Scalar(Slot::from_f64(0.0))], 0, &mut out)
            .unwrap();
        let info = encoder
            .encode(&[Value::Scalar(Slot::from_f64(10.0))], 2_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_included, 1);

        let unavailable = schema(&[
            "name: unavailable",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: cubic, window: 4}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut unavailable_encoder = make_encoder(&unavailable, config());
        let mut out = vec![0u8; 64];
        unavailable_encoder
            .encode(&[Value::Scalar(Slot::from_f64(0.0))], 0, &mut out)
            .unwrap();
        let __v_plan = [Value::Scalar(Slot::from_f64(1.0))];
        let plan = unavailable_encoder.plan(&__v_plan, 1_000_000).unwrap();
        assert_eq!(plan.presence, vec![Presence::Included]);
    }

    #[test]
    fn predicted_when_within_tolerance() {
        let set = schema(&[
            "name: within",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    quantise: 0.5",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.5}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 64];
        encoder
            .encode(&[Value::Scalar(Slot::from_f64(1.0))], 0, &mut out)
            .unwrap();
        let __v_plan = [Value::Scalar(Slot::from_f64(1.2))];
        let plan = encoder.plan(&__v_plan, 1_000_000).unwrap();
        assert_eq!(plan.presence, vec![Presence::Predicted]);
        let info = encoder
            .encode(&[Value::Scalar(Slot::from_f64(1.2))], 2_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_predicted, 1);
    }

    #[test]
    fn refresh_only_when_prediction_good() {
        let set = schema(&[
            "name: refresh",
            "sync:",
            "  refresh: 2",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: linear, window: 2}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 64];
        let sequence = [0.0, 0.0, 0.0, 10.0, 20.0, 20.0, 20.0];
        let mut codes = Vec::new();
        for (t, value) in sequence.into_iter().enumerate() {
            let v = [Value::Scalar(Slot::from_f64(value))];
            let plan = encoder.plan(&v, t as u64 * 1_000_000).unwrap();
            codes.push(plan.presence[0]);
            encoder.commit(plan, &mut out).unwrap();
        }
        assert_eq!(
            codes,
            vec![
                Presence::Reset,
                Presence::Included,
                Presence::Predicted,
                Presence::Included,
                Presence::Included,
                Presence::Included,
                Presence::Refresh,
            ]
        );
    }

    #[test]
    fn refresh_due_persists_until_sent() {
        let set = schema(&[
            "name: refresh_due",
            "sync:",
            "  refresh: 1",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 64];
        for (t, value) in [0.0, 10.0, 20.0].into_iter().enumerate() {
            let info = encoder
                .encode(
                    &[Value::Scalar(Slot::from_f64(value))],
                    t as u64 * 1_000_000,
                    &mut out,
                )
                .unwrap();
            if t > 0 {
                assert_eq!(info.n_included, 1);
                assert_eq!(info.n_refresh, 0);
            }
        }
        let info = encoder
            .encode(&[Value::Scalar(Slot::from_f64(20.0))], 3_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_refresh, 1);
    }

    #[test]
    fn schedule_staggered_across_fields() {
        let set = schema(&[
            "name: stagger",
            "sync:",
            "  refresh: 8",
            "  reset: 16",
            "fields:",
            "  - name: a",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: b",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: c",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: d",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let encoder = make_encoder(&set, config());
        let refresh = encoder.since_refresh.as_slice().to_vec();
        let reset = encoder.since_reset.as_slice().to_vec();
        assert_eq!(refresh, vec![0, 2, 4, 6]);
        assert_eq!(reset, vec![0, 4, 8, 12]);
    }

    #[test]
    fn reset_cap_defers_extra_resets() {
        let set = schema(&[
            "name: cap",
            "sync:",
            "  reset: 1",
            "fields:",
            "  - name: a",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: b",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: c",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(
            &set,
            EncoderConfig {
                tick_ns: 1_000_000,
                max_resets_per_frame: Some(1),
            },
        );
        let values = vec![
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_f64(0.0)),
        ];
        let mut out = vec![0u8; 64];
        for t in 0..3 {
            let info = encoder.encode(&values, t * 1_000_000, &mut out).unwrap();
            if t == 0 {
                assert_eq!(info.n_reset, 3);
            } else {
                assert_eq!(info.n_reset, 1);
                assert_eq!(info.n_predicted, 2);
            }
        }
    }

    #[test]
    fn startup_reset_ignores_cap() {
        let set = schema(&[
            "name: cap_start",
            "fields:",
            "  - name: a",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: b",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(
            &set,
            EncoderConfig {
                tick_ns: 1_000_000,
                max_resets_per_frame: Some(1),
            },
        );
        let values = vec![
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_f64(0.0)),
        ];
        let mut out = vec![0u8; 64];
        let info = encoder.encode(&values, 0, &mut out).unwrap();
        assert_eq!(info.n_reset, 2);
    }

    #[test]
    fn period_counted_in_frames_not_time() {
        let set = schema(&[
            "name: frames",
            "sync:",
            "  refresh: 1",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 64];
        let times = [0u64, 100 * 1_000_000, 101 * 1_000_000];
        for (index, now) in times.into_iter().enumerate() {
            let info = encoder
                .encode(&[Value::Scalar(Slot::from_f64(0.0))], now, &mut out)
                .unwrap();
            if index == 2 {
                assert_eq!(info.n_refresh, 1);
            }
        }
    }

    #[test]
    fn time_not_advancing_rejected() {
        let set = schema(&[
            "name: time",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let values = [Value::Scalar(Slot::from_f64(0.0))];
        let mut out = vec![0u8; 64];
        encoder.encode(&values, 1_000_000, &mut out).unwrap();
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        assert_eq!(
            encoder.plan(&values, 1_000_000),
            Err(EncodeError::TimeNotAdvancing)
        );
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn wrong_value_count_rejected() {
        let set = schema(&[
            "name: count",
            "fields:",
            "  - name: x",
            "    type: f64",
            "  - name: y",
            "    type: f64",
        ]);
        let encoder = make_encoder(&set, config());
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        assert_eq!(encoder.plan(&[], 0), Err(EncodeError::WrongValueCount));
        assert_eq!(
            encoder.plan(
                &[
                    Value::Scalar(Slot::from_f64(0.0)),
                    Value::Scalar(Slot::from_f64(0.0)),
                    Value::Scalar(Slot::from_f64(0.0)),
                ],
                0
            ),
            Err(EncodeError::WrongValueCount)
        );
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn non_finite_rejected_state_unchanged() {
        let set = schema(&[
            "name: finite",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: y",
            "    type: f64",
        ]);
        let encoder = make_encoder(&set, config());
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                encoder.plan(
                    &[
                        Value::Scalar(Slot::from_f64(0.0)),
                        Value::Scalar(Slot::from_f64(bad)),
                    ],
                    0
                ),
                Err(EncodeError::NonFinite(1))
            );
        }
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn saturation_sets_bound_applies_false() {
        let set = schema(&[
            "name: saturated",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    quantise: 1.0",
            "    range: [-1.0, 1.0]",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 1.0}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 64];
        let info = encoder
            .encode(&[Value::Scalar(Slot::from_f64(5.0))], 0, &mut out)
            .unwrap();
        assert_eq!(info.bound_applies_vec(), vec![false]);
        let info = encoder
            .encode(&[Value::Scalar(Slot::from_f64(0.5))], 1_000_000, &mut out)
            .unwrap();
        assert_eq!(info.bound_applies_vec(), vec![true]);
    }

    #[test]
    fn encode_info_counts_match_presence() {
        let set = schema(&[
            "name: counts",
            "fields:",
            "  - name: a",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
            "    reset: 2",
            "  - name: b",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: c",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: fixed",
            "    type: u8",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 128];
        let values = vec![
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_u8(7)),
        ];
        for t in 0..=1 {
            encoder.encode(&values, t * 1_000_000, &mut out).unwrap();
        }
        let plan = encoder.plan(&values, 2_000_000).unwrap();
        let info = encoder.commit(plan.clone(), &mut out).unwrap();
        assert_eq!(info.n_reset, 1);
        assert_eq!(info.n_predicted, 2);
        assert_eq!(info.n_included + info.n_refresh, 0);
        let codes = plan.presence;
        assert_eq!(
            info.n_reset as usize,
            codes
                .iter()
                .filter(|&&code| code == Presence::Reset)
                .count()
        );
        assert_eq!(
            info.n_predicted as usize,
            codes
                .iter()
                .filter(|&&code| code == Presence::Predicted)
                .count()
        );
    }

    #[test]
    fn frame_bytes_match_reference_vectors() {
        let mut checked = 0usize;
        for path in vector_paths() {
            let text = fs::read_to_string(&path).unwrap();
            let vector = json(&text);
            let (set, steps) = encode_steps(&vector);
            if steps.is_empty() {
                continue;
            }
            let encoder_cfg = vector.get("encoder").unwrap();
            let cfg = EncoderConfig {
                tick_ns: encoder_cfg.get("tick_ns").unwrap().as_u64(),
                max_resets_per_frame: match encoder_cfg.get("max_resets_per_frame").unwrap() {
                    Json::Null => None,
                    value => Some(value.as_u64() as u8),
                },
            };
            let mut encoder = make_encoder(&set, cfg);
            let message = &set.messages[0];
            let mut frames = BTreeMap::new();
            for (step_index, step) in steps {
                let inputs = step.get("values").unwrap().as_array();
                let values = values_for(message, inputs);
                let now_ns = step.get("now_ns").unwrap().as_u64();
                let out_cap = step
                    .get("out_cap")
                    .map_or(4096, |value| value.as_u64() as usize);
                let mut out = vec![0u8; out_cap];
                let expect = step.get("expect").unwrap();
                if let Some(error) = expect.get("error") {
                    let result = encoder.encode(&values, now_ns, &mut out);
                    assert_eq!(format!("{:?}", result.unwrap_err()), error.as_str());
                    continue;
                }
                let info = encoder.encode(&values, now_ns, &mut out).unwrap();
                let frame = out[..info.len].to_vec();
                frames.insert(step_index, frame.clone());
                assert_eq!(
                    frame
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<String>(),
                    expect.get("frame_hex").unwrap().as_str(),
                    "{} step {step_index}",
                    path.display()
                );
                for key in ["n_predicted", "n_included", "n_refresh", "n_reset"] {
                    if let Some(expected) = expect.get(key) {
                        let actual = match key {
                            "n_predicted" => info.n_predicted,
                            "n_included" => info.n_included,
                            "n_refresh" => info.n_refresh,
                            _ => info.n_reset,
                        };
                        assert_eq!(u64::from(actual), expected.as_u64());
                    }
                }
                if let Some(expected) = expect.get("bound_applies") {
                    let actual = expected
                        .as_array()
                        .iter()
                        .enumerate()
                        .map(|(index, value)| {
                            assert_eq!(info.bound_applies(index), value.as_bool());
                            true
                        })
                        .collect::<Vec<_>>();
                    assert!(actual.len() <= 64);
                }
                checked += 1;
            }
            assert!(!frames.is_empty());
        }
        assert!(checked > 0);
    }

    #[test]
    fn too_long_rejected_state_unchanged() {
        let set = schema(&[
            "name: lengths",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 2",
            "    predictor: {type: hold_last}",
            "  - name: values",
            "    type: [u8]",
            "    max_len: 2",
        ]);
        let encoder = make_encoder(&set, config());
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        let values = vec![Value::Str("abc".to_string()), Value::List(vec![])];
        assert_eq!(encoder.plan(&values, 0), Err(EncodeError::TooLong(0)));
        let values = vec![
            Value::Str("ok".to_string()),
            Value::List(vec![Slot::from_u8(1), Slot::from_u8(2), Slot::from_u8(3)]),
        ];
        assert_eq!(encoder.plan(&values, 0), Err(EncodeError::TooLong(1)));
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn invalid_value_kind_rejected() {
        let set = schema(&[
            "name: kinds",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 4",
            "  - name: count",
            "    type: u8",
            "  - name: values",
            "    type: [u8]",
            "    max_len: 2",
        ]);
        let encoder = make_encoder(&set, config());
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        assert_eq!(
            encoder.plan(
                &[Value::List(vec![]), number_slot(0.0), number_slot(0.0)],
                0
            ),
            Err(EncodeError::InvalidValue(0))
        );
        assert_eq!(
            encoder.plan(
                &[
                    Value::Str("ok".into()),
                    Value::Str("bad".into()),
                    number_slot(0.0)
                ],
                0
            ),
            Err(EncodeError::InvalidValue(1))
        );
        assert_eq!(
            encoder.plan(
                &[
                    Value::Str("ok".into()),
                    number_slot(0.0),
                    Value::Scalar(Slot::from_u8(1))
                ],
                0
            ),
            Err(EncodeError::InvalidValue(2))
        );
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn enum_index_out_of_range_rejected() {
        let set = schema(&[
            "name: mode",
            "enums:",
            "  - name: Status",
            "    variants: [Idle, Moving, Fault]",
            "fields:",
            "  - name: mode",
            "    type: Status",
            "    predictor: {type: hold_last}",
        ]);
        let encoder = make_encoder(&set, config());
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        assert_eq!(
            encoder.plan(&[Value::Scalar(Slot::from_u64(3))], 0),
            Err(EncodeError::InvalidValue(0))
        );
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn string_unchanged_is_predicted_then_included_on_change() {
        let set = schema(&[
            "name: strings",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
            "    predictor: {type: hold_last}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 64];
        let info = encoder
            .encode(&[Value::Str("hi".into())], 0, &mut out)
            .unwrap();
        assert_eq!(info.n_reset, 1);
        let info = encoder
            .encode(&[Value::Str("hi".into())], 1_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_predicted, 1);
        let info = encoder
            .encode(&[Value::Str("bye".into())], 2_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_included, 1);
    }

    #[test]
    fn list_equal_is_predicted_length_change_is_included() {
        let set = schema(&[
            "name: lists",
            "fields:",
            "  - name: ids",
            "    type: [u16]",
            "    max_len: 4",
            "    predictor: {type: hold_last}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 64];
        let list = |items: &[u16]| Value::List(items.iter().copied().map(Slot::from_u16).collect());
        let info = encoder.encode(&[list(&[1, 2])], 0, &mut out).unwrap();
        assert_eq!(info.n_reset, 1);
        let info = encoder
            .encode(&[list(&[1, 2])], 1_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_predicted, 1);
        let info = encoder
            .encode(&[list(&[1, 2, 3])], 2_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_included, 1);
        let info = encoder
            .encode(&[list(&[1, 9])], 3_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_included, 1);
    }

    #[test]
    fn variable_length_frame_size_computed_before_commit() {
        let set = schema(&[
            "name: variable",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
            "    predictor: {type: hold_last}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let __iv1 = [Value::Str("hello".into())];
        let plan = encoder.plan(&__iv1, 0).unwrap();
        assert_eq!(plan.len, 3 + 1 + 2 + 5 + 2);
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        let mut small = vec![0u8; plan.len - 1];
        assert_eq!(
            encoder.commit(plan.clone(), &mut small),
            Err(EncodeError::TooLarge)
        );
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
        let mut out = vec![0u8; plan.len];
        assert_eq!(encoder.commit(plan, &mut out).unwrap().len, 13);
    }

    #[test]
    fn too_large_with_long_list_leaves_state_unchanged() {
        let set = schema(&[
            "name: long_list",
            "fields:",
            "  - name: ids",
            "    type: [u64]",
            "    max_len: 32",
        ]);
        let mut encoder = make_encoder(&set, config());
        let list = Value::List((0..32).map(Slot::from_u64).collect());
        let __iv2 = [list];
        let plan = encoder.plan(&__iv2, 0).unwrap();
        assert_eq!(plan.len, 3 + 2 + 32 * 8 + 2);
        let mut small = vec![0u8; plan.len - 1];
        assert_eq!(
            encoder.commit(plan.clone(), &mut small),
            Err(EncodeError::TooLarge)
        );
        assert!(small.iter().all(|&byte| byte == 0));
        let mut out = vec![0u8; plan.len];
        assert!(encoder.commit(plan, &mut out).is_ok());
    }

    #[test]
    fn refresh_and_reset_for_opaque_fields() {
        let set = schema(&[
            "name: opaque_recovery",
            "sync:",
            "  refresh: 2",
            "  reset: 4",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
            "    predictor: {type: hold_last}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 64];
        let mut codes = Vec::new();
        for t in 0..6u64 {
            let __v_plan = [Value::Str("a".into())];
            let plan = encoder.plan(&__v_plan, t * 1_000_000).unwrap();
            codes.push(plan.presence[0]);
            encoder.commit(plan, &mut out).unwrap();
        }
        assert_eq!(
            codes,
            vec![
                Presence::Reset,
                Presence::Predicted,
                Presence::Predicted,
                Presence::Refresh,
                Presence::Reset,
                Presence::Predicted,
            ]
        );
    }

    #[test]
    fn opaque_field_saturated_element_sets_bound_false() {
        let set = schema(&[
            "name: opaque_saturation",
            "fields:",
            "  - name: values",
            "    type: [f64]",
            "    max_len: 4",
            "    quantise: 1.0",
            "    range: [-1.0, 1.0]",
            "    predictor: {type: hold_last}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 64];
        let info = encoder
            .encode(&[Value::List(vec![Slot::from_f64(5.0)])], 0, &mut out)
            .unwrap();
        assert_eq!(info.bound_applies_vec(), vec![false]);
        let info = encoder
            .encode(
                &[Value::List(vec![Slot::from_f64(0.0)])],
                1_000_000,
                &mut out,
            )
            .unwrap();
        assert_eq!(info.bound_applies_vec(), vec![true]);
    }

    #[test]
    fn tick_ns_changes_wire_ticks_not_predictions_for_builtin_predictors() {
        let set = schema(&[
            "name: ticks",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: linear, window: 2}",
            "    tolerance: {abs: 0.1}",
        ]);
        let run = |tick_ns: u64| {
            let mut encoder = make_encoder(
                &set,
                EncoderConfig {
                    tick_ns,
                    max_resets_per_frame: None,
                },
            );
            let mut wire_ticks = Vec::new();
            let mut counts = Vec::new();
            for frame in 0..4u64 {
                let mut out = vec![0u8; 64];
                let info = encoder
                    .encode(
                        &[Value::Scalar(Slot::from_f64(1.0))],
                        frame * 3 * 1_000_000,
                        &mut out,
                    )
                    .unwrap();
                wire_ticks.push([out[1], out[2]]);
                counts.push((
                    info.n_predicted,
                    info.n_included,
                    info.n_refresh,
                    info.n_reset,
                ));
            }
            (wire_ticks, counts)
        };
        let (fast_ticks, fast_counts) = run(1_000_000);
        let (slow_ticks, slow_counts) = run(3_000_000);
        assert_eq!(fast_counts, slow_counts);
        assert_eq!(fast_counts[1], (0, 1, 0, 0));
        assert_eq!(fast_counts[2], (1, 0, 0, 0));
        assert_eq!(fast_counts[3], (1, 0, 0, 0));
        assert_eq!(fast_ticks, vec![[0, 0], [3, 0], [6, 0], [9, 0]]);
        assert_eq!(slow_ticks, vec![[0, 0], [1, 0], [2, 0], [3, 0]]);
    }

    #[test]
    fn refresh_interval_exactly_k_frames() {
        let set = schema(&[
            "name: refresh_interval",
            "sync:",
            "  refresh: 3",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 64];
        let mut frames = Vec::new();
        for t in 0..14u64 {
            let v = [Value::Scalar(Slot::from_f64(0.0))];
            let plan = encoder.plan(&v, t * 1_000_000).unwrap();
            if plan.presence[0] == Presence::Refresh {
                frames.push(t);
            }
            encoder.commit(plan, &mut out).unwrap();
        }
        assert_eq!(frames, vec![4, 7, 10, 13]);
        for pair in frames.windows(2) {
            assert_eq!(pair[1] - pair[0], 3);
        }
    }

    #[test]
    fn reset_interval_exactly_k_r_frames() {
        let set = schema(&[
            "name: reset_interval",
            "sync:",
            "  reset: 4",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 64];
        let mut frames = Vec::new();
        for t in 0..17u64 {
            let vals = [Value::Scalar(Slot::from_f64(0.0))];
            let plan = encoder.plan(&vals, t * 1_000_000).unwrap();
            if plan.presence[0] == Presence::Reset {
                frames.push(t);
            }
            encoder.commit(plan, &mut out).unwrap();
        }
        assert_eq!(frames, vec![0, 4, 8, 12, 16]);
        for pair in frames.windows(2) {
            assert_eq!(pair[1] - pair[0], 4);
        }
    }

    fn number_slot(value: f64) -> Value {
        Value::Scalar(Slot::from_f64(value))
    }
}
