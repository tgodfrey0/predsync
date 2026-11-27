"""Self-tests for the Python reference model (M1)."""

import json
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path.insert(0, str(HERE))

import predsync_ref as ref
import run_vectors


class ReferenceTests(unittest.TestCase):
    def test_crc16_check_value_906e(self):
        self.assertEqual(ref.crc16(b"123456789"), 0x906E)

    def test_crc16_empty(self):
        self.assertEqual(ref.crc16(b""), 0x0000)

    def test_fnv1a32_known_vectors(self):
        self.assertEqual(ref.fnv1a32(b""), 0x811C9DC5)
        self.assertEqual(ref.fnv1a32(b"a"), 0xE40C292C)
        self.assertEqual(ref.fnv1a32(b"foobar"), 0xBF9CF968)

    def test_write_bits_read_bits_roundtrip_widths_1_to_64(self):
        for width in range(1, 65):
            value = (1 << width) - 1
            buf = bytearray((width + 14) // 8)
            ref.write_bits(buf, 3, width, value)
            self.assertEqual(ref.read_bits(buf, 3, width), value)

    def test_write_bits_lsb_first_layout(self):
        buf = bytearray(2)
        ref.write_bits(buf, 0, 3, 0b101)
        self.assertEqual(bytes(buf), bytes([0b101, 0]))

    def test_worked_example_2_5(self):
        presence = bytearray(1)
        for index, code in enumerate([ref.Presence.RESET, ref.Presence.INCLUDED, ref.Presence.PREDICTED]):
            ref.write_bits(presence, 2 * index, 2, code)
        frame_prefix = bytes([5, 2, 1]) + bytes(presence)
        self.assertEqual(frame_prefix.hex(), "05020107")

    def test_quantise_half_away_positive_negative(self):
        field = {"name": "x", "type": "f32", "quantise": 1.0}
        self.assertEqual(ref.quantise_q(0.5, field), (1, False))
        self.assertEqual(ref.quantise_q(-0.5, field), (-1, False))
        self.assertEqual(ref.quantise_q(1.5, field), (2, False))
        self.assertEqual(ref.quantise_q(-1.5, field), (-2, False))

    def test_tolerance_abs_only(self):
        tol = {"abs": 1.0}
        self.assertTrue(ref.within_tol(2.0, 1.0, tol))
        self.assertFalse(ref.within_tol(2.0, 0.5, tol))

    def test_tolerance_rel_only(self):
        tol = {"rel": 0.1}
        self.assertTrue(ref.within_tol(10.0, 9.0, tol))
        self.assertFalse(ref.within_tol(10.0, 8.0, tol))

    def test_tolerance_both_all(self):
        tol = {"abs": 1.0, "rel": 0.1, "mode": "all"}
        self.assertTrue(ref.within_tol(10.0, 9.5, tol))
        self.assertFalse(ref.within_tol(10.0, 8.0, tol))

    def test_tolerance_both_any(self):
        tol = {"abs": 0.5, "rel": 0.1, "mode": "any"}
        self.assertTrue(ref.within_tol(10.0, 9.0, tol))
        self.assertFalse(ref.within_tol(10.0, 8.0, tol))

    def test_tolerance_equal_boundary_within(self):
        self.assertTrue(ref.within_tol(1.0, 0.0, {"abs": 1.0}))

    def test_tolerance_zero_truth_exact_match(self):
        self.assertTrue(ref.within_tol(0.0, 0.0, {"rel": 0.5}))

    def test_tolerance_zero_truth_any_difference_fails(self):
        self.assertFalse(ref.within_tol(0.0, 0.1, {"rel": 0.5}))

    def test_predictor_hand_computed_traces(self):
        for path in sorted((ROOT / "tests" / "vectors").glob("predictor_*.json")):
            trace = json.loads(path.read_text())
            pred = ref.make_predictor(
                trace["kind"], trace.get("window", 1), trace.get("alpha")
            )
            for t, x in trace["samples"]:
                pred.update(t, x)
            for query in trace["queries"]:
                got = pred.predict(query["t"])
                self.assertIsNotNone(got, path.name)
                self.assertAlmostEqual(got, query["expect"], places=9, msg=path.name)

    def test_ewma_state_hash_matches_rust(self):
        pred = ref.EwmaPredictor(0.25)
        self.assertEqual(pred.state_hash(), 0x49A8D931C63A2DF8)
        for t, x in [(0, 4.0), (1, 8.0), (2, 12.0)]:
            pred.update(t, x)
        self.assertEqual(pred.state_hash(), 0xC3F80FA99A5AE526)

    def test_state_hash_equal_iff_windows_equal(self):
        left = ref.make_predictor("linear", 3)
        right = ref.make_predictor("linear", 3)
        for t, x in [(0, 0.0), (1, 1.0), (2, 4.0)]:
            left.update(t, x)
            right.update(t, x)
        self.assertEqual(left.state_hash(), right.state_hash())
        right.update(3, 9.0)
        self.assertNotEqual(left.state_hash(), right.state_hash())

    def _presence_codes(self, sync_line, period):
        source = (
            "name: schedule\n"
            "sync:\n"
            f"  {sync_line}: {period}\n"
            "fields:\n"
            "  - name: x\n"
            "    type: f64\n"
            "    predictor: {type: hold_last}\n"
            "    tolerance: {abs: 0.1}\n"
        )
        encoder = ref.Encoder(ref.SchemaSet.from_source(source), 0, ref.EncoderConfig())
        out = bytearray(64)
        codes = []
        for frame in range(4 * period + 2):
            plan = encoder.plan([0.0], frame * 1_000_000)
            codes.append(plan.presence[0])
            encoder.commit(plan, out)
        return codes

    def test_refresh_interval_exactly_k_frames(self):
        codes = self._presence_codes("refresh", 3)
        frames = [i for i, code in enumerate(codes) if code == ref.Presence.REFRESH]
        self.assertEqual(len(frames), 4)
        self.assertEqual([b - a for a, b in zip(frames, frames[1:])], [3, 3, 3])

    def test_reset_interval_exactly_k_r_frames(self):
        codes = self._presence_codes("reset", 4)
        frames = [i for i, code in enumerate(codes) if code == ref.Presence.RESET]
        self.assertEqual(len(frames), 5)
        self.assertEqual([b - a for a, b in zip(frames, frames[1:])], [4, 4, 4, 4])

    def test_all_golden_vectors_pass(self):
        failures = run_vectors.run_all(ROOT / "tests" / "vectors")
        self.assertEqual(failures, [], "\n".join(failures))


if __name__ == "__main__":
    unittest.main()
