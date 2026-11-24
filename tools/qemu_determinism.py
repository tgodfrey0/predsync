#!/usr/bin/env python3
"""Compare Cortex-M4 semihosting output with the host deterministic hashes."""

from __future__ import annotations

import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FIRMWARE = ROOT / "tests" / "qemu" / "firmware"
FIRMWARE_TARGET = ROOT / "target" / "qemu-firmware"
ELF = (
    FIRMWARE_TARGET
    / "thumbv7em-none-eabi"
    / "debug"
    / "predsync-qemu-firmware"
)
QEMU_CACHE = ROOT / ".pixi" / "qemu-ubuntu-22.04-x86_64"
KEYS = ("FRAMES", "ENCODER_STATE", "DECODER_STATE")
# Pinned Ubuntu 22.04 debs covering qemu-system-arm's full shared-library
# closure. The loader stops at the first missing library, so vendoring only one
# or two would fail again on the next missing soname.
BUNDLED_PACKAGES = (
    (
        "qemu-system-arm_6.2+dfsg-2ubuntu6.32_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/q/qemu/"
        "qemu-system-arm_6.2+dfsg-2ubuntu6.32_amd64.deb",
    ),
    (
        "libfdt1_1.6.1-1_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/d/device-tree-compiler/"
        "libfdt1_1.6.1-1_amd64.deb",
    ),
    (
        "libjpeg-turbo8_2.1.5-2ubuntu2_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/libj/libjpeg-turbo/"
        "libjpeg-turbo8_2.1.5-2ubuntu2_amd64.deb",
    ),
    (
        "libsasl2-2_2.1.27+dfsg-2ubuntu0.1_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/c/cyrus-sasl2/"
        "libsasl2-2_2.1.27%2Bdfsg-2ubuntu0.1_amd64.deb",
    ),
    (
        "libaio1_0.3.112-13build1_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/liba/libaio/"
        "libaio1_0.3.112-13build1_amd64.deb",
    ),
    (
        "libfuse3-3_3.10.5-1build1_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/f/fuse3/"
        "libfuse3-3_3.10.5-1build1_amd64.deb",
    ),
    (
        "libibverbs1_39.0-1_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/r/rdma-core/"
        "libibverbs1_39.0-1_amd64.deb",
    ),
    (
        "libpmem1_1.11.1-3build1_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/p/pmdk/"
        "libpmem1_1.11.1-3build1_amd64.deb",
    ),
    (
        "librdmacm1_39.0-1_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/r/rdma-core/"
        "librdmacm1_39.0-1_amd64.deb",
    ),
    (
        "libslirp0_4.6.1-1ubuntu0.2_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/libs/libslirp/"
        "libslirp0_4.6.1-1ubuntu0.2_amd64.deb",
    ),
    (
        "liburing2_2.1-2build1_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/libu/liburing/"
        "liburing2_2.1-2build1_amd64.deb",
    ),
    (
        "libnl-3-200_3.5.0-0.1_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/libn/libnl3/"
        "libnl-3-200_3.5.0-0.1_amd64.deb",
    ),
    (
        "libnl-route-3-200_3.5.0-0.1_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/libn/libnl3/"
        "libnl-route-3-200_3.5.0-0.1_amd64.deb",
    ),
    (
        "libdaxctl1_72.1-1_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/n/ndctl/"
        "libdaxctl1_72.1-1_amd64.deb",
    ),
    (
        "libndctl6_72.1-1_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/n/ndctl/"
        "libndctl6_72.1-1_amd64.deb",
    ),
    (
        "libkmod2_29-1ubuntu1.1_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/k/kmod/"
        "libkmod2_29-1ubuntu1.1_amd64.deb",
    ),
)


def run(command: list[str], cwd: Path, env: dict[str, str]) -> str:
    print(f"+ {' '.join(command)}", flush=True)
    result = subprocess.run(
        command,
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        timeout=300,
    )
    if result.returncode != 0:
        sys.stdout.write(result.stdout)
        sys.stderr.write(result.stderr)
        raise SystemExit(f"command failed with status {result.returncode}")
    if result.stderr.strip():
        sys.stderr.write(result.stderr)
    return result.stdout


def parse_hashes(output: str, prefix: str) -> dict[str, str]:
    hashes: dict[str, str] = {}
    pattern = re.compile(rf"^{prefix}_([A-Z_]+) ([0-9a-f]{{16}})$")
    for line in output.splitlines():
        match = pattern.match(line.strip())
        if match:
            hashes[match.group(1)] = match.group(2)
    missing = [key for key in KEYS if key not in hashes]
    if missing:
        raise SystemExit(f"missing {prefix} hash lines: {', '.join(missing)}")
    return hashes


def download(url: str, target: Path) -> None:
    if target.exists():
        return
    print(f"downloading {url}", flush=True)
    target.parent.mkdir(parents=True, exist_ok=True)
    request = urllib.request.Request(
        url, headers={"User-Agent": "predsync-qemu-determinism/1.0"}
    )
    with urllib.request.urlopen(request, timeout=60) as source, target.open("wb") as sink:
        shutil.copyfileobj(source, sink)


def extract_deb(deb: Path, cache: Path, scratch: Path) -> None:
    work = scratch / deb.stem
    work.mkdir()
    run(["ar", "x", str(deb)], work, os.environ.copy())
    archives = list(work.glob("data.tar.*"))
    if len(archives) != 1:
        raise SystemExit(f"expected one data archive in {deb.name}, found {archives}")
    archive = archives[0]
    if archive.name.endswith(".zst"):
        options = ["-x", "--zstd"]
    elif archive.name.endswith(".xz"):
        options = ["-xJ"]
    elif archive.name.endswith(".gz"):
        options = ["-xz"]
    else:
        raise SystemExit(f"unsupported Debian data archive {archive.name}")
    run(["tar", *options, "-f", str(archive), "-C", str(cache)], work, os.environ.copy())


def bundled_qemu(env: dict[str, str]) -> tuple[str, dict[str, str]]:
    """Provide a pinned QEMU for Linux x86_64 hosts without a system package."""
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        raise SystemExit(
            "qemu-system-arm not found; install it in the CI image or set "
            "QEMU_SYSTEM_ARM to its absolute path"
        )

    cache = QEMU_CACHE
    qemu = cache / "usr" / "bin" / "qemu-system-arm"
    marker = cache / ".complete"
    # The marker records the exact package list. An older bundle in a reused
    # CI workspace must be refreshed when the pinned dependency set changes.
    manifest = "format=1\n" + "".join(f"{name}\n" for name, _ in BUNDLED_PACKAGES)
    complete = (
        marker.is_file()
        and qemu.is_file()
        and marker.read_text(encoding="utf-8") == manifest
    )
    if not complete:
        cache.mkdir(parents=True, exist_ok=True)
        downloads = cache / "downloads"
        for name, url in BUNDLED_PACKAGES:
            download(url, downloads / name)
        with tempfile.TemporaryDirectory(dir=cache) as scratch:
            for name, _ in BUNDLED_PACKAGES:
                extract_deb(downloads / name, cache, Path(scratch))
        marker.write_text(manifest, encoding="utf-8")

    # Some jammy debs install under /lib and others under /usr/lib.
    libdirs = [
        cache / "usr" / "lib" / "x86_64-linux-gnu",
        cache / "lib" / "x86_64-linux-gnu",
    ]
    paths = [str(path) for path in libdirs if path.is_dir()]
    previous = env.get("LD_LIBRARY_PATH")
    if previous:
        paths.append(previous)
    env["LD_LIBRARY_PATH"] = os.pathsep.join(paths)

    ldd = shutil.which("ldd")
    if ldd is not None:
        result = subprocess.run(
            [ldd, str(qemu)], env=env, capture_output=True, text=True
        )
        unresolved = sorted(
            {
                line.split("=>", 1)[0].strip()
                for line in result.stdout.splitlines()
                if "not found" in line
            }
        )
        if unresolved:
            raise SystemExit(
                "qemu bundle is missing shared libraries: " + ", ".join(unresolved)
            )
    return str(qemu), env


def main() -> int:
    env = os.environ.copy()
    env.setdefault("CARGO_TARGET_DIR", str(FIRMWARE_TARGET))

    host_output = run(
        [
            "cargo",
            "test",
            "-p",
            "predsync-testkit",
            "--test",
            "qemu_determinism",
            "qemu_host_hash_matches_expected",
            "--",
            "--exact",
            "--nocapture",
        ],
        ROOT,
        env,
    )
    host = parse_hashes(host_output, "HOST")

    run(
        ["cargo", "build", "--target", "thumbv7em-none-eabi"],
        FIRMWARE,
        env,
    )
    if not ELF.exists():
        raise SystemExit(f"firmware ELF not found at {ELF}")

    qemu = env.get("QEMU_SYSTEM_ARM") or shutil.which("qemu-system-arm")
    if qemu is None:
        print("qemu-system-arm not on PATH; using pinned local bundle", flush=True)
        qemu, env = bundled_qemu(env)

    qemu_output = run(
        [
            qemu,
            "-M",
            "mps2-an386",
            "-cpu",
            "cortex-m4",
            "-nographic",
            "-monitor",
            "none",
            "-serial",
            "none",
            "-semihosting-config",
            "enable=on,target=native",
            "-kernel",
            str(ELF),
        ],
        ROOT,
        env,
    )
    target = parse_hashes(qemu_output, "QEMU")

    for key in KEYS:
        if host[key] != target[key]:
            raise SystemExit(
                f"{key} mismatch: host {host[key]}, cortex-m4 {target[key]}"
            )
        print(f"{key}: host={host[key]} cortex-m4={target[key]}")

    print("QEMU Cortex-M4 determinism stage passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
