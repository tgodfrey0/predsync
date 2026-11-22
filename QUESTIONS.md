# Questions

One entry per question: the milestone, the ambiguity, the options considered, and a recommendation.

## M5: `since_refresh` after a `Refresh`

The pseudocode commit step sets `since_refresh = 0` for `Refresh`, but the Python reference (`tests/reference/predsync_ref.py`, `Encoder.commit`) sets it to `0` and then applies the shared trailing `+= 1`, leaving `1`. This changes when the next refresh is due.

Options: (a) follow the pseudocode literally; (b) follow the Python reference so vector frames and decoder state stay byte-identical.

Recommendation: (b). The Guide makes the Python model the test oracle and requires byte-identical vectors; the Rust encoder mirrors the reference. If the pseudocode is intended to be authoritative, the reference model and all vectors must be regenerated, which would also affect decoder expectations in M6.
