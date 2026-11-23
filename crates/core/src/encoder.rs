//! Two-phase encoder: `plan` is pure and `commit` writes one frame.

#[cfg(feature = "alloc")]
use alloc::{boxed::Box, string::String, vec, vec::Vec};
use predsync_schema::{
    FieldSchema, FieldType, MessageSchema, ScalarType as SchemaScalar, SchemaSet,
};

use crate::{
    Value,
    bits::write_bits,
    crc::crc16,
    predictor::{
        CubicPredictor, HoldLastPredictor, LinearPredictor, OpaqueHoldLast, PredictorError,
        QuadraticPredictor,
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
    /// A schema reference could not be resolved by the encoder.
    InvalidSchema(String),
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

impl<'p, 'v> PlanBuf<'p, 'v> {
    pub fn new(presence: &'p mut [Presence], finals: &'p mut [Option<FinalValue<'v>>]) -> Self {
        Self {
            presence,
            finals,
            len: 0,
            t: 0,
            generation: 0,
        }
    }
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
    finals: Vec<FinalValue<'a>>,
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
    /// One flag per schema field: false when its sample was saturated.
    #[cfg(feature = "alloc")]
    pub bound_applies: Vec<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct NumericFinal {
    pub(crate) value: f64,
    pub(crate) q: Option<i64>,
    pub(crate) saturated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum FinalValue<'a> {
    Numeric(NumericFinal),
    Bool(bool),
    Enum(u64),
    Str(&'a str),
    List(&'a [Slot]),
}

impl<'a> FinalValue<'a> {
    #[allow(dead_code)]
    pub(crate) fn is_saturated(&self, spec: &FieldSchema, field: &FieldInfo) -> bool {
        match self {
            Self::Numeric(value) => value.saturated,
            Self::List(items) => {
                let Some(elem) = field.element else {
                    return false;
                };
                let FieldType::List(elem_ty) = &spec.ty else {
                    return false;
                };
                items.iter().any(|slot| {
                    normalise_typed_list_elem(spec, elem, elem_ty, *slot, 0)
                        .is_ok_and(|f| matches!(f, FinalValue::Numeric(n) if n.saturated))
                })
            }
            _ => false,
        }
    }

    fn as_slot(&self, ty: &SchemaScalar) -> Slot {
        match self {
            Self::Numeric(value) => match ty {
                SchemaScalar::Bool => Slot::from_bool(value.value >= 0.5),
                SchemaScalar::U8 => Slot::from_u8(value.value as u8),
                SchemaScalar::U16 => Slot::from_u16(value.value as u16),
                SchemaScalar::U32 => Slot::from_u32(value.value as u32),
                SchemaScalar::U64 => Slot::from_u64(value.value as u64),
                SchemaScalar::I8 => Slot::from_i8(value.value as i8),
                SchemaScalar::I16 => Slot::from_i16(value.value as i16),
                SchemaScalar::I32 => Slot::from_i32(value.value as i32),
                SchemaScalar::I64 => Slot::from_i64(value.value as i64),
                SchemaScalar::F32 => Slot::from_f32(value.value as f32),
                SchemaScalar::F64 => Slot::from_f64(value.value),
                SchemaScalar::Enum(_) => Slot::from_u64(value.value as u64),
            },
            Self::Bool(flag) => Slot::from_bool(*flag),
            Self::Enum(index) => Slot::from_u64(*index),
            Self::Str(_) | Self::List(_) => Slot(0),
        }
    }

    pub(crate) fn as_value(&self, ty: &FieldType) -> Value {
        match (self, ty) {
            (Self::Bool(flag), _) => Value::Scalar(Slot::from_bool(*flag)),
            (Self::Enum(index), _) => Value::Scalar(Slot::from_u64(*index)),
            (Self::Str(text), _) => Value::Str(String::from(*text)),
            (Self::List(items), FieldType::List(element)) => {
                Value::List(items.iter().map(|item| (*item)).collect())
            }
            (Self::Numeric(_), FieldType::Scalar(scalar)) => Value::Scalar(self.as_slot(scalar)),
            _ => Value::Scalar(Slot(0)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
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
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScalarDesc {
    pub kind: FieldKind,
    pub width: u8,
    pub quant: Option<QuantSpec>,
    pub slot_ty: Option<SlotScalar>,
    pub enum_variants: u16,
}

#[derive(Debug, Clone, Copy, PartialEq)]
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
            Self::HoldLast(predictor) => crate::predictor::Predictor::predict(predictor, t),
            Self::Opaque(_) => None,
            #[cfg(feature = "alloc")]
            Self::Custom(predictor) => predictor.predict(t),
        }
    }

    pub(crate) fn predict_opaque(&self) -> Option<&Value> {
        match self {
            Self::Opaque(predictor) => predictor.predict(),
            _ => None,
        }
    }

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
            Self::HoldLast(predictor) => crate::predictor::Predictor::update(predictor, t, x),
            Self::Opaque(_) => Ok(()),
            #[cfg(feature = "alloc")]
            Self::Custom(predictor) => predictor.update(t, x),
        }
    }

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

struct PredictorSlot<P> {
    state: P,
    field_index: usize,
    since_refresh: u64,
    since_reset: u64,
}

/// Builds a predictor instance from schema/field info.

/// Build-time context for predictor construction.
#[derive(Clone, Copy, Default)]
pub struct BuildCtx<'a> {
    #[cfg(feature = "alloc")]
    pub registry: Option<&'a crate::registry::PredictorRegistry>,
    #[cfg(not(feature = "alloc"))]
    _marker: core::marker::PhantomData<&'a ()>,
}
pub trait PredictorBuilder: crate::predictor::Predictor + Sized {
    fn build(
        spec: &FieldSchema,
        field: &FieldInfo,
        ctx: &BuildCtx<'_>,
    ) -> Result<Self, ConfigError>;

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
        0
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
    ) -> Result<(), ()> {
        Ok(())
    }
    #[cfg(feature = "alloc")]
    fn predict_opaque_value(&self, _words: &[u64], _bytes: &[u8]) -> Option<Value> { None }
}

impl PredictorBuilder for PredictorState {
    fn build(
        spec: &FieldSchema,
        field: &FieldInfo,
        ctx: &BuildCtx<'_>,
    ) -> Result<Self, ConfigError> {
        if let Some(predsync_schema::PredictorKind::Custom(name)) =
            spec.predictor.as_ref().map(|p| &p.kind)
        {
            #[cfg(feature = "alloc")]
            {
                let reg = ctx.registry.ok_or_else(|| {
                    ConfigError::InvalidSchema(alloc::format!(
                        "custom predictor '{name}' requires an explicit PredictorRegistry"
                    ))
                })?;
                let boxed = reg.build(name, spec, field)?;
                return Ok(PredictorState::Custom(boxed));
            }
            #[cfg(not(feature = "alloc"))]
            {
                let _ = name;
                return Err(ConfigError::InvalidSchema(
                    "custom predictor requires alloc registry".into(),
                ));
            }
        }
        make_predictor(spec, field)
    }
    fn predict_opaque(&self) -> Option<&Value> {
        PredictorState::predict_opaque(self)
    }
    fn matches_opaque(&self, value: &Value) -> bool {
        PredictorState::matches_opaque(self, value)
    }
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
            _ => 0,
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
    ) -> Result<(), ()> {
        match self {
            PredictorState::Opaque(op) => op.update_ref(value, words, bytes),
            _ => Ok(()),
        }
    }
    #[cfg(feature = "alloc")]
    fn predict_opaque_value(&self, words: &[u64], bytes: &[u8]) -> Option<Value> {
        match self { PredictorState::Opaque(op) => op.predict_value(words, bytes), _ => self.predict_opaque().cloned() }
    }
}

/// Encoder for one message of a schema set.
pub struct Encoder<'a, P: PredictorBuilder = PredictorState> {
    message: MessageSchema,
    id_byte_present: bool,
    fields: crate::managed::ManagedSlice<'a, FieldInfo>,
    pred_indices: crate::managed::ManagedSlice<'a, usize>,
    field_to_pred: crate::managed::ManagedSlice<'a, Option<usize>>,
    predictors: crate::managed::ManagedSlice<'a, PredictorSlot<P>>,
    opaque_words: crate::managed::ManagedSlice<'a, u64>,
    opaque_bytes: crate::managed::ManagedSlice<'a, u8>,
    seq: u8,
    last_t: Option<u64>,
    started: bool,
    generation: u64,
    tick_ns: u64,
    max_resets_per_frame: u8,
}

impl Encoder<'_, PredictorState> {
    /// Construct an encoder for `message_index` in `set`.
    pub fn new(
        set: &SchemaSet,
        message_index: usize,
        cfg: EncoderConfig,
    ) -> Result<Self, ConfigError> {
        Self::with_predictors(set, message_index, cfg)
    }
}

impl Encoder<'_> {
    /// Construct an encoder using an explicit runtime registry for custom models.
    #[cfg(feature = "alloc")]
    pub fn with_registry(
        set: &SchemaSet,
        message_index: usize,
        cfg: EncoderConfig,
        registry: &crate::registry::PredictorRegistry,
    ) -> Result<Self, ConfigError> {
        Self::with_predictors_and_registry(set, message_index, cfg, Some(registry))
    }
}

fn opaque_matches_slot<PB: PredictorBuilder>(
    slot: &PredictorSlot<PB>,
    _field: &FieldInfo,
    value: &FinalValue<'_>,
    words: &[u64],
    bytes: &[u8],
) -> bool {
    match value {
        FinalValue::Str(s) => slot.state.matches_opaque_ref(
            crate::opaque::OpaqueRef {
                kind: crate::opaque::OpaqueKind::Str,
                words: &[],
                bytes: s.as_bytes(),
            },
            words,
            bytes,
        ),
        FinalValue::Bool(b) => {
            let w = [u64::from(*b)];
            slot.state.matches_opaque_ref(
                crate::opaque::OpaqueRef {
                    kind: crate::opaque::OpaqueKind::Scalar,
                    words: &w,
                    bytes: &[],
                },
                words,
                bytes,
            )
        }
        FinalValue::Enum(e) => {
            let w = [*e];
            slot.state.matches_opaque_ref(
                crate::opaque::OpaqueRef {
                    kind: crate::opaque::OpaqueKind::Scalar,
                    words: &w,
                    bytes: &[],
                },
                words,
                bytes,
            )
        }
        FinalValue::List(items) => {
            #[cfg(feature = "alloc")]
            {
                let ws: alloc::vec::Vec<u64> = items.iter().map(|s| s.0).collect();
                slot.state.matches_opaque_ref(
                    crate::opaque::OpaqueRef {
                        kind: crate::opaque::OpaqueKind::List,
                        words: &ws,
                        bytes: &[],
                    },
                    words,
                    bytes,
                )
            }
            #[cfg(not(feature = "alloc"))]
            {
                let _ = (slot, items);
                false
            }
        }
        _ => false,
    }
}

impl<P: PredictorBuilder + 'static> Encoder<'_, P> {
    /// Construct an encoder with a custom predictor builder/set.
    pub fn with_predictors(
        set: &SchemaSet,
        message_index: usize,
        cfg: EncoderConfig,
    ) -> Result<Self, ConfigError> {
        Self::with_predictors_and_registry(set, message_index, cfg, None)
    }

    fn with_predictors_and_registry(
        set: &SchemaSet,
        message_index: usize,
        cfg: EncoderConfig,
        registry: Option<&crate::registry::PredictorRegistry>,
    ) -> Result<Self, ConfigError> {
        if cfg.tick_ns == 0 {
            return Err(ConfigError::ZeroTickInterval);
        }
        let Some(message) = set.messages.get(message_index) else {
            return Err(ConfigError::InvalidMessageIndex);
        };

        let (fields_vec, pred_indices_vec, field_to_pred_vec) = build_message_descriptors(message)?;

        let n = pred_indices_vec.len();
        let mut predictors_vec = Vec::with_capacity(n);
        let mut opaque_words_len = 0usize;
        let mut opaque_bytes_len = 0usize;
        for (slot, &field_index) in pred_indices_vec.iter().enumerate() {
            let field = &fields_vec[field_index];
            let spec = &message.fields[field_index];
            let ctx = BuildCtx {
                #[cfg(feature = "alloc")]
                registry,
                #[cfg(not(feature = "alloc"))]
                _marker: core::marker::PhantomData,
            };
            let mut state = P::build(spec, field, &ctx)?;
            match &spec.ty {
                FieldType::String => {
                    state.configure_opaque_pool(0, opaque_bytes_len);
                    opaque_bytes_len += spec.max_len.unwrap_or(0) as usize;
                }
                FieldType::List(_) => {
                    state.configure_opaque_pool(opaque_words_len, 0);
                    opaque_words_len += spec.max_len.unwrap_or(0) as usize;
                }
                FieldType::Scalar(SchemaScalar::Bool | SchemaScalar::Enum(_)) => {
                    state.configure_opaque_pool(opaque_words_len, 0);
                    opaque_words_len += 1;
                }
                _ => {}
            }
            let refresh = refresh_period(message, &message.fields[field_index]).unwrap_or(0);
            let reset = reset_period(message, &message.fields[field_index]).unwrap_or(0);
            let divider = n as u64;
            predictors_vec.push(PredictorSlot {
                state,
                field_index,
                since_refresh: if refresh == 0 || divider == 0 {
                    0
                } else {
                    slot as u64 * u64::from(refresh) / divider
                },
                since_reset: if reset == 0 || divider == 0 {
                    0
                } else {
                    slot as u64 * u64::from(reset) / divider
                },
            });
        }

        let default_cap = default_reset_cap(message, &pred_indices_vec, n);
        Ok(Self {
            message: message.clone(),
            id_byte_present: set.id_byte_present(),
            fields: crate::managed::ManagedSlice::owned(fields_vec),
            pred_indices: crate::managed::ManagedSlice::owned(pred_indices_vec),
            field_to_pred: crate::managed::ManagedSlice::owned(field_to_pred_vec),
            predictors: crate::managed::ManagedSlice::owned(predictors_vec),
            opaque_words: crate::managed::ManagedSlice::owned(alloc::vec![0u64; opaque_words_len]),
            opaque_bytes: crate::managed::ManagedSlice::owned(alloc::vec![0u8; opaque_bytes_len]),
            seq: 0,
            last_t: None,
            started: false,
            generation: 0,
            tick_ns: cfg.tick_ns,
            max_resets_per_frame: cfg.max_resets_per_frame.unwrap_or(default_cap),
        })
    }

    /// Decide how the next frame would be encoded without changing any state.
    pub fn plan<'a>(&self, values: &'a [Value], now_ns: u64) -> Result<Plan<'a>, EncodeError> {
        let refs: Vec<crate::ValueRef<'_>> = values.iter().map(Value::as_ref).collect();
        self.plan_ref(&refs, now_ns)
    }

    /// Decide how the next frame would be encoded from borrowed values.
    pub fn plan_ref<'a>(
        &self,
        values: &[crate::ValueRef<'a>],
        now_ns: u64,
    ) -> Result<Plan<'a>, EncodeError> {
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
        let finals = finals_opt.into_iter().map(|f| f.unwrap()).collect();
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
            out.finals[index] = Some(normalise_ref(
                &self.message,
                &self.message.fields[index],
                &self.fields[index],
                value.clone(),
                index,
            )?);
        }
        let mut resets_left = u32::from(self.max_resets_per_frame);
        for (slot, &field_index) in self.pred_indices.as_slice().iter().enumerate() {
            let _spec = &self.message.fields[field_index];
            let field = &self.fields[field_index];
            let predictor = &self.predictors[slot];
            let final_value = out.finals[field_index]
                .as_ref()
                .ok_or(EncodeError::InvalidValue(field_index))?;
            let reset_period =
                reset_period(&self.message, &self.message.fields[predictor.field_index]);
            let refresh_period =
                refresh_period(&self.message, &self.message.fields[predictor.field_index]);
            let reset_due =
                reset_period.is_some_and(|period| predictor.since_reset >= u64::from(period));
            let refresh_due =
                refresh_period.is_some_and(|period| predictor.since_refresh >= u64::from(period));
            if !self.started {
                out.presence[slot] = Presence::Reset;
            } else if reset_due && resets_left > 0 {
                out.presence[slot] = Presence::Reset;
                resets_left -= 1;
            } else {
                let good = Self::prediction_good_static(
                    &self.message,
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
        let header_len: usize = if self.id_byte_present { 1 } else { 0 } + 1 + 2;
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

    /// Write a planned frame and advance encoder state.
    pub fn commit(&mut self, plan: Plan<'_>, out: &mut [u8]) -> Result<EncodeInfo, EncodeError> {
        if plan.generation != self.generation {
            return Err(EncodeError::StalePlan);
        }
        if plan.len > out.len() {
            return Err(EncodeError::TooLarge);
        }
        if plan.presence.len() != self.predictors.len() || plan.finals.len() != self.fields.len() {
            return Err(EncodeError::WrongValueCount);
        }

        if plan.len < 5 {
            return Err(EncodeError::TooLarge);
        }
        let frame = &mut out[..plan.len];
        frame.fill(0);
        let mut offset = 0usize;
        if self.id_byte_present {
            frame[offset] = self.message.id;
            offset += 1;
        }
        frame[offset] = self.seq;
        offset += 1;
        let wire_ticks = (plan.t & 0xFFFF) as u16;
        frame[offset..offset + 2].copy_from_slice(&wire_ticks.to_le_bytes());
        offset += 2;
        let n_pred = self.pred_indices.len();
        for (slot, &code) in plan.presence.iter().take(n_pred).enumerate() {
            put_bits(frame, offset * 8 + slot * 2, 2, code as u64)?;
        }
        offset += (2 * n_pred).div_ceil(8);

        let mut bit_pos = offset * 8;
        for (field_index, field) in self.fields.iter().enumerate() {
            if self.field_to_pred[field_index]
                .is_none_or(|slot| plan.presence.get(slot).copied() != Some(Presence::Predicted))
            {
                bit_pos = write_final(frame, bit_pos, field, &plan.finals[field_index])?;
            }
        }
        let crc_len = bit_pos.div_ceil(8);
        if crc_len != plan.len - 2 {
            return Err(EncodeError::TooLarge);
        }
        let crc = crc16(&frame[..crc_len]);
        frame[crc_len..].copy_from_slice(&crc.to_le_bytes());

        let mut info = EncodeInfo {
            len: plan.len,
            n_predicted: 0,
            n_included: 0,
            n_refresh: 0,
            n_reset: 0,
            bound_applies: plan
                .finals
                .iter()
                .enumerate()
                .map(|(i, f)| f.is_saturated(&self.message.fields[i], &self.fields[i]))
                .map(|s| !s)
                .collect(),
        };
        for (slot, &field_index) in self.pred_indices.as_slice().iter().enumerate() {
            let presence = plan.presence[slot];
            let field = &self.fields[field_index];
            let final_value = &plan.finals[field_index];
            let predictor = &mut self.predictors[slot];
            match presence {
                Presence::Predicted => {
                    info.n_predicted += 1;
                    predictor.since_refresh = predictor.since_refresh.saturating_add(1);
                    predictor.since_reset = predictor.since_reset.saturating_add(1);
                }
                Presence::Included => {
                    update_predictor(
                        &mut predictor.state,
                        field,
                        final_value,
                        plan.t,
                        self.opaque_words.as_mut_slice(),
                        self.opaque_bytes.as_mut_slice(),
                    )?;
                    info.n_included += 1;
                    predictor.since_refresh = predictor.since_refresh.saturating_add(1);
                    predictor.since_reset = predictor.since_reset.saturating_add(1);
                }
                Presence::Refresh => {
                    update_predictor(
                        &mut predictor.state,
                        field,
                        final_value,
                        plan.t,
                        self.opaque_words.as_mut_slice(),
                        self.opaque_bytes.as_mut_slice(),
                    )?;
                    predictor.since_refresh = 1;
                    predictor.since_reset = predictor.since_reset.saturating_add(1);
                    info.n_refresh += 1;
                }
                Presence::Reset => {
                    predictor.state.reset();
                    update_predictor(
                        &mut predictor.state,
                        field,
                        final_value,
                        plan.t,
                        self.opaque_words.as_mut_slice(),
                        self.opaque_bytes.as_mut_slice(),
                    )?;
                    predictor.since_refresh = 0;
                    predictor.since_reset = 1;
                    info.n_reset += 1;
                }
            }
        }
        self.seq = self.seq.wrapping_add(1);
        self.last_t = Some(plan.t);
        self.started = true;
        self.generation = self.generation.wrapping_add(1);
        Ok(info)
    }

    /// Plan and commit in one call.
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
    pub fn encode_ref(
        &mut self,
        values: &[crate::ValueRef<'_>],
        now_ns: u64,
        out: &mut [u8],
    ) -> Result<EncodeInfo, EncodeError> {
        let plan = self.plan_ref(values, now_ns)?;
        self.commit(plan, out)
    }

    /// State hash of each predictor, in predictor-field order.
    pub fn state_hashes(&self) -> impl Iterator<Item = u64> + '_ {
        self.predictors
            .as_slice()
            .iter()
            .map(|slot| slot.state.state_hash())
    }

    fn opaque_matches_slot<PB: PredictorBuilder>(
        slot: &PredictorSlot<PB>,
        _field: &FieldInfo,
        value: &FinalValue<'_>,
        words: &[u64],
        bytes: &[u8],
    ) -> bool {
        match value {
            FinalValue::Str(s) => slot.state.matches_opaque_ref(
                crate::opaque::OpaqueRef {
                    kind: crate::opaque::OpaqueKind::Str,
                    words: &[],
                    bytes: s.as_bytes(),
                },
                words,
                bytes,
            ),
            FinalValue::Bool(b) => {
                let w = [u64::from(*b)];
                slot.state.matches_opaque_ref(
                    crate::opaque::OpaqueRef {
                        kind: crate::opaque::OpaqueKind::Scalar,
                        words: &w,
                        bytes: &[],
                    },
                    words,
                    bytes,
                )
            }
            FinalValue::Enum(e) => {
                let w = [*e];
                slot.state.matches_opaque_ref(
                    crate::opaque::OpaqueRef {
                        kind: crate::opaque::OpaqueKind::Scalar,
                        words: &w,
                        bytes: &[],
                    },
                    words,
                    bytes,
                )
            }
            FinalValue::List(items) => {
                // Slot is repr(transparent) u64 in practice? Slot(pub u64); copy into stackless temp for small, or alloc. Use alloc for now if available, else conservative false.
                #[cfg(feature = "alloc")]
                {
                    let ws: alloc::vec::Vec<u64> = items.iter().map(|s| s.0).collect();
                    slot.state.matches_opaque_ref(
                        crate::opaque::OpaqueRef {
                            kind: crate::opaque::OpaqueKind::List,
                            words: &ws,
                            bytes: &[],
                        },
                        words,
                        bytes,
                    )
                }
                #[cfg(not(feature = "alloc"))]
                {
                    let _ = (slot, items);
                    false
                }
            }
            _ => false,
        }
    }
    fn prediction_good_static(
        message: &MessageSchema,
        slot: &PredictorSlot<P>,
        field: &FieldInfo,
        final_value: &FinalValue<'_>,
        t: u64,
        opaque_words: &[u64],
        opaque_bytes: &[u8],
    ) -> bool {
        if field.kind.is_opaque() {
            return opaque_matches_slot(slot, field, final_value, opaque_words, opaque_bytes);
        }
        let Some(guess) = slot.state.predict(t) else {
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

pub(crate) fn enum_variants<'a>(message: &'a MessageSchema, name: &str) -> Option<&'a [String]> {
    message
        .enums
        .iter()
        .find(|definition| definition.name == name)
        .map(|definition| definition.variants.as_slice())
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
        SchemaScalar::Enum(_) => None,
    }
}

fn scalar_width(ty: &SchemaScalar) -> Option<u8> {
    match ty {
        SchemaScalar::Bool => Some(1),
        SchemaScalar::U8 | SchemaScalar::I8 => Some(8),
        SchemaScalar::U16 | SchemaScalar::I16 => Some(16),
        SchemaScalar::U32 | SchemaScalar::I32 | SchemaScalar::F32 => Some(32),
        SchemaScalar::U64 | SchemaScalar::I64 | SchemaScalar::F64 => Some(64),
        SchemaScalar::Enum(_) => None,
    }
}

fn quant_spec(ty: &SchemaScalar, spec: &FieldSchema) -> Option<QuantSpec> {
    spec.quantise.map(|step| QuantSpec {
        step,
        range: spec.range,
        wire_width: scalar_width(ty).unwrap_or(64),
    })
}

fn value_width(
    message: &MessageSchema,
    spec: &FieldSchema,
    ty: &SchemaScalar,
) -> Result<u8, ConfigError> {
    if let SchemaScalar::Enum(name) = ty {
        let variants =
            enum_variants(message, name).ok_or_else(|| ConfigError::InvalidSchema(name.clone()))?;
        return Ok(ceil_log2(variants.len() as u128));
    }
    if let SchemaScalar::Bool = ty {
        return Ok(1);
    }
    if let Some(quantisation) = quant_spec(ty, spec) {
        if let Some((low, high)) = quantisation.range {
            let lo = round_q(low, quantisation.step);
            let hi = round_q(high, quantisation.step);
            let count = (i128::from(hi) - i128::from(lo) + 1) as u128;
            let width = ceil_log2(count);
            if width > 64 {
                return Err(ConfigError::InvalidSchema(String::from("range too wide")));
            }
            return Ok(width);
        }
        return scalar_width(ty)
            .ok_or_else(|| ConfigError::InvalidSchema(String::from("unsupported numeric type")));
    }
    scalar_width(ty).ok_or_else(|| ConfigError::InvalidSchema(String::from("unsupported type")))
}

fn field_kind(ty: &SchemaScalar) -> FieldKind {
    match ty {
        SchemaScalar::Bool => FieldKind::Bool,
        SchemaScalar::Enum(_) => FieldKind::Enum,
        _ => FieldKind::Numeric,
    }
}

/// Build runtime field descriptors and predictor index tables for a message.
/// Used by both encoder and decoder so descriptor layout cannot drift.
pub(crate) fn build_message_descriptors(
    message: &MessageSchema,
) -> Result<(Vec<FieldInfo>, Vec<usize>, Vec<Option<usize>>), ConfigError> {
    let mut fields = Vec::with_capacity(message.fields.len());
    let mut pred_indices = Vec::new();
    for (field_index, spec) in message.fields.iter().enumerate() {
        let field = make_field_info(message, spec)?;
        if spec.predictor.is_some() {
            pred_indices.push(field_index);
        }
        fields.push(field);
    }
    let mut field_to_pred = alloc::vec![None; fields.len()];
    for (slot, &field_index) in pred_indices.iter().enumerate() {
        field_to_pred[field_index] = Some(slot);
        fields[field_index].predictor_slot = Some(slot);
    }
    Ok((fields, pred_indices, field_to_pred))
}

pub fn make_field_info(
    message: &MessageSchema,
    spec: &FieldSchema,
) -> Result<FieldInfo, ConfigError> {
    let tolerance = spec.tolerance.as_ref().map(|value| Tolerance {
        abs: value.abs,
        rel: value.rel,
        mode: match value.mode {
            predsync_schema::ToleranceMode::All => ToleranceMode::All,
            predsync_schema::ToleranceMode::Any => ToleranceMode::Any,
        },
    });
    let refresh = refresh_period(message, spec);
    let reset = reset_period(message, spec);
    let max_len = spec.max_len.map(u16::from);
    match &spec.ty {
        FieldType::Scalar(ty) => {
            let width = value_width(message, spec, ty)?;
            let enum_variants = match ty {
                SchemaScalar::Enum(name) => enum_variants(message, name)
                    .ok_or_else(|| ConfigError::InvalidSchema(name.clone()))?
                    .len() as u16,
                _ => 0,
            };
            Ok(FieldInfo {
                kind: field_kind(ty),
                width,
                quant: quant_spec(ty, spec),
                tolerance,
                slot_ty: slot_scalar(ty),
                enum_variants,
                predictor_slot: None,
                element: None,
                refresh,
                reset,
                max_len,
            })
        }
        FieldType::String => Ok(FieldInfo {
            kind: FieldKind::Str,
            width: 0,
            quant: None,
            tolerance,
            slot_ty: None,
            enum_variants: 0,
            predictor_slot: None,
            element: None,
            refresh,
            reset,
            max_len,
        }),
        FieldType::List(element_ty) => {
            let element = make_scalar_desc(message, spec, element_ty)?;
            Ok(FieldInfo {
                kind: FieldKind::List,
                width: 0,
                quant: None,
                tolerance,
                slot_ty: None,
                enum_variants: 0,
                predictor_slot: None,
                element: Some(element),
                refresh,
                reset,
                max_len,
            })
        }
    }
}

pub(crate) fn make_scalar_desc(
    message: &MessageSchema,
    spec: &FieldSchema,
    ty: &SchemaScalar,
) -> Result<ScalarDesc, ConfigError> {
    let tmp = FieldSchema {
        ty: FieldType::Scalar(ty.clone()),
        ..spec.clone()
    };
    let width = value_width(message, &tmp, ty)?;
    let enum_variants = match ty {
        SchemaScalar::Enum(name) => enum_variants(message, name)
            .ok_or_else(|| ConfigError::InvalidSchema(name.clone()))?
            .len() as u16,
        _ => 0,
    };
    Ok(ScalarDesc {
        kind: field_kind(ty),
        width,
        quant: quant_spec(ty, &tmp),
        slot_ty: slot_scalar(ty),
        enum_variants,
    })
}

pub(crate) fn make_predictor(
    spec: &FieldSchema,
    field: &FieldInfo,
) -> Result<PredictorState, ConfigError> {
    let Some(predictor) = spec.predictor.as_ref() else {
        return Err(ConfigError::InvalidSchema(String::from(
            "missing predictor",
        )));
    };
    if field.kind.is_opaque() {
        if predictor.kind != predsync_schema::PredictorKind::HoldLast {
            return Err(ConfigError::InvalidSchema(String::from("opaque predictor")));
        }
        return Ok(PredictorState::Opaque(OpaqueHoldLast::new()));
    }
    let window = predictor.window.unwrap_or(1) as usize;
    match &predictor.kind {
        predsync_schema::PredictorKind::Linear => {
            Ok(PredictorState::Linear(LinearPredictor::new(window)))
        }
        predsync_schema::PredictorKind::Quadratic => {
            Ok(PredictorState::Quadratic(QuadraticPredictor::new(window)))
        }
        predsync_schema::PredictorKind::Cubic => {
            Ok(PredictorState::Cubic(CubicPredictor::new(window)))
        }
        predsync_schema::PredictorKind::HoldLast => {
            Ok(PredictorState::HoldLast(HoldLastPredictor::new(window)))
        }
        predsync_schema::PredictorKind::Custom(name) => Err(ConfigError::InvalidSchema(
            alloc::format!("custom predictor {name} requires a registry or generated PredictorSet"),
        )),
    }
}

fn refresh_period(message: &MessageSchema, spec: &FieldSchema) -> Option<u32> {
    spec.refresh
        .or_else(|| message.sync.as_ref().and_then(|sync| sync.refresh))
}

fn reset_period(message: &MessageSchema, spec: &FieldSchema) -> Option<u32> {
    spec.reset
        .or_else(|| message.sync.as_ref().and_then(|sync| sync.reset))
}

fn default_reset_cap(message: &MessageSchema, pred_indices: &[usize], n: usize) -> u8 {
    let periods = pred_indices
        .iter()
        .filter_map(|&index| reset_period(message, &message.fields[index]))
        .filter(|&period| period > 0)
        .collect::<Vec<_>>();
    let Some(minimum) = periods.iter().copied().min() else {
        return 1;
    };
    let minimum = minimum as usize;
    (n.div_ceil(minimum).max(1).min(u8::MAX as usize)) as u8
}

fn normalise_typed<'a>(
    _message: &MessageSchema,
    spec: &FieldSchema,
    _field: &FieldInfo,
    ty: &SchemaScalar,
    input: &'a Value,
    index: usize,
) -> Result<FinalValue<'a>, EncodeError> {
    match ty {
        SchemaScalar::Enum(_name) => {
            let Value::Scalar(slot) = input else {
                return Err(EncodeError::InvalidValue(index));
            };
            if slot.0 >= u64::from(_field.enum_variants) {
                return Err(EncodeError::InvalidValue(index));
            }
            Ok(FinalValue::Enum(slot.0))
        }
        SchemaScalar::Bool => {
            let Value::Scalar(slot) = input else {
                return Err(EncodeError::InvalidValue(index));
            };
            if slot.0 > 1 {
                return Err(EncodeError::InvalidValue(index));
            }
            Ok(FinalValue::Bool(slot.0 == 1))
        }
        numeric => {
            let slot_ty = slot_scalar(numeric).ok_or(EncodeError::InvalidValue(index))?;
            let Value::Scalar(slot) = input else {
                return Err(EncodeError::InvalidValue(index));
            };
            let sample = slot.to_f64(slot_ty);
            if !sample.is_finite() {
                return Err(EncodeError::NonFinite(index));
            }
            let quantisation = quant_spec(numeric, spec);
            let (value, q, saturated) = truth_value(sample, quantisation.as_ref(), slot_ty);
            Ok(FinalValue::Numeric(NumericFinal {
                value,
                q,
                saturated,
            }))
        }
    }
}

fn normalise_typed_list_elem<'a>(
    spec: &FieldSchema,
    elem: ScalarDesc,
    ty: &SchemaScalar,
    item: Slot,
    index: usize,
) -> Result<FinalValue<'a>, EncodeError> {
    match ty {
        SchemaScalar::Enum(_) => {
            if item.0 >= u64::from(elem.enum_variants) {
                return Err(EncodeError::InvalidValue(index));
            }
            Ok(FinalValue::Enum(item.0))
        }
        SchemaScalar::Bool => {
            if item.0 > 1 {
                return Err(EncodeError::InvalidValue(index));
            }
            Ok(FinalValue::Bool(item.0 == 1))
        }
        numeric => {
            let slot_ty = slot_scalar(numeric).ok_or(EncodeError::InvalidValue(index))?;
            let sample = item.to_f64(slot_ty);
            if !sample.is_finite() {
                return Err(EncodeError::NonFinite(index));
            }
            let quantisation = quant_spec(numeric, spec);
            let (value, q, saturated) = truth_value(sample, quantisation.as_ref(), slot_ty);
            Ok(FinalValue::Numeric(NumericFinal {
                value,
                q,
                saturated,
            }))
        }
    }
}
fn normalise_ref<'a>(
    _message: &MessageSchema,
    spec: &FieldSchema,
    field: &FieldInfo,
    input: crate::ValueRef<'a>,
    index: usize,
) -> Result<FinalValue<'a>, EncodeError> {
    match &spec.ty {
        FieldType::Scalar(ty) => normalise_typed_ref(spec, field, ty, input, index),
        FieldType::String => match input {
            crate::ValueRef::Str(text) => {
                let limit = usize::from(spec.max_len.unwrap_or(0));
                if text.len() > limit {
                    return Err(EncodeError::TooLong(index));
                }
                Ok(FinalValue::Str(text))
            }
            _ => Err(EncodeError::InvalidValue(index)),
        },
        FieldType::List(element_ty) => {
            let crate::ValueRef::List(items) = input else {
                return Err(EncodeError::InvalidValue(index));
            };
            let limit = usize::from(spec.max_len.unwrap_or(0));
            if items.len() > limit {
                return Err(EncodeError::TooLong(index));
            }
            let elem_desc = field.element.ok_or(EncodeError::InvalidValue(index))?;
            for item in items {
                let _ = normalise_typed_list_elem(spec, elem_desc, element_ty, *item, index)?;
            }
            Ok(FinalValue::List(items))
        }
    }
}

fn normalise_typed_ref<'a>(
    spec: &FieldSchema,
    field: &FieldInfo,
    ty: &SchemaScalar,
    input: crate::ValueRef<'_>,
    index: usize,
) -> Result<FinalValue<'a>, EncodeError> {
    match ty {
        SchemaScalar::Enum(_) => {
            let crate::ValueRef::Scalar(slot) = input else {
                return Err(EncodeError::InvalidValue(index));
            };
            if slot.0 >= u64::from(field.enum_variants) {
                return Err(EncodeError::InvalidValue(index));
            }
            Ok(FinalValue::Enum(slot.0))
        }
        SchemaScalar::Bool => {
            let crate::ValueRef::Scalar(slot) = input else {
                return Err(EncodeError::InvalidValue(index));
            };
            if slot.0 > 1 {
                return Err(EncodeError::InvalidValue(index));
            }
            Ok(FinalValue::Bool(slot.0 == 1))
        }
        numeric => {
            let slot_ty = slot_scalar(numeric).ok_or(EncodeError::InvalidValue(index))?;
            let crate::ValueRef::Scalar(slot) = input else {
                return Err(EncodeError::InvalidValue(index));
            };
            let sample = slot.to_f64(slot_ty);
            if !sample.is_finite() {
                return Err(EncodeError::NonFinite(index));
            }
            let quantisation = quant_spec(numeric, spec);
            let (value, q, saturated) = truth_value(sample, quantisation.as_ref(), slot_ty);
            Ok(FinalValue::Numeric(NumericFinal {
                value,
                q,
                saturated,
            }))
        }
    }
}

fn normalise<'a>(
    message: &MessageSchema,
    spec: &FieldSchema,
    _field: &FieldInfo,
    input: &'a Value,
    index: usize,
) -> Result<FinalValue<'a>, EncodeError> {
    match input {
        Value::Str(text) => {
            let limit = usize::from(spec.max_len.unwrap_or(0));
            if text.len() > limit {
                return Err(EncodeError::TooLong(index));
            }
            if !matches!(spec.ty, FieldType::String) {
                return Err(EncodeError::InvalidValue(index));
            }
            Ok(FinalValue::Str(text.as_str()))
        }
        Value::List(items) => {
            if let FieldType::List(element_ty) = &spec.ty {
                let limit = usize::from(spec.max_len.unwrap_or(0));
                if items.len() > limit {
                    return Err(EncodeError::TooLong(index));
                }
                let elem_desc = _field.element.ok_or(EncodeError::InvalidValue(index))?;
                for item in items {
                    let _ = normalise_typed_list_elem(spec, elem_desc, element_ty, *item, index)?;
                }
                Ok(FinalValue::List(items.as_slice()))
            } else {
                Err(EncodeError::InvalidValue(index))
            }
        }
        _ => normalise_ref(message, spec, _field, input.as_ref(), index),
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

#[cfg(feature = "alloc")]
fn field_scalar_schema_scalar(field: &FieldInfo) -> predsync_schema::ScalarType {
    match field.kind {
        FieldKind::Bool => predsync_schema::ScalarType::Bool,
        FieldKind::Enum => predsync_schema::ScalarType::Enum(String::new()),
        _ => slot_scalar_to_schema(field.slot_ty).unwrap_or(predsync_schema::ScalarType::F64),
    }
}
#[cfg(feature = "alloc")]
fn scalar_desc_schema_scalar(desc: ScalarDesc) -> predsync_schema::ScalarType {
    match desc.kind {
        FieldKind::Bool => predsync_schema::ScalarType::Bool,
        FieldKind::Enum => predsync_schema::ScalarType::Enum(String::new()),
        _ => slot_scalar_to_schema(desc.slot_ty).unwrap_or(predsync_schema::ScalarType::F64),
    }
}
#[cfg(feature = "alloc")]
fn slot_scalar_to_schema(slot: Option<SlotScalar>) -> Option<predsync_schema::ScalarType> {
    Some(match slot? {
        SlotScalar::Bool => predsync_schema::ScalarType::Bool,
        SlotScalar::U8 => predsync_schema::ScalarType::U8,
        SlotScalar::U16 => predsync_schema::ScalarType::U16,
        SlotScalar::U32 => predsync_schema::ScalarType::U32,
        SlotScalar::U64 => predsync_schema::ScalarType::U64,
        SlotScalar::I8 => predsync_schema::ScalarType::I8,
        SlotScalar::I16 => predsync_schema::ScalarType::I16,
        SlotScalar::I32 => predsync_schema::ScalarType::I32,
        SlotScalar::I64 => predsync_schema::ScalarType::I64,
        SlotScalar::F32 => predsync_schema::ScalarType::F32,
        SlotScalar::F64 => predsync_schema::ScalarType::F64,
    })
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
            FinalValue::Str(s) => state
                .update_opaque_ref(
                    crate::opaque::OpaqueRef {
                        kind: crate::opaque::OpaqueKind::Str,
                        words: &[],
                        bytes: s.as_bytes(),
                    },
                    opaque_words,
                    opaque_bytes,
                )
                .map_err(|_| EncodeError::InvalidValue(0))?,
            FinalValue::Bool(b) => {
                let w = [u64::from(*b)];
                state
                    .update_opaque_ref(
                        crate::opaque::OpaqueRef {
                            kind: crate::opaque::OpaqueKind::Scalar,
                            words: &w,
                            bytes: &[],
                        },
                        opaque_words,
                        opaque_bytes,
                    )
                    .map_err(|_| EncodeError::InvalidValue(0))?;
            }
            FinalValue::Enum(e) => {
                let w = [*e];
                state
                    .update_opaque_ref(
                        crate::opaque::OpaqueRef {
                            kind: crate::opaque::OpaqueKind::Scalar,
                            words: &w,
                            bytes: &[],
                        },
                        opaque_words,
                        opaque_bytes,
                    )
                    .map_err(|_| EncodeError::InvalidValue(0))?;
            }
            FinalValue::List(items) => {
                #[cfg(feature = "alloc")]
                {
                    let ws: alloc::vec::Vec<u64> = items.iter().map(|s| s.0).collect();
                    state
                        .update_opaque_ref(
                            crate::opaque::OpaqueRef {
                                kind: crate::opaque::OpaqueKind::List,
                                words: &ws,
                                bytes: &[],
                            },
                            opaque_words,
                            opaque_bytes,
                        )
                        .map_err(|_| EncodeError::InvalidValue(0))?;
                }
                #[cfg(not(feature = "alloc"))]
                {
                    let _ = (items, state, opaque_words, opaque_bytes);
                    return Err(EncodeError::InvalidValue(0));
                }
            }
            _ => return Err(EncodeError::InvalidValue(0)),
        }
        #[cfg(feature = "alloc")]
        {
            let ty = match field.kind {
                FieldKind::List => FieldType::List(
                    field
                        .element
                        .map(scalar_desc_schema_scalar)
                        .unwrap_or(predsync_schema::ScalarType::F64),
                ),
                _ => FieldType::Scalar(field_scalar_schema_scalar(field)),
            };
            state.update_opaque(value.as_value(&ty));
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

    fn make_encoder(set: &SchemaSet, cfg: EncoderConfig) -> Encoder {
        Encoder::new(set, 0, cfg).unwrap()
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
            "    predictor: {kind: linear, window: 2}",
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
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: linear, window: 2}",
            "    tolerance: {abs: 0.1}",
            "  - name: y",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: z",
            "    type: u16",
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "    reset: 5",
            "  - name: b",
            "    type: f64",
            "    predictor: {kind: linear, window: 2}",
            "    tolerance: {abs: 0.1}",
            "  - name: c",
            "    type: f64",
            "    predictor: {kind: hold_last}",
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
        encoder.predictors[0].since_reset = 5;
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
            "    predictor: {kind: linear, window: 2}",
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
            "    predictor: {kind: cubic, window: 4}",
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
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: linear, window: 2}",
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
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: b",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: c",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: d",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let encoder = make_encoder(&set, config());
        let refresh = encoder
            .predictors
            .iter()
            .map(|slot| slot.since_refresh)
            .collect::<Vec<_>>();
        let reset = encoder
            .predictors
            .iter()
            .map(|slot| slot.since_reset)
            .collect::<Vec<_>>();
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
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: b",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: c",
            "    type: f64",
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: b",
            "    type: f64",
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 1.0}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 64];
        let info = encoder
            .encode(&[Value::Scalar(Slot::from_f64(5.0))], 0, &mut out)
            .unwrap();
        assert_eq!(info.bound_applies, vec![false]);
        let info = encoder
            .encode(&[Value::Scalar(Slot::from_f64(0.5))], 1_000_000, &mut out)
            .unwrap();
        assert_eq!(info.bound_applies, vec![true]);
    }

    #[test]
    fn encode_info_counts_match_presence() {
        let set = schema(&[
            "name: counts",
            "fields:",
            "  - name: a",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "    reset: 2",
            "  - name: b",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: c",
            "    type: f64",
            "    predictor: {kind: hold_last}",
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
                            assert_eq!(info.bound_applies[index], value.as_bool());
                            true
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(actual.len(), info.bound_applies.len());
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
            "    predictor: {kind: hold_last}",
            "  - name: values",
            "    type: \"list[u8]\"",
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
            "    type: \"list[u8]\"",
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
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: hold_last}",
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
            "    type: \"list[u16]\"",
            "    max_len: 4",
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: hold_last}",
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
            "    type: \"list[u64]\"",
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
            "    predictor: {kind: hold_last}",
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
            "    type: \"list[f64]\"",
            "    max_len: 4",
            "    quantise: 1.0",
            "    range: [-1.0, 1.0]",
            "    predictor: {kind: hold_last}",
        ]);
        let mut encoder = make_encoder(&set, config());
        let mut out = vec![0u8; 64];
        let info = encoder
            .encode(&[Value::List(vec![Slot::from_f64(5.0)])], 0, &mut out)
            .unwrap();
        assert_eq!(info.bound_applies, vec![false]);
        let info = encoder
            .encode(
                &[Value::List(vec![Slot::from_f64(0.0)])],
                1_000_000,
                &mut out,
            )
            .unwrap();
        assert_eq!(info.bound_applies, vec![true]);
    }

    #[test]
    fn tick_ns_changes_wire_ticks_not_predictions_for_builtin_predictors() {
        let set = schema(&[
            "name: ticks",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: linear, window: 2}",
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
            "    predictor: {kind: hold_last}",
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
            "    predictor: {kind: hold_last}",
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
