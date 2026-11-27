"""M12 acceptance tests for the PyO3 bindings."""

import json
import unittest
from pathlib import Path

import predsync

from vector_replay import run_all, scenario_paths

ROOT = Path(__file__).resolve().parents[2]
TELEMETRY = ROOT / "examples/generated_example/schema/telemetry.yaml"
MESSAGE_IDS = ROOT / "tests/vectors/message_ids.json"


class BindingTests(unittest.TestCase):
    def test_all_golden_vectors_replay(self):
        failures = run_all()
        self.assertEqual(len(scenario_paths()), 22)
        self.assertEqual(failures, [], "\n".join(failures))

    def test_dict_roundtrip(self):
        yaml = TELEMETRY.read_text()
        values = {
            "x": 1.25,
            "mode": 1,
            "label": "nominal",
            "samples": [7, 8, 9],
        }
        encoder = predsync.Encoder(yaml, message=0, tick_ns=1_000_000)
        decoder = predsync.Decoder(yaml, message=0, resync_n=1)

        for tick in range(3):
            frame, info = encoder.encode(values, tick * 1_000_000)
            self.assertIsInstance(frame, bytes)
            self.assertGreaterEqual(info["n_reset"] + info["n_included"] + info["n_predicted"] + info["n_refresh"], 1)
            decoded = decoder.feed(frame)
            self.assertEqual(decoded.message_index, 0)
            self.assertEqual(
                decoded.values(),
                [1.25, "Active", "nominal", [7, 8, 9]],
            )

    def test_generated_class_roundtrip(self):
        from predsync.generated import Telemetry, TelemetryMode

        self.assertIs(TelemetryMode.Active, TelemetryMode.Active)
        self.assertIs(TelemetryMode(1), TelemetryMode.Active)

        original = Telemetry(
            x=1.25,
            mode=TelemetryMode.Active,
            label="nominal",
            samples=[7, 8, 9],
        )
        encoder = predsync.Encoder(
            Telemetry.schema_yaml,
            message=Telemetry.message_index,
            tick_ns=1_000_000,
        )
        decoder = predsync.Decoder(
            Telemetry.schema_yaml,
            message=Telemetry.message_index,
            resync_n=1,
        )

        for tick in range(3):
            frame, _ = encoder.encode(original.to_values(), tick * 1_000_000)
            decoded = decoder.feed(frame)
            self.assertEqual(Telemetry.from_values(decoded.values()), original)

    def test_message_id_golden(self):
        golden = json.loads(MESSAGE_IDS.read_text())
        observed = {}
        for path in sorted((ROOT / "examples/schema_sets").glob("*/*.yaml")):
            observed.update(predsync.message_ids(path.read_text()))
        self.assertEqual(observed, golden)

    def test_registry_unknown_name_fails_at_construction(self):
        yaml = """
name: custom
fields:
  - name: x
    type: f64
    predictor: { type: my_model, window: 4 }
    tolerance: { abs: 0.1 }
    refresh: 4
    reset: 8
"""
        reg = predsync.Registry()
        with self.assertRaises(Exception):
            predsync.encoder_with_registry(yaml, registry=reg)

    def test_registry_registered_model_roundtrips(self):
        yaml = """
name: custom
fields:
  - name: x
    type: f64
    predictor: { type: my_model, window: 4 }
    tolerance: { abs: 0.1 }
    refresh: 4
    reset: 8
"""
        class MyModel:
            def __init__(self):
                self.last = None
            def reset(self):
                self.last = None
            def update(self, t, x):
                self.last = float(x)
            def predict(self, t):
                return self.last
            def state_hash(self):
                return 0 if self.last is None else int(abs(self.last * 1000))

        reg = predsync.Registry()
        reg.register_model("my_model", MyModel())
        enc = predsync.encoder_with_registry(yaml, registry=reg, tick_ns=1_000_000)
        dec = predsync.decoder_with_registry(yaml, registry=reg, resync_n=1)
        for tick in range(3):
            frame, _ = enc.encode({"x": 1.0}, tick * 1_000_000)
            decoded = dec.feed(frame)
            self.assertAlmostEqual(decoded.values()[0], 1.0)


if __name__ == "__main__":
    unittest.main()
