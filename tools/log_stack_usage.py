#!/usr/bin/env python3
"""Summarise emitted `.stack_sizes` metadata for the no-alloc core build."""

from __future__ import annotations

import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TARGET = ROOT / "target" / "thumbv7em-none-eabihf" / "debug"
OUTPUT = Path("docs/no_alloc_stack_usage.txt")
HEX_LINE = re.compile(r"^\s*[0-9a-f]+\s+((?:[0-9a-f]{2,}\s*)+)")


def uleb128(data: bytes, index: int) -> tuple[int, int]:
    value = 0
    shift = 0
    while index < len(data):
        byte = data[index]
        index += 1
        value |= (byte & 0x7F) << shift
        if byte < 0x80:
            return value, index
        shift += 7
    raise ValueError("unterminated ULEB128 value")


def stack_sizes(object_file: Path) -> list[int]:
    text = subprocess.check_output(
        ["llvm-objdump", "-s", "-j", ".stack_sizes", str(object_file)],
        text=True,
    )
    sizes: list[int] = []
    for line in text.splitlines():
        match = HEX_LINE.match(line)
        if not match:
            continue
        payload = "".join(match.group(1).split())
        try:
            data = bytes.fromhex(payload)
        except ValueError:
            continue
        index = 0
        while index + 4 <= len(data):
            index += 4  # relocated 32-bit function address
            size, index = uleb128(data, index)
            sizes.append(size)
    return sizes


def stack_symbols(object_file: Path) -> list[str]:
    text = subprocess.check_output(
        ["llvm-readelf", "-r", str(object_file)],
        text=True,
    )
    symbols: list[str] = []
    in_stack_section = False
    for line in text.splitlines():
        if line.startswith("Relocation section '"):
            in_stack_section = ".rel.stack_sizes" in line
        elif in_stack_section and "R_ARM_ABS32" in line:
            symbols.append(line.split()[-1].removeprefix(".text."))
    return symbols


def unique_objects(objects: list[Path]) -> list[Path]:
    """Keep the newest object per codegen unit.

    Re-running the build with a different ``RUSTFLAGS`` set leaves a second
    ``<flags hash>.rcgu.o`` for every codegen unit. Both copies contain the
    same stack metadata, so counting both doubles every reported total.
    """
    by_unit: dict[str, Path] = {}
    for path in objects:
        # predsync_core-<crate hash>.<codegen unit>.<flags hash>.rcgu.o
        unit = path.name.split(".")[1]
        current = by_unit.get(unit)
        if current is None or path.stat().st_mtime > current.stat().st_mtime:
            by_unit[unit] = path
    return sorted(by_unit.values(), key=lambda path: path.stat().st_mtime, reverse=True)


def main() -> None:
    objects = sorted(
        TARGET.rglob("predsync_core*.rcgu.o"),
        key=lambda path: path.stat().st_mtime,
        reverse=True,
    )
    if not objects:
        raise SystemExit(
            "no predsync_core object files found; run `pixi run no-alloc-stack-usage`"
        )
    prefix = objects[0].name.split("-", 1)[1].split(".", 1)[0]
    matching = unique_objects([path for path in objects if f"-{prefix}." in path.name])
    entries: list[tuple[str, int]] = []
    for object_file in matching:
        sizes = stack_sizes(object_file)
        symbols = stack_symbols(object_file)
        if len(symbols) == len(sizes):
            entries.extend(zip(symbols, sizes))
        else:
            entries.extend(("<unknown>", size) for size in sizes)
    sizes = [size for _, size in entries]
    if not sizes:
        raise SystemExit("no .stack_sizes metadata found; check -Z emit-stack-sizes")
    lines = [
        "# No-alloc core stack usage (thumbv7em-none-eabihf)",
        f"# objects: {len(matching)} (predsync_core-{prefix})",
        f"functions_measured: {len(sizes)}",
        f"max_stack_bytes: {max(sizes)}",
        "stack_bytes_histogram:",
    ]
    for value in sorted(set(sizes)):
        lines.append(f"  {value}: {sizes.count(value)}")
    lines.append("largest_functions:")
    for symbol, size in sorted(entries, key=lambda entry: entry[1], reverse=True)[:5]:
        lines.append(f"  {size}: {symbol}")
    OUTPUT.write_text("\n".join(lines) + "\n")
    print("\n".join(lines))


if __name__ == "__main__":
    main()
