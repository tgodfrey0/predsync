//! Storage layout calculation for the shared engine.

pub use predsync_schema::{StorageError, StorageLayout};

/// Compute storage for one message from a borrowed schema view.
pub fn try_required_storage(
    schema: &predsync_schema::ref_::SchemaRef<'_>,
    message_index: usize,
) -> Result<StorageLayout, StorageError> {
    predsync_schema::try_storage_layout(schema, message_index)
}

/// Compatibility wrapper returning `None` for unsizeable schemas.
pub fn required_storage(
    schema: &predsync_schema::ref_::SchemaRef<'_>,
    message_index: usize,
) -> Option<StorageLayout> {
    try_required_storage(schema, message_index).ok()
}

// Re-exported so generated code can use static borrowed lists.
pub use predsync_schema::ref_::RefList as SchemaRefList;
