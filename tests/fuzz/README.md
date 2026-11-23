# Fuzz targets

This directory contains the M14 `libFuzzer` targets. The package is a separate
Cargo workspace so `libfuzzer-sys` does not enter the main workspace lockfile.

| Target | Input | Invariant |
| --- | --- | --- |
| `decoder_feed` | first byte selects one of three schemas; the rest is a candidate frame | `Decoder::feed` never panics, and `state_hashes(0)` is unchanged whenever `feed` returns `Err` |
| `schema_parse` | arbitrary bytes interpreted as lossy UTF-8 YAML | `predsync_compiler::parse_schema` never panics |
| `yaml_to_schema` | bytes drive mutations of a valid YAML schema, including types and predictor kinds | parsing and Rust/Python code generation never panic on generated text |

`decoder_feed` primes each fresh decoder with one deterministic valid frame so
mutations reach predictor and opaque-slot paths. The committed seed corpus
contains both accepted and CRC-corrupted frames for all three schemas.

## Running

```sh
pixi run fuzz                 # 60 seconds total, split evenly over the targets
FUZZ_SECONDS=1800 pixi run fuzz  # 30-minute M14 acceptance run
pixi run fuzz-acceptance      # same acceptance run via a dedicated task
pixi run fuzz-tests           # deterministic replay of every target body
pixi run fuzz-build           # build the three binaries
```

`tools/run_fuzz.py` copies the checked-in corpus into a temporary directory
before launching each binary, so fuzzing never rewrites the committed seeds.
Crashes are written to `tests/fuzz/artifacts/` (gitignored). The script adds the
same sanitizer-coverage flags that `cargo fuzz` uses while building with an
explicit host target, so plain stable Rust is sufficient.

## Regenerating the corpus

The corpus is checked in under `corpus/<target>/`. To regenerate it:

```sh
cargo test --manifest-path tests/fuzz/Cargo.toml --test corpus -- --ignored
```

The generator encodes seed frames through the public encoder API; it does not
copy bytes from the golden vectors.
