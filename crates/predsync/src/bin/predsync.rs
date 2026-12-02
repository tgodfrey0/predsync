//! Command-line entry point for predsync compiler tools.

use std::{env, ffi::OsString, path::PathBuf, process::ExitCode, string::String, vec::Vec};

use predsync_compiler::{
    Builder,
    check::{check_sets, render_table},
};

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let Some(command) = args.first().and_then(|arg| arg.to_str()) else {
        return usage("missing command");
    };
    match command {
        "help" | "--help" | "-h" => help(),
        "schema_check" | "schema-check" => schema_check(&args),
        "schema_build" | "schema-build" => schema_build(&args),
        other => usage(&format!("unknown command {other}")),
    }
}

fn schema_check(args: &[OsString]) -> ExitCode {
    let (sets, rest) = match parse_sets(args, 1, "schema_check") {
        Ok(parsed) => parsed,
        Err(error) => return usage(&error),
    };
    if rest != args.len() {
        return usage("schema_check takes only --set arguments");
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

fn schema_build(args: &[OsString]) -> ExitCode {
    let (sets, output) = match parse_build_args(args, 1) {
        Ok(parsed) => parsed,
        Err(error) => return usage(&error),
    };
    let mut builder = Builder::new();
    for set in sets {
        builder = builder.set(set);
    }
    match builder.generate_to(output) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn parse_sets(
    args: &[OsString],
    mut index: usize,
    command: &str,
) -> Result<(Vec<PathBuf>, usize), String> {
    let mut sets = Vec::new();
    while index < args.len() {
        let argument = arg(args, index)?;
        if argument != "--set" {
            return Err(format!("unknown argument {argument}"));
        }
        index += 1;
        sets.push(PathBuf::from(path_arg(args, index, "--set")?));
        index += 1;
    }
    if sets.is_empty() {
        return Err(format!("{command} needs at least one --set"));
    }
    Ok((sets, index))
}

fn parse_build_args(
    args: &[OsString],
    mut index: usize,
) -> Result<(Vec<PathBuf>, PathBuf), String> {
    let mut sets = Vec::new();
    let mut output = None;
    while index < args.len() {
        let argument = arg(args, index)?;
        index += 1;
        match argument {
            "--set" => sets.push(PathBuf::from(path_arg(args, index, "--set")?)),
            "--out" => {
                if output.is_some() {
                    return Err("--out may be given only once".to_owned());
                }
                output = Some(PathBuf::from(path_arg(args, index, "--out")?));
            }
            other => return Err(format!("unknown argument {other}")),
        }
        index += 1;
    }
    if sets.is_empty() {
        return Err("schema_build needs at least one --set".to_owned());
    }
    let output = output.ok_or_else(|| "--out <file> is required".to_owned())?;
    Ok((sets, output))
}

fn arg(args: &[OsString], index: usize) -> Result<&str, String> {
    args.get(index)
        .and_then(|argument| argument.to_str())
        .ok_or_else(|| "arguments must be UTF-8".to_owned())
}

fn path_arg(args: &[OsString], index: usize, option: &str) -> Result<String, String> {
    args.get(index)
        .and_then(|argument| argument.to_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("{option} requires a UTF-8 path"))
}

fn help() -> ExitCode {
    println!("usage: predsync <command> [options]");
    println!();
    println!("commands:");
    println!("  schema_check --set <dir-or-file> [--set <dir-or-file>...]");
    println!("  schema_build --set <dir-or-file> [--set <dir-or-file>...] --out <file>");
    println!("  help");
    println!();
    println!("Both commands accept hyphenated aliases: schema-check and schema-build.");
    ExitCode::SUCCESS
}

fn usage(message: &str) -> ExitCode {
    eprintln!("{message}");
    eprintln!("usage: predsync schema_check --set <dir-or-file> [--set <dir-or-file>...]");
    eprintln!(
        "       predsync schema_build --set <dir-or-file> [--set <dir-or-file>...] --out <file>"
    );
    ExitCode::from(2)
}
