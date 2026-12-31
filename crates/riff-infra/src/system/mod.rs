//! System load, scheduling, and console adapters: the production
//! [`LoadMonitor`] over the host's CPU, memory, and disk activity, the
//! production [`ThreadQos`] over the platform's background scheduling class,
//! and the Windows console attach helper.
//!
//! [`LoadMonitor`]: riff_load_balancer::infra::ports::LoadMonitor
//! [`ThreadQos`]: riff_load_balancer::infra::ports::ThreadQos

pub mod console;
pub mod monitor;
pub mod thread_qos;

pub use console::attach_parent_console;
pub use monitor::SystemLoadMonitor;
pub use thread_qos::SystemThreadQos;
