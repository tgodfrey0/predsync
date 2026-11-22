"""Execute every golden vector against the Python reference model."""

import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import predsync_ref as ref


def _value_equal(message, spec, actual, expected):
    if expected is None:
        return actual is None
    kind = ref.field_kind(message, spec)
    if kind == "list":
        child = ref.element_spec(spec)
        if not isinstance(actual, list) or not isinstance(expected, list):
            return False
        if len(actual) != len(expected):
            return False
        return all(_value_equal(message, child, a, e) for a, e in zip(actual, expected))
    if kind == "enum":
        variants = ref.enum_for(message, spec["type"])["variants"]
        if isinstance(expected, str):
            expected = variants.index(expected)
        return actual == expected
    if kind == "bool":
        return bool(actual) == bool(expected)
    if kind == "string":
        return actual == expected
    if kind == "numeric":
        return actual == ref.final_value(float(expected), spec["type"])
    return False


def run_one(path):
    """Return a list of failures for one vector file."""
    failures = []
    vector = json.loads(path.read_text())
    name = vector.get("name", path.name)
    try:
        schema_set = ref.SchemaSet.from_source(vector.get("schema_yaml", vector.get("schema")))
        encoder_cfg = ref.EncoderConfig(**vector.get("encoder", {}))
        decoder_cfg = ref.DecoderConfig(**vector.get("decoder", {}))
        encoder = ref.Encoder(schema_set, 0, encoder_cfg)
        decoder = ref.Decoder(schema_set, decoder_cfg)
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
                out = bytearray(step.get("out_cap", 4096))
                info = encoder.encode(step["values"], step["now_ns"], out)
                frames[step_no] = bytes(out[:info.length])
            except ref.EncodeError as exc:
                last_error = exc
            if expect.get("error"):
                if last_error is None or last_error.kind != expect["error"]:
                    failures.append(f"{name} step {step_no}: expected EncodeError {expect['error']}, got {last_error}")
                continue
            if last_error is not None:
                failures.append(f"{name} step {step_no}: unexpected EncodeError {last_error.kind}")
                continue
            if "frame_hex" in expect and frames[step_no].hex() != expect["frame_hex"]:
                failures.append(f"{name} step {step_no}: frame {frames[step_no].hex()} != {expect['frame_hex']}")
            for key in ("n_predicted", "n_included", "n_refresh", "n_reset"):
                if key in expect and getattr(info, key) != expect[key]:
                    failures.append(f"{name} step {step_no}: {key} {getattr(info, key)} != {expect[key]}")
            if "bound_applies" in expect and info.bound_applies != expect["bound_applies"]:
                failures.append(f"{name} step {step_no}: bound_applies {info.bound_applies} != {expect['bound_applies']}")
        elif op in ("deliver", "feed_hex"):
            last_decoded = None
            last_error = None
            try:
                if op == "deliver":
                    frame = frames[step["from_step"]]
                else:
                    frame = bytes.fromhex(step["hex"])
                last_decoded = decoder.feed(frame)
            except ref.DecodeError as exc:
                last_error = exc
            if expect.get("error"):
                if last_error is None or last_error.kind != expect["error"]:
                    failures.append(f"{name} step {step_no}: expected DecodeError {expect['error']}, got {last_error}")
            elif last_error is not None:
                failures.append(f"{name} step {step_no}: unexpected DecodeError {last_error.kind}")
        elif op == "expect_decoded":
            if last_error is not None:
                failures.append(f"{name} step {step_no}: decoded after error {last_error.kind}")
                continue
            if last_decoded is None:
                failures.append(f"{name} step {step_no}: no decoded result to check")
                continue
            message = schema_set.messages[last_decoded.message_index]
            expected_fields = expect.get("fields", step.get("fields", []))
            if len(expected_fields) != len(last_decoded.fields):
                failures.append(f"{name} step {step_no}: field count mismatch")
                continue
            for field_index, (expected, actual) in enumerate(zip(expected_fields, last_decoded.fields)):
                spec = message["fields"][field_index]
                if actual["validity"] != expected["validity"]:
                    failures.append(
                        f"{name} step {step_no}: field {field_index} validity {actual['validity']} != {expected['validity']}"
                    )
                if not _value_equal(message, spec, actual["value"], expected.get("value")):
                    failures.append(
                        f"{name} step {step_no}: field {field_index} value {actual['value']} != {expected.get('value')}"
                    )
            if "missed" in expect and last_decoded.missed != expect["missed"]:
                failures.append(f"{name} step {step_no}: missed {last_decoded.missed} != {expect['missed']}")
            if "resynced" in expect and last_decoded.resynced != expect["resynced"]:
                failures.append(f"{name} step {step_no}: resynced {last_decoded.resynced} != {expect['resynced']}")
        elif op == "drop":
            continue
        else:
            failures.append(f"{name} step {step_no}: unknown op {op}")
    return failures


def run_all(directory):
    """Run every scenario vector in ``directory`` and collect failures."""
    failures = []
    for path in sorted(Path(directory).glob("*.json")):
        if (
            path.name.startswith("predictor_")
            or path.name == "message_ids.json"
            or path.name == "traces.manifest.json"
        ):
            continue
        failures.extend(f"{path.name}: {failure}" for failure in run_one(path))
    return failures


def main():
    failures = run_all(HERE.parent / "vectors")
    if failures:
        print("\n".join(failures))
        return 1
    print("all golden vectors passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
