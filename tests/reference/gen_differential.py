"""Generate the first seeded differential vectors for review (M1)."""

import json
import random
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import predsync_ref as ref

def schema_yaml(predictor, window, step, refresh, reset):
    tolerance = step * 1.5
    return f"""name: diff
sync:
  refresh: {refresh}
  reset: {reset}
fields:
  - name: x
    type: f64
    quantise: {step}
    range: [-10.0, 10.0]
    predictor: {{kind: {predictor}, window: {window}}}
    tolerance: {{abs: {tolerance}}}
  - name: y
    type: f64
    quantise: {step}
    range: [-10.0, 10.0]
    predictor: {{kind: {predictor}, window: {window}}}
    tolerance: {{abs: {tolerance}}}
"""


def generate(seed, frame_count=20):
    rnd = random.Random(seed)
    predictor = rnd.choice(["linear", "quadratic"])
    window = rnd.choice([3, 4])
    step = rnd.choice([0.1, 0.25])
    refresh = rnd.choice([max(5, window), 6])
    reset = refresh * rnd.choice([4, 5])
    source = schema_yaml(predictor, window, step, refresh, reset)
    schema_set = ref.SchemaSet.from_source(source)
    encoder = ref.Encoder(schema_set, 0, ref.EncoderConfig())
    decoder = ref.Decoder(schema_set, ref.DecoderConfig())
    steps = []
    values = [0.0, 0.0]
    for index in range(frame_count):
        values = [
            max(-5.0, min(5.0, round(values[0] + rnd.uniform(-0.6, 0.6), 2))),
            max(-5.0, min(5.0, round(values[1] + rnd.uniform(-0.6, 0.6), 2))),
        ]
        now_ns = index * 1_000_000
        out = bytearray(4096)
        info = encoder.encode(values, now_ns, out)
        frame = bytes(out[:info.length])
        encode_step_index = len(steps)
        steps.append({
            "op": "encode",
            "now_ns": now_ns,
            "values": list(values),
            "expect": {
                "frame_hex": frame.hex(),
                "n_predicted": info.n_predicted,
                "n_included": info.n_included,
                "n_refresh": info.n_refresh,
                "n_reset": info.n_reset,
                "bound_applies": info.bound_applies,
            },
        })
        if rnd.random() < 0.25:
            continue
        try:
            decoded = decoder.feed(frame)
        except ref.DecodeError as exc:
            steps.append({"op": "deliver", "from_step": encode_step_index, "expect": {"error": exc.kind}})
        else:
            steps.append({"op": "deliver", "from_step": encode_step_index})
            steps.append({
                "op": "expect_decoded",
                "fields": decoded.fields,
                "missed": decoded.missed,
                "resynced": decoded.resynced,
            })
    return {
        "name": f"diff_seed_{seed}",
        "schema_yaml": source,
        "encoder": {"tick_ns": 1_000_000, "max_resets_per_frame": None},
        "decoder": {"resync_n": 3},
        "steps": steps,
    }


def main():
    for seed in range(1, 6):
        vector = generate(seed)
        path = HERE.parent / "vectors" / f"diff_seed_{seed}.json"
        path.write_text(json.dumps(vector, indent=2) + "\n")
        print(path.relative_to(HERE.parent.parent))


if __name__ == "__main__":
    main()
