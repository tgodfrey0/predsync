# Generated wrapper example

This crate builds typed Rust wrappers from `schema/telemetry.yaml` with
`predsync_compiler::Builder` in `build.rs`. The generated module is `no_std`
apart from `alloc` and contains an enum, a message struct, `to_values`,
`from_values`, `SCHEMA_REF`, `STORAGE_LAYOUT` and a generated `PredictorSet`.

```sh
cargo test -p predsync-generated-example
pixi run generated-embedded-build
```

The tests cover the alloc API and the borrowed fixed-storage API. See the
[book chapter](../../docs/book/src/examples/generated.md) for the generated API.
