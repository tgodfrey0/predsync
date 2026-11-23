//! Drives the compiled C replay of every committed scenario vector.

use std::ffi::c_int;

unsafe extern "C" {
    fn predsync_c_replay_vectors() -> c_int;
}

/// Replay all golden vectors through the C ABI and return the process-style exit code.
pub fn replay_vectors() -> i32 {
    // Referencing the crate keeps its `extern "C"` symbols in the link because
    // the C replay only calls them through C declarations.
    let _ = core::mem::size_of::<predsync_ffi::PredsyncStatus>();
    unsafe { predsync_c_replay_vectors() }
}

#[cfg(test)]
mod tests {
    use super::replay_vectors;

    #[test]
    fn c_replays_every_golden_vector() {
        assert_eq!(replay_vectors(), 0, "C replay reported a mismatch");
    }
}
