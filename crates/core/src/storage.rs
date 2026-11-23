//! Storage layout calculation for no-alloc engine.

/// Per-field storage requirements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FieldStorage {
    pub word_slots: usize,
    pub byte_slots: usize,
}

/// Total storage required for a message encoder+decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StorageLayout {
    pub field_count: usize,
    pub predictor_count: usize,
    /// u64 words per persistent opaque state pool (sum of max_len for list fields, 1 for scalar opaque, 0 for string).
    pub opaque_words_per_state: usize,
    /// bytes per persistent opaque state pool (max_len for string fields).
    pub opaque_bytes_per_state: usize,
    /// staging pools same size as state pools (decoder parse staging).
    pub staging_words: usize,
    pub staging_bytes: usize,
    /// presence bytes for max predictor count.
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

use predsync_schema::ref_::{FieldTypeRef, SchemaRef};

/// Compute storage layout for a message in a borrowed schema.
/// Returns error if max_len/field counts overflow reasonable limits.
pub fn required_storage(schema: &SchemaRef<'_>, message_index: usize) -> Option<StorageLayout> {
    let msg = schema.messages.get(message_index)?;
    let mut layout = StorageLayout {
        field_count: msg.fields.len(),
        predictor_count: 0,
        opaque_words_per_state: 0,
        opaque_bytes_per_state: 0,
        staging_words: 0,
        staging_bytes: 0,
        presence_bytes: 0,
    };
    for field in msg.fields {
        let is_opaque = match field.ty {
            FieldTypeRef::String
            | FieldTypeRef::List(_)
            | FieldTypeRef::Enum { .. }
            | FieldTypeRef::EnumNamed(_) => true,
            FieldTypeRef::Scalar(ref s) => {
                #[cfg(feature = "alloc")]
                { matches!(s, predsync_schema::ScalarType::Bool | predsync_schema::ScalarType::Enum(_)) }
                #[cfg(not(feature = "alloc"))]
                { matches!(s, predsync_schema::ScalarType::Bool | predsync_schema::ScalarType::Enum) }
            },
        };
        let has_pred = field.predictor.is_some();
        if has_pred {
            layout.predictor_count += 1;
            if is_opaque {
                match field.ty {
                    FieldTypeRef::String => {
                        let cap = field.max_len? as usize;
                        layout.opaque_bytes_per_state =
                            layout.opaque_bytes_per_state.checked_add(cap)?;
                    }
                    FieldTypeRef::List(_) => {
                        let cap = field.max_len? as usize;
                        layout.opaque_words_per_state =
                            layout.opaque_words_per_state.checked_add(cap)?;
                    }
                    _ => {
                        layout.opaque_words_per_state =
                            layout.opaque_words_per_state.checked_add(1)?;
                    }
                }
            }
        }
    }
    layout.staging_words = layout.opaque_words_per_state;
    layout.staging_bytes = layout.opaque_bytes_per_state;
    layout.presence_bytes = layout.predictor_count.saturating_mul(2).div_ceil(8);
    Some(layout)
}
