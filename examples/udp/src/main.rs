//! Command-line driver for the UDP example.

use std::{env, process::ExitCode};

use predsync_udp_example::{receive_frames, run_loopback_self_test, send_frames};

fn count(args: &[String]) -> Result<usize, String> {
    match args.first() {
        None => Ok(8),
        Some(text) => text
            .parse::<usize>()
            .map_err(|error| format!("invalid frame count {text:?}: {error}")),
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("self-test") => {
            let frames = count(&args[1..])?;
            let results = run_loopback_self_test(frames)?;
            println!(
                "udp self-test: {} frames, {} bytes",
                frames,
                results.iter().map(|r| r.frame.len()).sum::<usize>()
            );
            Ok(())
        }
        Some("send") => {
            let address = args.get(1).ok_or("send needs a target address")?;
            let frames = count(&args[2..])?;
            send_frames(address, frames)?;
            println!("sent {frames} frames to {address}");
            Ok(())
        }
        Some("receive") => {
            let address = args.get(1).ok_or("receive needs a bind address")?;
            let frames = count(&args[2..])?;
            receive_frames(address, frames)
        }
        Some(other) => Err(format!(
            "unknown command {other:?}; expected self-test, send, or receive"
        )),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            eprintln!("usage: udp-example [self-test [N] | send <addr> [N] | receive <addr> [N]]");
            ExitCode::FAILURE
        }
    }
}
