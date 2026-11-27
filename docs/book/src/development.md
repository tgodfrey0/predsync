# Development and release

The development environment is defined by `pixi.toml` and `pixi.lock`. All
commands below run from the repository root through `pixi run`.

## Everyday tasks

| Task | Purpose |
|---|---|
| `fmt` / `fmt-fix` | Check or apply rustfmt to the workspace, fuzz crate and standalone ROS 2 example. |
| `clippy` | Lint every workspace target and the ROS 2 codec example with `-D warnings`. |
| `test` / `tests` | Run the full Rust workspace test suite. |
| `build` | Build all workspace crates. |
| `docs` | Build the book, API references and site, run doctests and check local links. |
| `schema-check` | Validate schema sets and print the message-ID table. |
| `schema-build` | Generate a Rust wrapper module from schema sets without a `build.rs`. |
| `rust-targets` | Install the pinned embedded std targets into the pixi Rust sysroot. |
| `examples` | Build and run all deterministic example self-tests, including the ROS 2 codec. |
| `examples-ros2-build` | Build the `r2r` nodes; requires a sourced ROS 2 installation. |
| `check` | Every local check, including docs and examples. |
| `ci` | `check` plus the 60-second fuzz stage. |

Specialised tasks cover golden vectors, the Python reference model, C ABI,
Python bindings, embedded cross-builds, QEMU determinism and fuzzing. The
[Testing](testing.md) chapter lists them in the order used by CI.

## CI agent requirements

The Jenkins `bootstrap` stage installs pixi into `~/.pixi/bin` if it is not
already on `PATH`, runs `pixi install`, and calls `pixi run rust-targets`. The
pixi environment provides the pinned Rust toolchain, rustfmt, clippy and the C++
compiler used by libFuzzer; no `rustup` installation is required on the agent.
`rust-targets` downloads the matching Rust 1.100.0 standard libraries for
`thumbv7em-none-eabi` and `thumbv7em-none-eabihf` into the pixi sysroot. Only
`qemu-system-arm` remains optional: the QEMU task falls back to a pinned local
download when the emulator is absent. The README build badge links to the
Jenkins job.

## Documentation build

`pixi run docs` performs these steps:

1. `docs-doctests` compiles and runs public Rust examples.
2. `docs-book` builds the mdBook into `docs/book/book/`.
3. `docs-rust` runs rustdoc with warnings denied into `target/doc/`.
4. `docs-python` uses pdoc on the installed extension into
   `docs/site/api/python/`.
5. `docs-c` runs Doxygen over the generated C header into
   `docs/site/api/c/html/`.
6. `docs-site` copies the book and rustdoc output into `docs/site/` and writes
   the landing page.
7. `docs-links` runs `lychee --offline --include-fragments` over the sources and
   generated site.

All generated documentation is gitignored. Link checking is local: a docs build
never requires network access. External URL checks are deferred to a stage on
the 12-hour timer.

On every push to `main`, the documentation workflow runs `pixi run docs` and
publishes the generated `docs/site/` to <https://predsync.tgodfrey.com/> with
GitHub Pages. Cloudflare redirects the exact root path to
<https://predsync.tgodfrey.com/book/index.html> with a 301. The generated root
page also carries a client-side redirect and direct links to the
[Rust API](https://predsync.tgodfrey.com/api/rust/index.html), the
[Python API](https://predsync.tgodfrey.com/api/python/index.html) and the
[C API](https://predsync.tgodfrey.com/api/c/html/index.html) as a fallback. The
canonical documentation URL remains the book.

The Cloudflare rule is configured outside the generated site. With
`CLOUDFLARE_API_TOKEN` (*Zone > Single Redirect > Edit*) and `CLOUDFLARE_ZONE_ID`
set, run `pixi run docs-cloudflare-redirect` to create or update it. The rule
matches `http.host eq "predsync.tgodfrey.com" and http.request.uri.path eq "/"`,
then redirects to `https://predsync.tgodfrey.com/book/index.html` with status
301 and query strings not preserved. Matching only `/` avoids a loop with the
book and API paths. The equivalent dashboard rule is a *Redirect Rule* with the
same expression and target.

## Release metadata

The root `README.md`, `LICENSE` and `CHANGELOG.md` are the public release
front door. Cargo and Python packaging metadata declare MIT licensing, a short
description and the canonical URLs for the source repository and documentation
site.

## Publishing dry runs

```sh
pixi run publish-dry-run
```

The dry-run tool:

- lists and packages each publishable Cargo crate with `cargo package`;
- builds the Python wheel into a temporary directory with maturin;
- checks that the wheel and crate archives contain the licence and README;
- never uploads anything and never writes outside `target/` or the temporary
  directory.

The Jenkins `publish-dry-run` stage runs on the 12-hour timer, alongside the
long fuzz acceptance and full differential stages. Actual publishing is a
separate manual step.

## Before tagging a release

1. Run `pixi run ci` and confirm the 60-second fuzz stage is clean.
2. Run the timer-only stages if the change affects the wire format or predictors.
3. Run `pixi run docs` and inspect `docs/site/index.html`.
4. Confirm `CHANGELOG.md` names every user-visible change.
5. Confirm generated files are current: `pixi run c-header-check`.
6. Commit the release; do not push until the release is explicitly approved.
