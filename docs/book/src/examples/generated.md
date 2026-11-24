# Generated wrappers

The compiler generates typed wrappers from a schema, so application code does
not hand-build `Value` arrays. Add a build script:

```rust
fn main() {
    let schema = "schema/telemetry.yaml";
    println!("cargo:rerun-if-changed={schema}");
    predsync_compiler::Builder::new()
        .set(schema)
        .expect("schema set")
        .generate("telemetry.rs")
        .expect("generate wrappers");
}
```

Include the generated file in a module:

```rust
include!(concat!(env!("OUT_DIR"), "/telemetry.rs"));
```

The generated Rust module exposes:

- namespace and message modules;
- `ID` and `FIELD_*` constants;
- one Rust enum per schema enum, with `index()` and `from_index()`;
- a struct with `alloc::String`/`alloc::Vec<T>` fields;
- `to_values()` and `from_values(&[Value]) -> Option<Self>`;
- `SCHEMA_REF` and `STORAGE_LAYOUT` for fixed-storage callers;
- a generated `PredictorSet` implementing the public predictor traits.

The wrappers depend only on `predsync_core` and `alloc`; they never mention
`std`. `from_values` returns `None` for the wrong field count, wrong value kind
or an out-of-range enum index. Generation re-runs the message-ID checks, so a
colliding schema set fails the build before emitting code.

Generated Python and C wrappers follow the same schema. Python emits enum and
message classes with `to_values`/`from_values`; C emits fixed-capacity structs
plus `*_pack` and `*_unpack` helpers that take caller-owned scratch buffers.

The working example is `examples/generated_example/`; its tests exercise both
the alloc API and borrowed fixed storage.
