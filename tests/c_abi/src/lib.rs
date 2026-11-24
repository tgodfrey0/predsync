//! Drives the compiled C replay of every committed scenario vector.

use std::ffi::c_int;

unsafe extern "C" {
    fn predsync_c_replay_vectors() -> c_int;
    fn predsync_c_quickstart() -> c_int;
}

/// Replay all golden vectors through the C ABI and return the process-style exit code.
pub fn replay_vectors() -> i32 {
    // Referencing the crate keeps its `extern "C"` symbols in the link because
    // the C replay only calls them through C declarations.
    let _ = core::mem::size_of::<predsync_ffi::PredsyncStatus>();
    unsafe { predsync_c_replay_vectors() }
}

/// Run the checked-in C quickstart example and return its exit code.
pub fn quickstart() -> i32 {
    let _ = core::mem::size_of::<predsync_ffi::PredsyncStatus>();
    unsafe { predsync_c_quickstart() }
}

#[cfg(test)]
mod tests {
    use super::{quickstart, replay_vectors};

    #[test]
    fn c_replays_every_golden_vector() {
        assert_eq!(replay_vectors(), 0, "C replay reported a mismatch");
    }

    #[test]
    fn c_quickstart_runs() {
        assert_eq!(quickstart(), 0, "C quickstart reported a failure");
    }
}
