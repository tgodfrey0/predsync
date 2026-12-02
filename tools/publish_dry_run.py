#!/usr/bin/env python3
"""Non-destructive packaging checks for the Rust crates and Python artefacts.

This tool never uploads anything. It asks Cargo for the exact file list of each
publishable crate, runs a workspace publish dry run, builds a wheel and an
sdist into temporary directories, and installs the sdist from a clean virtual
environment with no repository present.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path, PurePosixPath

from release_common import CRATES, ROOT, pep440_version, workspace_version

WHEEL_MARKERS = (
    "predsync/py.typed",
    "predsync/predsync.pyi",
    "predsync/__init__.py",
)


def run(command: list[str], *, cwd: Path = ROOT, env: dict[str, str] | None = None) -> str:
    result = subprocess.run(
        command,
        cwd=cwd,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=env,
    )
    if result.returncode:
        if result.stdout:
            print(result.stdout, file=sys.stderr, end="")
        if result.stderr:
            print(result.stderr, file=sys.stderr, end="")
        raise SystemExit(f"command failed ({result.returncode}): {' '.join(command)}")
    return result.stdout


def check_cargo_packages() -> None:
    for name in CRATES:
        listing = run(["cargo", "package", "--list", "--allow-dirty", "-p", name])
        files = set(listing.splitlines())
        required = {"Cargo.toml", "README.md", "LICENSE"}
        missing = required - files
        if missing:
            raise SystemExit(f"{name} package is missing {sorted(missing)}")
        print(f"{name}: package list ok ({len(files)} files)")
    print("cargo publish --workspace --dry-run")
    run(
        [
            "cargo",
            "publish",
            "--workspace",
            "--dry-run",
            "--allow-dirty",
            "--locked",
        ]
    )


def check_wheel(directory: Path) -> None:
    run(
        [
            "maturin",
            "build",
            "-m",
            "crates/py/Cargo.toml",
            "--release",
            "--locked",
            "--out",
            str(directory),
        ]
    )
    wheels = sorted(directory.glob("*.whl"))
    if len(wheels) != 1:
        raise SystemExit(f"expected one wheel, found {len(wheels)}")
    wheel = wheels[0]
    python_version = pep440_version()
    if not wheel.name.startswith(f"predsync-{python_version}-"):
        raise SystemExit(f"wheel filename has the wrong version: {wheel.name}")
    with zipfile.ZipFile(wheel) as archive:
        names = set(archive.namelist())
    missing = [marker for marker in WHEEL_MARKERS if marker not in names]
    if missing:
        raise SystemExit(f"wheel is missing {missing}")
    print(f"python wheel: {wheel.name} ok ({len(names)} entries)")


def safe_extract(archive: tarfile.TarFile, destination: Path) -> None:
    for member in archive.getmembers():
        parts = PurePosixPath(member.name).parts
        if ".." in parts or PurePosixPath(member.name).is_absolute():
            raise SystemExit(f"unsafe path in sdist: {member.name}")
    archive.extractall(destination)


def check_sdist(directory: Path) -> None:
    output = directory / "sdist"
    output.mkdir()
    example_schema = ROOT / "examples/generated_example/schema/telemetry.yaml"
    python_schema = ROOT / "crates/py/src/telemetry.yaml"
    if example_schema.read_bytes() != python_schema.read_bytes():
        raise SystemExit("Python sdist telemetry schema is out of sync with the example")
    run(["maturin", "sdist", "-m", "crates/py/Cargo.toml", "--out", str(output)])
    sdists = sorted(output.glob("*.tar.gz"))
    if len(sdists) != 1:
        raise SystemExit(f"expected one sdist, found {len(sdists)}")
    sdist = sdists[0]
    python_version = pep440_version()
    if sdist.name != f"predsync-{python_version}.tar.gz":
        raise SystemExit(f"sdist filename has the wrong version: {sdist.name}")
    with tarfile.open(sdist, "r:gz") as archive:
        names = archive.getnames()
        for suffix in (
            "pyproject.toml",
            "Cargo.toml",
            "crates/py/src/lib.rs",
            "crates/py/src/telemetry.yaml",
        ):
            if not any(name.endswith(f"/{suffix}") or name == suffix for name in names):
                raise SystemExit(f"sdist is missing {suffix}")

    source = directory / "source"
    source.mkdir()
    with tarfile.open(sdist, "r:gz") as archive:
        safe_extract(archive, source)

    venv = directory / "venv"
    run([sys.executable, "-m", "venv", "--system-site-packages", str(venv)])
    env = os.environ.copy()
    env["PIP_NO_INDEX"] = "1"
    env["PIP_DISABLE_PIP_VERSION_CHECK"] = "1"
    pip = venv / "bin" / "pip"
    run([str(pip), "install", "--no-build-isolation", str(sdist)], cwd=directory, env=env)
    installed = venv / "bin" / "python"
    check = "import predsync; assert hasattr(predsync, 'Encoder')"
    run([str(installed), "-c", check], cwd=directory, env=env)
    print(f"python sdist: {sdist.name} installed in a clean virtualenv")


def main() -> int:
    if shutil.which("cargo") is None or shutil.which("maturin") is None:
        raise SystemExit("cargo and maturin must be available in the pixi environment")
    for path in ("LICENSE", "README.md", "CHANGELOG.md"):
        if not (ROOT / path).is_file():
            raise SystemExit(f"missing release metadata: {path}")
    workspace_version()
    check_cargo_packages()
    with tempfile.TemporaryDirectory(prefix="predsync-packages-") as directory:
        root = Path(directory)
        wheel_dir = root / "wheel"
        wheel_dir.mkdir()
        check_wheel(wheel_dir)
        check_sdist(root)
    print("publishing dry run complete; nothing was uploaded")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
