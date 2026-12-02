# Changelog

All notable changes to this project are documented in this file.

The format follows Keep a Changelog, and this project adheres to Semantic
Versioning.

## [Unreleased]

<!-- next-version -->

## [0.1.0] - 2026-12-02

## [0.1.0-rc.4] - 2026-12-02

## [0.1.0-rc.3] - 2026-12-02

## [0.1.0-rc.2] - 2026-12-02

## [0.1.0-rc.1] - 2026-12-02

### Added

- A single `predsync` Rust facade crate with the `predsync` CLI, re-exporting
  the schema, core and compiler APIs with lockstep exact version pins.
- A tag-gated Jenkins release pipeline with a manual approval step, idempotent
  crates.io and PyPI uploads, manylinux x86_64/aarch64 wheels, an sdist and a C
  release archive.

- A built-in `ewma` predictor for numeric fields, configured with
  `predictor: { type: ewma, alpha: 0.2 }`. It returns a flat exponentially
  weighted moving average after the first sample, requires no window, and is
  supported by the schema compiler, generated wrappers, the Python reference
  model and the documentation.
- `predsync schema_build` (alias `schema-build`) generates a Rust wrapper module
  from one or more schema sets without a custom `build.rs`. The `schema-check`
  and `schema-build` pixi tasks wrap the two CLI commands, and `predsync help`
  lists them.
- `pixi run rust-targets` installs the pinned Rust 1.100.0 embedded standard
  libraries into the pixi sysroot, so CI no longer needs `rustup`.
- A GitHub Actions workflow publishes the generated documentation site to
  <https://predsync.tgodfrey.com/> on every push to `main`. It runs
  `pixi run docs` before upload so the published site is rebuilt and checked.
- `pixi run docs-cloudflare-redirect` creates or updates the Cloudflare 301 from
  the site root to the book. The generated root page carries a client-side
  redirect fallback.
- Canonical project URLs are recorded in Cargo and Python package metadata:
  source at <https://github.com/tgodfrey0/predsync> and documentation at
  <https://predsync.tgodfrey.com/book/index.html>.
- The ROS 2 example is now a standalone `r2r` Rust crate with talker and
  listener binaries. The ROS-free codec remains in the default test set, and
  `pixi run examples-ros2-build` compiles the nodes once ROS 2 is sourced.

### Changed

- Schema YAML now writes list types as `type: [u16]` and predictor kinds as
  `predictor: { type: linear }`. The old `list[u16]` and `kind:` spellings are
  rejected with migration errors. The wire format and schema fingerprints are
  unchanged; only schema source text changes, so golden vectors and generated
  traces have new `schema_yaml` text and a new full-trace manifest hash.
- Jenkins bootstraps pixi, installs the embedded Rust targets into the pixi
  sysroot, and uses the pixi-provided C++ compiler before the test stages. The
  README shows the Jenkins build badge.
- The Rust toolchain is pinned to 1.100.0 in both `rust-toolchain.toml` and
  `pixi.toml`. Public docs no longer discuss superseded schema spellings, and
  the Python demos load a checked-in schema file and use the same four-field
  `Telemetry` message.
- README documentation links now point at the published site instead of the
  source Markdown files.
- The published site root redirects to the mdBook at
  <https://predsync.tgodfrey.com/book/index.html>. Cloudflare issues a 301 for
  the exact root path, and the generated page carries a client-side redirect
  fallback plus direct links to the generated API references. The canonical
  documentation URL remains the book.
- Guarantee documentation now labels the gap-rule table as a counterfactual
  estimate rather than observed bandwidth.

## [0.1.0-alpha.1] - 2026-11-24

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
