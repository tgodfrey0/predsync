"""Python bindings for the predsync engine."""

from .predsync import *  # noqa: F401,F403
from . import predsync as _native

_native.install_generated(__name__)
