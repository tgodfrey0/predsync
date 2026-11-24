# Examples

Examples are host programs, not part of the library. They show how to own the
transport while keeping predsync responsible for bytes and predictor state.

- [Generated wrappers](generated.md) — typed Rust structs built at compile time.
- [UDP](udp.md) — datagram transport with a deterministic loopback self-test.
- [Serial and COBS](serial-cobs.md) — byte-stream framing with a COBS delimiter.
- [ROS 2](ros2.md) — `rclpy` publisher/subscriber with best-effort QoS.
- [C quickstart](c-quickstart.md) — minimal C ABI encode/decode sequence.

All examples use the same telemetry schema: a quantised linear-predicted numeric
field, a `hold_last` enum, a `hold_last` string and an always-included list.

The host must supply framing and buffering. predsync does not scan byte streams
for frames, retransmit, or infer a sender from a message ID.
