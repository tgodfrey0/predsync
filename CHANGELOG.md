# Changelog

All notable changes to this project are documented in this file.

The format follows Keep a Changelog, and this project adheres to Semantic
Versioning.

## [Unreleased]

### Changed

- Schema YAML now writes list types as `type: [u16]` and predictor kinds as
  `predictor: { type: linear }`. The old `list[u16]` and `kind:` spellings are
  rejected with migration errors. The wire format and schema fingerprints are
  unchanged; only schema source text changes, so golden vectors and generated
  traces have new `schema_yaml` text and a new full-trace manifest hash.
- Jenkins bootstraps pixi and checks agent prerequisites before the test stages,
  and the README shows the Jenkins build badge.

## [0.1.0] - 2026-11-24

### Added

- Schema types and a deterministic YAML compiler with `schema_check` validation,
  message-ID derivation and collision checks.
- Rust core with bit packing, CRC-16/IBM-SDLC, FNV hashes, quantisation,
  tolerance, built-in and custom predictors, encoder and decoder.
- Alloc and fixed-storage APIs, generated `SCHEMA_REF`/`STORAGE_LAYOUT` and a
  no-alloc cross-build for `thumbv7em-none-eabihf`.
- Runtime custom-predictor registries for Rust, C and Python.
- Generated Rust, Python and C typed wrappers, a stable C ABI and abi3 Python
  bindings.
- Golden vectors, a stdlib Python reference model, differential traces,
  guarantee tests, C replay, QEMU Cortex-M4 determinism and three fuzz targets.
- Public mdBook library documentation, rustdoc, pdoc and Doxygen API references,
  assembled into `docs/site/` and checked for local links.
- UDP, serial/COBS, ROS 2 and C host examples.
- Root `README.md`, MIT `LICENSE` and this changelog.

### Changed

- Project licensing is MIT only across Cargo and Python metadata.
- Documentation is now built and link-checked in CI; the former Jenkins docs
  placeholder runs `pixi run docs`.

### Notes

- `CITATION.cff` is intentionally not part of this release.
- No canonical repository URL is recorded yet, so package metadata does not
  invent one.
