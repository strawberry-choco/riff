//! Fidelity Passport application code.

/// The analysis version stamped on every Fidelity Passport row this build
/// produces. A stored row at another version is treated as unanalyzed; bump
/// this whenever a measurement rule changes.
pub const FIDELITY_ANALYSIS_VERSION: u32 = 1;
