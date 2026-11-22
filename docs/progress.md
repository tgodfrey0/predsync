# Progress

## M0. Scaffolding and CI

- Done: workspace layout from guide section 3.1, `rust-toolchain.toml`, three crate skeletons (`predsync-schema`, `predsync-core`, `predsync-compiler`), placeholder directories for later milestones, declarative `Jenkinsfile`, and `QUESTIONS.md`.
- Tests: one trivial smoke test per crate (3 tests). Red in commit `26b1879`: `cargo test --workspace` failed with E0425 for the three missing smoke functions. Green after implementation.
- Checks: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (3 passed, 0 failed), and `cargo build -p predsync-core --no-default-features --features alloc --target thumbv7em-none-eabihf` all pass.
- Deferred: M1 reference model and golden vectors; `crates/ffi` and `crates/py` remain empty placeholders for M11 and M12; the docs and wheels Jenkins stages are placeholders as specified. The Jenkins pipeline linter is not installed locally, so the Jenkinsfile was not linted.
