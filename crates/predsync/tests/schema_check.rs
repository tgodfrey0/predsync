#![cfg(feature = "compiler")]

use std::{fs, path::PathBuf, process::Command};

use predsync_compiler::{
    check::{CheckError, CheckReport, check_sets, render_table},
    parse_schema,
};
use predsync_core::hash::message_id;

struct TempSets {
    root: PathBuf,
}

impl TempSets {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "predsync-schema-check-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn set(&self, tag: &str, files: &[(&str, String)]) -> PathBuf {
        let dir = self.root.join(tag);
        fs::create_dir_all(&dir).unwrap();
        for (name, contents) in files {
            fs::write(dir.join(name), contents).unwrap();
        }
        dir
    }
}

impl Drop for TempSets {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn message_yaml(name: &str, id: Option<u8>) -> String {
    let mut yaml = format!("name: {name}\n");
    if let Some(id) = id {
        yaml.push_str(&format!("id: {id}\n"));
    }
    yaml.push_str("fields:\n  - name: v\n    type: f64\n");
    yaml
}

fn colliding_names() -> (String, String) {
    let mut by_id: std::collections::HashMap<u8, String> = std::collections::HashMap::new();
    for index in 0..10_000 {
        let name = format!("collision_{index}");
        let id = message_id(&name);
        if let Some(other) = by_id.get(&id) {
            return (other.clone(), name);
        }
        by_id.insert(id, name);
    }
    panic!("no message-ID collision found");
}

fn example_sets() -> Vec<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/schema_sets");
    vec![root.join("alpha"), root.join("beta")]
}

fn check(paths: &[PathBuf]) -> Result<CheckReport, CheckError> {
    check_sets(paths)
}

fn read_golden_pairs() -> Vec<(String, u8)> {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/vectors/message_ids.json");
    let source =
        fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let value: serde_yaml::Value = serde_yaml::from_str(&source).unwrap();
    let mapping = value
        .as_mapping()
        .unwrap_or_else(|| panic!("{} is not a mapping", path.display()));
    mapping
        .iter()
        .map(|(key, value)| {
            let name = key.as_str().unwrap().to_owned();
            let id = value.as_u64().unwrap() as u8;
            (name, id)
        })
        .collect()
}

#[test]
fn known_name_to_id_pairs() {
    let pairs = read_golden_pairs();
    assert!(pairs.len() >= 4, "golden file is missing known pairs");
    for (name, expected) in &pairs {
        assert_eq!(message_id(name), *expected, "golden name {name}");
    }

    let report = check(&example_sets()).unwrap();
    for (name, expected) in &pairs {
        let row = report
            .rows
            .iter()
            .find(|row| row.qualified_name == *name)
            .unwrap_or_else(|| panic!("example report is missing {name}"));
        assert_eq!(row.id, *expected, "report name {name}");
    }
}

#[test]
fn collision_within_set_is_error_naming_both_messages() {
    let (left, right) = colliding_names();
    let temp = TempSets::new("within-set");
    let dir = temp.set(
        "set",
        &[
            ("a.yaml", message_yaml(&left, None)),
            ("b.yaml", message_yaml(&right, None)),
        ],
    );
    let error = check(&[dir]).unwrap_err().to_string();
    assert!(error.contains(&left), "error did not name {left}: {error}");
    assert!(
        error.contains(&right),
        "error did not name {right}: {error}"
    );
}

#[test]
fn collision_across_separate_sets_is_allowed() {
    let (left, right) = colliding_names();
    let temp = TempSets::new("across-sets");
    let alpha = temp.set("alpha", &[("a.yaml", message_yaml(&left, None))]);
    let beta = temp.set("beta", &[("b.yaml", message_yaml(&right, None))]);
    let report = check(&[alpha, beta]).unwrap();
    assert_eq!(report.rows.len(), 2);
    assert_eq!(report.rows[0].id, report.rows[1].id);
    assert_ne!(report.rows[0].qualified_name, report.rows[1].qualified_name);
}

#[test]
fn override_resolves_collision() {
    let (left, right) = colliding_names();
    let original = message_id(&left);
    let override_id = (0..=u8::MAX)
        .find(|candidate| *candidate != original && *candidate != message_id(&right))
        .unwrap();
    let temp = TempSets::new("override-resolves");
    let dir = temp.set(
        "set",
        &[
            ("a.yaml", message_yaml(&left, None)),
            ("b.yaml", message_yaml(&right, Some(override_id))),
        ],
    );
    let report = check(&[dir]).unwrap();
    assert_eq!(report.rows.len(), 2);
    assert_eq!(
        report
            .rows
            .iter()
            .find(|row| row.qualified_name == left)
            .unwrap()
            .id,
        original
    );
    assert_eq!(
        report
            .rows
            .iter()
            .find(|row| row.qualified_name == right)
            .unwrap()
            .id,
        override_id
    );
}

#[test]
fn same_message_same_id_in_all_sets() {
    let temp = TempSets::new("same-message");
    let alpha = temp.set("alpha", &[("pose.yaml", message_yaml("pose", None))]);
    let beta = temp.set("beta", &[("pose.yaml", message_yaml("pose", None))]);
    let report = check(&[alpha, beta]).unwrap();
    assert_eq!(report.rows.len(), 2);
    assert!(report.rows.iter().all(|row| row.qualified_name == "pose"));
    assert!(report.rows.iter().all(|row| row.id == message_id("pose")));
}

#[test]
fn override_must_match_across_sets() {
    let temp = TempSets::new("override-mismatch");
    let alpha = temp.set("alpha", &[("pose.yaml", message_yaml("pose", Some(42)))]);
    let beta = temp.set("beta", &[("pose.yaml", message_yaml("pose", Some(43)))]);
    let error = check(&[alpha, beta]).unwrap_err().to_string();
    assert!(error.contains("pose"), "error did not name pose: {error}");
    assert!(
        error.contains("42") && error.contains("43"),
        "error did not show both IDs: {error}"
    );
}

#[test]
fn output_table_deterministic() {
    let sets = example_sets();
    let report = check(&sets).unwrap();
    let table = render_table(&report);
    assert_eq!(check(&sets).unwrap(), report);

    let output = Command::new(env!("CARGO_BIN_EXE_predsync"))
        .arg("schema_check")
        .arg("--set")
        .arg(&sets[0])
        .arg("--set")
        .arg(&sets[1])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), table);

    let mut reversed = sets.clone();
    reversed.reverse();
    let reversed_output = Command::new(env!("CARGO_BIN_EXE_predsync"))
        .arg("schema_check")
        .args(
            reversed
                .iter()
                .flat_map(|path| ["--set", path.to_str().unwrap()]),
        )
        .output()
        .unwrap();
    assert!(reversed_output.status.success());
    assert_eq!(String::from_utf8(reversed_output.stdout).unwrap(), table);

    let names = report
        .rows
        .iter()
        .map(|row| row.qualified_name.as_str())
        .collect::<Vec<_>>();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted, "table rows must be sorted by qualified name");
}

#[test]
fn example_sets_parse_cleanly() {
    for path in example_sets() {
        assert!(path.is_dir(), "missing example set {}", path.display());
        for entry in fs::read_dir(&path).unwrap() {
            let path = entry.unwrap().path();
            assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("yaml"));
            parse_schema(&fs::read_to_string(&path).unwrap()).unwrap();
        }
    }
}

#[test]
fn cli_returns_one_on_collision() {
    let (left, right) = colliding_names();
    let temp = TempSets::new("cli-collision");
    let dir = temp.set(
        "set",
        &[
            ("a.yaml", message_yaml(&left, None)),
            ("b.yaml", message_yaml(&right, None)),
        ],
    );
    let output = Command::new(env!("CARGO_BIN_EXE_predsync"))
        .arg("schema_check")
        .arg("--set")
        .arg(&dir)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty(), "collision printed a table");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(&left) && stderr.contains(&right),
        "{stderr}"
    );
}

#[test]
fn single_file_set_is_supported() {
    let temp = TempSets::new("single-file");
    let file = temp.root.join("pose.yaml");
    fs::write(&file, message_yaml("pose", None)).unwrap();
    let report = check(&[file]).unwrap();
    assert_eq!(report.rows.len(), 1);
    assert_eq!(report.rows[0].qualified_name, "pose");
}
