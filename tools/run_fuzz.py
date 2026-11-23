#!/usr/bin/env python3
"""Build and run the M14 libFuzzer targets.

The default budget is 60 seconds for all three targets. Set ``FUZZ_SECONDS``
(or pass ``--seconds``) to 1800 for the acceptance run required by M14.
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

TARGETS = ("decoder_feed", "schema_parse", "yaml_to_schema")

# cargo-fuzz normally supplies these. Setting them here keeps the targets
# coverage-guided without requiring an extra CLI tool in the CI image.
SANCOV_FLAGS = (
    "-C passes=sancov-module "
    "-C llvm-args=-sanitizer-coverage-level=4 "
    "-C llvm-args=-sanitizer-coverage-inline-8bit-counters "
    "-C llvm-args=-sanitizer-coverage-pc-table "
    "-C llvm-args=-sanitizer-coverage-trace-compares "
    "-C llvm-args=-simplifycfg-branch-fold-threshold=0 "
    "-C llvm-args=-sanitizer-coverage-stack-depth "
    "-C debug-assertions "
    "-C codegen-units=1 "
    "--cfg fuzzing"
)


def repo_root() -> Path:
    return Path(__file__).resolve().parent.parent


def host_triple() -> str:
    version = subprocess.run(
        ["rustc", "-vV"], check=True, capture_output=True, text=True
    ).stdout
    for line in version.splitlines():
        if line.startswith("host: "):
            return line.removeprefix("host: ").strip()
    raise RuntimeError("could not determine the Rust host triple")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--seconds",
        type=int,
        default=int(os.environ.get("FUZZ_SECONDS", "60")),
        help="total fuzzing budget in seconds (default: 60)",
    )
    parser.add_argument(
        "--target",
        choices=TARGETS,
        action="append",
        help="run only this target (repeatable)",
    )
    args = parser.parse_args()

    if args.seconds <= 0:
        parser.error("--seconds must be positive")
    targets = tuple(args.target) if args.target else TARGETS
    root = repo_root()
    manifest = root / "tests" / "fuzz" / "Cargo.toml"
    target_dir = root / "target" / "fuzz"
    artifact_dir = root / "tests" / "fuzz" / "artifacts"
    artifact_dir.mkdir(parents=True, exist_ok=True)

    triple = host_triple()
    build_env = os.environ.copy()
    build_env["CARGO_TARGET_DIR"] = str(target_dir)
    existing_flags = build_env.get("RUSTFLAGS", "").strip()
    build_env["RUSTFLAGS"] = f"{existing_flags} {SANCOV_FLAGS}".strip()
    build = subprocess.run(
        [
            "cargo",
            "build",
            "--manifest-path",
            str(manifest),
            "--target",
            triple,
            "--release",
            "--bins",
        ],
        cwd=root,
        env=build_env,
    )
    if build.returncode != 0:
        return build.returncode

    suffix = ".exe" if os.name == "nt" else ""
    started = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="predsync-fuzz-") as workspace:
        for remaining_target_index, target in enumerate(targets):
            remaining = args.seconds - int(time.monotonic() - started)
            targets_left = len(targets) - remaining_target_index
            budget = max(1, remaining // targets_left)
            seed_corpus = root / "tests" / "fuzz" / "corpus" / target
            corpus = Path(workspace) / target
            if seed_corpus.is_dir():
                shutil.copytree(seed_corpus, corpus)
            else:
                corpus.mkdir(parents=True)
            binary = target_dir / triple / "release" / f"{target}{suffix}"
            print(f"==> fuzz {target} for {budget}s", flush=True)
            result = subprocess.run(
                [
                    str(binary),
                    f"-max_total_time={budget}",
                    "-timeout=10",
                    f"-artifact_prefix={artifact_dir}/{target}-",
                    "-print_final_stats=1",
                    str(corpus),
                ],
                cwd=root,
            )
            if result.returncode != 0:
                print(
                    f"fuzz target {target} failed with exit code {result.returncode}; "
                    f"artifacts are in {artifact_dir}",
                    file=sys.stderr,
                )
                return result.returncode
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
