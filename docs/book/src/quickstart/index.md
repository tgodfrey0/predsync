# Quickstart

All bindings use the same schema and the same frame format. Pick the language
that matches your host application:

- [Rust](rust.md) — the primary API, with alloc and fixed-storage paths.
- [Python](python.md) — PyO3 bindings for scripting and ROS 2 hosts.
- [C](c.md) — a stable C ABI for embedded hosts and FFI consumers.
- [Command line](cli.md) — validate a schema set before deploying it.

Every sender needs its own `Encoder`; every incoming stream needs its own
`Decoder`. A schema set may contain several message types, but the message ID
byte only dispatches within one stream. It is not a sender identity.
