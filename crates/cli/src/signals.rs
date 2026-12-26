//! Ctrl-C, hang-up and termination: stop the agents, close the runs, then leave.
use std::os::raw::c_int;

use rainbow_types::{request_shutdown, shutdown_requested};

const SIGHUP: c_int = 1;
const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;
/// What a shell reports for a process ended by Ctrl-C.
pub const INTERRUPTED: u8 = 130;

unsafe extern "C" {
    fn signal(signum: c_int, handler: extern "C" fn(c_int)) -> usize;
    fn _exit(code: c_int) -> !;
}

/// The first signal asks everything to stop in order. A second one leaves at once.
extern "C" fn on_signal(_: c_int) {
    if shutdown_requested() {
        // SAFETY: `_exit` is async-signal-safe and does not return.
        unsafe { _exit(INTERRUPTED as c_int) }
    }
    request_shutdown();
}

pub fn install() {
    for signum in [SIGHUP, SIGINT, SIGTERM] {
        // SAFETY: the handler only reads and writes an atomic flag or calls `_exit`.
        unsafe { signal(signum, on_signal) };
    }
}
