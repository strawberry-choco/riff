//! The `duplicate` noun: read and resolve duplicate groups.
//!
//! `duplicate list` reads the Duplicate Tracks projection — coverage, the
//! groups and their copies — for the whole library or one Library Path, and
//! runs on the lightweight view session because it changes nothing.
//! `duplicate ignore` and `duplicate restore` record or delete a pair's "not
//! a duplicate" edge through the library mutation store.
//!
//! An ignored group leaves the visible list, matching the GUI's default
//! view; `--show-ignored` brings ignored groups back with their `ignored`
//! flag set. The pair the mutation verbs take is stored in path order — the
//! store's own check requires the first path to sort before the second — so
//! the two arguments are ordered before the store sees them.

use std::path::{Path, PathBuf};

use clap::Subcommand;
use riff_backend::app::errors::StoreError;
use riff_backend::app::projection::{
    DuplicateCoverage, DuplicateGroupView, DuplicateScope, DuplicateScopedView,
};
use riff_backend::app::store::Settings;
use riff_backend::composition::AppRuntime;
use riff_backend::domain::TrackId;

use crate::command::{Command, StorePathResolver, store_path};
use crate::messages;
use crate::output::{CliError, CommandResult, ListTable, Report, Table};
use crate::path::match_active_record;
use crate::session::{view_session, with_runtime};
use crate::track::track_json;

/// The `duplicate` noun's verbs.
#[derive(Debug, Subcommand)]
pub enum DuplicateCommand {
    /// List the duplicate groups in scope, with the coverage and copies.
    List {
        /// Limit the listing to the tracks under this registered Library
        /// Path.
        #[arg(long, value_name = "PATH")]
        root: Option<PathBuf>,
        /// Include groups whose pairs are all marked "not a duplicate".
        #[arg(long)]
        show_ignored: bool,
    },
    /// Record a pair of track ids as not a duplicate.
    Ignore {
        /// One track id: the track's full file path.
        track_a: String,
        /// The other track id: the track's full file path.
        track_b: String,
    },
    /// Remove a pair's "not a duplicate" record.
    Restore {
        /// One track id: the track's full file path.
        track_a: String,
        /// The other track id: the track's full file path.
        track_b: String,
    },
}

/// Run one `duplicate` verb.
pub fn run(
    command: &DuplicateCommand,
    global: &Command,
    resolve: StorePathResolver,
) -> CommandResult {
    let store_path = store_path(global, resolve)?;
    match command {
        DuplicateCommand::List { root, show_ignored } => {
            let mut session = view_session(&store_path)?;
            list(&mut session, root.as_deref(), *show_ignored)
        }
        DuplicateCommand::Ignore { track_a, track_b } => with_runtime(&store_path, |runtime| {
            resolve_pair(runtime, track_a, track_b, PairAction::Ignore)
        }),
        DuplicateCommand::Restore { track_a, track_b } => with_runtime(&store_path, |runtime| {
            resolve_pair(runtime, track_a, track_b, PairAction::Restore)
        }),
    }
}

/// `duplicate list [--root <PATH>] [--show-ignored]`: list the duplicate
/// groups in scope.
fn list(
    session: &mut riff_backend::composition::ViewSession,
    root: Option<&Path>,
    show_ignored: bool,
) -> CommandResult {
    let scope = match root {
        Some(arg) => {
            let settings = session.settings.load_settings().map_err(store_error)?;
            DuplicateScope::Root(active_root(&settings, arg)?)
        }
        None => DuplicateScope::All,
    };

    let view = session.session_views.duplicate_view(&scope);
    Ok(list_report(&view, &scope, show_ignored))
}

/// The stored path of the active Library Path record `arg` names.
fn active_root(settings: &Settings, arg: &Path) -> Result<PathBuf, CliError> {
    match_active_record(&settings.library_path_records, arg)
        .map(|record| record.last_mount_path.clone())
        .ok_or_else(|| CliError::new(format!("no active Library Path matches {}", arg.display())))
}

/// One duplicate listing: the human lines and the JSON document.
fn list_report(view: &DuplicateScopedView, scope: &DuplicateScope, show_ignored: bool) -> Report {
    let groups: Vec<&DuplicateGroupView> = view
        .groups
        .iter()
        .filter(|group| show_ignored || !group.ignored)
        .collect();

    let json = serde_json::json!({
        "scope": match scope {
            DuplicateScope::All => serde_json::Value::Null,
            DuplicateScope::Root(root) => serde_json::Value::String(root.display().to_string()),
        },
        "coverage": coverage_json(&view.coverage),
        "groups": groups.iter().map(|group| group_json(group)).collect::<Vec<_>>(),
        "failures": view
            .failures
            .iter()
            .map(|failure| serde_json::json!({
                "path": failure.path.0,
                "error": failure.error,
            }))
            .collect::<Vec<_>>(),
    });

    let mut lines = coverage_lines(&view.coverage);

    let mut group_table = ListTable::new(&["TITLE", "ARTIST", "COPIES", "BYTES", "IGNORED"]);
    for group in &groups {
        group_table.push(vec![
            group.title.clone(),
            group.artist.clone(),
            group.copies.len().to_string(),
            group.total_bytes.to_string(),
            group.ignored.to_string(),
        ]);
    }
    lines.extend(group_table.lines());

    let mut copy_table = ListTable::new(&["PATH", "BYTES"]);
    for group in &groups {
        for copy in group.copies.iter() {
            copy_table.push(vec![
                copy.track.file_path.display().to_string(),
                copy.source_len.to_string(),
            ]);
        }
    }
    lines.extend(copy_table.lines());

    Report::new(lines, json)
}

/// The coverage counters as a label/value table.
fn coverage_lines(coverage: &DuplicateCoverage) -> Vec<String> {
    let mut table = Table::new();
    table.push("Total", coverage.total.to_string());
    table.push("Analyzed", coverage.analyzed.to_string());
    table.push("Matched", coverage.matched.to_string());
    table.push(
        "Pending fingerprint",
        coverage.pending_fingerprint.to_string(),
    );
    table.push("Pending match", coverage.pending_match.to_string());
    table.push("Too short", coverage.too_short.to_string());
    table.push("Failed", coverage.failed.to_string());
    table.push("Complete", coverage.is_complete().to_string());
    table.lines()
}

/// The coverage counters as a JSON object.
fn coverage_json(coverage: &DuplicateCoverage) -> serde_json::Value {
    serde_json::json!({
        "total": coverage.total,
        "analyzed": coverage.analyzed,
        "matched": coverage.matched,
        "pending_fingerprint": coverage.pending_fingerprint,
        "pending_match": coverage.pending_match,
        "too_short": coverage.too_short,
        "failed": coverage.failed,
        "complete": coverage.is_complete(),
        "untouched": coverage.is_untouched(),
    })
}

/// One duplicate group as a JSON object.
fn group_json(group: &DuplicateGroupView) -> serde_json::Value {
    serde_json::json!({
        "key": group.key,
        "title": group.title,
        "artist": group.artist,
        "copies": group
            .copies
            .iter()
            .map(|copy| serde_json::json!({
                "track": track_json(&copy.track),
                "source_len": copy.source_len,
            }))
            .collect::<Vec<_>>(),
        "confidence": group.confidence,
        "overlap_ratio": group.overlap_ratio,
        "total_bytes": group.total_bytes,
        "folder_count": group.folder_count,
        "formats": group.formats.iter().collect::<Vec<_>>(),
        "ignored": group.ignored,
    })
}

/// Which duplicate-pair mutation a verb performs.
enum PairAction {
    /// Record the pair as not a duplicate.
    Ignore,
    /// Delete the pair's record.
    Restore,
}

/// `duplicate ignore <TRACK_A> <TRACK_B>` / `duplicate restore`: mutate one
/// pair's "not a duplicate" record.
fn resolve_pair(
    runtime: &mut AppRuntime,
    track_a: &str,
    track_b: &str,
    action: PairAction,
) -> CommandResult {
    let pairs = [ordered_pair(runtime, track_a, track_b)?];

    match action {
        PairAction::Ignore => {
            let inserted = runtime
                .library_mutations
                .ignore_duplicate_pairs(&pairs)
                .map_err(store_error)?;
            Ok(pair_report(&pairs[0], "Inserted", inserted, "inserted"))
        }
        PairAction::Restore => {
            let deleted = runtime
                .library_mutations
                .restore_duplicate_pairs(&pairs)
                .map_err(store_error)?;
            Ok(pair_report(&pairs[0], "Deleted", deleted, "deleted"))
        }
    }
}

/// The pair in path order, after checking both ids name tracks in the
/// library.
fn ordered_pair(
    runtime: &mut AppRuntime,
    track_a: &str,
    track_b: &str,
) -> Result<(TrackId, TrackId), CliError> {
    for arg in [track_a, track_b] {
        let id = TrackId(arg.to_string());
        if runtime.session_views.selected_track(&id).is_none() {
            return Err(CliError::new(format!("no track matches {arg}")));
        }
    }
    let a = TrackId(track_a.to_string());
    let b = TrackId(track_b.to_string());
    if a.0 <= b.0 { Ok((a, b)) } else { Ok((b, a)) }
}

/// One pair mutation's report: the pair, the affected count and its label.
fn pair_report(pair: &(TrackId, TrackId), label: &str, count: usize, key: &str) -> Report {
    let json = serde_json::json!({
        "pair": [pair.0.0, pair.1.0],
        key: count,
    });

    let mut table = Table::new();
    table.push("Pair", format!("{}, {}", pair.0.0, pair.1.0));
    table.push(label, count.to_string());

    Report::new(table.lines(), json)
}

/// A store failure, rendered as its English dictionary sentence.
fn store_error(error: StoreError) -> CliError {
    CliError::new(messages::render(&error.to_detail()).text)
}
