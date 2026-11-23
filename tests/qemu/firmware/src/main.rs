#![no_main]
#![no_std]

use core::panic::PanicInfo;
use cortex_m_rt::entry;
use semihosting::{io, io::Write as _, process};

#[entry]
fn main() -> ! {
    match print_digests() {
        Ok(()) => process::exit(0),
        Err(()) => process::exit(1),
    }
}

fn print_digests() -> Result<(), ()> {
    let digests = predsync_qemu_scenario::run(|_| {}).map_err(|error| {
        if let Ok(mut stderr) = io::stderr() {
            let _ = writeln!(stderr, "QEMU_SCENARIO_ERROR {error}");
        }
    })?;
    let mut stdout = io::stdout().map_err(|_| ())?;
    writeln!(stdout, "QEMU_FRAMES {:016x}", digests.frames).map_err(|_| ())?;
    writeln!(stdout, "QEMU_ENCODER_STATE {:016x}", digests.encoder_state).map_err(|_| ())?;
    writeln!(stdout, "QEMU_DECODER_STATE {:016x}", digests.decoder_state).map_err(|_| ())?;
    Ok(())
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    if let Ok(mut stderr) = io::stderr() {
        let _ = writeln!(stderr, "QEMU_PANIC");
    }
    process::abort()
}
