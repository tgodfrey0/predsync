//! Borrowed-or-owned contiguous storage for no-alloc/alloc engines.

#[cfg(feature = "alloc")]
use alloc::vec::Vec;

pub enum ManagedSlice<'a, T> {
    Borrowed(&'a mut [T]),
    #[cfg(feature = "alloc")]
    Owned(Vec<T>),
}

impl<'a, T> ManagedSlice<'a, T> {
    #[cfg(feature = "alloc")]
    pub fn owned(vec: Vec<T>) -> Self {
        Self::Owned(vec)
    }

    pub fn borrowed(slice: &'a mut [T]) -> Self {
        Self::Borrowed(slice)
    }

    pub fn as_slice(&self) -> &[T] {
        match self {
            Self::Borrowed(s) => s,
            #[cfg(feature = "alloc")]
            Self::Owned(v) => v,
        }
    }

    pub fn as_mut_slice(&mut self) -> &mut [T] {
        match self {
            Self::Borrowed(s) => s,
            #[cfg(feature = "alloc")]
            Self::Owned(v) => v,
        }
    }

    pub fn len(&self) -> usize {
        self.as_slice().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl<'a, T> core::ops::Index<usize> for ManagedSlice<'a, T> {
    type Output = T;
    fn index(&self, index: usize) -> &Self::Output {
        &self.as_slice()[index]
    }
}

impl<'a, T> core::ops::IndexMut<usize> for ManagedSlice<'a, T> {
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        &mut self.as_mut_slice()[index]
    }
}

impl<'a, T> core::ops::Deref for ManagedSlice<'a, T> {
    type Target = [T];
    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl<'a, T> core::ops::DerefMut for ManagedSlice<'a, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.as_mut_slice()
    }
}
