//! Attaching the process to its parent's console on Windows.
//!
//! A Windows release build of `riff` is a GUI-subsystem binary: launched
//! from cmd or PowerShell it starts with no usable standard handles, so
//! anything the process prints is lost. This module attaches the process to
//! the parent console — the one the terminal already owns — so a console
//! front end can write to it.
//!
//! Two rules keep the helper from changing what a redirected or piped run
//! does:
//!
//! - It attaches **only** when neither stdout nor stderr already has a
//!   usable handle. A redirected or piped stream is a usable handle, so the
//!   helper stays out of the way and the redirection keeps its own file or
//!   pipe.
//! - It never writes to the console itself. It only gives the process the
//!   standard handles, so the caller's own writes decide where the bytes go.
//!
//! Every other platform has no equivalent problem and gets a no-op.

/// Attach the process to the parent console when it has no usable standard
/// handles.
///
/// On Windows this calls `AttachConsole(ATTACH_PARENT_PROCESS)`. On every
/// other platform it does nothing and returns `false`.
///
/// Returns whether the process is attached to a console after the call.
#[must_use]
pub fn attach_parent_console() -> bool {
    platform::attach_parent_console()
}

#[cfg(target_os = "windows")]
mod platform {
    //! The Windows console leaf: the two native calls this adapter needs.
    //!
    //! The whole leaf is one `unsafe` block, so the counted unsafe
    //! allowance in `unsafe-ratchet.json` grows by exactly one site.

    #![allow(unsafe_code)]

    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };

    /// Whether `handle` is a usable standard handle: present, and not the
    /// `INVALID_HANDLE_VALUE` sentinel.
    fn is_usable(handle: HANDLE) -> bool {
        !handle.is_null() && handle != INVALID_HANDLE_VALUE
    }

    /// Attach to the parent console unless a standard handle is already
    /// usable.
    pub(super) fn attach_parent_console() -> bool {
        // SAFETY: `GetStdHandle` takes a standard-handle selector and
        // returns the handle; it reads no pointer and writes nothing.
        // `AttachConsole` takes a process id (or the
        // `ATTACH_PARENT_PROCESS` sentinel) and attaches the calling process
        // to that console; it has no pointer arguments and cannot affect
        // memory the caller owns. Both are the documented Win32 calls for
        // exactly these operations, and neither can violate an invariant
        // this function holds.
        let outcome = unsafe {
            let stdout = GetStdHandle(STD_OUTPUT_HANDLE);
            let stderr = GetStdHandle(STD_ERROR_HANDLE);
            if is_usable(stdout) || is_usable(stderr) {
                None
            } else {
                Some(AttachConsole(ATTACH_PARENT_PROCESS) != 0)
            }
        };
        match outcome {
            // A redirected or piped stream is already in place: attaching
            // would leave the redirection untouched anyway, but skipping the
            // call keeps the redirected run's handles exactly as they were.
            None => false,
            Some(true) => true,
            Some(false) => {
                tracing::debug!(
                    "No parent console to attach to; the console output stream stays unavailable"
                );
                false
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    /// No console to attach to on this platform: the helper is a no-op.
    pub(super) fn attach_parent_console() -> bool {
        false
    }
}
