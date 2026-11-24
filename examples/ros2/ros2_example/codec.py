"""ROS-independent codec helper for the predsync example nodes."""

from __future__ import annotations

import predsync
from predsync.generated import Telemetry, TelemetryMode

TICK_NS = 1_000_000

SCHEMA_YAML = Telemetry.schema_yaml


def make_encoder() -> predsync.Encoder:
    """Create the encoder used by the example talker."""
    return predsync.Encoder(SCHEMA_YAML, message=0, tick_ns=TICK_NS)


def make_decoder() -> predsync.Decoder:
    """Create the decoder used by the example listener."""
    return predsync.Decoder(SCHEMA_YAML, message=0, resync_n=1)


def sample(index: int) -> Telemetry:
    """Return a deterministic telemetry sample."""
    return Telemetry(
        x=1.25 + index % 3,
        mode=TelemetryMode.Active,
        label="nominal",
        samples=[7, 8, 9],
    )


def encode(encoder: predsync.Encoder, index: int) -> bytes:
    """Encode one sample at a fixed tick interval."""
    frame, _info = encoder.encode(sample(index).to_values(), index * TICK_NS)
    return frame


def decode(decoder: predsync.Decoder, payload: bytes) -> Telemetry | None:
    """Decode one frame, returning ``None`` for a rejected frame."""
    try:
        decoded = decoder.feed(payload)
    except predsync.DecodeError:
        return None
    return Telemetry.from_values(decoded.values())


def to_message_data(frame: bytes) -> list[int]:
    """Convert a frame to the ``data`` field of ``UInt8MultiArray``."""
    return list(frame)


def from_message_data(data: list[int]) -> bytes:
    """Convert a ``UInt8MultiArray`` payload back to one frame."""
    return bytes(data)
