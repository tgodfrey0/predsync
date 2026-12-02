#!/usr/bin/env python3
"""Package the checked-in C header and release libraries into a tarball."""

from __future__ import annotations

import shutil
import subprocess
import tarfile
from pathlib import Path

from release_common import DIST, ROOT, workspace_version

HEADER = ROOT / "crates" / "ffi" / "include" / "predsync.h"


def run(*args: str) -> None:
    subprocess.run(args, cwd=ROOT, check=True)


def main() -> int:
    if shutil.which("cargo") is None:
        raise SystemExit("cargo must be available in the pixi environment")
    if not HEADER.is_file():
        raise SystemExit(f"missing C header: {HEADER}")
    run("cargo", "build", "-p", "predsync-ffi", "--release", "--locked")

    version = workspace_version()
    release = ROOT / "target" / "release"
    libraries = (release / "libpredsync_ffi.a", release / "libpredsync_ffi.so")
    missing = [str(path) for path in libraries if not path.is_file()]
    if missing:
        raise SystemExit(f"C release build is missing {missing}")

    DIST.mkdir(parents=True, exist_ok=True)
    archive = DIST / f"predsync-c-{version}.tar.gz"
    prefix = f"predsync-c-{version}"
    with tarfile.open(archive, "w:gz") as output:
        for source, suffix in (
            (HEADER, "include/predsync.h"),
            (ROOT / "LICENSE", "LICENSE"),
            (ROOT / "README.md", "README.md"),
        ):
            info = output.gettarinfo(str(source), arcname=f"{prefix}/{suffix}")
            with source.open("rb") as stream:
                output.addfile(info, stream)
        for library in libraries:
            archive_name = library.name.replace("predsync_ffi", "predsync")
            info = output.gettarinfo(
                str(library), arcname=f"{prefix}/lib/{archive_name}"
            )
            with library.open("rb") as stream:
                output.addfile(info, stream)
    print(f"built {archive.name}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
