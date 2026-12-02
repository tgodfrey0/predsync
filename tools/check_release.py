#!/usr/bin/env python3
"""Verify that a checkout is an exact, clean release tag and its artefacts match."""

from __future__ import annotations

import argparse
import re
import subprocess
import tarfile
import zipfile
from pathlib import Path

from release_common import ROOT, expected_artifacts, pep440_version, workspace_version

WHEEL_MARKERS = (
    "predsync/py.typed",
    "predsync/predsync.pyi",
    "predsync/__init__.py",
)
SDIST_SUFFIXES = (
    "pyproject.toml",
    "Cargo.toml",
    "crates/py/Cargo.toml",
    "crates/py/src/lib.rs",
    "crates/py/src/telemetry.yaml",
    "crates/core/src/lib.rs",
    "crates/schema/src/lib.rs",
    "crates/compiler/src/lib.rs",
)
C_ARCHIVE_SUFFIXES = (
    "include/predsync.h",
    "lib/libpredsync.a",
    "lib/libpredsync.so",
    "LICENSE",
)


def git(*args: str, check: bool = True) -> str:
    result = subprocess.run(
        ["git", *args],
        cwd=ROOT,
        check=check,
        capture_output=True,
        text=True,
    )
    return result.stdout.strip()


def check_tag(requested: str | None) -> str:
    exact = git("describe", "--exact-match", "--tags", "HEAD", check=False)
    if not exact:
        raise SystemExit("HEAD is not exactly at a git tag")
    tag = requested or exact
    if tag != exact:
        raise SystemExit(f"TAG_NAME {tag!r} does not match checkout tag {exact!r}")
    version = workspace_version()
    expected_tag = f"v{version}"
    if tag != expected_tag:
        raise SystemExit(f"tag {tag!r} does not match workspace version {version!r}")
    status = git("status", "--porcelain", "--untracked-files=all")
    if status:
        raise SystemExit(f"working tree is not clean:\n{status}")
    heading = re.compile(
        rf"^## \[{re.escape(version)}\] - \d{{4}}-\d{{2}}-\d{{2}}\s*$",
        re.MULTILINE,
    )
    changelog = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
    if heading.search(changelog) is None:
        raise SystemExit(f"CHANGELOG.md has no heading for {version}")
    print(f"release tag {tag}, version {version}, changelog heading ok")
    return version


def require_suffixes(names: list[str], suffixes: tuple[str, ...], label: str) -> None:
    missing = [
        suffix
        for suffix in suffixes
        if not any(name == suffix or name.endswith(f"/{suffix}") for name in names)
    ]
    if missing:
        raise SystemExit(f"{label} is missing {missing}")


def check_artifacts() -> None:
    version = workspace_version()
    python_version = pep440_version(version)
    expected = expected_artifacts(version)
    actual = {path.name for path in expected["sdist"].parent.glob("*") if path.is_file()}
    wanted = {path.name for path in expected.values()}
    missing = sorted(wanted - actual)
    extra = sorted(actual - wanted)
    if missing or extra:
        raise SystemExit(
            f"dist/ artefact mismatch: missing={missing}, unexpected={extra}"
        )

    for key in ("wheel_x86_64", "wheel_aarch64"):
        path = expected[key]
        with zipfile.ZipFile(path) as archive:
            names = set(archive.namelist())
            missing = [marker for marker in WHEEL_MARKERS if marker not in names]
            if missing:
                raise SystemExit(f"{path.name} is missing {missing}")
            metadata_name = f"predsync-{python_version}.dist-info/METADATA"
            if metadata_name not in names:
                raise SystemExit(f"{path.name} is missing {metadata_name}")
            metadata = archive.read(metadata_name).decode("utf-8", errors="replace")
            if not re.search(rf"^Version: {re.escape(python_version)}\s*$", metadata, re.M):
                raise SystemExit(f"{path.name} has the wrong PEP 440 version")
            print(f"{path.name}: markers and metadata ok")

    with tarfile.open(expected["sdist"], "r:gz") as archive:
        require_suffixes(archive.getnames(), SDIST_SUFFIXES, expected["sdist"].name)
    print(f"{expected['sdist'].name}: workspace sources ok")

    with tarfile.open(expected["c_archive"], "r:gz") as archive:
        require_suffixes(
            archive.getnames(), C_ARCHIVE_SUFFIXES, expected["c_archive"].name
        )
    print(f"{expected['c_archive'].name}: header and libraries ok")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", help="expected tag; defaults to the exact checkout tag")
    parser.add_argument(
        "--artifacts",
        action="store_true",
        help="also validate the built sdist, wheels and C archive",
    )
    args = parser.parse_args()
    check_tag(args.tag)
    if args.artifacts:
        check_artifacts()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
