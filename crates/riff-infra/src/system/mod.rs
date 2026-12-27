//! System load and scheduling adapters: the production [`LoadMonitor`] over
//! the host's CPU, memory, and disk activity, and the production [`ThreadQos`]
//! over the platform's background scheduling class.
//!
//! [`LoadMonitor`]: riff_library::infra::ports::LoadMonitor
//! [`ThreadQos`]: riff_library::infra::ports::ThreadQos

pub mod monitor;
pub mod thread_qos;

pub use monitor::SystemLoadMonitor;
pub use thread_qos::SystemThreadQos;
