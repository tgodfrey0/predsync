#!/usr/bin/env python3
"""Shared metadata helpers for the tag-driven release tools."""

from __future__ import annotations

import re
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / "dist"

# Dependency order matters for crates.io: each crate must be indexed before a
# crate that pins it exactly.
CRATES = (
    "predsync-schema",
    "predsync-core",
    "predsync-compiler",
    "predsync",
)
CRATE_DEPENDENCIES = {
    "predsync-schema": (),
    "predsync-core": ("predsync-schema",),
    "predsync-compiler": ("predsync-core", "predsync-schema"),
    "predsync": ("predsync-core", "predsync-schema", "predsync-compiler"),
}


def workspace_version() -> str:
    """Return the single version source in the virtual workspace manifest."""
    manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    version = manifest["workspace"]["package"]["version"]
    if not isinstance(version, str):
        raise SystemExit("workspace.package.version is not a string")
    return version


def pep440_version(version: str | None = None) -> str:
    """Convert Cargo semver prereleases to the form used in wheel filenames."""
    version = version or workspace_version()
    core, separator, tail = version.partition("-")
    if not separator:
        return version
    prerelease, plus, build = tail.partition("+")
    match = re.fullmatch(
        r"(?P<label>alpha|beta|rc|pre|dev)[.\-]?(?P<number>\d+)", prerelease
    )
    if match is None:
        raise SystemExit(f"cannot normalise Cargo prerelease {version!r} to PEP 440")
    labels = {"alpha": "a", "beta": "b", "pre": "rc", "rc": "rc", "dev": "dev"}
    label = labels[match.group("label")]
    suffix = f"+{build}" if plus else ""
    return f"{core}{label}{match.group('number')}{suffix}"


def expected_artifacts(version: str | None = None) -> dict[str, Path]:
    """Return the exact release artefact set expected in ``dist/``."""
    cargo_version = version or workspace_version()
    python_version = pep440_version(cargo_version)
    return {
        "sdist": DIST / f"predsync-{python_version}.tar.gz",
        "wheel_x86_64": DIST
        / f"predsync-{python_version}-cp310-abi3-manylinux2014_x86_64.manylinux_2_17_x86_64.whl",
        "wheel_aarch64": DIST
        / f"predsync-{python_version}-cp310-abi3-manylinux2014_aarch64.manylinux_2_17_aarch64.whl",
        "c_archive": DIST / f"predsync-c-{cargo_version}.tar.gz",
    }
