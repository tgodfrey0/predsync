//! Borrowed schema references for no-alloc runtime.

use crate::{FieldType, MaxLen, PredictorKind, PredictorParamValue, PredictorSpec, ScalarType, SyncDefaults, Tolerance};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SchemaRef<'a> {
    pub messages: &'a [MessageRef<'a>],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MessageRef<'a> {
    pub namespace: Option<&'a str>,
    pub name: &'a str,
    pub id: u8,
    pub sync: Option<SyncDefaults>,
    pub fields: &'a [FieldRef<'a>],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FieldRef<'a> {
    pub name: &'a str,
    pub ty: &'a FieldType,
    pub predictor: Option<&'a PredictorSpec>,
    pub tolerance: Option<&'a Tolerance>,
    pub refresh: Option<u16>,
    pub reset: Option<u16>,
    pub max_len: Option<u16>,
}
