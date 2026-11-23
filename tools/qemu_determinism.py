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
BUNDLED_PACKAGES = (
    (
        "qemu-system-arm_6.2+dfsg-2ubuntu6.32_amd64.deb",
        "http://archive.ubuntu.com/ubuntu/pool/main/q/qemu/"
        "qemu-system-arm_6.2+dfsg-2ubuntu6.32_amd64.deb",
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
    if marker.exists() and qemu.exists():
        pass
    else:
        cache.mkdir(parents=True, exist_ok=True)
        downloads = cache / "downloads"
        for name, url in BUNDLED_PACKAGES:
            download(url, downloads / name)
        with tempfile.TemporaryDirectory(dir=cache) as scratch:
            for name, _ in BUNDLED_PACKAGES:
                extract_deb(downloads / name, cache, Path(scratch))
        marker.write_text("qemu 6.2.0 Ubuntu 22.04 bundle\n", encoding="utf-8")

    libdir = cache / "usr" / "lib" / "x86_64-linux-gnu"
    previous = env.get("LD_LIBRARY_PATH")
    env["LD_LIBRARY_PATH"] = (
        f"{libdir}{os.pathsep}{previous}" if previous else str(libdir)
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
