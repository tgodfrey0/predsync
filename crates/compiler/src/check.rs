//! Receiver schema-set collision checks and deterministic table output.

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fmt, fs,
    path::{Path, PathBuf},
    string::String,
    vec::Vec,
};

/// One row of the printed message-ID table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRow {
    pub qualified_name: String,
    pub id: u8,
    pub sets: Vec<String>,
}

/// The full deterministic report for all checked sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    pub rows: Vec<CheckRow>,
}

/// A collision, parse failure or cross-set ID disagreement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    Io(String),
    Parse {
        path: PathBuf,
        error: String,
    },
    Collision {
        set: String,
        id: u8,
        left: String,
        right: String,
    },
    DuplicateMessage {
        set: String,
        name: String,
    },
    InconsistentId {
        name: String,
        first: u8,
        first_set: String,
        second: u8,
        second_set: String,
    },
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "I/O error: {message}"),
            Self::Parse { path, error } => {
                write!(f, "{}: {error}", path.display())
            }
            Self::Collision {
                set,
                id,
                left,
                right,
            } => write!(
                f,
                "set {set}: message ID {id} is used by both {left} and {right}"
            ),
            Self::DuplicateMessage { set, name } => {
                write!(f, "set {set}: message {name} is defined more than once")
            }
            Self::InconsistentId {
                name,
                first,
                first_set,
                second,
                second_set,
            } => write!(
                f,
                "message {name} has ID {first} in set {first_set} but ID {second} in set {second_set}"
            ),
        }
    }
}

impl std::error::Error for CheckError {}

/// Parse every `--set` path and validate IDs within and across sets.
pub fn check_sets(paths: &[PathBuf]) -> Result<CheckReport, CheckError> {
    let mut by_name: BTreeMap<String, (u8, BTreeSet<String>)> = BTreeMap::new();

    for set_path in paths {
        let label = set_label(set_path);
        let mut ids: BTreeMap<u8, String> = BTreeMap::new();
        for file in yaml_files(set_path)? {
            let source = fs::read_to_string(&file)
                .map_err(|error| CheckError::Io(format!("{}: {error}", file.display())))?;
            let parsed = crate::parse_schema(&source).map_err(|error| CheckError::Parse {
                path: file.clone(),
                error: error.to_string(),
            })?;
            for message in parsed.set.messages {
                let name = message.qualified_name();
                match ids.entry(message.id) {
                    Entry::Occupied(entry) => {
                        let other = entry.get();
                        return Err(if other == &name {
                            CheckError::DuplicateMessage { set: label, name }
                        } else {
                            CheckError::Collision {
                                set: label,
                                id: message.id,
                                left: other.clone(),
                                right: name,
                            }
                        });
                    }
                    Entry::Vacant(entry) => {
                        entry.insert(name.clone());
                    }
                }

                match by_name.entry(name.clone()) {
                    Entry::Occupied(mut entry) => {
                        let (id, sets) = entry.get_mut();
                        if *id != message.id {
                            return Err(CheckError::InconsistentId {
                                name: name.clone(),
                                first: *id,
                                first_set: sets.iter().next().cloned().unwrap_or_default(),
                                second: message.id,
                                second_set: label,
                            });
                        }
                        sets.insert(label.clone());
                    }
                    Entry::Vacant(entry) => {
                        let mut sets = BTreeSet::new();
                        sets.insert(label.clone());
                        entry.insert((message.id, sets));
                    }
                }
            }
        }
    }

    let mut rows = Vec::new();
    for (qualified_name, (id, sets)) in by_name {
        for set in sets {
            rows.push(CheckRow {
                qualified_name: qualified_name.clone(),
                id,
                sets: vec![set],
            });
        }
    }
    Ok(CheckReport { rows })
}

/// Render a report as a stable, line-oriented table.
pub fn render_table(report: &CheckReport) -> String {
    let mut out = String::from("name,id,sets\n");
    for row in &report.rows {
        out.push_str(&row.qualified_name);
        out.push(',');
        out.push_str(&row.id.to_string());
        out.push(',');
        out.push_str(&row.sets.join(";"));
        out.push('\n');
    }
    out
}

fn set_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

pub(crate) fn yaml_files(path: &Path) -> Result<Vec<PathBuf>, CheckError> {
    if path.is_file() {
        return Ok(vec![path.to_owned()]);
    }
    if !path.is_dir() {
        return Err(CheckError::Io(format!(
            "not a file or directory: {}",
            path.display()
        )));
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(path)
        .map_err(|error| CheckError::Io(format!("{}: {error}", path.display())))?
    {
        let entry =
            entry.map_err(|error| CheckError::Io(format!("{}: {error}", path.display())))?;
        let file = entry.path();
        if !file.is_file() {
            continue;
        }
        let is_yaml = matches!(
            file.extension().and_then(|ext| ext.to_str()),
            Some("yaml" | "yml")
        );
        if is_yaml {
            files.push(file);
        }
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::{CheckError, render_table, set_label};
    use std::path::Path;

    #[test]
    fn set_label_uses_file_name() {
        assert_eq!(set_label(Path::new("/tmp/alpha")), "alpha");
        assert_eq!(set_label(Path::new("pose.yaml")), "pose.yaml");
    }

    #[test]
    fn collision_error_names_both_messages() {
        let error = CheckError::Collision {
            set: "alpha".into(),
            id: 7,
            left: "left".into(),
            right: "right".into(),
        };
        let text = error.to_string();
        assert!(text.contains("left") && text.contains("right") && text.contains('7'));
    }

    #[test]
    fn empty_table_has_header() {
        let table = render_table(&super::CheckReport { rows: Vec::new() });
        assert_eq!(table, "name,id,sets\n");
    }
}
