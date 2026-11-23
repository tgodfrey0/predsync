//! YAML parsing, validation and code generation tools.

pub mod builder;
pub mod c_codegen;
pub mod check;
pub mod codegen;
pub mod validate;
pub mod yaml;

pub use builder::Builder;
pub use c_codegen::{GeneratedC, generate_c};
pub use codegen::{CodegenError, generate_python, generate_rust, generate_rust_with_options};
pub use predsync_schema::{
    EnumDef, FieldSchema, FieldType, MessageSchema, ParsedSchema, PredictorKind,
    PredictorParamValue, PredictorSpec, ScalarType, SchemaError, SchemaSet, SyncDefaults,
    ToleranceMode, ToleranceSpec, Warning, WarningKind,
};
pub use yaml::parse_schema;

/// Returns a fixed value used by the M0 scaffolding smoke test.
pub fn compiler_smoke_value() -> u8 {
    42
}

#[cfg(test)]
mod tests {
    #[test]
    fn smoke_test() {
        assert_eq!(crate::compiler_smoke_value(), 42);
    }
}
