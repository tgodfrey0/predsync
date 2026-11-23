"""Replay the committed golden vectors through the Python bindings.

This mirrors ``tests/reference/run_vectors.py`` but drives the PyO3 extension
instead of the Python reference model. Keeping the replay in Python is the M12
acceptance test: the bindings must produce byte-identical frames and decoded
values for every scenario vector.
"""

import json
import math
from pathlib import Path

import predsync

VECTOR_DIR = Path(__file__).resolve().parents[1] / "vectors"


def scenario_paths():
    """Return every scenario golden-vector path in schema order."""
    return sorted(
        path
        for path in VECTOR_DIR.glob("*.json")
        if not path.name.startswith("predictor_")
        and path.name not in ("message_ids.json", "traces.manifest.json")
    )


def _field_specs(yaml):
    specs = []
    current = None
    for line in yaml.splitlines():
        stripped = line.strip()
        if stripped.startswith("- name:"):
            current = {"name": stripped.split(":", 1)[1].strip(), "quantise": None}
            specs.append(current)
        elif current is not None and stripped.startswith("quantise:"):
            current["quantise"] = float(stripped.split(":", 1)[1].strip())
    return specs


def _final_value(expected, spec):
    quantise = spec.get("quantise")
    if expected is None or quantise is None or isinstance(expected, bool):
        return expected
    scaled = expected / quantise
    if scaled >= 0:
        steps = math.floor(scaled + 0.5)
    else:
        steps = math.ceil(scaled - 0.5)
    return steps * quantise


def _value_equal(spec, actual, expected):
    if expected is None:
        return actual is None
    if isinstance(expected, list):
        return (
            isinstance(actual, list)
            and len(actual) == len(expected)
            and all(a == e for a, e in zip(actual, expected))
        )
    if isinstance(expected, bool):
        return actual is expected or actual == expected
    if isinstance(expected, (int, float)):
        final = _final_value(expected, spec)
        if isinstance(final, (int, float)) and not isinstance(final, bool):
            return math.isclose(float(actual), float(final), rel_tol=1e-9, abs_tol=1e-9)
    return actual == expected


def run_one(path):
    """Return a list of human-readable failures for one vector file."""
    failures = []
    vector = json.loads(path.read_text())
    name = vector.get("name", path.name)
    yaml = vector.get("schema_yaml", vector.get("schema"))
    specs = _field_specs(yaml)
    encoder_cfg = vector.get("encoder", {})
    decoder_cfg = vector.get("decoder", {})
    max_resets = encoder_cfg.get("max_resets_per_frame")

    try:
        encoder = predsync.Encoder(
            yaml,
            message=0,
            tick_ns=encoder_cfg["tick_ns"],
            max_resets_per_frame=max_resets,
        )
        decoder = predsync.Decoder(yaml, message=0, resync_n=decoder_cfg["resync_n"])
    except Exception as exc:
        return [f"{name}: setup failed: {exc}"]

    frames = {}
    last_decoded = None
    last_error = None

    for step_no, step in enumerate(vector.get("steps", [])):
        op = step.get("op")
        expect = step.get("expect", {})
        if op == "encode":
            last_decoded = None
            last_error = None
            try:
                frame, info = encoder.encode(step["values"], step["now_ns"])
                frames[step_no] = frame
            except predsync.EncodeError as exc:
                last_error = exc
            if expect.get("error"):
                if last_error is None or last_error.kind != expect["error"]:
                    failures.append(
                        f"{name} step {step_no}: expected EncodeError "
                        f"{expect['error']}, got {last_error}"
                    )
                continue
            if last_error is not None:
                failures.append(
                    f"{name} step {step_no}: unexpected EncodeError {last_error.kind}"
                )
                continue
            actual_hex = frames[step_no].hex()
            if "frame_hex" in expect and actual_hex != expect["frame_hex"]:
                failures.append(
                    f"{name} step {step_no}: frame {actual_hex} != {expect['frame_hex']}"
                )
            for key in ("n_reset", "n_included", "n_predicted", "n_refresh"):
                if key in expect and info[key] != expect[key]:
                    failures.append(
                        f"{name} step {step_no}: {key} {info[key]} != {expect[key]}"
                    )
            if "bound_applies" in expect and info["bound_applies"] != expect["bound_applies"]:
                failures.append(
                    f"{name} step {step_no}: bound_applies "
                    f"{info['bound_applies']} != {expect['bound_applies']}"
                )
        elif op in ("deliver", "feed_hex"):
            last_decoded = None
            last_error = None
            try:
                if op == "deliver":
                    frame = frames[step["from_step"]]
                else:
                    frame = bytes.fromhex(step["hex"])
                last_decoded = decoder.feed(frame)
            except predsync.DecodeError as exc:
                last_error = exc
            if expect.get("error"):
                if last_error is None or last_error.kind != expect["error"]:
                    failures.append(
                        f"{name} step {step_no}: expected DecodeError "
                        f"{expect['error']}, got {last_error}"
                    )
            elif last_error is not None:
                failures.append(
                    f"{name} step {step_no}: unexpected DecodeError {last_error.kind}"
                )
        elif op == "expect_decoded":
            if last_error is not None:
                failures.append(f"{name} step {step_no}: decoded after {last_error.kind}")
                continue
            if last_decoded is None:
                failures.append(f"{name} step {step_no}: no decoded result")
                continue
            fields = expect.get("fields", step.get("fields", []))
            actual_fields = last_decoded.fields
            if len(fields) != len(actual_fields):
                failures.append(f"{name} step {step_no}: field count mismatch")
                continue
            for index, (expected, actual) in enumerate(zip(fields, actual_fields)):
                if actual["validity"] != expected["validity"]:
                    failures.append(
                        f"{name} step {step_no}: field {index} validity "
                        f"{actual['validity']} != {expected['validity']}"
                    )
                spec = specs[index] if index < len(specs) else {}
                if not _value_equal(spec, actual["value"], expected.get("value")):
                    failures.append(
                        f"{name} step {step_no}: field {index} value "
                        f"{actual['value']} != {expected.get('value')}"
                    )
            if "missed" in expect and last_decoded.missed != expect["missed"]:
                failures.append(
                    f"{name} step {step_no}: missed {last_decoded.missed} != {expect['missed']}"
                )
            if "resynced" in expect and last_decoded.resynced != expect["resynced"]:
                failures.append(
                    f"{name} step {step_no}: resynced "
                    f"{last_decoded.resynced} != {expect['resynced']}"
                )
        elif op == "drop":
            last_decoded = None
            last_error = None
        else:
            failures.append(f"{name} step {step_no}: unknown op {op}")
    return failures


def run_all():
    """Replay every scenario vector and return all failures."""
    failures = []
    for path in scenario_paths():
        failures.extend(f"{path.name}: {failure}" for failure in run_one(path))
    return failures
