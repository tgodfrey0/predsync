"""ROS-independent acceptance tests for the ROS 2 example codec."""

import unittest

from ros2_example.codec import (
    decode,
    encode,
    from_message_data,
    make_decoder,
    make_encoder,
    sample,
    to_message_data,
)


class CodecTests(unittest.TestCase):
    def test_roundtrip_without_ros2(self):
        encoder = make_encoder()
        decoder = make_decoder()
        expected = sample(0)
        for index in range(3):
            frame = encode(encoder, index)
            self.assertIsInstance(frame, bytes)
            self.assertEqual(decode(decoder, frame), sample(index))
        self.assertEqual(expected, sample(0))

    def test_message_payload_helpers(self):
        frame = encode(make_encoder(), 0)
        self.assertEqual(from_message_data(to_message_data(frame)), frame)

    def test_rejected_frame_returns_none(self):
        decoder = make_decoder()
        self.assertIsNone(decode(decoder, b"\x00\x01"))


if __name__ == "__main__":
    unittest.main()
