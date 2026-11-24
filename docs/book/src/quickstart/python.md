# Python quickstart

Install the wheel (or run `pixi run python-build` in a source checkout):

```sh
python -m pip install predsync
```

```python
import predsync

SCHEMA = """
name: telemetry
sync:
  refresh: 8
  reset: 32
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

`encode` accepts either a field-name dictionary or a schema-order list. Decode
returns native Python values plus validity metadata in `decoded.fields`. Enum
fields are represented by variant names.

## Generated classes

The compiler can emit typed Python wrappers with `to_values()`/`from_values()`
and enum classes. The installed package includes a demo module:

```python
from predsync.generated import Telemetry, TelemetryMode

sample = Telemetry(
    x=1.25,
    mode=TelemetryMode.Active,
    label="nominal",
    samples=[7, 8, 9],
)
values = sample.to_values()
```

See [Python API](../api/python.md) and the [ROS 2 example](../examples/ros2.md).
