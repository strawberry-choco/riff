//! System load, scheduling, console, and manual update-check adapters: the
//! production [`LoadMonitor`] over the host's CPU, memory, and disk activity,
//! the production [`ThreadQos`] over the platform's background scheduling
//! class, the bounded HTTPS client for `latest.json`, and the Windows console
//! attach helper.
//!
//! [`LoadMonitor`]: riff_load_balancer::infra::ports::LoadMonitor
//! [`ThreadQos`]: riff_load_balancer::infra::ports::ThreadQos

pub mod console;
pub mod monitor;
pub mod thread_qos;
pub mod update_check;

pub use console::attach_parent_console;
pub use monitor::SystemLoadMonitor;
pub use thread_qos::SystemThreadQos;
pub use update_check::HttpsUpdateCheckClient;
