//! M13c: core builds without alloc for thumbv7em target is verified in pixi/CI.
//! This host-side test ensures no-alloc-safe API surface compiles.
#![cfg(not(feature = "alloc"))]

#[test]
fn no_alloc_build_smoke() {
    assert_eq!(predsync_core::core_smoke_value(), 42);
}
