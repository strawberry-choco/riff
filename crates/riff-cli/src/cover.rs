//! The `cover` noun: clear the Thumbnail cache.
//!
//! `cover clear-cache` asks the Cover service to delete every cached
//! Thumbnail and waits for its verdict. There is no eviction, so the clear is
//! the only reclaim the Thumbnail cache has — which is why it is a user
//! action.
//!
//! The cache lives beside the Application Store, so a command against a
//! temporary store clears that store's cache and never the production one.
//!
//! A failed clear reports the reason on stderr and exits 1; a cleared cache
//! prints its report and exits 0, whether the cache held anything or was
//! already empty — an empty cache is the state the listener asked for, not a
//! failure.

use std::time::Duration;

use clap::Subcommand;
use riff_backend::app::cover_service::ClearCacheOutcome;
use riff_backend::composition::AppRuntime;

use crate::command::{Command, StorePathResolver, store_path};
use crate::output::{CliError, CommandResult, Report, Table};
use crate::poll::poll_until;
use crate::session::with_runtime;

/// How long one cache clear may run before the command gives up waiting.
///
/// A clear deletes a directory tree, so it settles in seconds; the budget is
/// generous only so a worker that never settles fails the command instead of
/// hanging the process.
const CLEAR_BUDGET: Duration = Duration::from_secs(300);

/// The `cover` noun's verbs.
#[derive(Debug, Subcommand)]
pub enum CoverCommand {
    /// Clear every cached Thumbnail.
    ClearCache,
}

/// Run one `cover` verb.
pub fn run(command: &CoverCommand, global: &Command, resolve: StorePathResolver) -> CommandResult {
    let store_path = store_path(global, resolve)?;
    match command {
        CoverCommand::ClearCache => with_runtime(&store_path, clear_cache),
    }
}

/// `cover clear-cache`: delete every cached Thumbnail.
fn clear_cache(runtime: &mut AppRuntime) -> CommandResult {
    runtime.covers.clear_cache();
    let outcome = poll_until(CLEAR_BUDGET, || runtime.covers.poll_cache_clear())
        .ok_or_else(|| CliError::new("timed out waiting for the Thumbnail cache clear"))?;

    match outcome {
        ClearCacheOutcome::Cleared => {
            let json = serde_json::json!({ "cleared": true });
            let mut table = Table::new();
            table.push("Cleared", "true".to_string());
            Ok(Report::new(table.lines(), json))
        }
        ClearCacheOutcome::Failed { reason } => Err(CliError::new(reason)),
    }
}
