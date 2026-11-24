//! Command-line driver for the serial/COBS example.

use std::{env, process::ExitCode};

use predsync_serial_cobs_example::host::{receive_port, self_test, send_port};

fn parse_count(text: Option<&String>) -> Result<usize, String> {
    match text {
        None => Ok(8),
        Some(value) => value
            .parse::<usize>()
            .map_err(|error| format!("invalid frame count {value:?}: {error}")),
    }
}

fn parse_baud(text: &str) -> Result<u32, String> {
    text.parse::<u32>()
        .map_err(|error| format!("invalid baud rate {text:?}: {error}"))
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("self-test") => {
            let values = self_test(parse_count(args.get(1))?)?;
            println!("serial self-test: {values:?}");
            Ok(())
        }
        Some("send") => {
            let port = args.get(1).ok_or("send needs a serial port")?;
            let baud = parse_baud(args.get(2).ok_or("send needs a baud rate")?)?;
            let frames = parse_count(args.get(3))?;
            send_port(port, baud, frames)?;
            println!("sent {frames} frames to {port}");
            Ok(())
        }
        Some("receive") => {
            let port = args.get(1).ok_or("receive needs a serial port")?;
            let baud = parse_baud(args.get(2).ok_or("receive needs a baud rate")?)?;
            let frames = parse_count(args.get(3))?;
            receive_port(port, baud, frames)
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
            eprintln!(
                "usage: serial-cobs-example [self-test [N] | send <port> <baud> [N] | receive <port> <baud> [N]]"
            );
            ExitCode::FAILURE
        }
    }
}
