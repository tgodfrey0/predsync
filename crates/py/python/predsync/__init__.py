"""Python bindings for the predsync deterministic state-sync protocol.

The module exposes alloc-backed encoders and decoders, a custom-predictor
registry, typed generated message classes and the shared decode/encode error
types. Use one encoder per sender and one decoder per incoming stream.
"""

from .predsync import *  # noqa: F401,F403
from . import predsync as _native

__all__ = [
    "DecodeError",
    "DecodedFrame",
    "Decoder",
    "EncodeError",
    "Encoder",
    "Registry",
    "decoder_with_registry",
    "encoder_with_registry",
    "generated",
    "install_generated",
    "message_ids",
]

_native.install_generated(__name__)
