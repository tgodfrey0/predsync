#!/usr/bin/env python3
"""Install the pinned Rust std libraries for the embedded targets into the pixi sysroot.

Pixi's conda-forge `rust` package ships only the host standard library. The
embedded, semihosting and aarch64 wheel builds need `thumbv7em-none-eabi`,
`thumbv7em-none-eabihf` and `aarch64-unknown-linux-gnu`, so this script fetches
the matching component tarballs
from static.rust-lang.org and installs them into the active sysroot. It is
idempotent and caches downloads under `.pixi/rust-targets/`.
"""

from __future__ import annotations

import re
import shutil
import subprocess
import sys
import tarfile
import urllib.request
from pathlib import Path, PurePosixPath

TARGETS = (
    "thumbv7em-none-eabi",
    "thumbv7em-none-eabihf",
    "aarch64-unknown-linux-gnu",
)
ROOT = Path(__file__).resolve().parents[1]
CACHE = ROOT / ".pixi" / "rust-targets"


def run(*args: str) -> str:
    result = subprocess.run(args, check=True, capture_output=True, text=True)
    return result.stdout.strip()


def rustc_version(rustc: str) -> str:
    output = run(rustc, "--version")
    match = re.match(r"^rustc (\S+)", output)
    if match is None:
        raise SystemExit(f"could not parse rustc version from {output!r}")
    return match.group(1)


def installed(sysroot: Path, target: str) -> bool:
    lib = sysroot / "lib" / "rustlib" / target / "lib"
    return lib.is_dir() and any(lib.glob("libcore-*.rlib"))


def download(version: str, target: str) -> Path:
    name = f"rust-std-{version}-{target}.tar.xz"
    archive = CACHE / name
    if archive.is_file():
        return archive
    url = f"https://static.rust-lang.org/dist/{name}"
    print(f"downloading {url}", flush=True)
    CACHE.mkdir(parents=True, exist_ok=True)
    request = urllib.request.Request(url, headers={"User-Agent": "predsync-pixi/1.0"})
    with urllib.request.urlopen(request, timeout=120) as source, archive.open("wb") as sink:
        shutil.copyfileobj(source, sink)
    return archive


def install(version: str, target: str, sysroot: Path) -> None:
    if installed(sysroot, target):
        print(f"{target}: already installed")
        return

    archive = download(version, target)
    extracted = 0
    with tarfile.open(archive, mode="r:xz") as tar:
        for member in tar.getmembers():
            parts = PurePosixPath(member.name).parts
            marker = ("lib", "rustlib", target)
            start = next(
                (index for index in range(len(parts) - 2) if parts[index : index + 3] == marker),
                None,
            )
            if start is None:
                continue
            relative = parts[start:]
            if ".." in relative:
                raise SystemExit(f"unsafe path in {archive}: {member.name}")

            destination = sysroot.joinpath(*relative)
            if member.isdir():
                destination.mkdir(parents=True, exist_ok=True)
            elif member.isfile():
                destination.parent.mkdir(parents=True, exist_ok=True)
                source = tar.extractfile(member)
                if source is None:
                    raise SystemExit(f"could not extract {member.name}")
                with source, destination.open("wb") as sink:
                    shutil.copyfileobj(source, sink)
            else:
                raise SystemExit(f"unsupported tar member in {archive}: {member.name}")
            extracted += 1

    if not installed(sysroot, target):
        raise SystemExit(
            f"{target}: extract completed but libcore was not found in {sysroot}"
        )
    print(f"{target}: installed {extracted} entries into {sysroot}")


def main() -> int:
    rustc = shutil.which("rustc")
    if rustc is None:
        print("rustc not found; run this script through `pixi run`", file=sys.stderr)
        return 1
    version = rustc_version(rustc)
    sysroot = Path(run(rustc, "--print", "sysroot"))
    if not sysroot.is_dir():
        print(f"rustc sysroot does not exist: {sysroot}", file=sys.stderr)
        return 1
    print(f"rustc {version}, sysroot {sysroot}")
    for target in TARGETS:
        install(version, target, sysroot)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
