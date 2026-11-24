# UDP example

A minimal Rust host for predsync over `std::net::UdpSocket`.

```sh
cargo run -p predsync-udp-example -- self-test
cargo run -p predsync-udp-example -- send 127.0.0.1:9000 10
cargo run -p predsync-udp-example -- receive 127.0.0.1:9000 10
```

`self-test` is deterministic and needs no external network. It binds two
loopback sockets, sends one frame per datagram, decodes each frame and checks
the recovered values. `send` and `receive` use the same embedded schema
(`../generated_example/schema/telemetry.yaml`), parsed at runtime with
`predsync_compiler::parse_schema`.

`send` prints an encode summary when the frame count finishes or Ctrl-C stops
the loop. It reports median, mean and a 95% confidence interval for predicted
fields per frame, byte savings and percentage size reduction. A maximum/mean
message-size line precedes the overall figure. The baseline is a fresh encoder
for the same tick, i.e. the cost of sending every true value in every frame. The
CI uses a seeded bootstrap, so repeated runs are comparable.

UDP preserves datagram boundaries, so no extra length prefix is needed. One
decoder must be used per remote sender; the message ID selects a message type,
not a sender.
