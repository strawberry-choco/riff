//! Application layer for the background-load subsystem.
//!
//! The permit budget, the ordered parallel work runner, and the shared
//! cancellation tree. Each module codes against the crate's own `domain` and
//! `ports` modules only.

use std::time::Duration;

/// How often a budget wait, a runner pause poll, or a coordinator sleep
/// slice re-checks cancellation and stop levers. Ten milliseconds bounds
/// shutdown latency while waiting, without busy-spinning.
const WORKER_POLL: Duration = Duration::from_millis(10);

pub mod cancel_token;
pub mod load_coordinator;
pub mod work_budget;
pub mod work_runner;
