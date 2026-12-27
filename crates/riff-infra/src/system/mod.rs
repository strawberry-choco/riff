//! System load adapters: the production [`LoadMonitor`] over the host's CPU,
//! memory, and disk activity.
//!
//! [`LoadMonitor`]: riff_library::infra::ports::LoadMonitor

pub mod monitor;

pub use monitor::SystemLoadMonitor;
