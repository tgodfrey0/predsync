//! `build.rs` helper that checks schemas and writes generated Rust wrappers.

use std::{
    env, fmt, fs, io,
    path::{Path, PathBuf},
    string::String,
    vec::Vec,
};

use predsync_schema::SchemaError;

use crate::{
    check::{CheckError, check_sets, yaml_files},
    codegen::{CodegenError, generate_rust_with_options},
    parse_schema,
};

/// A build-script helper for one or more receiver schema sets.
#[derive(Debug, Default)]
pub struct Builder {
    sets: Vec<PathBuf>,
    custom_predictors: std::collections::BTreeMap<String, String>,
}

/// A failure while checking schemas or writing generated code.
#[derive(Debug)]
pub enum BuildError {
    Check(CheckError),
    Parse { path: PathBuf, error: SchemaError },
    Codegen(CodegenError),
    Io(io::Error),
    MissingOutDir,
}

impl Builder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a schema set, either a YAML file or a directory of YAML files.
    pub fn set(mut self, path: impl Into<PathBuf>) -> Self {
        self.sets.push(path.into());
        self
    }

    /// Register a custom predictor implementation path for code generation.
    pub fn custom_predictor(mut self, name: impl Into<String>, path: impl Into<String>) -> Self {
        self.custom_predictors.insert(name.into(), path.into());
        self
    }

    /// Run the same collision checks as `predsync schema_check`.
    pub fn check(&self) -> Result<(), BuildError> {
        check_sets(&self.sets)?;
        Ok(())
    }

    /// Generate `file_name` inside Cargo's `OUT_DIR` and emit rerun directives.
    pub fn generate(&self, file_name: impl AsRef<Path>) -> Result<(), BuildError> {
        let out_dir = env::var_os("OUT_DIR").ok_or(BuildError::MissingOutDir)?;
        for set in &self.sets {
            for file in yaml_files(set)? {
                println!("cargo:rerun-if-changed={}", file.display());
            }
        }
        self.generate_to(Path::new(&out_dir).join(file_name))
    }

    /// Generate one source file at an explicit path.
    pub fn generate_to(&self, output: impl AsRef<Path>) -> Result<(), BuildError> {
        self.check()?;
        let mut sets = self.sets.clone();
        sets.sort();

        let mut source = String::new();
        for set in sets {
            for file in yaml_files(&set)? {
                let text = fs::read_to_string(&file)?;
                let parsed = parse_schema(&text).map_err(|error| BuildError::Parse {
                    path: file.clone(),
                    error,
                })?;
                for message in &parsed.set.messages {
                    for field in &message.fields {
                        if let Some(spec) = &field.predictor {
                            if let predsync_schema::PredictorKind::Custom(name) = &spec.kind {
                                if !self.custom_predictors.contains_key(name) {
                                    return Err(BuildError::Parse {
                                        path: file.clone(),
                                        error: predsync_schema::SchemaError::UnknownPredictorKind(
                                            name.clone(),
                                        ),
                                    });
                                }
                            }
                        }
                    }
                }
                source.push_str(&generate_rust_with_options(
                    &parsed.set,
                    &self.custom_predictors,
                )?);
            }
        }

        let path = output.as_ref();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, source)?;
        Ok(())
    }
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Check(error) => write!(f, "schema check failed: {error}"),
            Self::Parse { path, error } => write!(f, "{}: {error}", path.display()),
            Self::Codegen(error) => write!(f, "code generation failed: {error}"),
            Self::Io(error) => write!(f, "I/O error: {error}"),
            Self::MissingOutDir => {
                write!(f, "OUT_DIR is not set; Builder::generate is for build.rs")
            }
        }
    }
}

impl std::error::Error for BuildError {}

impl From<CheckError> for BuildError {
    fn from(error: CheckError) -> Self {
        Self::Check(error)
    }
}

impl From<CodegenError> for BuildError {
    fn from(error: CodegenError) -> Self {
        Self::Codegen(error)
    }
}

impl From<io::Error> for BuildError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
