//! The CLI's two session kinds: the lightweight view session the read-only
//! commands use, and the full runtime the mutating and worker-backed
//! commands use.
//!
//! The view session is the Composition Root's own constructor
//! ([`ViewSession::open`]): it opens and migrates the store and wires the one
//! read seam, and starts no worker thread, no filesystem watcher, no volume
//! poller and no audio host.
//!
//! The full runtime is [`AppRuntime::spawn`], and this module is the one
//! place a CLI command spawns it. The shutdown contract lives here for one
//! reason: a one-shot process that leaves thirteen worker threads running is
//! a bug whether the command succeeded or failed, so [`with_runtime`] runs
//! [`RuntimeLifecycle::shutdown`] on the success path, the error path, and a
//! panic alike.

use std::path::Path;

use riff_backend::composition::{AppRuntime, RuntimeLifecycle, ViewSession};

use crate::cli::messages;
use crate::cli::output::CliError;

/// Open the lightweight view session the read-only commands run on.
///
/// The store is opened and migrated and the read seam is wired, and nothing
/// else starts: no worker thread, no watcher, no volume poller, no audio
/// host.
///
/// # Errors
///
/// Returns the store's error, rendered as its English dictionary sentence,
/// when the Application Store cannot be opened or migrated.
pub fn view_session(store_path: &Path) -> Result<ViewSession, CliError> {
    ViewSession::open(store_path)
        .map_err(|error| CliError::new(messages::render(&error.to_detail()).text))
}

/// Run `command` over a freshly spawned full runtime, shutting the runtime's
/// worker threads down before returning.
///
/// The shutdown is unconditional: the command's result — a report or an
/// error — is held aside, [`RuntimeLifecycle::shutdown`] runs, and only then
/// is the result handed back. A panic in `command` still shuts down, through
/// the guard's `Drop`.
///
/// # Errors
///
/// Returns the store's error, rendered as its English dictionary sentence,
/// when the Application Store cannot be opened or migrated. Never a silent
/// fallback: a command that cannot reach the store has nothing to report.
pub fn with_runtime<T>(
    store_path: &Path,
    command: impl FnOnce(&mut AppRuntime) -> Result<T, CliError>,
) -> Result<T, CliError> {
    let (mut runtime, lifecycle) = AppRuntime::spawn(store_path)
        .map_err(|error| CliError::new(messages::render(&error.to_detail()).text))?;
    let mut guard = ShutdownGuard {
        lifecycle: Some(lifecycle),
    };
    let result = command(&mut runtime);
    guard.shutdown();
    result
}

/// Owns the runtime lifecycle for the duration of one command and shuts it
/// down exactly once.
struct ShutdownGuard {
    /// The lifecycle, taken by [`Self::shutdown`] so a second call is a
    /// no-op and `Drop` never joins twice.
    lifecycle: Option<RuntimeLifecycle>,
}

impl ShutdownGuard {
    /// Shut the worker threads down, once.
    fn shutdown(&mut self) {
        if let Some(mut lifecycle) = self.lifecycle.take() {
            lifecycle.shutdown();
        }
    }
}

impl Drop for ShutdownGuard {
    fn drop(&mut self) {
        // A panic in the command body unwinds through here; the runtime must
        // still be joined rather than left running in the process.
        self.shutdown();
    }
}
