#!/usr/bin/env python3
"""Publish unpublished predsync crates in dependency order, idempotently."""

from __future__ import annotations

import os
import subprocess
import sys
import time
import urllib.error
import urllib.request

from release_common import CRATES, CRATE_DEPENDENCIES, ROOT, workspace_version

API = "https://crates.io/api/v1/crates"
TIMEOUT_SECONDS = 600
POLL_SECONDS = 5


def crate_exists(name: str, version: str) -> bool:
    url = f"{API}/{name}/{version}"
    request = urllib.request.Request(
        url,
        headers={"User-Agent": "predsync-release/1.0", "Accept": "application/json"},
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return response.status == 200
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return False
        raise SystemExit(f"crates.io lookup failed for {name} {version}: {error}")


def wait_for_crate(name: str, version: str) -> None:
    deadline = time.monotonic() + TIMEOUT_SECONDS
    while True:
        if crate_exists(name, version):
            print(f"crates.io: {name} {version} is indexed")
            return
        if time.monotonic() >= deadline:
            raise SystemExit(f"timed out waiting for {name} {version} to be indexed")
        print(f"waiting for {name} {version} to appear on crates.io")
        time.sleep(POLL_SECONDS)


def main() -> int:
    version = workspace_version()
    if not os.environ.get("CARGO_REGISTRY_TOKEN"):
        raise SystemExit("CARGO_REGISTRY_TOKEN is not set")
    for name in CRATES:
        dependencies = CRATE_DEPENDENCIES[name]
        for dependency in dependencies:
            if dependency not in CRATES:
                raise SystemExit(f"unknown workspace dependency {dependency}")
            wait_for_crate(dependency, version)
        if crate_exists(name, version):
            print(f"crates.io: {name} {version} already published; skipping")
            continue
        print(f"publishing {name} {version}")
        subprocess.run(
            ["cargo", "publish", "--locked", "-p", name],
            cwd=ROOT,
            check=True,
        )
        wait_for_crate(name, version)
    print("crates.io publish step complete")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
