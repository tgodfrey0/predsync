#!/usr/bin/env python3
"""Check documentation links without network access.

Authored Markdown is checked with fragment resolution enabled so broken section
links are caught. Generated HTML is checked for file existence only: rustdoc and
mdBook emit line-range anchors that are not HTML ``id`` fragments, and mdBook's
``404.html`` uses a root-relative ``/`` link resolved with ``--root-dir``.
"""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SITE = ROOT / "docs" / "site"


def lychee(*arguments: str) -> None:
    command = ["lychee", "--offline", "--no-progress", *arguments]
    print(f"+ {' '.join(command)}", flush=True)
    subprocess.run(command, cwd=ROOT, check=True)


def source_documents() -> list[str]:
    paths = [ROOT / "README.md", ROOT / "CHANGELOG.md"]
    paths.extend(sorted((ROOT / "docs" / "book" / "src").rglob("*.md")))
    paths.extend(sorted((ROOT / "examples").rglob("*.md")))
    return [str(path.relative_to(ROOT)) for path in paths if path.is_file()]


def main() -> None:
    lychee("--include-fragments", *source_documents())
    lychee("--root-dir", str(SITE), "docs/site")
    print("all documentation links resolve locally")


if __name__ == "__main__":
    sys.exit(main())
