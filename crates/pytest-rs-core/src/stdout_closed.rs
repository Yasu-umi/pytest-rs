//! Stopping the run when stdout is closed early (`pytest-rs ... | head`).
//!
//! SIGPIPE is ignored (by Rust's runtime in `pytest-rs-bin`, by CPython under
//! `python -m pytest_rs`), so a write to a closed pipe fails with EPIPE
//! instead of killing the process. `pytest` stops there: the
//! `BrokenPipeError` ends the session, and `console_main` returns 1 without a
//! message. pytest-rs does the same with a panic:
//!
//! - Rust's `print!` panics on its own when the write fails.
//! - Python code writing to stdout (a plugin's `terminalreporter.write_line`)
//!   raises `BrokenPipeError`, which pytest-rs would print as an INTERNAL
//!   ERROR; [`check`] (called from `python::format_exception`) panics
//!   instead when stdout really is closed.
//!
//! The panic hook ([`install_hook`]) stays quiet for these panics and points
//! fd 1 at /dev/null, so cleanup on the way out can print without panicking
//! again (which would abort) and nothing fails at exit; the entry point
//! catches the panic ([`is_stop`]) and ends the process with [`EXIT_CODE`].

use std::any::Any;
use std::sync::Once;

use pyo3::prelude::*;

/// `pytest`'s exit status for a closed stdout (`console_main`).
pub const EXIT_CODE: i32 = 1;

/// The panic payload [`check`] raises.
struct StdoutClosed;

/// Whether a panic's payload means stdout was closed: either [`check`]'s, or
/// `print!`'s failure with EPIPE.
pub fn is_stop(payload: &(dyn Any + Send)) -> bool {
    if payload.is::<StdoutClosed>() {
        return true;
    }
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied());
    message.is_some_and(|message| {
        message.starts_with("failed printing to stdout: ")
            && message.ends_with(&format!("(os error {})", libc::EPIPE))
    })
}

/// Whether fd 1 is a pipe or socket whose reader is gone (or a terminal that
/// hung up): poll reports POLLERR on Linux and POLLHUP on macOS.
#[allow(unsafe_code)]
fn stdout_is_closed() -> bool {
    let mut fd = libc::pollfd {
        fd: libc::STDOUT_FILENO,
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: poll(2) on one pollfd that lives for the call, no timeout.
    let ready = unsafe { libc::poll(&mut fd, 1, 0) };
    ready > 0 && fd.revents & (libc::POLLERR | libc::POLLHUP) != 0
}

/// Stop the run if `err` is a `BrokenPipeError` from writing to a stdout
/// that is closed. A `BrokenPipeError` from anything else (a test's own
/// pipe) is left to the caller.
pub fn check(py: Python<'_>, err: &PyErr) {
    if err.is_instance_of::<pyo3::exceptions::PyBrokenPipeError>(py) && stdout_is_closed() {
        std::panic::panic_any(StdoutClosed);
    }
}

/// Point fd 1 at /dev/null.
#[allow(unsafe_code)]
fn discard_stdout() {
    use std::os::fd::AsRawFd;
    if let Ok(devnull) = std::fs::OpenOptions::new().write(true).open("/dev/null") {
        // SAFETY: dup2(2) onto fd 1 with a descriptor `devnull` keeps open.
        unsafe { libc::dup2(devnull.as_raw_fd(), libc::STDOUT_FILENO) };
    }
}

/// Wrap the panic hook, once per process: quiet for [`is_stop`] panics,
/// which also discard the rest of stdout; the previous hook for the others.
pub fn install_hook() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if is_stop(info.payload()) {
                discard_stdout();
            } else {
                previous(info);
            }
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::{StdoutClosed, is_stop};

    #[test]
    fn recognizes_the_stop_payloads_only() {
        let epipe = format!(
            "failed printing to stdout: Broken pipe (os error {})",
            libc::EPIPE
        );
        assert!(is_stop(&StdoutClosed));
        assert!(is_stop(&epipe));
        assert!(!is_stop(&format!(
            "failed printing to stderr: Broken pipe (os error {})",
            libc::EPIPE
        )));
        assert!(!is_stop(
            &"failed printing to stdout: Bad file descriptor (os error 9)"
        ));
        assert!(!is_stop(&42));
    }
}
