# Progress

## M0. Scaffolding and CI

- Done: workspace layout from guide section 3.1, `rust-toolchain.toml`, three crate skeletons (`predsync-schema`, `predsync-core`, `predsync-compiler`), placeholder directories for later milestones, declarative `Jenkinsfile`, and `QUESTIONS.md`.
- Tooling: `pixi.toml` and `pixi.lock` define the development environment and common tasks (`fmt`, `clippy`, `tests`, `build`, `embedded-build`, `reference-model`, `check`, `ci`). Local checks and the Jenkins stages now call `pixi run <task>`. Pixi is a development tool only; no Rust crate dependencies were added.
- Tests: one trivial smoke test per crate (3 tests). Red in commit `26b1879`: `cargo test --workspace` failed with E0425 for the three missing smoke functions. Green after implementation.
- Checks: `pixi run tests`, `pixi run check` and `pixi run ci` all pass; these wrap `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (3 passed, 0 failed), and `cargo build -p predsync-core --no-default-features --features alloc --target thumbv7em-none-eabihf`.
- Deferred: M1 reference model and golden vectors; `crates/ffi` and `crates/py` remain empty placeholders for M11 and M12; the docs and wheels Jenkins stages are placeholders as specified. The Jenkins agent must have pixi installed. The Jenkins pipeline linter is not installed locally, so the Jenkinsfile was not linted.
