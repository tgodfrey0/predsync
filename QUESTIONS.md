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
