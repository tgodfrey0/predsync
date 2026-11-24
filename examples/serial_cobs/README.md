# Serial/COBS example

A small Rust host that carries predsync frames over a byte stream. COBS removes
zero bytes from a frame and appends a `0x00` delimiter, so the receiver knows
where each frame ends.

```sh
# deterministic, CI-friendly path
cargo run -p predsync-serial-cobs-example -- self-test

# optional real serial port (POSIX, configured with stty)
cargo run -p predsync-serial-cobs-example -- send /dev/ttyUSB0 115200 10
cargo run -p predsync-serial-cobs-example -- receive /dev/ttyUSB0 115200 10
```

The library crate is `no_std` and allocation-free: `bridge()` takes each frame
from the shared QEMU scenario and emits a COBS packet through a callback. The
host feature adds the deterministic in-memory test and the optional real-port
driver. Cross-build the allocation-free path with:

```sh
cargo build -p predsync-serial-cobs-example --no-default-features --lib \
  --target thumbv7em-none-eabihf
```

`send` prints an encode summary when the frame count finishes or Ctrl-C stops
the loop. It reports median, mean and a 95% confidence interval for predicted
fields per frame, byte savings and percentage size reduction. A maximum/mean
message-size line precedes the overall figure. Savings are measured on predsync
frame bytes before COBS framing; the baseline is a fresh encoder sending every
true value at the same tick. The CI uses a seeded bootstrap, so repeated runs
are comparable.

Framing is a host responsibility; `Decoder::feed` expects exactly one complete
predsync frame.
