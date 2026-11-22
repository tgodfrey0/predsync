#!/usr/bin/env python3
"""Generate deterministic differential traces for the Rust testkit.

The traces are streamed to stdout as one compact JSON object per seed so the
Rust side can hash concatenated bytes without storing generated data. The
generator never uses Python's ``random`` module: every seed is expanded with a
fixed SplitMix64 stream, so the same seed produces the same bytes on any
machine. The Python reference model supplies all expected bytes and fields.
"""

import argparse
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import predsync_ref as ref

GENERATOR_VERSION = 1
FRAME_COUNT = 20
TICK_NS = 1_000_000
MASK64 = (1 << 64) - 1

CATEGORIES = (
    "linear_random",
    "quadratic_burst",
    "mixed_types",
    "long_gap",
    "reorder_duplicate",
)


class Rng:
    """SplitMix64: deterministic across Python versions and platforms."""

    def __init__(self, seed):
        self.state = seed & MASK64

    def next_u64(self):
        self.state = (self.state + 0x9E3779B97F4A7C15) & MASK64
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK64
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK64
        return z ^ (z >> 31)

    def chance(self, probability):
        return self.next_u64() / (1 << 64) < probability

    def choice(self, items):
        return items[self.next_u64() % len(items)]

    def uniform(self, low, high):
        return low + (high - low) * (self.next_u64() / (1 << 64))


def numeric_schema(name, predictor, window, step, refresh, reset, count):
    fields = []
    for index in range(count):
        fields.append(
            f"""  - name: f{index}
    type: f64
    quantise: {step}
    range: [-10.0, 10.0]
    predictor: {{kind: {predictor}, window: {window}}}
    tolerance: {{abs: {step * 1.5}}}
"""
        )
    return f"""name: {name}
sync:
  refresh: {refresh}
  reset: {reset}
fields:
{''.join(fields)}"""


def mixed_schema(refresh, reset):
    return f"""name: mixed_trace
sync:
  refresh: {refresh}
  reset: {reset}
enums:
  - name: Mode
    variants: [Idle, Moving, Fault]
fields:
  - name: x
    type: f64
    quantise: 0.25
    range: [-10.0, 10.0]
    predictor: {{kind: linear, window: 3}}
    tolerance: {{abs: 0.375}}
  - name: mode
    type: Mode
    predictor: {{kind: hold_last}}
  - name: label
    type: string
    max_len: 8
    predictor: {{kind: hold_last}}
  - name: ids
    type: "list[u16]"
    max_len: 3
    predictor: {{kind: hold_last}}
"""


def schema_for(category, rng):
    window = rng.choice([3, 4])
    step = rng.choice([0.1, 0.25])
    refresh = rng.choice([max(5, window), 6, 8])
    reset = refresh * rng.choice([4, 5])
    if category == "linear_random":
        return numeric_schema("linear_random", "linear", window, step, refresh, reset, 2)
    if category == "quadratic_burst":
        return numeric_schema("quadratic_burst", "quadratic", window, step, refresh, reset, 2)
    if category == "mixed_types":
        return mixed_schema(refresh, reset)
    if category == "long_gap":
        return numeric_schema("long_gap", "linear", window, step, refresh, reset, 1)
    return numeric_schema("reorder_duplicate", "linear", window, step, refresh, reset, 2)


def next_values(category, rng, index, previous):
    if category == "mixed_types":
        x = max(-5.0, min(5.0, round(previous[0] + rng.uniform(-0.6, 0.6), 2)))
        mode = rng.choice(["Idle", "Moving", "Fault"]) if index % 3 == 0 else previous[1]
        label = rng.choice(["alpha", "beta", "gamma"]) if index % 5 == 0 else previous[2]
        length = rng.choice([1, 2, 3]) if index % 4 == 0 else len(previous[3])
        ids = [rng.choice([1, 2, 3, 5, 8]) for _ in range(length)]
        return [x, mode, label, ids]
    count = len(previous)
    return [
        max(-5.0, min(5.0, round(value + rng.uniform(-0.6, 0.6), 2)))
        for value in previous
    ]


def plan_delivery(category, rng, count):
    delivered = []
    if category == "long_gap":
        delivered = [index for index in range(count) if not 5 <= index < 25]
    elif category == "quadratic_burst":
        burst = 0
        for index in range(count):
            if burst == 0 and rng.chance(0.12):
                burst = rng.choice([3, 4, 5])
            if burst > 0:
                burst -= 1
                continue
            delivered.append(index)
    elif category == "reorder_duplicate":
        for index in range(count):
            delivered.append(index)
            if index > 0 and index % 5 == 0:
                delivered.append(index)
        for index in range(0, len(delivered) - 1, 2):
            if rng.chance(0.25):
                delivered[index], delivered[index + 1] = delivered[index + 1], delivered[index]
    else:
        delivered = [index for index in range(count) if not rng.chance(0.25)]
    return delivered


def trace_for_seed(seed):
    category = CATEGORIES[seed % len(CATEGORIES)]
    rng = Rng(seed ^ 0xD1B54A32D192ED03)
    yaml = schema_for(category, rng)
    schema_set = ref.SchemaSet.from_source(yaml)
    encoder = ref.Encoder(schema_set, 0, ref.EncoderConfig())
    decoder = ref.Decoder(schema_set, ref.DecoderConfig())

    steps = []
    frames = []
    previous = [0.0] * len(schema_set.messages[0]["fields"])
    if category == "mixed_types":
        previous = [0.0, "Idle", "alpha", [1]]
    for index in range(FRAME_COUNT):
        values = next_values(category, rng, index, previous)
        previous = values
        out = bytearray(4096)
        info = encoder.encode(values, index * TICK_NS, out)
        frame = bytes(out[: info.length])
        step_index = len(steps)
        steps.append(
            {
                "op": "encode",
                "now_ns": index * TICK_NS,
                "values": values,
                "expect": {
                    "frame_hex": frame.hex(),
                    "n_predicted": info.n_predicted,
                    "n_included": info.n_included,
                    "n_refresh": info.n_refresh,
                    "n_reset": info.n_reset,
                    "bound_applies": info.bound_applies,
                },
            }
        )
        frames.append((step_index, frame))

    for delivered_index in plan_delivery(category, rng, FRAME_COUNT):
        step_index, frame = frames[delivered_index]
        try:
            decoded = decoder.feed(frame)
        except ref.DecodeError as error:
            steps.append(
                {
                    "op": "deliver",
                    "from_step": step_index,
                    "expect": {"error": error.kind},
                }
            )
        else:
            steps.append({"op": "deliver", "from_step": step_index})
            steps.append(
                {
                    "op": "expect_decoded",
                    "fields": decoded.fields,
                    "missed": decoded.missed,
                    "resynced": decoded.resynced,
                }
            )

    return {
        "generator_version": GENERATOR_VERSION,
        "seed": seed,
        "scenario": category,
        "name": f"trace_seed_{seed}_{category}",
        "schema_yaml": yaml,
        "encoder": {"tick_ns": TICK_NS, "max_resets_per_frame": None},
        "decoder": {"resync_n": 3},
        "steps": steps,
    }


def encode_trace(seed):
    text = json.dumps(trace_for_seed(seed), sort_keys=True, separators=(",", ":"), ensure_ascii=True)
    return text + "\n"


def parse_range(text):
    start_text, end_text = text.split("..", 1)
    start, end = int(start_text), int(end_text)
    if start < 0 or end < start:
        raise ValueError(f"invalid seed range: {text}")
    return start, end


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seeds", metavar="START..END", help="inclusive seed range to stream")
    parser.add_argument("--seed", type=int, help="stream one seed (for debugging)")
    parser.add_argument("--version", action="store_true", help="print the generator version")
    args = parser.parse_args()
    if args.version:
        print(GENERATOR_VERSION)
        return
    if args.seed is not None:
        sys.stdout.write(encode_trace(args.seed))
        return
    if args.seeds:
        start, end = parse_range(args.seeds)
        for seed in range(start, end + 1):
            sys.stdout.write(encode_trace(seed))
        return
    parser.error("provide --seeds START..END, --seed N, or --version")


if __name__ == "__main__":
    main()
