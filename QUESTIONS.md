# Questions

One entry per question: the milestone, the ambiguity, the options considered, and a recommendation.

## M5: `since_refresh` after `Refresh` (resolved)

The pseudocode commit step set `since_refresh = 0` for `Refresh`, but the Python reference (`tests/reference/predsync_ref.py`, `Encoder.commit`) set it to `0` and then applied the shared trailing `+= 1`, leaving `1`. With the pseudocode the gap between consecutive `Refresh` frames was `K + 1`; with the reference it is exactly `K`.

Decision: the pseudocode had the bug. Pseudocode §4 now states the resulting counter values explicitly (`Refresh` → `since_refresh = 1`). No vectors were regenerated.

## M5: `since_reset` after `Reset` (resolved)

The reference did **not** set `since_reset = 1` after `Reset`: it set both counters to `0` and then incremented only when the code was not `Reset`, so `Reset`-to-`Reset` gaps were `K_R + 1`. This is the same off-by-one on the reset counter.

Decision: fix the reset counter only. The reference now increments `since_reset` on every commit, including `Reset`, giving `since_reset = 1` after a `Reset` and gaps of exactly `K_R`. `since_refresh` stays `0` after a `Reset`: changing that would move every golden vector one frame earlier, and the required invariant is about *consecutive* `Refresh` frames. Property tests `refresh_interval_exactly_k_frames` and `reset_interval_exactly_k_r_frames` lock both invariants down. The Rust encoder, Python reference and pseudocode now agree.

## M7: 10,000 differential traces (resolved)

The plan said `differential.rs` should run 10,000 generated traces. Committing them would add tens of megabytes of JSON, make reference-model changes unreviewable, and duplicate the five hand-checked `diff_seed_*.json` golden files. Options considered: commit all traces, generate them at test time with Python, or commit only a manifest and regenerate from a fixed seed range.

Decision: keep the five reviewed seeds as the PR gate and generate the rest from `tests/reference/gen_traces.py --seeds 0..9999`. The script uses a fixed SplitMix64 stream, not Python's `random`, and emits one compact vector per seed so Rust can stream and hash the bytes. It remains Python only because it must call the Python oracle; no additional helper scripts were added. `tests/vectors/traces.manifest.json` records the generator version, seed range, frame count and concatenated SHA-256; the Rust test refuses an unknown manifest version. Every commit runs seeds 0..199 and the reviewed seeds; `pixi run differential-full` runs all 10,000 and verifies the hash, with a nightly Jenkins trigger. No bulk trace files are committed.

## M8: decoder trust observability (resolved)

The no-prediction-from-untrusted-state test needs to know decoder trust *before* a frame is fed. The public API in Guide §2.10 exposes `state_hashes` but not field trust, and probing with a `Predicted` frame would mutate sequence and tick state.

Decision: add one read-only accessor, `Decoder::field_trust(message_index) -> impl Iterator<Item = bool>`, in predictor-field order. It maps the internal `Trusted`/`Unknown`/`ReSync` states to a single trusted flag and returns an empty iterator for an invalid message index, mirroring `state_hashes`. A core unit test pins its reset/gap behaviour. No encoder or decoder mutation path changed.

## M8: recovery and gap-rule cost semantics (resolved)

The plan names `g3_recovery_within_reset_period_on_one_way_link` and asks for extra bytes per frame against loss rate, but it does not say how to count a reset that the channel drops or a divergence that occurs after the last reset in a finite run.

Decision: the recovery test first asserts that committed resets for a slot are no more than `RESET_PERIOD` apart, then asserts that every fresh divergence recovers on the first delivered Reset after it, with elapsed frames bounded by the number of scheduled reset opportunities × `RESET_PERIOD`. Divergences with no later delivered Reset are not observable and are ignored. The late-joiner test observes state-hash equality rather than requiring a particular frame type. The report measures the counterfactual bytes a sender would need if it could force true values during decoder-untrusted windows; actual wire bytes are unchanged because the encoder has no feedback. This keeps the guarantee executable without pretending a lost reset is delivered.

## M9: `schema_check` table shape and golden-file location (resolved)

The plan fixes `tests/vectors/message_ids.json` as the shared golden file but does not define the table shape when one message appears in several receiver sets. Adding that JSON under `tests/vectors` also made the existing scenario-vector loaders try to parse it as an encode/decode vector.

Decision: the table has one row per message per set, sorted by qualified name then set label. This makes `same_message_same_id_in_all_sets` directly observable and keeps the `sets` column simple. Set labels are the path's file name, not its absolute path, so the CLI output is stable across checkouts. The golden path remains normative; the core encoder vector loader and testkit vector dispatcher now skip `message_ids.json` explicitly, as the Python runner already did. The CLI parses its two arguments manually to avoid adding a dependency to the compiler, and maps every check failure (not just collisions) to exit code 1.

## M10: generated wrapper boundary (resolved)

The plan asks for `to_values`/`from_values` but does not define error handling, enum index width, or how to prove a generated file compiles without `std`. A generated custom error type would have to be duplicated or added to the core API, and a nested `cargo check` inside a test can contend on Cargo's target-directory lock.

Decision: `from_values(&[Value]) -> Option<Self>`; malformed types, field counts and enum indices all produce `None`. This keeps generated code dependent only on `predsync_core` and `alloc`. Enum `index`/`from_index` use `u64` because the schema validator permits more than 256 variants. Each schema enum is emitted inside its message module, so equal enum names in different messages do not collide. Generated code uses `alloc::String`/`alloc::Vec<T>` and never `std::`; `examples/generated_example` is a real no-std workspace crate, and `pixi run generated-embedded-build` performs the authoritative cross-compile. The compiler test `generated_code_compiles_in_no_std_example` guards that shape without invoking nested Cargo. Builder also re-runs the M9 checks before code generation, so a build script cannot emit wrappers for colliding schemas.


## M11: C ABI boundary and generated wrappers (resolved)

The plan fixes opaque handles, caller-provided buffers and error codes but not the exact status vocabulary, how values cross the boundary, or how generated C wrappers represent variable-length fields.

Decision: every entry point returns `PredsyncStatus` (`Ok`, `NullPointer`, `InvalidSchema`, `InvalidHandle`, `BufferTooSmall`, `InvalidValue`, `EncodeError`, `DecodeError`, `Panic`) and writes named out-parameters only after all input validation succeeds. `PredsyncValue` is a flat `#[repr(C)]` struct with a `kind`, a scalar/`element` code, a borrowed `ptr`, an explicit element/byte `len` and a caller `cap`; the library never allocates a caller buffer. Strings are copied with a NUL terminator and lists as `u64` slot bits. Decode errors additionally return a numeric `PredsyncDecodeErrorKind` so C callers can distinguish CRC, length, ID, malformed and stale failures.

Generated C structs use fixed-capacity arrays plus a `*_len` field, so no wrapper needs a heap. Generated enums use C enum constants whose values are the schema variant indices, matching Rust `index`/`from_index`. Generated `{prefix}_pack` takes an extra `uint64_t *scratch` buffer because list slot bits must outlive the pack call; this keeps the "caller owns all buffers" rule without embedding a hidden allocation or a temporary pointer into `PredsyncValue`. Unpack validates element counts, enum ranges and lengths before writing any field.

The checked-in header is cbindgen output plus the deterministic compiler-generated typed-wrapper fragment. `pixi run c-header-check` regenerates it and runs `git diff --exit-code`, so a header that drifts from the Rust source fails CI. The C replay harness generates vector data from the committed golden JSON in a Rust build script rather than duplicating the vectors in C; it compiles with `-Werror` and links a C archive into the Rust test binary. Only the FFI crate uses `unsafe`, and only for the pointer validity required by a C ABI; all panics are caught at the boundary.

## M12: Python binding value shape and generated classes (resolved)

The plan requires PyO3/maturin bindings, generated Python message classes/enums, golden-vector replay, round-trip, and manylinux abi3 wheels, but it does not define dict vs. list encoding input, enum representation, or how generated classes locate schema metadata.

Decision: `Encoder.encode` accepts either a field-name dict or a schema-order list; dicts are convenient for hand-written tests, while lists keep the golden-vector replay direct. Decoded Python values use native Python types: bool/int/float/str/list, with enum values surfaced as schema variant names. `EncodeError`/`DecodeError` carry a `kind` string so Python tests can assert the same error classes as JSON vectors (`Malformed`, `BadCrc`, `UnknownMessageId`, `StaleFrame`). `DecodedFrame.fields` preserves validity metadata; `values()` returns the plain value list used by generated `from_values`.

Generated Python classes are pure stdlib `enum.Enum`/`Message` subclasses emitted by `generate_python`; they include `schema_yaml`, `message_index`, and `field_names`, and their `to_values`/`from_values` convert enum objects to/from variant names. The package installs the demo generated module as `predsync.generated` at import time so tests can import it without writing files into site-packages. Wheels are built with `maturin build --release --out dist` and the extension uses `abi3-py310` for CPython >=3.10 compatibility.

## M13: No-alloc path and custom predictors (resolved)

The M13 plan names deliverables but leaves several API/format choices open. User approved defaults with specific constraints; decisions below are locked for implementation.

### M13a: Custom predictor declaration and schema fingerprint

Decision: extend `PredictorKind` with `Custom(String)`. Custom predictor YAML uses `predictor: { type: <name>, window: ..., params: ..., version: ... }`. `params` is an ordered map of names to numbers; insertion order is preserved (do not key-sort). Custom predictors require `window`. The name must be a valid identifier. The compiler/builder rejects any custom name not registered on `Builder` (`unknown_predictor_name_fails_build`). Fold custom `name`, `window`, `params`, and optional integer `version` into the schema hash/fingerprint so the two ends cannot silently disagree about which model they run; the hash cannot see model code, and `version` lets users bump it when the model changes.

### M13a: Predictor trait and conformance helper

Decision: add an object-safe `Predictor` trait with `reset`, `update(t, x)`, `predict(t)`, and `state_hash`. Implement it for built-ins. Reuse the existing `tests/vectors/predictor_*.json` trace format for `check_predictor(&mut dyn Predictor, trace)`. `conformance_helper_detects_nondeterminism` checks four things: two fresh runs of the same trace give bit-identical predictions and hashes; `reset` returns the predictor to its initial state hash; `predict` called twice in a row does not mutate state; outputs are finite.

### M13c: No-alloc API shape

Decision: do not keep two parallel implementations. Make core encode/decode logic work on caller-provided storage (slices and fixed arrays); existing alloc API (`Value`, `Vec<FieldOut>`, `Plan`, etc.) becomes a thin wrapper over it. Add a differential test asserting alloc and bounded builds produce byte-identical frames. Size no-alloc storage from compile-time constants: `MAX_FIELDS`, schema per-field `max_len`, and maximum predictor window; compiler-generated per-schema types carry them. Use `heapless::Vec<Slot, N>` and `heapless::String<N>` for bounded `Value`, as allowed by M13. Keep the public alloc API unchanged. `core_builds_without_alloc_for_thumbv7em` must build with no `alloc` feature at all (the existing thumb build uses `--no-default-features --features alloc` and does not prove the no-alloc claim).

### M13c: Canonical opaque state and decoder staging

Decision: the single engine stores opaque values in one canonical form: strings as byte length plus bytes, and enum/bool/list elements as one `u64` slot each. Quantised numerics retain integer `q`; unquantised numerics retain raw wire bits. Equality is plain `u64`/byte equality and the state hash is FNV64 over `(len, words)`, so the new representation reproduces every existing `OpaqueHoldLast` hash and frame byte. Encoder and decoder use the same form.

The decoder parses into caller-provided staging pools before mutating persistent state. Because predicted opaque views must remain valid while persistent opaque pools are overwritten, staging is split into a parse half and an output half; views are copied into the output half before persistent mutation. `StorageLayout`/`required_storage` therefore report roughly twice the persistent opaque storage as staging. The generated `STORAGE_LAYOUT` is the authoritative size, and a schema with `max_len = 65535` may need correspondingly large caller buffers. The uniform `Reset -> since_refresh=1` change is deliberately not part of M13c; it remains a separate post-M13c commit so current bytes and hashes stay unchanged here.

### M13a/c: Generated PredictorSet enum

Decision: make encoder and decoder generic over `P: Predictor`, replacing the closed `PredictorState` enum. The generated schema-specific enum (built-ins plus registered custom variants) is the no-alloc instance; `Box<dyn Predictor>` from the registry is the alloc instance.

### M13b: Runtime registry

Decision: use an explicit registry object passed at construction, not a global. This keeps it thread-safe and testable; construction fails clearly on an unknown name. Document that callback models are outside the cross-platform bit-exactness guarantee because Python/C float behaviour is the user's responsibility. Offer to run `check_predictor` at registration so nondeterminism is caught early.

### M13d: QEMU determinism stage

Decision: use `qemu-system-arm` with semihosting, on `mps2-an386` with `-cpu cortex-m4`. Build for `thumbv7em-none-eabi` (soft float) because guarantees cover only float behaviour independent of hardware and this keeps results FPU-independent; add eabihf later only if needed. Put the test binary in its own crate outside default workspace members (`tests/qemu/firmware`), using `cortex-m-rt` and semihosting. The scenario source is shared with the host through `tests/qemu/scenario`; it encodes 24 telemetry frames, decodes them through fixed storage, and folds frames, decoded views and encoder/decoder state hashes into three digests. `tools/qemu_determinism.py` runs the host hash test, builds and runs the firmware under QEMU, and compares the digests. Expose as `pixi run qemu-determinism`; install `qemu-system-arm` in the CI image, or set `QEMU_SYSTEM_ARM`. On Linux x86_64 the script falls back to a pinned Ubuntu 22.04 QEMU bundle cached under `.pixi/`, so local runs do not need a system package. Extra dev dependencies are acceptable outside the library. User-mode `qemu-arm` is not suitable for this bare-metal target.

### M13 execution order

Decision: split M13 into four red-first substeps: (a) trait + generic core + `Custom` kind + build.rs support; (b) runtime registry; (c) no-alloc path; (d) QEMU determinism. Steps (b)-(d) depend on (a). Red tests first for each step, with commits in the usual milestone format.

## M14: Fuzzing (resolved)

Decision: `tests/fuzz` is a standalone Cargo workspace so `libfuzzer-sys` stays out of the main workspace lockfile. The three binaries use the standard `fuzz_targets/` layout and `libfuzzer-sys::fuzz_target!`, so `cargo fuzz` can drive them when installed. `tools/run_fuzz.py` instead supplies the same sanitizer-coverage flags directly and builds with an explicit host target; this works on stable Rust without the nightly-only `-Zsanitizer=address` path and without requiring `cargo-fuzz` in the CI image. ASAN is not enabled; panic detection, debug assertions, coverage feedback and the explicit state-hash assertion are the required safety net.

Decision: the 60-second CI budget is split evenly across the three targets. `FUZZ_SECONDS=1800` selects the 30-minute acceptance run. The seed corpus is copied to a temporary directory before each run, so libFuzzer never rewrites committed seeds; crashes go to the gitignored `tests/fuzz/artifacts/`.

Decision: `decoder_feed` uses the first byte as a schema selector and primes each fresh decoder with one deterministic valid frame before feeding the fuzz bytes. This reaches predictor and opaque-slot paths while still testing the exact `Decoder::feed` entry point. The invariant is checked around every call: if `feed` returns `Err`, the predictor hashes before and after must match. `schema_parse` feeds lossy UTF-8 bytes to the YAML parser. `yaml_to_schema` drives choices in a valid YAML template from fuzz bytes, then runs schema parsing plus Rust and Python code generation on accepted documents.

## M15: licence, citation and public documentation scope (resolved)

The plan named `CITATION.cff` and licence files but did not say which licence,
whether the private Obsidian notes should be published, or which link checker
should run in CI.

Decision: the project is MIT only. Workspace Cargo metadata, the Python package
metadata and the standalone QEMU firmware manifest now declare MIT, and one
root `LICENSE` file is the canonical text. `CITATION.cff` is intentionally omitted.
The mdBook is freshly written public library documentation; the Obsidian vault
remains private authoring material and is neither copied nor linked. CI checks
local links and fragments with `lychee --offline --include-fragments`, so a docs
build never depends on internet access. External URL checks can be added later
as a nightly stage once canonical project URLs exist.

## M15: example deliverables and framing (resolved)

The plan listed host examples but not their scope, dependencies or CI policy.

Decision: implement UDP, serial/COBS, ROS 2 and C quickstart examples in M15.
UDP uses `std::net::UdpSocket` with one datagram per frame. The serial example
keeps its library `no_std` and allocation-free by wrapping the shared QEMU
scenario; COBS framing and delimiter handling live in that example, not in the
protocol. The real-port driver is host-only and uses POSIX `stty`; CI runs only
the deterministic in-memory test and the thumb cross-build. ROS 2 uses
`std_msgs/msg/UInt8MultiArray`, best-effort QoS, volatile durability and depth 5;
its codec helper is tested without `rclpy`, while the nodes themselves require a
sourced ROS 2 installation. No new Rust transport dependencies were added.

## Post-M15: schema YAML spelling (resolved)

Decision: list types are written as a one-element YAML sequence (`type: [u16]`)
and the predictor discriminator is `type` (`predictor: { type: linear, window: 4 }`).
The old quoted `type: "list[u16]"` and `predictor: { kind: ... }` spellings are
rejected outright, with errors naming the replacement. Both spellings are not
kept: before 0.2 there are no external schemas to preserve, and one spelling
keeps the golden vectors and docs unambiguous. The Rust parser, the Python
reference model, all checked-in schemas and vectors, the fuzz template, the C
and Python tests, the public docs and the private vault were migrated together.
Fingerprints are computed from parsed schemas, so frame bytes and state hashes
are unchanged; only the `schema_yaml` text in the vectors and generated traces
differs. The full-trace manifest hash was regenerated after confirming that
`schema_yaml` is the only changed key across 200 sampled traces.

Decision: the Jenkins agent bootstraps pixi from the official installer when it
is missing and resolves it from `~/.pixi/bin` in every stage. The bootstrap
installs the pixi environment, adds the pinned `thumbv7em-none-eabi` and
`thumbv7em-none-eabihf` standard libraries to that environment's sysroot, and
checks for a C++ compiler and QEMU. No `rustup` installation is required on the
agent. The README badge is a shields.io Jenkins badge pointing at
`https://jenkins.tgodfrey.com/job/Predsync/`; the server's own badge endpoints
return 404, so shields.io is the working source.

## Post-M15: CLI build and toolchain (resolved)

Decision: add `predsync schema_build` (hyphen alias `schema-build`) so simple
projects can generate a Rust wrapper module without a custom `build.rs`. It runs
the same set checks as `schema_check`, accepts repeatable `--set` paths and a
required `--out`, and writes deterministic Rust source. Hyphen aliases are
accepted for both commands. `Builder` remains the library entry point for
`build.rs`, custom predictors and Python/C generation. Pixi tasks
`schema-check` and `schema-build` expose the CLI commands.

Decision: pin Rust to 1.100.0 in both `rust-toolchain.toml` and `pixi.toml` so
rustup users and pixi users see the same compiler and Clippy lints. Clippy's new
`needless_range_loop` warning was fixed in the decoder rather than suppressed.

Decision: do not ship a schema YAML file in the Python wheel. The public Python
examples load the checked-in `examples/generated_example/schema/telemetry.yaml`
from a file path and all use the same four-field `Telemetry` message. Generated
`Telemetry.schema_yaml` remains available from `predsync.generated` for callers
that want the embedded text.

## Post-M15: Jenkins QEMU fallback (resolved)

Decision: keep the QEMU determinism stage mandatory. When `qemu-system-arm` is
absent, the fallback vendors the full pinned Ubuntu 22.04 shared-library closure
for the pinned QEMU deb, not just the first missing library. The loader stops at
the first unresolved soname, so a partial bundle would fail again on the next
Jenkins run. The bundle covers QEMU's direct and transitive uncommon libraries
(libfdt, libaio, libfuse3, libibverbs, libpmem, librdmacm, libslirp, liburing,
libnl, libdaxctl, libndctl and libkmod) alongside the existing libjpeg and
libsasl2 debs. Common Ubuntu libraries are supplied by the agent image.

Decision: the bundle `.complete` marker records the exact pinned package list.
A reused Jenkins workspace therefore re-extracts the bundle when that list
changes instead of silently using stale files. `LD_LIBRARY_PATH` includes both
`/lib/x86_64-linux-gnu` and `/usr/lib/x86_64-linux-gnu` from the cache because
jammy debs install shared libraries under both prefixes. An `ldd` preflight
reports all unresolved sonames before launching QEMU. Common libraries are not
vendored; if a future agent lacks one, add its pinned deb to the bundle.

## Post-M15: documentation hosting (resolved)

Decision: publish the generated `docs/site/` to GitHub Pages at
`predsync.tgodfrey.com`, not Cloudflare Pages. The `tgodfrey.com` zone is managed
in Cloudflare, so DNS is a DNS-only CNAME from `predsync` to
`tgodfrey0.github.io`; GitHub issues and renews the certificate. Proxying Pages
through Cloudflare was rejected because a Cloudflare origin certificate cannot be
installed on GitHub Pages. Cloudflare Pages itself was rejected because Wrangler
still has no OIDC exchange, so a long-lived Pages:Edit token would be needed for
a static documentation site.

Decision: the publication workflow runs `pixi run docs` itself rather than
uploading prebuilt output. It pins pixi 0.84.2 through `prefix-dev/setup-pixi`
with `frozen: true`, rebuilds the book and all API references, runs doctests and
the offline link check, writes a `CNAME` file into `docs/site/`, and deploys with
the first-party Pages actions. Jenkins stays the verification gate; no deploy
secret is stored in GitHub or Jenkins.

Decision: canonical URLs are now `https://github.com/tgodfrey0/predsync` and
`https://predsync.tgodfrey.com/book/index.html`. They appear in Cargo workspace
metadata, the five crate manifests, Python `[project.urls]`, the README and the
public development guide.

Decision: the generated site root is a static HTML redirect to
`https://predsync.tgodfrey.com/book/index.html`. The book stays under `/book/`
because its generated links are relative to that prefix; moving it to the root
would make its `api/index.html` chapter link collide with the generated `/api/`
reference tree. The Rust API index links directly back to the book.

Actual crates.io and PyPI publishing is deferred, and the set of crates to
publish is still under evaluation. Publishing all five crates would first
require removing the `predsync-core` dev-dependency on `predsync-compiler`,
which otherwise forms an unpublishable cycle.

## Post-M15: ROS 2 bindings (resolved)

Decision: the ROS 2 example now uses `r2r` 0.9.7 Rust nodes instead of `rclpy`.
This supersedes the M15 note that the codec helper was tested without Python ROS
bindings. `r2r` generates message bindings from a sourced ROS 2 installation with
plain `cargo build`, so the example no longer needs a setuptools project, a
`package.xml`/colcon package or Python-version matching.

Decision: `r2r` and `futures` are optional dependencies behind a `ros2` Cargo
feature, and both binaries declare `required-features = ["ros2"]`. That keeps
`pixi run check`, rustfmt and clippy independent of a ROS 2 installation and
`libclang`; the ROS-free codec test remains in `pixi run examples`. A separate
`pixi run examples-ros2-build` task compiles the talker and listener with
`IDL_PACKAGE_FILTER=std_msgs` to avoid generating bindings for unrelated
packages. The QoS settings stay best-effort, volatile and depth 5.
