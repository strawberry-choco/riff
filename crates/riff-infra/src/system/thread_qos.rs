//! The production [`ThreadQos`] adapter: request the operating system's
//! background scheduling class for dedicated background worker threads.
//!
//! [`ThreadQos`]: riff_load_balancer::infra::ports::ThreadQos
//!
//! One thin mapping onto `bgrt`'s per-thread energy class:
//!
//! - **Windows** — background processing mode (`THREAD_MODE_BACKGROUND_BEGIN`,
//!   the per-thread block-I/O lever), `EcoQoS` execution-speed throttling
//!   (`SetThreadInformation` with `ThreadPowerThrottling`), and below-normal
//!   priority. The normal class ends background mode and clears throttling.
//! - **macOS** — `QOS_CLASS_BACKGROUND` via `pthread_set_qos_class_self_np`
//!   (the class also carries disk-I/O throttling); the normal class restores
//!   `QOS_CLASS_DEFAULT`.
//! - **Linux** — `nice(19)` via `setpriority` plus best-effort block-I/O
//!   priority level 7 (`ioprio_set`, class `BE`). Raising an unprivileged
//!   nice value back is privileged, so restoring the normal class is a
//!   best-effort no-op there.
//!
//! The decision (background below Full, normal at Full) lives in the
//! library's `WorkBudget`; this crate only executes it on the calling thread.
//! Advisory by contract: the first OS rejection is logged once with
//! `tracing::warn!` and ignored, so a rejecting platform can never fail or
//! panic background work. The budget's permit count remains the hard cap.

use bgrt::{QosClass, apply as apply_qos};
use riff_load_balancer::infra::ports::{ThreadQos, ThreadQosClass};
use std::fmt;
use std::sync::Once;

/// Production [`ThreadQos`] over the platform's background scheduling class.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemThreadQos;

impl SystemThreadQos {
    /// The production thread-QoS adapter.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl ThreadQos for SystemThreadQos {
    fn apply(&self, class: ThreadQosClass) {
        apply_class(class);
    }
}

/// Map the port's class onto the platform energy class.
#[must_use]
fn qos_class(class: ThreadQosClass) -> QosClass {
    match class {
        ThreadQosClass::Normal => QosClass::Default,
        ThreadQosClass::Background => QosClass::Background,
    }
}

/// Apply `class` to the calling thread; a rejection is logged at most once and
/// ignored so the work continues at its current class.
fn apply_class(class: ThreadQosClass) {
    let target = qos_class(class);
    let _ = record_result(target, apply_qos(target));
}

/// Log the first OS rejection once and report whether this call was that
/// first rejection. A success is not a failure and logs nothing.
fn record_result<E: fmt::Display>(target: QosClass, result: Result<(), E>) -> bool {
    match result {
        Ok(()) => false,
        Err(error) => {
            static WARNED: Once = Once::new();
            log_failure_once(target, &error, &WARNED)
        }
    }
}

/// Write the warning when `warned` has not fired yet, reporting whether this
/// call logged it. The seam keeps the at-most-once contract testable without
/// asserting OS scheduling decisions.
fn log_failure_once<E: fmt::Display>(target: QosClass, error: &E, warned: &Once) -> bool {
    let mut first = false;
    warned.call_once(|| {
        first = true;
        tracing::warn!(
            ?target,
            "Failed to apply the OS thread scheduling class; continuing at the current class: {error}"
        );
    });
    first
}

#[cfg(test)]
mod tests {
    use super::{QosClass, ThreadQosClass, log_failure_once, qos_class, record_result};
    use std::io;
    use std::sync::Once;

    #[test]
    fn background_and_normal_map_to_the_platform_energy_classes() {
        assert_eq!(qos_class(ThreadQosClass::Background), QosClass::Background);
        assert_eq!(qos_class(ThreadQosClass::Normal), QosClass::Default);
    }

    #[test]
    fn an_os_rejection_is_ignored_and_logged_at_most_once() {
        let target = qos_class(ThreadQosClass::Background);
        // The seam takes an isolated `Once`, proving the at-most-once rule
        // without depending on the process-wide warning state.
        let warned = Once::new();
        let error = io::Error::from_raw_os_error(13);
        assert!(
            log_failure_once(target, &error, &warned),
            "the first rejection is logged"
        );
        assert!(
            !log_failure_once(target, &error, &warned),
            "later rejections are not logged again"
        );
        // The real handler absorbs rejections without panicking: success is
        // not a failure, the first rejection logs, and later ones are ignored.
        assert!(
            !record_result(target, Ok::<(), io::Error>(())),
            "a successful OS call is not a failure"
        );
        assert!(
            record_result(target, Err(io::Error::from_raw_os_error(13))),
            "the first rejection reaches the process-wide warning"
        );
        assert!(
            !record_result(target, Err(io::Error::from_raw_os_error(13))),
            "a later rejection is ignored after the warning fired"
        );
    }
}
