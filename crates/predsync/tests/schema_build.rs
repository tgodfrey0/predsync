#![cfg(feature = "compiler")]

use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

use predsync_compiler::Builder;

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct TempOut {
    root: PathBuf,
}

impl TempOut {
    fn new() -> Self {
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "predsync-schema-build-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

impl Drop for TempOut {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn example_sets() -> Vec<PathBuf> {
    vec![
        root().join("examples/schema_sets/alpha"),
        root().join("examples/schema_sets/beta"),
    ]
}

fn telemetry_file() -> PathBuf {
    root().join("examples/generated_example/schema/telemetry.yaml")
}

fn predsync() -> Command {
    Command::new(env!("CARGO_BIN_EXE_predsync"))
}

fn set_args(command: &mut Command, sets: &[PathBuf]) {
    for path in sets {
        command.arg("--set").arg(path);
    }
}

#[test]
fn builds_a_single_file_without_build_rs() {
    let temp = TempOut::new();
    let out = temp.path("nested/generated.rs");
    let file = telemetry_file();

    let mut command = predsync();
    command
        .arg("schema_build")
        .arg("--set")
        .arg(&file)
        .arg("--out")
        .arg(&out);
    let status = command.status().unwrap();
    assert!(status.success(), "schema_build failed: {status}");

    let generated = fs::read_to_string(&out).unwrap();
    assert!(generated.contains("pub struct Telemetry"), "{generated}");
    assert!(generated.contains("predsync_core"), "{generated}");

    let expected = temp.path("expected.rs");
    Builder::new().set(&file).generate_to(&expected).unwrap();
    assert_eq!(generated, fs::read_to_string(expected).unwrap());
}

#[test]
fn multiple_sets_are_deterministic_and_alias_works() {
    let temp = TempOut::new();
    let sets = example_sets();
    let first = temp.path("first.rs");
    let second = temp.path("second.rs");
    let hyphenated = temp.path("hyphenated.rs");

    let mut command = predsync();
    command.arg("schema_build");
    set_args(&mut command, &sets);
    command.arg("--out").arg(&first);
    assert!(command.status().unwrap().success());

    let mut command = predsync();
    command.arg("schema_build");
    set_args(
        &mut command,
        &sets.iter().rev().cloned().collect::<Vec<_>>(),
    );
    command.arg("--out").arg(&second);
    assert!(command.status().unwrap().success());

    let mut command = predsync();
    command.arg("schema-build");
    set_args(&mut command, &sets);
    command.arg("--out").arg(&hyphenated);
    assert!(command.status().unwrap().success());

    let first_bytes = fs::read(&first).unwrap();
    assert!(!first_bytes.is_empty());
    assert_eq!(first_bytes, fs::read(second).unwrap());
    assert_eq!(first_bytes, fs::read(hyphenated).unwrap());
}

#[test]
fn missing_arguments_are_usage_errors() {
    let temp = TempOut::new();
    let out = temp.path("out.rs");

    let missing_out = predsync()
        .arg("schema_build")
        .arg("--set")
        .arg(telemetry_file())
        .output()
        .unwrap();
    assert_eq!(missing_out.status.code(), Some(2));
    assert!(!out.exists());

    let missing_set = predsync()
        .arg("schema_build")
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(missing_set.status.code(), Some(2));
    assert!(!out.exists());
}

#[test]
fn invalid_schema_reports_error_without_writing_output() {
    let temp = TempOut::new();
    let schema = temp.path("bad.yaml");
    let out = temp.path("out.rs");
    fs::write(&schema, "name: bad\nfields:\n  - name: v\n    type: nope\n").unwrap();

    let output = predsync()
        .arg("schema_build")
        .arg("--set")
        .arg(&schema)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(!out.exists());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Unknown"), "{stderr}");
}

#[test]
fn help_lists_both_commands() {
    let output = predsync().arg("help").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("schema_check"), "{stdout}");
    assert!(stdout.contains("schema_build"), "{stdout}");
}
