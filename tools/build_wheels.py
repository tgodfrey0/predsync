#!/usr/bin/env python3
"""Build the release sdist and manylinux2014 wheels in clean containers."""

from __future__ import annotations

import os
import shutil
import subprocess

from release_common import DIST, ROOT, expected_artifacts

MANIFEST = "crates/py/Cargo.toml"
RUST_VERSION = "1.100.0"
MANYLINUX_IMAGE = {
    "x86_64": "quay.io/pypa/manylinux2014_x86_64",
    "aarch64": "quay.io/pypa/manylinux2014_aarch64",
}
PLATFORM = {
    "x86_64": None,
    "aarch64": "linux/arm64",
}


def docker() -> str:
    path = shutil.which("docker") or shutil.which("podman")
    if path is None:
        raise SystemExit("docker or podman is required to build manylinux2014 wheels")
    return path


def build_in_container(architecture: str) -> None:
    command = [docker(), "run", "--rm"]
    platform = PLATFORM[architecture]
    if platform is not None:
        command.extend(["--platform", platform])
    command.extend(
        [
            "-v",
            f"{ROOT}:/io",
            "-w",
            "/io",
            "-v",
            "predsync-rustup:/cache/rustup",
            "-v",
            "predsync-cargo:/cache/cargo",
            "-v",
            "predsync-pip:/cache/pip",
            "-e",
            "RUSTUP_HOME=/cache/rustup",
            "-e",
            "CARGO_HOME=/cache/cargo",
            "-e",
            "PIP_CACHE_DIR=/cache/pip",
            "-e",
            f"HOST_UID={os.getuid()}",
            "-e",
            f"HOST_GID={os.getgid()}",
            MANYLINUX_IMAGE[architecture],
            "bash",
            "-c",
            f"""
set -euo pipefail
if ! command -v rustc >/dev/null 2>&1 || [[ "$(rustc --version 2>/dev/null || true)" != *" {RUST_VERSION}"* ]]; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain {RUST_VERSION}
fi
export PATH="$CARGO_HOME/bin:$PATH"
rustc --version
/opt/python/cp310-cp310/bin/python -m pip install --cache-dir /cache/pip 'maturin==1.16.0'
/opt/python/cp310-cp310/bin/maturin build -m {MANIFEST} --release --locked --strip --compatibility manylinux2014 --out dist
""",
        ]
    )
    subprocess.run(command, check=True)


def main() -> int:
    if DIST.exists():
        shutil.rmtree(DIST)
    DIST.mkdir(parents=True)

    # The sdist is source-only and can be built on the host.
    subprocess.run(
        ["maturin", "sdist", "-m", MANIFEST, "--out", "dist"],
        cwd=ROOT,
        check=True,
    )

    for architecture in ("x86_64", "aarch64"):
        build_in_container(architecture)

    expected = expected_artifacts()
    for key in ("sdist", "wheel_x86_64", "wheel_aarch64"):
        if not expected[key].is_file():
            raise SystemExit(f"wheel build did not produce {expected[key].name}")
        print(f"built {expected[key].name}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
