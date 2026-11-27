//! Borrowed schema references for no-alloc runtime.

use crate::{ScalarType, SyncDefaults, ToleranceMode};

#[cfg(feature = "alloc")]
use alloc::vec::Vec;

/// A borrowed or owned contiguous list inside a schema view.
///
/// Generated schemas use `Borrowed` with static arrays. The alloc
/// `SchemaSet::as_schema_ref()` convenience builds `Owned` lists while still
/// borrowing names from the source schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefList<'a, T> {
    Borrowed(&'a [T]),
    #[cfg(feature = "alloc")]
    Owned(Vec<T>),
}

impl<'a, T> RefList<'a, T> {
    pub const fn borrowed(items: &'a [T]) -> Self {
        Self::Borrowed(items)
    }

    pub fn as_slice(&self) -> &[T] {
        match self {
            Self::Borrowed(items) => items,
            #[cfg(feature = "alloc")]
            Self::Owned(items) => items,
        }
    }
}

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

#[derive(Debug, Clone, PartialEq)]
pub struct SchemaRef<'a> {
    pub messages: RefList<'a, MessageRef<'a>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MessageRef<'a> {
    pub name: &'a str,
    pub id: u8,
    pub sync: Option<SyncDefaults>,
    pub fields: RefList<'a, FieldRef<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PredictorRef<'a> {
    pub kind: PredictorKindRef<'a>,
    pub window: Option<u8>,
    /// Smoothing factor for the built-in `ewma` predictor, in `(0, 1]`.
    pub alpha: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredictorKindRef<'a> {
    Linear,
    Quadratic,
    Cubic,
    Ewma,
    HoldLast,
    Custom(&'a str),
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldRef<'a> {
    pub name: &'a str,
    pub ty: FieldTypeRef<'a>,
    pub quantise: Option<f64>,
    pub range: Option<(f64, f64)>,
    pub predictor: Option<PredictorRef<'a>>,
    pub tolerance_abs: Option<f64>,
    pub tolerance_rel: Option<f64>,
    pub tolerance_mode: ToleranceMode,
    pub refresh: Option<u16>,
    pub reset: Option<u16>,
    pub max_len: Option<u16>,
}
