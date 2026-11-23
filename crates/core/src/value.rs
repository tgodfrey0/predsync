//! Value representations for alloc and bounded/no-alloc paths.

use crate::Slot;

#[cfg(feature = "alloc")]
use alloc::{string::String, vec::Vec};

/// Borrowed value view used by core encode/decode logic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueRef<'a> {
    Scalar(Slot),
    List(&'a [Slot]),
    Str(&'a str),
}

/// A field value at the core alloc API boundary.
#[cfg(feature = "alloc")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Scalar(Slot),
    List(Vec<Slot>),
    Str(String),
}

#[cfg(feature = "alloc")]
impl Value {
    pub fn as_ref(&self) -> ValueRef<'_> {
        match self {
            Self::Scalar(s) => ValueRef::Scalar(*s),
            Self::List(v) => ValueRef::List(v),
            Self::Str(s) => ValueRef::Str(s),
        }
    }
}

/// Bounded value for no-alloc encode/decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundedValue<const MAX_LIST: usize, const MAX_STR: usize> {
    Scalar(Slot),
    List(heapless::Vec<Slot, MAX_LIST>),
    Str(heapless::String<MAX_STR>),
}

impl<const MAX_LIST: usize, const MAX_STR: usize> BoundedValue<MAX_LIST, MAX_STR> {
    pub fn from_str(s: &str) -> Result<Self, ()> {
        let mut hs = heapless::String::new();
        hs.push_str(s).map_err(|_| ())?;
        Ok(Self::Str(hs))
    }
    pub fn as_ref(&self) -> ValueRef<'_> {
        match self {
            Self::Scalar(s) => ValueRef::Scalar(*s),
            Self::List(v) => ValueRef::List(v),
            Self::Str(s) => ValueRef::Str(s.as_str()),
        }
    }
}
