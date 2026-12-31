//! Infrastructure port traits for the background-load subsystem.
//!
//! These are the seams the load policy and the work budget code against: a
//! load monitor that reports system pressure, and a thread-QoS adapter that
//! requests the OS scheduling class for a background worker. The native
//! implementations live in `riff-infra` and implement these traits.

pub mod ports;
