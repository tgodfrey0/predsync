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

UDP preserves datagram boundaries, so no extra length prefix is needed. One
decoder must be used per remote sender; the message ID selects a message type,
not a sender.
