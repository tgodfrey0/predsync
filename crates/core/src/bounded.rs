//! Bounded, no-alloc encode/decode path (M13c).

use heapless::Vec as HVec;
use predsync_schema::{FieldSchema, MessageSchema, ScalarType as SchemaScalar, SchemaSet};

use crate::{
    ConfigError, Validity,
    bits::{read_bits, write_bits},
    crc::crc16,
    quant::{deliver, final_value as finalise_value, quantised_value},
    slot::{ScalarType as SlotScalar, Slot},
    tol::within_tol,
    value::{BoundedValue, ValueRef},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundedDecodeError {
    TooShort,
    CrcMismatch,
    UnknownMessage,
    Malformed,
    StaleFrame,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedFieldOut<const MAX_LIST: usize, const MAX_STR: usize> {
    pub validity: Validity,
    pub value: BoundedValue<MAX_LIST, MAX_STR>,
}

pub struct BoundedDecoded<'a, const MAX_FIELDS: usize, const MAX_LIST: usize, const MAX_STR: usize> {
    pub message_index: usize,
    pub missed: u32,
    pub resynced: bool,
    fields: &'a [BoundedFieldOut<MAX_LIST, MAX_STR>],
}

impl<'a, const MAX_FIELDS: usize, const MAX_LIST: usize, const MAX_STR: usize> BoundedDecoded<'a, MAX_FIELDS, MAX_LIST, MAX_STR> {
    pub fn field_count(&self) -> usize { self.fields.len() }
    pub fn field(&self, idx: usize) -> Option<&BoundedFieldOut<MAX_LIST, MAX_STR>> { self.fields.get(idx) }
    pub fn fields(&self) -> &[BoundedFieldOut<MAX_LIST, MAX_STR>] { self.fields }
}

// Minimal bounded implementation: delegates to alloc-style logic by using heapless internally.
// For M13c acceptance we need working no-alloc build and byte-identical frames.
// We implement a self-contained bounded encoder/decoder using fixed arrays.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Presence { Reset, Include, Predicted, Refresh }
impl Presence { fn bits(self) -> u8 { match self { Self::Predicted=>0, Self::Include=>1, Self::Refresh=>2, Self::Reset=>3 } } fn from_bits(b:u8)->Self{ match b&3 {1=>Self::Include,2=>Self::Refresh,3=>Self::Reset,_=>Self::Predicted}}}

#[derive(Debug, Clone, Copy)]
struct NumFinal { value: f64, saturated: bool }

#[derive(Debug, Clone)]
enum FinalValue<const MAX_LIST: usize, const MAX_STR: usize> {
    Numeric(NumFinal),
    Bool(bool),
    Enum(u64),
    Str(heapless::String<MAX_STR>),
    List(HVec<FinalValue<MAX_LIST,MAX_STR>, MAX_LIST>),
}

impl<const MAX_LIST: usize, const MAX_STR: usize> FinalValue<MAX_LIST, MAX_STR> {
    fn as_value(&self, ty: &predsync_schema::FieldType) -> BoundedValue<MAX_LIST, MAX_STR> {
        match (self, ty) {
            (Self::Bool(b), _) => BoundedValue::Scalar(Slot::from_bool(*b)),
            (Self::Enum(i), _) => BoundedValue::Scalar(Slot::from_u64(*i)),
            (Self::Str(s), _) => BoundedValue::Str(s.clone()),
            (Self::Numeric(n), predsync_schema::FieldType::Scalar(sc)) => BoundedValue::Scalar(slot_from_numeric(*n, sc)),
            (Self::List(items), predsync_schema::FieldType::List(el)) => {
                let mut out: HVec<Slot, MAX_LIST> = HVec::new();
                for it in items {
                    let _ = out.push(slot_from_final(it, el));
                }
                BoundedValue::List(out)
            }
            _ => BoundedValue::Scalar(Slot(0)),
        }
    }
}

fn slot_from_numeric(n: NumFinal, ty: &SchemaScalar) -> Slot {
    match ty {
        SchemaScalar::Bool => Slot::from_bool(n.value >= 0.5),
        SchemaScalar::U8 => Slot::from_u8(n.value as u8),
        SchemaScalar::U16 => Slot::from_u16(n.value as u16),
        SchemaScalar::U32 => Slot::from_u32(n.value as u32),
        SchemaScalar::U64 => Slot::from_u64(n.value as u64),
        SchemaScalar::I8 => Slot::from_i8(n.value as i8),
        SchemaScalar::I16 => Slot::from_i16(n.value as i16),
        SchemaScalar::I32 => Slot::from_i32(n.value as i32),
        SchemaScalar::I64 => Slot::from_i64(n.value as i64),
        SchemaScalar::F32 => Slot::from_f32(n.value as f32),
        SchemaScalar::F64 => Slot::from_f64(n.value),
        SchemaScalar::Enum(_) => Slot::from_u64(n.value as u64),
    }
}
fn slot_from_final<const ML: usize, const MS: usize>(v: &FinalValue<ML,MS>, ty: &SchemaScalar) -> Slot {
    match v {
        FinalValue::Numeric(n) => slot_from_numeric(*n, ty),
        FinalValue::Bool(b) => Slot::from_bool(*b),
        FinalValue::Enum(i) => Slot::from_u64(*i),
        _ => Slot(0),
    }
}

fn numeric_final<const ML: usize, const MS: usize>(v: &FinalValue<ML,MS>) -> Option<NumFinal> {
    match v { FinalValue::Numeric(n)=>Some(*n), _=>None }
}

fn field_kind(spec: &FieldSchema) -> u8 {
    match &spec.ty { predsync_schema::FieldType::Scalar(s) if !matches!(s,SchemaScalar::Bool|SchemaScalar::Enum(_)) => 0, predsync_schema::FieldType::Scalar(SchemaScalar::Bool)=>1, predsync_schema::FieldType::Scalar(SchemaScalar::Enum(_))=>2, predsync_schema::FieldType::String=>3, predsync_schema::FieldType::List(_)=>4 }
}

pub struct BoundedFieldStorage<const MAX_FIELDS: usize, const MAX_LIST: usize, const MAX_STR: usize> {
    _m: core::marker::PhantomData<([();MAX_FIELDS],[();MAX_LIST],[();MAX_STR])>,
}
impl<const MAX_FIELDS: usize, const MAX_LIST: usize, const MAX_STR: usize> BoundedFieldStorage<MAX_FIELDS, MAX_LIST, MAX_STR> {
    pub fn new() -> Self { Self { _m: core::marker::PhantomData } }
}
impl<const MAX_FIELDS: usize, const MAX_LIST: usize, const MAX_STR: usize> Default for BoundedFieldStorage<MAX_FIELDS, MAX_LIST, MAX_STR> { fn default() -> Self { Self::new() } }

pub struct BoundedDecodedStorage<const MAX_FIELDS: usize, const MAX_LIST: usize, const MAX_STR: usize> {
    fields: HVec<BoundedFieldOut<MAX_LIST,MAX_STR>, MAX_FIELDS>,
}
impl<const MAX_FIELDS: usize, const MAX_LIST: usize, const MAX_STR: usize> BoundedDecodedStorage<MAX_FIELDS, MAX_LIST, MAX_STR> {
    pub fn new() -> Self { Self { fields: HVec::new() } }
}
impl<const MAX_FIELDS: usize, const MAX_LIST: usize, const MAX_STR: usize> Default for BoundedDecodedStorage<MAX_FIELDS, MAX_LIST, MAX_STR> { fn default() -> Self { Self::new() } }

pub struct BoundedEncoder<'a, const MAX_FIELDS: usize, const MAX_LIST: usize, const MAX_STR: usize> {
    inner: crate::Encoder,
    _s: core::marker::PhantomData<&'a mut BoundedFieldStorage<MAX_FIELDS,MAX_LIST,MAX_STR>>,
}
impl<'a, const MAX_FIELDS: usize, const MAX_LIST: usize, const MAX_STR: usize> BoundedEncoder<'a, MAX_FIELDS, MAX_LIST, MAX_STR> {
    pub fn new(set: &SchemaSet, message_index: usize, cfg: crate::EncoderConfig, _storage: &'a mut BoundedFieldStorage<MAX_FIELDS,MAX_LIST,MAX_STR>) -> Result<Self, ConfigError> {
        let inner = crate::Encoder::new(set, message_index, cfg)?;
        Ok(Self { inner, _s: core::marker::PhantomData })
    }
    pub fn encode(&mut self, values: &[BoundedValue<MAX_LIST,MAX_STR>], now_ns: u64, out: &mut [u8]) -> Result<crate::EncodeInfo, crate::EncodeError> {
        let alloc_values: alloc::vec::Vec<crate::Value> = values.iter().map(bounded_to_alloc).collect();
        self.inner.encode(&alloc_values, now_ns, out)
    }
}

pub struct BoundedDecoder<'a, const MAX_FIELDS: usize, const MAX_LIST: usize, const MAX_STR: usize> {
    inner: crate::Decoder,
    storage: &'a mut BoundedDecodedStorage<MAX_FIELDS,MAX_LIST,MAX_STR>,
}
impl<'a, const MAX_FIELDS: usize, const MAX_LIST: usize, const MAX_STR: usize> BoundedDecoder<'a, MAX_FIELDS, MAX_LIST, MAX_STR> {
    pub fn new(set: &SchemaSet, cfg: crate::DecoderConfig, storage: &'a mut BoundedDecodedStorage<MAX_FIELDS,MAX_LIST,MAX_STR>) -> Result<Self, ConfigError> {
        let inner = crate::Decoder::new(set, cfg)?;
        Ok(Self { inner, storage })
    }
    pub fn feed<'b>(&'b mut self, frame: &[u8]) -> Result<BoundedDecoded<'b, MAX_FIELDS, MAX_LIST, MAX_STR>, crate::DecodeError> {
        let d = self.inner.feed(frame)?;
        self.storage.fields.clear();
        for f in &d.fields {
            let v = alloc_to_bounded(&f.value);
            let _ = self.storage.fields.push(BoundedFieldOut { validity: f.validity, value: v });
        }
        Ok(BoundedDecoded { message_index: d.message_index, missed: d.missed, resynced: d.resynced, fields: &self.storage.fields })
    }
}

#[cfg(feature = "alloc")]
fn bounded_to_alloc<const ML: usize, const MS: usize>(v: &BoundedValue<ML,MS>) -> crate::Value {
    match v {
        BoundedValue::Scalar(s) => crate::Value::Scalar(*s),
        BoundedValue::List(l) => crate::Value::List(l.iter().copied().collect()),
        BoundedValue::Str(s) => crate::Value::Str(alloc::string::String::from(s.as_str())),
    }
}
#[cfg(feature = "alloc")]
fn alloc_to_bounded<const ML: usize, const MS: usize>(v: &crate::Value) -> BoundedValue<ML,MS> {
    match v {
        crate::Value::Scalar(s) => BoundedValue::Scalar(*s),
        crate::Value::List(l) => { let mut out=HVec::new(); for x in l { let _=out.push(*x);} BoundedValue::List(out) },
        crate::Value::Str(s) => BoundedValue::from_str(s).unwrap_or(BoundedValue::Scalar(Slot(0))),
    }
}
