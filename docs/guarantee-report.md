# Guarantee report

All guarantee tests in `tests/testkit/tests/guarantees.rs` run over 200 seeds and
four channel profiles: clean, 5% Bernoulli loss, 25% Bernoulli loss, and a
Gilbert-Elliott burst profile. Each seed runs 192 frames with a one-way link,
adjacent reordering, duplication and single-bit corruption. The decoder uses
`resync_n = 1`; the encoder uses `K = 8`, `K_R = 32` and
`max_resets_per_frame = 8`, so every field is reset together every 32 frames.

## Conservative gap-rule cost

This table is a **counterfactual estimate, not observed bandwidth**. The encoder
has no feedback and keeps sending `Predicted` frames after loss, so real wire
bytes do not change. The measurement asks: if the sender knew which fields the
receiver considered untrusted and had to send true values instead, how many
extra bytes per committed frame would that cost?

Method:

1. For each predictor field, measure the payload bytes saved by predicting it:
   the frame-length difference between a startup `Reset` and the first
   all-`Predicted` frame for a constant signal. In the guarantee schema the five
   numeric fields and the enum each save 1 byte, the string saves 7 bytes and
   the list saves 4 bytes.
2. For every successfully delivered frame, add that cost for each predictor
   slot whose decoder trust was false before the frame and whose presence was
   `Predicted`.
3. Divide by `200 seeds × 192 frames = 38,400` committed frames.

| Loss profile | Hypothetical extra bytes per committed frame |
|---|---:|
| 0% (clean) | 0.000 |
| 5% Bernoulli | 6.341 |
| 25% Bernoulli | 6.140 |
| Burst | 6.042 |

Reproduce with:

```sh
cargo test -p predsync-testkit --test guarantees \
  conservative_gap_rule_extra_bytes_report -- --exact --nocapture
```

The cost is close to 6 B/frame for every non-clean profile rather than rising
with loss rate: more loss both creates more untrusted windows and drops more
frames that would contribute to them, while frequent resets truncate those
windows. This would be a material bandwidth cost for a sender with feedback; it
should only be revisited with a wire-level trust mechanism that lets the sender
omit values for fields the receiver can still vouch for. The current one-way
design cannot do that safely.

The other guarantees are unaffected: every delivered `Predicted` value stayed
within its declared tolerance, no field was predicted from untrusted state
except the documented exact-256 (and 512) frame blind spot, delivered `Reset`
frames always converged state hashes, rejected frames never changed predictor
state hashes, and two identical simulations produced byte-identical frames.
