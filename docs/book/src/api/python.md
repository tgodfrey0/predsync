# Python API

The Python extension is built with PyO3 and published as an abi3 wheel for
CPython 3.10 and newer. The complete generated reference is written by pdoc to
`docs/site/api/python/index.html`.

## Encoder and decoder

```python
import predsync

SCHEMA = """
name: telemetry
sync: { refresh: 8, reset: 32 }
fields:
  - name: x
    type: f64
    quantise: 0.01
    range: [-100.0, 100.0]
    predictor: { kind: linear, window: 4 }
    tolerance: { abs: 0.01 }
"""

encoder = predsync.Encoder(SCHEMA, message=0, tick_ns=1_000_000)
decoder = predsync.Decoder(SCHEMA, message=0, resync_n=1)
for tick in range(3):
    frame, info = encoder.encode({"x": 1.25}, tick * 1_000_000)
    decoded = decoder.feed(frame)
    assert decoded.values() == [1.25]
```

`Encoder.encode` accepts either a field-name dict or a schema-order list. Enums
cross the boundary as variant names. The returned `info` dict has `len`,
`n_predicted`, `n_included`, `n_refresh`, `n_reset` and `bound_applies`.

`DecodedFrame` exposes `message_index`, `missed`, `resynced`, `fields` and
`values()`. Each entry in `fields` has `validity` and `value`; check validity
before using a predicted value.

`EncodeError` and `DecodeError` carry a `kind` string such as `Malformed`,
`BadCrc`, `UnknownMessageId` or `StaleFrame`.

## Generated classes

`predsync.generated` is installed when the package is imported. For the demo
schema it exposes `Telemetry` and `TelemetryMode`:

```python
from predsync.generated import Telemetry, TelemetryMode

value = Telemetry(x=1.25, mode=TelemetryMode.Active,
                  label="nominal", samples=[7, 8, 9])
values = value.to_values()
restored = Telemetry.from_values(values)
assert restored == value
```

Generated classes carry `schema_yaml`, `message_index` and `field_names`, so
they can construct an `Encoder` or `Decoder` without a second schema copy.
`from_values` raises `ValueError` for an incompatible value list.

## Custom predictors

`Registry` holds Python callables with `reset`, `update`, `predict` and
`state_hash` methods. `register_model_checked` also verifies a saved trace
against the model before registration. Create engines with
`encoder_with_registry` or `decoder_with_registry`; a plain `Encoder` or
`Decoder` never sees the registry.

Encoder, decoder and registry objects are `unsendable`. Use one per thread, or
keep them on a single-threaded executor such as the default ROS 2 executor.
Do not share one decoder between several publishers; the message ID identifies
a message type, not a sender.

## Type stubs

The wheel ships `py.typed` and `predsync.pyi`, so type checkers see typed
signatures for the native module. Generated classes are plain Python classes and
are checked from their emitted source.
