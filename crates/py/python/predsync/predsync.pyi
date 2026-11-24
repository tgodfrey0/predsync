"""Type stubs for the native predsync extension module."""

from collections.abc import Iterable, Mapping
from types import ModuleType
from typing import Any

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

class EncodeError(Exception):
    kind: str

class DecodeError(Exception):
    kind: str

class Encoder:
    schema_yaml: str
    def __init__(
        self,
        schema_yaml: str,
        *,
        message: int = 0,
        tick_ns: int = 1_000_000,
        max_resets_per_frame: int | None = None,
    ) -> None: ...
    def encode(
        self, values: Mapping[str, Any] | Iterable[Any], now_ns: int
    ) -> tuple[bytes, dict[str, Any]]: ...

class DecodedFrame:
    message_index: int
    missed: int
    resynced: bool
    @property
    def fields(self) -> list[dict[str, Any]]: ...
    def values(self) -> list[Any]: ...

class Decoder:
    def __init__(
        self, schema_yaml: str, *, message: int = 0, resync_n: int = 3
    ) -> None: ...
    def feed(self, frame: bytes) -> DecodedFrame: ...

class Registry:
    def __init__(self) -> None: ...
    def register_model(self, name: str, callable: object) -> None: ...
    def register_model_checked(
        self,
        name: str,
        callable: object,
        trace: str,
        schema_yaml: str,
        *,
        message: int = 0,
        field: int = 0,
    ) -> None: ...

def message_ids(yaml: str) -> dict[str, int]: ...
def install_generated(package_name: str) -> None: ...
def encoder_with_registry(
    schema_yaml: str,
    *,
    message: int = 0,
    tick_ns: int = 1_000_000,
    max_resets_per_frame: int | None = None,
    registry: Registry | None = None,
) -> Encoder: ...
def decoder_with_registry(
    schema_yaml: str,
    *,
    message: int = 0,
    resync_n: int = 3,
    registry: Registry | None = None,
) -> Decoder: ...

generated: ModuleType
