//! The shared submit-and-poll helper for the CLI's worker-backed commands.
//!
//! Every worker-backed operation in the backend is a request and a settle:
//! the command submits intent to a service, then polls for the outcome the
//! service publishes when the work finishes. The CLI is one-shot, so it
//! cannot wait on a frame tick the way the GUI does — it polls the service
//! itself at a short fixed interval until the outcome lands.
//!
//! The interval is short on purpose: a one-shot command should notice a
//! settled outcome as soon as the worker publishes it, not on the next
//! second boundary. It is a fixed interval rather than a spin so an idle
//! wait costs no CPU.

use std::io::IsTerminal;
use std::time::{Duration, Instant};

use crate::cli::output::print_progress;

/// How long one wait sleeps between two polls of a worker-backed service.
///
/// Short enough that a settled outcome is noticed almost immediately, long
/// enough that waiting for a long scan does not spin a core.
pub const POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Poll `probe` at [`POLL_INTERVAL`] until it yields a value, or the budget
/// runs out.
///
/// `probe` returns `Some(value)` once the service has settled and `None`
/// while there is nothing to report yet. The budget bounds the wait: a
/// worker that never settles fails the command with a timeout rather than
/// hanging the process forever.
///
/// Returns `None` when the budget ran out before `probe` yielded a value.
pub fn poll_until<T>(budget: Duration, mut probe: impl FnMut() -> Option<T>) -> Option<T> {
    let start = Instant::now();
    loop {
        if let Some(value) = probe() {
            return Some(value);
        }
        if start.elapsed() >= budget {
            return None;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Poll `probe` at [`POLL_INTERVAL`] until it yields a value, printing the
/// progress line `progress` answers on stderr whenever it changes.
///
/// The line is written only when stderr is a terminal, so a script that
/// pipes the output sees no progress line at all, and it never goes to
/// stdout. `progress` returns `None` while the service reports no work, so a
/// command that settles without progress prints nothing.
pub fn poll_with_progress<T>(
    budget: Duration,
    mut progress: impl FnMut() -> Option<String>,
    mut probe: impl FnMut() -> Option<T>,
) -> Option<T> {
    let visible = std::io::stderr().is_terminal();
    let mut last: Option<String> = None;
    poll_until(budget, || {
        if visible
            && let Some(line) = progress()
            && last.as_deref() != Some(line.as_str())
        {
            print_progress(&line);
            last = Some(line);
        }
        probe()
    })
}
