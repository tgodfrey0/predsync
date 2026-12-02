#!/usr/bin/env python3
"""Upload the expected PyPI artefacts, skipping versions already on PyPI."""

from __future__ import annotations

import os
import subprocess

from release_common import ROOT, expected_artifacts


def main() -> int:
    if not os.environ.get("MATURIN_PYPI_TOKEN"):
        raise SystemExit("MATURIN_PYPI_TOKEN is not set")
    expected = expected_artifacts()
    files = [
        expected["wheel_x86_64"],
        expected["wheel_aarch64"],
        expected["sdist"],
    ]
    missing = [str(path) for path in files if not path.is_file()]
    if missing:
        raise SystemExit(f"missing PyPI artefacts: {missing}")
    subprocess.run(
        [
            "maturin",
            "upload",
            "--skip-existing",
            *(str(path.relative_to(ROOT)) for path in files),
        ],
        cwd=ROOT,
        check=True,
    )
    print("PyPI upload step complete")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
