//! Application-layer code for the library capability.

use std::time::Duration;

/// How often an idle app-layer worker wakes to check its stop flag or stop
/// lever. Ten milliseconds bounds every worker's shutdown latency while it
/// waits for its next request, without busy-spinning.
pub const WORKER_POLL: Duration = Duration::from_millis(10);

pub mod cancel_token;
pub mod cover_resolver;
pub mod cover_service;
pub mod decode_lane;
pub mod duplicate_detection;
pub mod errors;
pub mod fidelity;
pub mod fidelity_pass;
pub mod fingerprint_pass;
pub mod pass_planner;
pub mod playlist_manager;
pub mod projection;
pub mod replaygain;
pub mod replaygain_pass;
pub mod scan;
pub mod scan_service;
pub mod store;
pub mod traits;
pub mod work_budget;
pub mod work_runner;
// pub mod tag_edit_service;
// pub mod views;
