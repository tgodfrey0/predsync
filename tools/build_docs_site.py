#!/usr/bin/env python3
"""Assemble the generated documentation into ``docs/site``.

The individual documentation tasks build into their own directories. This
script copies the mdBook and rustdoc output into the site, leaving pdoc and
Doxygen output where those tools wrote it, and writes a root redirect page that
sends browsers to the book while keeping direct links as a fallback. Cloudflare
provides the HTTP 301 for the same path. Recent rustdoc versions do not emit a
workspace index for ``cargo doc --workspace``, so this script also writes a
crate index for the Rust reference.
"""

from __future__ import annotations

import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SITE = ROOT / "docs" / "site"
BOOK = ROOT / "docs" / "book" / "book"
RUSTDOC = ROOT / "target" / "doc"

PUBLIC_CRATES = (
    "predsync_core",
    "predsync_schema",
    "predsync_compiler",
    "predsync_ffi",
    "predsync",
)
BOOK_URL = "https://predsync.tgodfrey.com/book/index.html"

CRATE_INDEX = """<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>predsync Rust API</title>
  <style>
    body { font-family: system-ui, sans-serif; margin: 3rem auto; max-width: 48rem; line-height: 1.5; }
    code { background: #eee; padding: 0.1rem 0.3rem; border-radius: 3px; }
  </style>
</head>
<body>
  <h1>predsync Rust API</h1>
  <p>Rustdoc for the library crates. The Python module is documented in
     <code>crates/py</code> and published as the <code>predsync</code> wheel.</p>
  <ul>
{links}
  </ul>
  <p><a href="../../book/index.html">Back to the book</a></p>
</body>
</html>
"""


def rust_crate_index(rustdoc: Path) -> str:
    """Build the crate list, including only crates rustdoc actually emitted."""
    entries = []
    for name in PUBLIC_CRATES:
        if (rustdoc / name / "index.html").is_file():
            entries.append(f'    <li><a href="{name}/index.html"><code>{name}</code></a></li>')
    return CRATE_INDEX.replace("{links}", "\n".join(entries))


INDEX = """<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta http-equiv="refresh" content="0; url=book/index.html">
  <link rel="canonical" href="{book_url}">
  <script>location.replace("book/index.html");</script>
  <title>predsync documentation</title>
  <style>
    body { font-family: system-ui, sans-serif; margin: 3rem auto; max-width: 48rem; line-height: 1.5; }
    a { color: #0645ad; }
    li { margin: 0.4rem 0; }
  </style>
</head>
<body>
  <h1>predsync documentation</h1>
  <p>Start with the <a href="book/index.html">predsync book</a>, or go straight
     to a generated API reference.</p>
  <ul>
    <li><a href="book/index.html">Book and protocol guide</a></li>
    <li><a href="api/rust/index.html">Rust API (rustdoc)</a></li>
    <li><a href="api/python/index.html">Python API (pdoc)</a></li>
    <li><a href="api/c/html/index.html">C API (Doxygen)</a></li>
  </ul>
</body>
</html>
"""


def replace_directory(source: Path, destination: Path) -> None:
    """Copy ``source`` to ``destination``, replacing any previous output."""
    if not source.is_dir():
        raise SystemExit(f"missing documentation output: {source}")
    if destination.exists():
        shutil.rmtree(destination)
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copytree(source, destination)


def main() -> None:
    SITE.mkdir(parents=True, exist_ok=True)
    replace_directory(BOOK, SITE / "book")
    rust_site = SITE / "api" / "rust"
    replace_directory(RUSTDOC, rust_site)
    (rust_site / "index.html").write_text(rust_crate_index(RUSTDOC), encoding="utf-8")
    (SITE / "index.html").write_text(
        INDEX.replace("{book_url}", BOOK_URL), encoding="utf-8"
    )
    for path in (
        SITE / "api" / "python" / "index.html",
        SITE / "api" / "c" / "html" / "index.html",
    ):
        if not path.is_file():
            raise SystemExit(f"missing API documentation output: {path}")
    print(f"assembled {SITE}")


if __name__ == "__main__":
    main()
