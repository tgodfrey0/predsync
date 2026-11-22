//! Command-line entry point for predsync compiler tools.

use std::{env, ffi::OsString, path::PathBuf, process::ExitCode, vec::Vec};

use predsync_compiler::check::{check_sets, render_table};

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let Some(command) = args.first().and_then(|arg| arg.to_str()) else {
        return usage("missing command");
    };
    if command != "schema_check" {
        return usage(&format!("unknown command {command}"));
    }

    let mut sets = Vec::new();
    let mut index = 1;
    while index < args.len() {
        let Some(argument) = args[index].to_str() else {
            return usage("--set path must be UTF-8");
        };
        if argument != "--set" {
            return usage(&format!("unknown argument {argument}"));
        }
        index += 1;
        let Some(path) = args.get(index) else {
            return usage("--set requires a path");
        };
        sets.push(PathBuf::from(path));
        index += 1;
    }
    if sets.is_empty() {
        return usage("schema_check needs at least one --set");
    }

    match check_sets(&sets) {
        Ok(report) => {
            print!("{}", render_table(&report));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn usage(message: &str) -> ExitCode {
    eprintln!("{message}");
    eprintln!("usage: predsync schema_check --set <dir-or-file> [--set <dir-or-file>...]");
    ExitCode::from(2)
}
