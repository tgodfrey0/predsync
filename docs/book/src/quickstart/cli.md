# Command line

The `predsync-compiler` crate provides one command, `schema_check`. It parses
receiver schema sets and reports message IDs, field counts and duplicate-ID
problems before deployment.

```sh
cargo run -p predsync-compiler --bin predsync -- \
  schema_check --set examples/schema_sets/alpha --set examples/schema_sets/beta
```

A set path may be a YAML file or a directory of `.yaml` files. The output is a
deterministic table, one row per message per set, sorted by qualified name and
set label. Set labels are path file names, not absolute paths.

## Exit codes

| Code | Meaning |
|---:|---|
| 0 | All sets parsed and all checks passed. |
| 1 | A set was invalid, a message ID collided within a set, or the same qualified name had different IDs across sets. |
| 2 | The command line was malformed. |

The usage line is:

```text
predsync schema_check --set <dir-or-file> [--set <dir-or-file>...]
```

The CLI intentionally has no network access and no side effects. The
`build.rs` helper runs the same checks before emitting generated code.
