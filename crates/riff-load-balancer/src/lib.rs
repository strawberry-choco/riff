//! riff-load-balancer — the background-load subsystem.
//!
//! Membership criterion: background-load policy, work admission and
//! scheduling, shared work cancellation, and the load/thread-QoS ports those
//! consume — independent of any collection or playback capability.
//!
//! The crate owns the `domain` load policy (`LoadProfile`, `LoadSample`, the
//! interactive reserve and the pressure-scaling functions), the `app` layer's
//! two-pool `WorkBudget`, ordered parallel work runner and `CancelToken`
//! tree, the `infra::ports` module's `LoadMonitor` / `ThreadQos` /
//! `ThreadQosClass` / `NoopThreadQos`, and the `test_support` recording `QoS`
//! fake.
//!
//! It sits below the capability slices and depends on `riff-persistence`
//! (the poison-recovery mutex helper) plus pure-Rust `crossbeam-channel` and
//! `tracing` — no edge back into any capability crate and no native
//! dependencies.

#![forbid(unsafe_code)]

pub mod app;
pub mod domain;
pub mod infra;
pub mod test_support;
