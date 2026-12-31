//! Port traits consumed by the background-load subsystem.
//!
//! These are the seams the load policy and the work budget code against: a
//! load monitor that reports system pressure, and a thread-QoS adapter that
//! requests the OS scheduling class for a background worker. The native
//! implementations live in `riff-infra` and implement these traits.

use crate::domain::load::LoadSample;

/// Trait for load monitors (implemented by infrastructure).
///
/// One observation of CPU, disk I/O, and memory pressure, each in
/// `0.0..=1.0`. Sampling is infallible: an unavailable metric reports zero so
/// a monitor failure cannot freeze background work.
pub trait LoadMonitor: Send + Sync {
    /// Sample the current system load.
    fn sample(&self) -> LoadSample;
}

/// The operating-system scheduling class requested for a thread.
///
/// Dedicated background worker threads request [`ThreadQosClass::Background`]
/// while the live load profile is below Full; Full keeps them at
/// [`ThreadQosClass::Normal`]. Interactive work and the coordinator, inspector,
/// audio, and interface threads never request the background class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadQosClass {
    /// Ordinary OS scheduling.
    Normal,
    /// The OS background scheduling class, where the platform offers one.
    Background,
}

/// Trait for applying an operating-system scheduling class to the calling
/// thread (implemented by infrastructure).
///
/// Advisory by contract: the implementation never fails or panics the work.
/// An OS rejection is logged at most once inside the adapter and ignored; the
/// budget's permit count remains the hard cap.
pub trait ThreadQos: Send + Sync {
    /// Request `class` for the calling thread.
    fn apply(&self, class: ThreadQosClass);
}

/// The default no-op [`ThreadQos`]: used by tests and by paths that must never
/// change the calling thread's scheduling class.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopThreadQos;

impl ThreadQos for NoopThreadQos {
    fn apply(&self, _class: ThreadQosClass) {}
}
