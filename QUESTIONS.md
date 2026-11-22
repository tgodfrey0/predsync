# Questions

One entry per question: the milestone, the ambiguity, the options considered, and a recommendation.

## M5: `since_refresh` after `Refresh` (resolved)

The pseudocode commit step set `since_refresh = 0` for `Refresh`, but the Python reference (`tests/reference/predsync_ref.py`, `Encoder.commit`) set it to `0` and then applied the shared trailing `+= 1`, leaving `1`. With the pseudocode the gap between consecutive `Refresh` frames was `K + 1`; with the reference it is exactly `K`.

Decision: the pseudocode had the bug. Pseudocode §4 now states the resulting counter values explicitly (`Refresh` → `since_refresh = 1`). No vectors were regenerated.

## M5: `since_reset` after `Reset` (resolved)

The reference did **not** set `since_reset = 1` after `Reset`: it set both counters to `0` and then incremented only when the code was not `Reset`, so `Reset`-to-`Reset` gaps were `K_R + 1`. This is the same off-by-one on the reset counter.

Decision: fix the reset counter only. The reference now increments `since_reset` on every commit, including `Reset`, giving `since_reset = 1` after a `Reset` and gaps of exactly `K_R`. `since_refresh` stays `0` after a `Reset`: changing that would move every golden vector one frame earlier, and the required invariant is about *consecutive* `Refresh` frames. Property tests `refresh_interval_exactly_k_frames` and `reset_interval_exactly_k_r_frames` lock both invariants down. The Rust encoder, Python reference and pseudocode now agree.
