# Python UDP example

A standalone Python host for predsync. It uses the generated `Telemetry` class
from `predsync.generated`, which carries its own schema YAML, so no schema path
needs to be passed around. The host owns the transport; predsync owns the bytes
and the receiver's trust in each field.

Build the extension first:

```sh
pixi run python-build
```

Then run the deterministic path or a real UDP loopback:

```sh
python examples/python/telemetry_udp.py self-test
python examples/python/telemetry_udp.py receive 127.0.0.1:9000 1000
python examples/python/telemetry_udp.py send 127.0.0.1:9000 1000
```

Run `send` and `receive` in separate terminals. Press Ctrl-C in the sender at
any time to print the collected statistics; the same summary is printed when
the requested frame count finishes. It reports mean, median and a 95% confidence
interval for:

- **Fields predicted per frame** — `info["n_predicted"]` from the encoder, i.e.
  fields omitted because both ends' predictors agree within tolerance.
- **Byte savings per frame** — the frame length difference against a baseline
  fresh encoder for the same sample and tick. A fresh encoder must send the
  full true value of every field in its first frame, so this is the cost of
  "send everything every time" rather than a claim about any other codec.
- **Size reduction per frame** — the same saving expressed as a percentage of
  that baseline frame length. An overall percentage across all encoded frames
  is printed too.
- **Message size** — maximum and mean encoded frame length, printed just before
  the overall percentage.

The confidence interval is a bootstrap percentile interval of the mean, seeded
with `20261124`, so repeated runs are reproducible.

`self-test` needs no network. It drives a seeded one-way link that drops every
eighth frame and checks that a gap marks predictor fields `Unknown`, and that
later delivered values plus staggered periodic `Reset` frames restore trust.

Two rules matter when adapting this example:

- Use one `Decoder` per remote sender. The message ID identifies a message
  type, not a sender; the receiver keeps a decoder dictionary keyed by source
  address.
- UDP preserves datagram boundaries, so one received datagram maps to one
  `Decoder.feed` call. Other transports must provide their own framing.

See the [book chapter](../../docs/book/src/examples/python.md) for a guided
walkthrough.
