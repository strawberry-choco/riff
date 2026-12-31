//! Domain vocabulary for the background-load subsystem.
//!
//! Pure types and policy: the load profile, one pressure sample, and the
//! permit-count rules derived from them. No I/O, no threads, no ports.

pub mod load;
