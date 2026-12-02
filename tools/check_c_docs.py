#!/usr/bin/env python3
"""Fail when Doxygen output omits the public C ABI symbols."""

from __future__ import annotations

import re
from pathlib import Path

from release_common import ROOT

HEADER = ROOT / "crates" / "ffi" / "include" / "predsync.h"
HTML = ROOT / "docs" / "site" / "api" / "c" / "html"
REQUIRED = (
    "predsync_set_from_yaml",
    "predsync_encoder_new",
    "predsync_encode",
    "predsync_decode_feed",
    "predsync_registry_new",
)


def main() -> int:
    if not HTML.is_dir():
        raise SystemExit(f"missing Doxygen output: {HTML}")
    symbols = set(re.findall(r"\b(predsync_[a-z0-9_]+)\s*\(", HEADER.read_text()))
    if len(symbols) < 12:
        raise SystemExit(f"expected at least 12 C functions, found {len(symbols)}")
    rendered = "\n".join(
        path.read_text(encoding="utf-8", errors="replace")
        for path in HTML.rglob("*.html")
    )
    missing = sorted(symbol for symbol in symbols if symbol not in rendered)
    if missing:
        raise SystemExit(f"Doxygen output is missing C symbols: {missing}")
    missing_required = [name for name in REQUIRED if name not in symbols]
    if missing_required:
        raise SystemExit(f"C header is missing expected symbols: {missing_required}")
    print(f"C API docs contain {len(symbols)} public functions")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
