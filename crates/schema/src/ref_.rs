//! Borrowed schema references for no-alloc runtime.

use crate::{ScalarType, SyncDefaults};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldTypeRef<'a> {
    Scalar(ScalarType),
    String,
    List(ScalarType),
    /// Enum identified by variant count for no-alloc validation.
    Enum {
        variant_count: u16,
    },
    /// Named enum for alloc/display contexts.
    EnumNamed(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SchemaRef<'a> {
    pub messages: &'a [MessageRef<'a>],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MessageRef<'a> {
    pub name: &'a str,
    pub id: u8,
    pub sync: Option<SyncDefaults>,
    pub fields: &'a [FieldRef<'a>],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PredictorRef<'a> {
    pub kind: PredictorKindRef<'a>,
    pub window: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredictorKindRef<'a> {
    Linear,
    Quadratic,
    Cubic,
    HoldLast,
    Custom(&'a str),
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldRef<'a> {
    pub name: &'a str,
    pub ty: FieldTypeRef<'a>,
    pub predictor: Option<PredictorRef<'a>>,
    pub tolerance_abs: Option<f64>,
    pub tolerance_rel: Option<f64>,
    pub refresh: Option<u16>,
    pub reset: Option<u16>,
    pub max_len: Option<u16>,
}
