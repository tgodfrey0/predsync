#!/usr/bin/env python3
"""Non-destructive packaging checks for the Rust crates and Python wheel.

This tool never uploads anything. It asks Cargo for the exact file list of each
publishable crate, builds a wheel into a temporary directory, and checks that
the public metadata files are present. All other outputs stay under ``target/``
or are removed with the temporary directory.
"""

from __future__ import annotations

import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CRATES = (
    "predsync-schema",
    "predsync-core",
    "predsync-compiler",
    "predsync-ffi",
    "predsync-py",
)
WHEEL_MARKERS = (
    "predsync/py.typed",
    "predsync/predsync.pyi",
    "predsync/__init__.py",
)


def run(command: list[str]) -> str:
    result = subprocess.run(
        command,
        cwd=ROOT,
        check=True,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    return result.stdout


def check_cargo_packages() -> None:
    for name in CRATES:
        listing = run(["cargo", "package", "--list", "--allow-dirty", "-p", name])
        files = set(listing.splitlines())
        required = {"Cargo.toml", "README.md"}
        missing = required - files
        if missing:
            raise SystemExit(f"{name} package is missing {sorted(missing)}")
        print(f"{name}: package list ok ({len(files)} files)")


def check_python_wheel() -> None:
    with tempfile.TemporaryDirectory(prefix="predsync-wheel-") as directory:
        output = Path(directory)
        run(
            [
                "maturin",
                "build",
                "-m",
                "crates/py/Cargo.toml",
                "--out",
                str(output),
            ]
        )
        wheels = sorted(output.glob("*.whl"))
        if len(wheels) != 1:
            raise SystemExit(f"expected one wheel, found {len(wheels)}")
        wheel = wheels[0]
        with zipfile.ZipFile(wheel) as archive:
            names = set(archive.namelist())
        missing = [marker for marker in WHEEL_MARKERS if marker not in names]
        if missing:
            raise SystemExit(f"wheel is missing {missing}")
        print(f"python wheel: {wheel.name} ok ({len(names)} entries)")


def main() -> None:
    if shutil.which("cargo") is None or shutil.which("maturin") is None:
        raise SystemExit("cargo and maturin must be available in the pixi environment")
    for path in ("LICENSE", "README.md", "CHANGELOG.md"):
        if not (ROOT / path).is_file():
            raise SystemExit(f"missing release metadata: {path}")
    check_cargo_packages()
    check_python_wheel()
    print("publishing dry run complete; nothing was uploaded")


if __name__ == "__main__":
    sys.exit(main())
