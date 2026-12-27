//! The `ReplayGain` Pass use case: one run of `ReplayGain` measurement, either
//! **targeted** — a Track-menu or Album-menu command naming its Track or
//! Album — or **library-wide**: on demand from Settings or after a Library
//! Scan completes, gated by the Settings checkboxes.
//!
//! The pass composes the two measurement building blocks (the
//! [`LoudnessAnalyzer`] port and [`album_aggregate`]) with the store's
//! analysis-fact commit ([`LibraryMutationStore::apply_replaygain_batch`])
//! under one rule set, and this module — exercised entirely through fakes —
//! is where that rule set is asserted:
//!
//! - A targeted pass measures only its target and commits only that target's
//!   values: a Track command never touches the Album aggregate.
//! - A library-wide pass measures unmeasured Tracks only, unless Force; a
//!   Force pass re-measures measured Tracks too. Menu-style commands ignore
//!   that gating entirely — they always measure exactly what their label
//!   says.
//! - A library-wide pass that measured any member of an Album recomputes
//!   that Album's aggregate from the members' values (this pass's
//!   measurements plus already-measured members' stored facts — no
//!   re-decode) and commits it on all its Tracks.
//! - Every batch commits as ONE durable Store change, so an interrupted pass
//!   keeps everything it already committed; resumption is just running it
//!   again.
//! - Measurement always wins over manual edits: the next measurement simply
//!   overwrites, which is why no flag tracks "manually edited".
//! - `ReplayGain` never reaches an audio file: the pass has no writer, and
//!   writing the values into file tags is the explicit Tag Export (ADR 0024).
//!
//! Execution model: analysis is parallel and budgeted. A background command
//! (an Album or the library-wide shape) runs its per-Track analysis through
//! [`run_ordered_parallel`] under one background permit per Track from the
//! shared [`WorkBudget`], while the pass itself — the coordinator — owns
//! every Store read and commit. Workers hold no Store and no session lock;
//! a permit is never held across a Store call. Results commit in work-list
//! order in the existing durable batches of [`PASS_BATCH_SIZE`], so an
//! interrupted pass keeps every batch it already committed and the stored
//! values match the serial shape exactly. A targeted Track command is
//! **interactive**: it takes one permit from the fixed interactive reserve
//! instead, so it never queues behind background analysis, and a running
//! background pass can hand the coordinator to it at a work-unit boundary
//! ([`Self::run_with_boundary`]) without losing its own progress.

use crate::app::cancel_token::CancelToken;
use crate::app::pass_planner::{Eligibility, PassPlanner};
use crate::app::replaygain::{AlbumAggregate, MeasuredMember, album_aggregate};
use crate::app::store::{LibraryMutationStore, LibraryQueryStore};
use crate::app::traits::{LoudnessAnalyzer, ReplayGainTags, RootAvailability, TrackLoudness};
use crate::app::work_budget::{PermitError, WorkBudget};
use crate::app::work_runner::{RunControl, WorkPause, run_ordered_parallel};
use riff_persistence::track::{Track, TrackId};
use std::collections::HashMap;
use std::sync::Arc;

/// How many measured Tracks share one durable store commit — the scan's
/// batch size, so an interrupted pass keeps every batch it already
/// committed.
pub const PASS_BATCH_SIZE: usize = 10;

/// One run of the `ReplayGain` Pass: what to measure and which values to
/// write.
#[derive(Debug, Clone, PartialEq)]
pub enum PassCommand {
    /// Measure one Track's track values and write exactly those. Never
    /// touches the Album aggregate.
    Track(TrackId),
    /// Measure the Album's aggregate over its current Track set and write
    /// the album pair to every member.
    AlbumAggregate {
        album_artist: String,
        album_title: String,
    },
    /// Measure track values for every Track of the Album individually and
    /// write exactly those. Never touches the Album aggregate.
    AlbumTracks {
        album_artist: String,
        album_title: String,
    },
    /// Measure unmeasured Tracks across the Library (every Track when
    /// `force`), writing whichever of the two value kinds the checkboxes
    /// enable. Only the Settings flows construct this variant; the menu
    /// commands are always targeted.
    LibraryWide {
        track_values: bool,
        album_values: bool,
        force: bool,
    },
}

/// How a finished or interrupted pass reports. `measured` counts the Tracks
/// whose values landed in the Store; `skipped` counts Tracks excluded without
/// an analysis failure — already-measured Tracks, and Tracks under an
/// unavailable Library Path; `failed` counts the Targets whose measurement or
/// Store commit did not land, with the first reason carried for the outcome
/// report.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PassReport {
    pub measured: usize,
    pub skipped: usize,
    pub failed: usize,
    pub first_failure: Option<String>,
    pub cancelled: bool,
}

impl PassReport {
    fn fail(&mut self, reason: String) {
        self.failed += 1;
        if self.first_failure.is_none() {
            self.first_failure = Some(reason);
        }
    }
}

/// The `ReplayGain` Pass use case, over the ports it consumes. Construction is
/// manual injection; the worker that drives `run` lives above this seam.
///
/// The analyzer handle is `Arc`-shared and `Sync` so the parallel workers and
/// the coordinator can call the same analyzer concurrently; the Store ports
/// stay owned by the coordinator alone.
pub struct ReplayGainPass {
    analyzer: Arc<dyn LoudnessAnalyzer + Send + Sync>,
    queries: Box<dyn LibraryQueryStore + Send>,
    mutations: Box<dyn LibraryMutationStore + Send>,
    /// Whether a Track's Library Path is available right now; Tracks under an
    /// unavailable root are skipped rather than reported as analysis failures.
    root_availability: Arc<dyn RootAvailability>,
}

/// The measured facts of one Track this pass, kept so an Album's aggregate
/// can combine this pass's measurements with already-measured members'
/// stored facts.
struct Measurement {
    track: Track,
    loudness: TrackLoudness,
}

impl ReplayGainPass {
    pub fn new(
        analyzer: Arc<dyn LoudnessAnalyzer + Send + Sync>,
        queries: Box<dyn LibraryQueryStore + Send>,
        mutations: Box<dyn LibraryMutationStore + Send>,
        root_availability: Arc<dyn RootAvailability>,
    ) -> Self {
        Self {
            analyzer,
            queries,
            mutations,
            root_availability,
        }
    }

    /// Run one pass to completion (or cancellation), reporting progress as
    /// `(done, total)` measurement completions. Everything the pass already
    /// committed stays committed when it comes back cancelled or partial.
    ///
    /// The plain form: the whole command runs with no interactive yield —
    /// the boundary hook sees nothing to run. The service seam drives the
    /// yielding form through [`Self::run_with_boundary`].
    pub fn run(
        &mut self,
        command: &PassCommand,
        cancel: &CancelToken,
        budget: &WorkBudget,
        progress: &mut dyn FnMut(usize, usize),
    ) -> PassReport {
        self.run_with_boundary(command, cancel, budget, progress, &mut |_, _| {})
    }

    /// Run one command with the coordinator yielding at every work-unit
    /// boundary: before each batch commit the runner pauses background
    /// dispatch and `on_boundary` may run one queued interactive command on
    /// this same pass (`&mut Self`, shared analyzer, coordinator-owned Store
    /// mutations) under its own cancel token, then resume the background run.
    ///
    /// `progress` reports only the background command's `(done, total)`;
    /// an interleaved command never writes it.
    pub fn run_with_boundary(
        &mut self,
        command: &PassCommand,
        cancel: &CancelToken,
        budget: &WorkBudget,
        progress: &mut dyn FnMut(usize, usize),
        on_boundary: &mut dyn FnMut(&mut Self, &WorkPause),
    ) -> PassReport {
        match command {
            PassCommand::Track(id) => {
                self.run_track_interactive(id, cancel, budget, Some(progress))
            }
            PassCommand::AlbumAggregate {
                album_artist,
                album_title,
            } => {
                let mut report = PassReport::default();
                self.run_album_target(
                    album_artist,
                    album_title,
                    Aggregate,
                    cancel,
                    budget,
                    progress,
                    &mut report,
                    on_boundary,
                );
                report
            }
            PassCommand::AlbumTracks {
                album_artist,
                album_title,
            } => {
                let mut report = PassReport::default();
                self.run_album_target(
                    album_artist,
                    album_title,
                    TrackValues,
                    cancel,
                    budget,
                    progress,
                    &mut report,
                    on_boundary,
                );
                report
            }
            PassCommand::LibraryWide {
                track_values,
                album_values,
                force,
            } => {
                let mut report = PassReport::default();
                self.run_library_wide_background(
                    *track_values,
                    *album_values,
                    *force,
                    cancel,
                    budget,
                    progress,
                    &mut report,
                    on_boundary,
                );
                report
            }
        }
    }

    /// The interactive targeted Track command: acquire ONE interactive
    /// permit, measure, release the permit, then commit — a permit is never
    /// held across a Store call, and a cancelled waiter never starts the
    /// analyzer.
    ///
    /// No album aggregate is touched, and when driven by a background run's
    /// coordinator the caller supplies a no-op progress so the background
    /// run's cell stays its own.
    pub fn run_track_interactive(
        &mut self,
        id: &TrackId,
        cancel: &CancelToken,
        budget: &WorkBudget,
        progress: Option<&mut dyn FnMut(usize, usize)>,
    ) -> PassReport {
        let mut report = PassReport::default();
        let mut noop_progress = |_: usize, _: usize| {};
        let progress: &mut dyn FnMut(usize, usize) = match progress {
            Some(p) => p,
            None => &mut noop_progress,
        };
        self.run_track_interactive_inner(id, cancel, budget, progress, &mut report);
        report
    }

    fn run_track_interactive_inner(
        &mut self,
        id: &TrackId,
        cancel: &CancelToken,
        budget: &WorkBudget,
        progress: &mut dyn FnMut(usize, usize),
        report: &mut PassReport,
    ) {
        let track = match self.queries.get_track(id) {
            Ok(Some(track)) => track,
            Ok(None) => {
                report.fail("Track is no longer in the library".to_string());
                return;
            }
            Err(e) => {
                report.fail(format!("failed to resolve the Track: {e}"));
                return;
            }
        };
        if !self.root_availability.is_path_available(&track.file_path) {
            report.skipped += 1;
            return;
        }
        progress(0, 1);
        if cancel.is_cancelled() {
            report.cancelled = true;
            return;
        }
        let permit = match budget.acquire_interactive(cancel) {
            Ok(permit) => permit,
            Err(PermitError::Cancelled) => {
                report.cancelled = true;
                return;
            }
        };
        if cancel.is_cancelled() {
            drop(permit);
            report.cancelled = true;
            return;
        }
        let measurement = self.analyzer.measure_track(&track.file_path);
        drop(permit);
        let mut batch = Vec::new();
        match measurement {
            Ok(loudness) => {
                let tags = ReplayGainTags::track_pair(loudness.track_gain_db, loudness.track_peak);
                self.queue_commit(track, &tags, &mut batch, report);
                self.flush(&mut batch, report);
                progress(1, 1);
            }
            Err(e) => {
                report.fail(format!("{}: {e}", track.file_path.display()));
            }
        }
        if cancel.is_cancelled() {
            report.cancelled = true;
        }
    }

    /// The background library-wide shape over the shared budget: parallel
    /// analysis through [`run_ordered_parallel`], results committed in
    /// work-list order in durable batches, with the coordinator yielding to
    /// queued interactive commands at every work-unit boundary.
    #[allow(clippy::too_many_arguments)]
    fn run_library_wide_background(
        &mut self,
        track_values: bool,
        album_values: bool,
        force: bool,
        cancel: &CancelToken,
        budget: &WorkBudget,
        progress: &mut dyn FnMut(usize, usize),
        report: &mut PassReport,
        on_boundary: &mut dyn FnMut(&mut Self, &WorkPause),
    ) {
        let targets = self.plan_library_wide(track_values, album_values, force, cancel, report);
        if report.cancelled {
            return;
        }
        let total = targets.len();
        progress(0, total);
        let analyzer = Arc::clone(&self.analyzer);

        let mut state = RgRunState {
            pass: self,
            report,
            track_values,
            batch: Vec::new(),
            measurements: Vec::new(),
            done: 0,
            total,
            progress,
            store_failed: false,
        };
        let run = run_ordered_parallel(
            &targets,
            budget,
            cancel,
            &mut state,
            // Analysis only: one analyzer call per Track, no Store and no
            // session lock. The runner holds the background permit around
            // this call and releases it before the result is delivered.
            |track| {
                analyzer
                    .measure_track(&track.file_path)
                    .map(|loudness| (track.clone(), loudness))
                    .map_err(|e| format!("{}: {e}", track.file_path.display()))
            },
            // Results arrive in work-list order: record the measurement or
            // failure and commit settled track pairs in durable batches.
            |state, _index, settled| {
                match settled {
                    Ok((track, loudness)) => {
                        state.measurements.push(Measurement {
                            track: track.clone(),
                            loudness,
                        });
                        if state.track_values {
                            let tags = ReplayGainTags::track_pair(
                                loudness.track_gain_db,
                                loudness.track_peak,
                            );
                            state.batch.push(ReplayGainPass::tagged(track, &tags));
                            state.done += 1;
                            (state.progress)(state.done, state.total);
                            if state.batch.len() >= PASS_BATCH_SIZE
                                && !state.pass.flush(&mut state.batch, state.report)
                            {
                                state.store_failed = true;
                                return RunControl::Stop;
                            }
                        } else {
                            state.done += 1;
                            (state.progress)(state.done, state.total);
                        }
                    }
                    Err(reason) => state.report.fail(reason),
                }
                RunControl::Continue
            },
            |state, pause| {
                on_boundary(state.pass, pause);
                RunControl::Continue
            },
        );
        let RgRunState {
            pass,
            report,
            mut batch,
            measurements,
            store_failed,
            ..
        } = state;
        if run.cancelled {
            report.cancelled = true;
        }
        if !store_failed {
            // The settled partial batch commits at the end of the run —
            // including on cancellation, where everything already analyzed
            // and settled stays committed — matching the serial batch loop.
            pass.flush(&mut batch, report);
        }
        if album_values && !measurements.is_empty() {
            pass.recompute_albums(measurements, cancel, report);
        }
    }

    /// Plan the library-wide work list (coordinator-owned Store reads) and
    /// fill in the skipped and cancellation accounting on `report`.
    fn plan_library_wide(
        &self,
        track_values: bool,
        album_values: bool,
        force: bool,
        cancel: &CancelToken,
        report: &mut PassReport,
    ) -> Vec<Track> {
        if !track_values && !album_values {
            // A pass that writes nothing is not a pass; the Settings surface
            // gates the button, and the use case agrees.
            return Vec::new();
        }
        let planner = PassPlanner::with_token(
            self.queries.as_ref(),
            self.root_availability.as_ref(),
            cancel,
        );
        let plan = match planner.plan(|id| match self.queries.get_track(id) {
            Ok(Some(track)) => {
                if !force && track.metadata.replaygain_track_gain.is_some() {
                    Eligibility::Skipped
                } else {
                    Eligibility::Target(track)
                }
            }
            Ok(None) => Eligibility::Ignored,
            Err(e) => {
                report.fail(format!("failed to resolve {}: {e}", id.0));
                Eligibility::Ignored
            }
        }) {
            Ok(plan) => plan,
            Err(e) => {
                report.fail(format!("failed to list the Library: {e}"));
                return Vec::new();
            }
        };
        // Unavailable Library Paths and already-measured Tracks are skipped,
        // never reported as analysis failures; the progress total reflects
        // only eligible Tracks.
        report.skipped += plan.skipped();
        report.cancelled = plan.cancelled;
        plan.targets
    }

    /// An Album command. `Aggregate` measures every member once, computes
    /// the aggregate over the measured members, and commits the album pair to
    /// each of them; `TrackValues` commits each member's own pair as it is
    /// measured. Either shape never commits the other kind of value.
    #[allow(clippy::too_many_arguments)]
    fn run_album_target(
        &mut self,
        album_artist: &str,
        album_title: &str,
        shape: TargetShape,
        cancel: &CancelToken,
        budget: &WorkBudget,
        progress: &mut dyn FnMut(usize, usize),
        report: &mut PassReport,
        on_boundary: &mut dyn FnMut(&mut Self, &WorkPause),
    ) {
        let all_members = match self.queries.album_tracks(album_artist, album_title) {
            Ok(members) => members,
            Err(e) => {
                report.fail(format!("failed to resolve the Album: {e}"));
                return;
            }
        };
        if all_members.is_empty() {
            report.fail("Album is no longer in the library".to_string());
            return;
        }
        let mut unavailable = 0usize;
        let members: Vec<Track> = all_members
            .into_iter()
            .filter(|track| {
                let available = self.root_availability.is_path_available(&track.file_path);
                if !available {
                    unavailable += 1;
                }
                available
            })
            .collect();
        report.skipped += unavailable;
        if members.is_empty() {
            return;
        }
        progress(0, members.len());

        // Parallel measurement: one background permit per member, analysis
        // only in the workers; the coordinator collects settled results in
        // member order. Cancellation stops dispatch, in-flight members
        // finish and settle, and the commit phase below applies the existing
        // per-shape cancel rule over what settled.
        let analyzer = Arc::clone(&self.analyzer);
        let total = members.len();
        let mut measured: Vec<Measurement> = Vec::new();
        let mut done = 0usize;
        let run = run_ordered_parallel(
            &members,
            budget,
            cancel,
            &mut (),
            |track| {
                analyzer
                    .measure_track(&track.file_path)
                    .map(|loudness| (track.clone(), loudness))
                    .map_err(|e| format!("{}: {e}", track.file_path.display()))
            },
            |(), _index, settled| {
                match settled {
                    Ok((track, loudness)) => {
                        measured.push(Measurement { track, loudness });
                        done += 1;
                        progress(done, total);
                    }
                    Err(reason) => report.fail(reason),
                }
                RunControl::Continue
            },
            |(), pause| {
                (on_boundary)(self, pause);
                RunControl::Continue
            },
        );
        if run.cancelled {
            report.cancelled = true;
        }

        let mut batch = Vec::new();
        match shape {
            TrackValues => {
                for measurement in measured {
                    if cancel.is_cancelled() {
                        report.cancelled = true;
                        break;
                    }
                    let Measurement { track, loudness } = measurement;
                    let tags =
                        ReplayGainTags::track_pair(loudness.track_gain_db, loudness.track_peak);
                    self.queue_commit(track, &tags, &mut batch, report);
                }
            }
            Aggregate => {
                let contributions: Vec<_> = measured
                    .iter()
                    .map(|m| (m.loudness, duration_seconds(&m.track)))
                    .collect();
                if self
                    .write_album_pair(
                        &contributions,
                        measured.into_iter().map(|measurement| measurement.track),
                        &mut batch,
                        cancel,
                        report,
                    )
                    .is_none()
                {
                    // Every measurement failed (already reported); the
                    // commits below must not run on nothing.
                    return;
                }
            }
        }
        self.flush(&mut batch, report);
    }

    /// Every Album one of whose members this pass measured gets its
    /// aggregate recomputed — from this pass's measurements plus
    /// already-measured members' stored facts, no re-decode — and committed
    /// on all its Tracks.
    fn recompute_albums(
        &mut self,
        measurements: Vec<Measurement>,
        cancel: &CancelToken,
        report: &mut PassReport,
    ) {
        let mut measured_by_id: HashMap<String, TrackLoudness> = HashMap::new();
        let mut affected: Vec<(String, String)> = Vec::new();
        let mut seen: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();
        for Measurement { track, loudness } in &measurements {
            measured_by_id.insert(track.id.0.clone(), *loudness);
            let key = (
                track.metadata.display_album_artist().into_owned(),
                track.metadata.display_album().into_owned(),
            );
            if seen.insert(key.clone()) {
                affected.push(key);
            }
        }

        let mut batch = Vec::new();
        for (album_artist, album_title) in affected {
            if cancel.is_cancelled() {
                report.cancelled = true;
                break;
            }
            let members: Vec<Track> = match self.queries.album_tracks(&album_artist, &album_title) {
                Ok(members) => members
                    .into_iter()
                    .filter(|member| self.root_availability.is_path_available(&member.file_path))
                    .collect(),
                Err(e) => {
                    report.fail(format!("failed to resolve {album_title}: {e}"));
                    continue;
                }
            };
            if members.is_empty() {
                continue;
            }
            let contributions: Vec<_> = members
                .iter()
                .filter_map(|member| {
                    let loudness = measured_by_id.get(&member.id.0).copied().or_else(|| {
                        member
                            .metadata
                            .replaygain_track_gain
                            .map(|gain| TrackLoudness {
                                track_gain_db: gain,
                                track_peak: member.metadata.replaygain_track_peak.unwrap_or(0.0),
                            })
                    })?;
                    // A stored value can be non-finite only if it arrived from a
                    // file this analyzer never measured — a foreign `inf dB` tag
                    // read back — since a measurement of riff's own is finite by
                    // the port's contract. Weighing one would add its duration to
                    // the Album's energy weight with no sound behind it, so a
                    // member carrying one is absent from the aggregate exactly as
                    // a member whose measurement failed is.
                    (loudness.track_gain_db.is_finite() && loudness.track_peak.is_finite())
                        .then_some((loudness, duration_seconds(member)))
                })
                .collect();
            // Nothing to aggregate over: no member of this Album carried a
            // usable value, so nothing is written for it either.
            self.write_album_pair(
                &contributions,
                members.into_iter(),
                &mut batch,
                cancel,
                report,
            );
        }
        self.flush(&mut batch, report);
    }

    /// Apply the measured facts to the Track's stored metadata and queue it
    /// for the Store commit, flushing a full batch.
    fn queue_commit(
        &mut self,
        track: Track,
        tags: &ReplayGainTags,
        batch: &mut Vec<Track>,
        report: &mut PassReport,
    ) {
        let updated = Self::tagged(track, tags);
        batch.push(updated);
        if batch.len() >= PASS_BATCH_SIZE {
            self.flush(batch, report);
        }
    }

    /// Apply measured tags to a copy of the Track for the Store commit.
    fn tagged(track: Track, tags: &ReplayGainTags) -> Track {
        let mut updated = track;
        tags.apply_to(&mut updated.metadata);
        updated
    }

    /// Commit the queued analysis facts as one durable Store change and count
    /// the outcome.
    fn flush(&mut self, batch: &mut Vec<Track>, report: &mut PassReport) -> bool {
        if batch.is_empty() {
            return true;
        }
        let count = batch.len();
        let landed = match self.mutations.apply_replaygain_batch(batch) {
            Ok(_) => {
                report.measured += count;
                true
            }
            Err(e) => {
                // Every fact in the batch failed to land — one reason, `count`
                // failures.
                if report.first_failure.is_none() {
                    report.first_failure =
                        Some(format!("failed to commit the measured values: {e}"));
                }
                report.failed += count;
                false
            }
        };
        batch.clear();
        landed
    }

    /// Aggregate `contributions` into the Album's shared pair and commit it to
    /// every member, cancel-guarded at each member.
    ///
    /// The Album's two write shapes share this step: a targeted Album command
    /// hands it the members it just measured, and the library-wide pass's
    /// recompute hands it the members it resolved from the Store. Both differ
    /// only in where their contributions came from and in what a missing
    /// aggregate means — this module's two callers keep both of those outside
    /// the fold, which is why the aggregate comes back rather than being
    /// turned into a report entry here.
    ///
    /// `None` means there was nothing to aggregate: no member carried a
    /// positive duration, so no member is written at all.
    fn write_album_pair(
        &mut self,
        contributions: &[MeasuredMember],
        members: impl Iterator<Item = Track>,
        batch: &mut Vec<Track>,
        cancel: &CancelToken,
        report: &mut PassReport,
    ) -> Option<AlbumAggregate> {
        let aggregate = album_aggregate(contributions)?;
        let tags = ReplayGainTags::album_pair(aggregate.album_gain_db, aggregate.album_peak);
        for member in members {
            if cancel.is_cancelled() {
                report.cancelled = true;
                break;
            }
            self.queue_commit(member, &tags, batch, report);
        }
        Some(aggregate)
    }
}

/// Which values an Album command writes: the members' own pairs, or the
/// Album's shared pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetShape {
    TrackValues,
    Aggregate,
}
use TargetShape::{Aggregate, TrackValues};

/// A member's energy weight: its duration in seconds. A Track the store
/// knows no duration for weighs nothing — it cannot contribute energy it
/// never declared.
fn duration_seconds(track: &Track) -> f32 {
    track.duration.map_or(0.0, |d| d.as_secs_f32())
}

/// Run state shared by the parallel library-wide run's coordinator closures:
/// the pass (for Store commits), the report, and the settled work-list-order
/// batch and measurements.
struct RgRunState<'a> {
    pass: &'a mut ReplayGainPass,
    report: &'a mut PassReport,
    track_values: bool,
    batch: Vec<Track>,
    measurements: Vec<Measurement>,
    done: usize,
    total: usize,
    progress: &'a mut dyn FnMut(usize, usize),
    store_failed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::errors::LibraryError;
    use crate::app::store::{FullScanSummary, ReplayGainWrite, SmartPlaylistTree, StoreError};
    use crate::app::work_budget::LoadProfile;
    use crate::test_support::{AlwaysAvailable, FnRootAvailability};
    use riff_persistence::playlist::PlaylistId;
    use riff_persistence::test_support::{StubLibraryMutationStore, StubLibraryQueryStore};
    use riff_persistence::track::TrackMetadata;
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    // --- Fakes ------------------------------------------------------------------

    /// The fake library behind the query port: tracks by id, album
    /// memberships, and the flat id list, shared with the test for seeding
    /// and assertions.
    #[derive(Default)]
    struct FakeLibrary {
        tracks: Vec<Track>,
        albums: HashMap<(String, String), Vec<String>>,
    }

    impl FakeLibrary {
        fn stub(self) -> StubLibraryQueryStore {
            let tracks: HashMap<String, Track> = self
                .tracks
                .into_iter()
                .map(|t| (t.id.0.clone(), t))
                .collect();
            let albums = Arc::new(self.albums);
            let tracks = Arc::new(tracks);
            let by_id = Arc::clone(&tracks);
            let by_album = Arc::clone(&tracks);
            StubLibraryQueryStore::new(move |id| by_id.get(&id.0).cloned())
                .with_album_tracks(move |artist, title| {
                    albums
                        .get(&(artist.to_string(), title.to_string()))
                        .map(|ids| {
                            ids.iter()
                                .filter_map(|id| by_album.get(id).cloned())
                                .collect()
                        })
                        .unwrap_or_default()
                })
                .with_all_track_ids(move || {
                    // Path-ascending, the canonical flat ordering.
                    let mut ids: Vec<String> = tracks.keys().cloned().collect();
                    ids.sort();
                    ids.into_iter().map(TrackId).collect()
                })
        }
    }

    /// The fake analyzer: canned measurements per path, call recording, and
    /// named failures. `cancel_after` cancels a run token once the given
    /// number of measurements has run, so a test can interrupt a pass
    /// mid-flight.
    struct FakeAnalyzer {
        canned: HashMap<String, TrackLoudness>,
        fail: HashSet<String>,
        calls: Mutex<Vec<String>>,
        cancel_after: Option<(CancelToken, usize)>,
    }

    impl FakeAnalyzer {
        fn new(canned: HashMap<String, TrackLoudness>) -> Self {
            Self {
                canned,
                fail: HashSet::new(),
                calls: Mutex::new(Vec::new()),
                cancel_after: None,
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl LoudnessAnalyzer for FakeAnalyzer {
        fn measure_track(&self, path: &std::path::Path) -> Result<TrackLoudness, LibraryError> {
            let key = path.to_string_lossy().to_string();
            self.calls.lock().unwrap().push(key.clone());
            if let Some((cancel, after)) = &self.cancel_after
                && self.calls.lock().unwrap().len() >= *after
            {
                cancel.cancel();
            }
            if self.fail.contains(&key) {
                return Err(LibraryError::Loudness("measurement failed".to_string()));
            }
            Ok(self.canned.get(&key).copied().unwrap_or(TrackLoudness {
                track_gain_db: -6.0,
                track_peak: 0.5,
            }))
        }
    }

    /// The fake store mutations: every `ReplayGain` batch commit is recorded;
    /// an armed failure fails every commit. The writes this pass never makes
    /// delegate to the shared no-op stub, so their no-op bodies are spelled
    /// once, in `riff-persistence`, instead of once per suite.
    struct FakeMutations {
        batches: Mutex<Vec<Vec<Track>>>,
        fail: AtomicBool,
        noop: StubLibraryMutationStore,
    }

    impl FakeMutations {
        fn new() -> Self {
            Self {
                batches: Mutex::new(Vec::new()),
                fail: AtomicBool::new(false),
                noop: StubLibraryMutationStore::default(),
            }
        }

        fn committed(&self) -> Vec<Vec<Track>> {
            self.batches.lock().unwrap().clone()
        }

        fn committed_flat(&self) -> Vec<Track> {
            self.committed().into_iter().flatten().collect()
        }
    }

    impl LibraryMutationStore for FakeMutations {
        fn apply_scan_batch(&mut self, tracks: &[Track]) -> Result<usize, StoreError> {
            self.noop.apply_scan_batch(tracks)
        }

        fn record_track_played(
            &mut self,
            id: &TrackId,
            played_at: std::time::SystemTime,
        ) -> Result<bool, StoreError> {
            self.noop.record_track_played(id, played_at)
        }

        fn set_track_favorite(&mut self, id: &TrackId, favorite: bool) -> Result<bool, StoreError> {
            self.noop.set_track_favorite(id, favorite)
        }

        fn apply_tag_refresh(
            &mut self,
            track: &Track,
            replaygain: ReplayGainWrite,
        ) -> Result<(), StoreError> {
            self.noop.apply_tag_refresh(track, replaygain)
        }

        fn apply_replaygain_batch(&mut self, tracks: &[Track]) -> Result<usize, StoreError> {
            self.batches.lock().unwrap().push(tracks.to_vec());
            if self.fail.load(Ordering::Relaxed) {
                return Err(StoreError::InvalidOperation("store is dead".to_string()));
            }
            Ok(tracks.len())
        }

        fn recompute_track_path_keys(
            &mut self,
            policy: riff_persistence::path_identity::PathIdentityPolicy,
        ) -> Result<usize, StoreError> {
            self.noop.recompute_track_path_keys(policy)
        }

        fn rebuild_track_path_keys(&mut self) -> Result<usize, StoreError> {
            self.noop.rebuild_track_path_keys()
        }

        fn remove_library_path(&mut self, root: &std::path::Path) -> Result<usize, StoreError> {
            self.noop.remove_library_path(root)
        }

        fn clear_library(&mut self) -> Result<usize, StoreError> {
            self.noop.clear_library()
        }

        fn record_full_scan_completed(
            &mut self,
            summary: FullScanSummary,
        ) -> Result<(), StoreError> {
            self.noop.record_full_scan_completed(summary)
        }

        fn stamp_metadata_version(&mut self, version: u32) -> Result<(), StoreError> {
            self.noop.stamp_metadata_version(version)
        }

        fn save_smart_playlist(
            &mut self,
            id: Option<&PlaylistId>,
            name: &str,
            tree: &SmartPlaylistTree,
        ) -> Result<PlaylistId, StoreError> {
            self.noop.save_smart_playlist(id, name, tree)
        }

        fn rename_smart_playlist(
            &mut self,
            id: &PlaylistId,
            new_name: &str,
        ) -> Result<bool, StoreError> {
            self.noop.rename_smart_playlist(id, new_name)
        }

        fn delete_smart_playlist(&mut self, id: &PlaylistId) -> Result<bool, StoreError> {
            self.noop.delete_smart_playlist(id)
        }

        fn duplicate_smart_playlist(
            &mut self,
            id: &PlaylistId,
        ) -> Result<Option<PlaylistId>, StoreError> {
            self.noop.duplicate_smart_playlist(id)
        }
    }

    // --- Fixtures ---------------------------------------------------------------

    fn track(path: &str, album: Option<(&str, &str)>) -> Track {
        let mut metadata = TrackMetadata::default();
        if let Some((artist, title)) = album {
            metadata.album = Some(title.to_string());
            metadata.album_artist = Some(artist.to_string());
        }
        Track::fresh_scan(
            TrackId(path.to_string()),
            std::path::PathBuf::from(path),
            metadata,
            Some(Duration::from_secs(2)),
            None,
            None,
            None,
        )
    }

    fn loudness(gain_db: f32, peak: f32) -> TrackLoudness {
        TrackLoudness {
            track_gain_db: gain_db,
            track_peak: peak,
        }
    }

    /// The fixture library: three tracks in Album A, one in Album B. The
    /// fake analyzer measures everything at −6 dB / 0.5 unless canned.
    fn fixture() -> (FakeLibrary, HashMap<String, TrackLoudness>) {
        let mut library = FakeLibrary::default();
        library
            .tracks
            .push(track("music/a1.flac", Some(("Artist A", "Album A"))));
        library
            .tracks
            .push(track("music/a2.flac", Some(("Artist A", "Album A"))));
        library
            .tracks
            .push(track("music/a3.flac", Some(("Artist A", "Album A"))));
        library
            .tracks
            .push(track("music/b1.flac", Some(("Artist B", "Album B"))));
        library.albums.insert(
            ("Artist A".to_string(), "Album A".to_string()),
            vec![
                "music/a1.flac".to_string(),
                "music/a2.flac".to_string(),
                "music/a3.flac".to_string(),
            ],
        );
        library.albums.insert(
            ("Artist B".to_string(), "Album B".to_string()),
            vec!["music/b1.flac".to_string()],
        );
        (library, HashMap::new())
    }

    /// The wired pass with handles back to the fakes for assertions. Each
    /// fake sits behind the shared lock cell the forwarding family forwards,
    /// so the seam owns one handle and the test keeps the other.
    struct Wired {
        pass: ReplayGainPass,
        analyzer: Arc<Mutex<FakeAnalyzer>>,
        mutations: Arc<Mutex<FakeMutations>>,
    }

    fn wire(library: FakeLibrary, analyzer: FakeAnalyzer) -> Wired {
        wire_with_availability(library, analyzer, Arc::new(AlwaysAvailable))
    }

    fn wire_with_availability(
        library: FakeLibrary,
        analyzer: FakeAnalyzer,
        root_availability: Arc<dyn RootAvailability>,
    ) -> Wired {
        let analyzer = Arc::new(Mutex::new(analyzer));
        let mutations = Arc::new(Mutex::new(FakeMutations::new()));
        let pass = ReplayGainPass::new(
            Arc::new(analyzer.clone()),
            Box::new(library.stub()),
            Box::new(mutations.clone()),
            root_availability,
        );
        Wired {
            pass,
            analyzer,
            mutations,
        }
    }

    fn no_progress() -> impl FnMut(usize, usize) {
        |_, _| {}
    }

    /// A deterministic single-core budget: one worker and one background
    /// permit, so the parallel pass behaves serially for exact-count tests.
    fn serial_budget() -> WorkBudget {
        WorkBudget::with_cores(LoadProfile::Light, 1)
    }

    // --- Targeted Track command ---------------------------------------------------

    /// A Track command measures and commits exactly that Track's track
    /// values; the Album aggregate is untouched — no album pair is committed
    /// anywhere.
    #[test]
    fn a_track_command_measures_and_writes_exactly_that_track() {
        let (library, canned) = fixture();
        let mut wired = wire(library, FakeAnalyzer::new(canned));

        let report = wired.pass.run(
            &PassCommand::Track(TrackId("music/a1.flac".to_string())),
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(report.measured, 1);
        assert_eq!(report.failed, 0);
        assert_eq!(
            wired.analyzer.lock().unwrap().calls(),
            vec!["music/a1.flac".to_string()]
        );

        let committed = wired.mutations.lock().unwrap().committed_flat();
        assert_eq!(committed.len(), 1);
        assert_eq!(committed[0].id.0, "music/a1.flac");
        assert_eq!(committed[0].metadata.replaygain_track_gain, Some(-6.0));
        assert_eq!(committed[0].metadata.replaygain_track_peak, Some(0.5));
        assert_eq!(
            committed[0].metadata.replaygain_album_gain, None,
            "a Track command never commits the Album aggregate"
        );
        assert_eq!(committed[0].metadata.replaygain_album_peak, None);
    }

    /// A Track the library no longer carries is reported, not silently
    /// dropped.
    #[test]
    fn a_track_command_on_an_unknown_track_reports_the_failure() {
        let (library, canned) = fixture();
        let mut wired = wire(library, FakeAnalyzer::new(canned));

        let report = wired.pass.run(
            &PassCommand::Track(TrackId("music/gone.flac".to_string())),
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(report.measured, 0);
        assert_eq!(report.failed, 1);
        assert_eq!(
            report.first_failure.as_deref(),
            Some("Track is no longer in the library")
        );
        assert!(
            wired.mutations.lock().unwrap().committed().is_empty(),
            "nothing is committed for an unknown Track"
        );
    }

    // --- Targeted Album commands ----------------------------------------------------

    /// An Album aggregate command measures every member once and commits the
    /// album pair — the energy-weighted aggregate, the max peak — to every
    /// member. No track pairs are committed.
    #[test]
    fn an_album_aggregate_command_commits_the_album_pair_to_every_member() {
        let (mut library, mut canned) = fixture();
        // The worked example: a1 and a3 at −9.03 LUFS for 2 s each, a2 at
        // −15.03 LUFS for 1 s (duration lives on the store tracks) — the
        // aggregate lands at −8.26 dB against the −18 reference, peak 0.5.
        canned.insert("music/a1.flac".to_string(), loudness(-8.9689, 0.5));
        canned.insert("music/a2.flac".to_string(), loudness(-2.9691, 0.25));
        canned.insert("music/a3.flac".to_string(), loudness(-8.9689, 0.5));
        library.tracks[1].duration = Some(Duration::from_secs(1));
        let mut wired = wire(library, FakeAnalyzer::new(canned));

        let report = wired.pass.run(
            &PassCommand::AlbumAggregate {
                album_artist: "Artist A".to_string(),
                album_title: "Album A".to_string(),
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(report.measured, 3, "every member lands the album pair");
        assert_eq!(report.failed, 0);

        let committed = wired.mutations.lock().unwrap().committed_flat();
        assert_eq!(committed.len(), 3, "every member commits the album pair");
        for row in &committed {
            assert_eq!(
                row.metadata.replaygain_track_gain, None,
                "an aggregate command commits no track values ({})",
                row.id.0
            );
            assert!(
                (row.metadata.replaygain_album_gain.unwrap() - (-8.26)).abs() < 0.01,
                "on {}",
                row.id.0
            );
            assert!(
                (row.metadata.replaygain_album_peak.unwrap() - 0.5).abs() < 1e-6,
                "on {}",
                row.id.0
            );
        }
        assert_eq!(
            wired.analyzer.lock().unwrap().calls().len(),
            3,
            "one decode per member"
        );
    }

    /// A targeted Album command whose every member fails to measure writes
    /// nothing: the aggregate has nothing to describe, so no file write and no
    /// Store commit happen, and each failure is reported on its own. This is
    /// the targeted command's aggregate-failure branch, which ends the command
    /// rather than skipping to the next Album.
    #[test]
    fn an_album_aggregate_command_whose_every_measurement_fails_writes_nothing() {
        let (library, canned) = fixture();
        let mut analyzer = FakeAnalyzer::new(canned);
        for path in ["music/a1.flac", "music/a2.flac", "music/a3.flac"] {
            analyzer.fail.insert(path.to_string());
        }
        let mut wired = wire(library, analyzer);

        let report = wired.pass.run(
            &PassCommand::AlbumAggregate {
                album_artist: "Artist A".to_string(),
                album_title: "Album A".to_string(),
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(report.measured, 0, "nothing lands");
        assert_eq!(report.failed, 3, "each failed measurement is reported");
        assert!(
            wired.mutations.lock().unwrap().committed().is_empty(),
            "and no Store commit happens"
        );
    }

    /// The library-wide pass's recompute skips an Album whose aggregate comes
    /// back empty — every member carries no duration, so there is no energy to
    /// weigh — and still writes the Albums around it. This is the recompute
    /// step's aggregate-failure branch, which continues rather than ending the
    /// pass.
    #[test]
    fn a_library_wide_pass_skips_an_album_with_nothing_to_aggregate() {
        let mut library = FakeLibrary::default();
        for path in ["music/a1.flac", "music/a2.flac", "music/a3.flac"] {
            library
                .tracks
                .push(track(path, Some(("Artist A", "Album A"))));
        }
        // Album B's only member declares no duration, so it weighs nothing.
        let mut b1 = track("music/b1.flac", Some(("Artist B", "Album B")));
        b1.duration = None;
        library.tracks.push(b1);
        library.albums.insert(
            ("Artist A".to_string(), "Album A".to_string()),
            vec![
                "music/a1.flac".to_string(),
                "music/a2.flac".to_string(),
                "music/a3.flac".to_string(),
            ],
        );
        library.albums.insert(
            ("Artist B".to_string(), "Album B".to_string()),
            vec!["music/b1.flac".to_string()],
        );
        let mut wired = wire(library, FakeAnalyzer::new(HashMap::new()));

        let report = wired.pass.run(
            &PassCommand::LibraryWide {
                track_values: true,
                album_values: true,
                force: false,
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        // Four track pairs, then Album A's three album pairs; Album B's
        // aggregate is empty so it is skipped.
        assert_eq!(report.measured, 7, "4 track pairs + Album A's 3 members");
        assert_eq!(report.failed, 0);
        let committed = wired.mutations.lock().unwrap().committed_flat();
        assert_eq!(
            committed
                .iter()
                .filter(|track| track.id.0.starts_with("music/a"))
                .count(),
            6,
            "Album A's members commit both their own pair and the album pair"
        );
        assert_eq!(
            committed
                .iter()
                .filter(|track| track.id.0.starts_with("music/b"))
                .count(),
            1,
            "Album B's member commits only its own pair — its aggregate is empty"
        );
        let batches: Vec<usize> = wired
            .mutations
            .lock()
            .unwrap()
            .committed()
            .into_iter()
            .map(|batch| batch.len())
            .collect();
        assert_eq!(
            batches,
            vec![4, 3],
            "the track pairs commit as one batch, Album A's aggregate as the next"
        );
    }

    /// An Album tracks command fills in every member's own pair and commits
    /// no aggregate anywhere.
    #[test]
    fn an_album_tracks_command_fills_track_values_for_every_member() {
        let (library, canned) = fixture();
        let mut wired = wire(library, FakeAnalyzer::new(canned));

        let report = wired.pass.run(
            &PassCommand::AlbumTracks {
                album_artist: "Artist A".to_string(),
                album_title: "Album A".to_string(),
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(report.measured, 3);
        let committed = wired.mutations.lock().unwrap().committed_flat();
        assert_eq!(committed.len(), 3);
        for row in &committed {
            assert_eq!(
                row.metadata.replaygain_track_gain,
                Some(-6.0),
                "on {}",
                row.id.0
            );
            assert_eq!(
                row.metadata.replaygain_track_peak,
                Some(0.5),
                "on {}",
                row.id.0
            );
            assert_eq!(
                row.metadata.replaygain_album_gain, None,
                "a tracks command commits no aggregate ({})",
                row.id.0
            );
        }
    }

    // --- Library-wide pass ------------------------------------------------------------

    /// The library-wide shape skips measured Tracks; Force re-measures them.
    #[test]
    fn library_wide_skips_measured_tracks_and_force_remeasures_them() {
        let (mut library, canned) = fixture();
        library.tracks[0].metadata.replaygain_track_gain = Some(-9.0);
        library.tracks[0].metadata.replaygain_track_peak = Some(0.4);
        let mut wired = wire(library, FakeAnalyzer::new(canned));

        let report = wired.pass.run(
            &PassCommand::LibraryWide {
                track_values: true,
                album_values: false,
                force: false,
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );
        assert_eq!(report.measured, 3, "the three unmeasured tracks");
        assert_eq!(report.skipped, 1, "a1 is already measured");
        let measured_paths: Vec<String> = wired.analyzer.lock().unwrap().calls();
        assert!(!measured_paths.contains(&"music/a1.flac".to_string()));

        // The same pass under Force re-measures everything.
        let (library, canned) = {
            let mut library = FakeLibrary::default();
            library
                .tracks
                .push(track("music/a1.flac", Some(("Artist A", "Album A"))));
            library
                .tracks
                .push(track("music/a2.flac", Some(("Artist A", "Album A"))));
            library
                .tracks
                .push(track("music/a3.flac", Some(("Artist A", "Album A"))));
            library
                .tracks
                .push(track("music/b1.flac", Some(("Artist B", "Album B"))));
            library.tracks[0].metadata.replaygain_track_gain = Some(-9.0);
            library.tracks[0].metadata.replaygain_track_peak = Some(0.4);
            library.albums.insert(
                ("Artist A".to_string(), "Album A".to_string()),
                vec![
                    "music/a1.flac".to_string(),
                    "music/a2.flac".to_string(),
                    "music/a3.flac".to_string(),
                ],
            );
            library.albums.insert(
                ("Artist B".to_string(), "Album B".to_string()),
                vec!["music/b1.flac".to_string()],
            );
            (library, HashMap::new())
        };
        let mut wired = wire(library, FakeAnalyzer::new(canned));
        let report = wired.pass.run(
            &PassCommand::LibraryWide {
                track_values: true,
                album_values: false,
                force: true,
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );
        assert_eq!(
            report.measured, 4,
            "Force re-measures the measured track too"
        );
        assert_eq!(report.skipped, 0);
        assert!(
            wired
                .analyzer
                .lock()
                .unwrap()
                .calls()
                .contains(&"music/a1.flac".to_string())
        );
    }

    /// A library-wide pass that measured any member of an Album recomputes
    /// that Album's aggregate — from this pass's measurements plus
    /// already-measured members' stored facts, no re-decode — and rewrites
    /// it on all its Tracks, the previously-measured member included.
    #[test]
    fn a_library_wide_pass_recomputes_the_album_aggregate_on_all_its_tracks() {
        let (mut library, mut canned) = fixture();
        // a1 was measured long ago: its facts live in the store.
        library.tracks[0].metadata.replaygain_track_gain = Some(-8.9689);
        library.tracks[0].metadata.replaygain_track_peak = Some(0.5);
        // Durations: a1 2 s (fixture default), a2 1 s.
        library.tracks[1].duration = Some(Duration::from_secs(1));
        // The analyzer measures only the unmeasured members.
        canned.insert("music/a2.flac".to_string(), loudness(-2.9691, 0.25));
        canned.insert("music/a3.flac".to_string(), loudness(-8.9689, 0.5));
        let mut wired = wire(library, FakeAnalyzer::new(canned));

        let report = wired.pass.run(
            &PassCommand::LibraryWide {
                track_values: true,
                album_values: true,
                force: false,
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(
            report.measured, 7,
            "two track pairs + Album A's three album pairs + b1's track pair and aggregate"
        );
        assert_eq!(report.skipped, 1);

        let committed = wired.mutations.lock().unwrap().committed_flat();
        // a2 and a3 carry both kinds; a1 — measured in an earlier pass — is
        // committed with the album pair only.
        let a1_row = committed
            .iter()
            .find(|t| t.id.0 == "music/a1.flac")
            .expect("a1's aggregate is committed");
        assert!(
            (a1_row.metadata.replaygain_album_gain.unwrap() - (-8.26)).abs() < 0.01,
            "a1 carries the recomputed album pair"
        );
        assert!((a1_row.metadata.replaygain_album_peak.unwrap() - 0.5).abs() < 1e-6);
        assert!(
            (a1_row.metadata.replaygain_track_gain.unwrap() - (-8.9689)).abs() < 0.001,
            "a1's stored track pair survives the rewrite"
        );
        let a2_rows: Vec<&Track> = committed
            .iter()
            .filter(|t| t.id.0 == "music/a2.flac")
            .collect();
        assert_eq!(
            a2_rows.len(),
            2,
            "a2's track pair, then the album-pair rewrite"
        );
        assert_eq!(
            a2_rows[0].metadata.replaygain_track_gain,
            Some(-2.9691),
            "the track pair first"
        );
        assert!(
            (a2_rows[1].metadata.replaygain_album_gain.unwrap() - (-8.26)).abs() < 0.01,
            "then the album pair"
        );
    }

    /// An Album none of whose members this pass measured is left alone: no
    /// recompute, no rewrite. Album A's members all carry stored gains, so
    /// the pass skips them entirely; only Album B's member gets measured.
    #[test]
    fn a_library_wide_pass_leaves_untouched_albums_alone() {
        let mut library = FakeLibrary::default();
        for path in ["music/a1.flac", "music/a2.flac", "music/a3.flac"] {
            let mut t = track(path, Some(("Artist A", "Album A")));
            t.metadata.replaygain_track_gain = Some(-6.0);
            t.metadata.replaygain_track_peak = Some(0.5);
            library.tracks.push(t);
        }
        library
            .tracks
            .push(track("music/b1.flac", Some(("Artist B", "Album B"))));
        library.albums.insert(
            ("Artist A".to_string(), "Album A".to_string()),
            vec![
                "music/a1.flac".to_string(),
                "music/a2.flac".to_string(),
                "music/a3.flac".to_string(),
            ],
        );
        library.albums.insert(
            ("Artist B".to_string(), "Album B".to_string()),
            vec!["music/b1.flac".to_string()],
        );
        let mut wired = wire(library, FakeAnalyzer::new(HashMap::new()));

        let report = wired.pass.run(
            &PassCommand::LibraryWide {
                track_values: true,
                album_values: true,
                force: false,
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(report.measured, 2, "b1's track pair + Album B's aggregate");
        assert_eq!(report.skipped, 3);
        let committed = wired.mutations.lock().unwrap().committed_flat();
        assert!(
            !committed.iter().any(|t| t.id.0.starts_with("music/a")),
            "Album A was not measured, so it is not committed"
        );
    }

    /// A member whose stored gain could not have come from this analyzer — a
    /// foreign `inf dB` tag read back — contributes neither energy nor duration
    /// weight to its Album's aggregate, so it cannot drag the shared pair toward
    /// silence with no sound behind it. The Album pair is still written on that
    /// member, and it is finite.
    #[test]
    fn a_non_finite_stored_gain_is_absent_from_the_album_aggregate() {
        let (mut library, mut canned) = fixture();
        library.tracks[0].metadata.replaygain_track_gain = Some(f32::INFINITY);
        library.tracks[0].metadata.replaygain_track_peak = Some(0.0);
        // b1 carries a normal measurement, so Album B is not this pass's work.
        library.tracks[3].metadata.replaygain_track_gain = Some(-6.0);
        library.tracks[3].metadata.replaygain_track_peak = Some(0.5);
        // The worked example's two members: a2 −8.97 dB over 2 s, a3 −2.97 dB
        // over 1 s. a1's 2 s of infinite gain weighs nothing.
        library.tracks[2].duration = Some(Duration::from_secs(1));
        canned.insert("music/a2.flac".to_string(), loudness(-8.9689, 0.5));
        canned.insert("music/a3.flac".to_string(), loudness(-2.9691, 0.25));
        let mut wired = wire(library, FakeAnalyzer::new(canned));

        let report = wired.pass.run(
            &PassCommand::LibraryWide {
                track_values: false,
                album_values: true,
                force: false,
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(
            report.measured, 3,
            "Album A's three members land the shared pair"
        );
        assert_eq!(report.skipped, 2, "a1 and b1 already carry a value");
        assert_eq!(report.failed, 0);

        let committed = wired.mutations.lock().unwrap().committed_flat();
        let a1_row = committed
            .iter()
            .find(|t| t.id.0 == "music/a1.flac")
            .expect("a1 carries the Album's pair like every other member");
        let album_gain = a1_row
            .metadata
            .replaygain_album_gain
            .expect("the album pair is committed");
        assert!(
            album_gain.is_finite(),
            "the committed pair is one a player can honor, got {album_gain}"
        );
        assert!(
            (album_gain - (-7.72)).abs() < 0.05,
            "the aggregate is the two weighted members alone, not diluted by a1, got {album_gain}"
        );
        assert!((a1_row.metadata.replaygain_album_peak.unwrap() - 0.5).abs() < 1e-6);
    }

    /// Measurement always wins over manual edits: a hand-set value is simply
    /// overwritten by the next measurement, and Force is the way to get
    /// there.
    #[test]
    fn measurement_wins_over_manual_edits() {
        let (mut library, canned) = fixture();
        library.tracks[1].metadata.replaygain_track_gain = Some(-1.0);
        library.tracks[1].metadata.replaygain_track_peak = Some(0.1);
        library.tracks[1].metadata.replaygain_album_gain = Some(-2.0);
        library.tracks[1].metadata.replaygain_album_peak = Some(0.2);
        let mut wired = wire(library, FakeAnalyzer::new(canned));

        let report = wired.pass.run(
            &PassCommand::LibraryWide {
                track_values: true,
                album_values: true,
                force: true,
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(
            report.measured, 8,
            "four track pairs + Album A's and Album B's aggregates"
        );
        let committed = wired.mutations.lock().unwrap().committed_flat();
        let a2_rows: Vec<&Track> = committed
            .iter()
            .filter(|t| t.id.0 == "music/a2.flac")
            .collect();
        assert_eq!(
            a2_rows.len(),
            2,
            "a2's track-pair commit, then the album-pair commit"
        );
        assert_eq!(
            a2_rows[0].metadata.replaygain_track_gain,
            Some(-6.0),
            "the measured value won over the manual edit"
        );
        assert!(
            (a2_rows[1].metadata.replaygain_album_gain.unwrap() - (-6.0)).abs() < 0.01,
            "the recomputed aggregate won"
        );
    }

    // --- Failure isolation -------------------------------------------------------------

    /// A measurement failure is reported the same way: reported, skipped,
    /// and nothing committed for that Track.
    #[test]
    fn a_measurement_failure_is_reported_and_commits_nothing_for_that_track() {
        let (mut library, _canned) = fixture();
        library.tracks[2].metadata.replaygain_track_gain = Some(-9.0);
        library.tracks[2].metadata.replaygain_track_peak = Some(0.4);
        let mut analyzer = FakeAnalyzer::new(HashMap::new());
        analyzer.fail.insert("music/a2.flac".to_string());
        let mut wired = wire(library, analyzer);

        let report = wired.pass.run(
            &PassCommand::LibraryWide {
                track_values: true,
                album_values: false,
                force: false,
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(report.measured, 2, "a1 and b1 measured; only a2 failed");
        assert_eq!(report.failed, 1);
        assert!(report.first_failure.unwrap().contains("measurement failed"));
        let committed = wired.mutations.lock().unwrap().committed_flat();
        assert_eq!(committed.len(), 2);
        assert!(
            !committed.iter().any(|t| t.id.0 == "music/a2.flac"),
            "the failed Track commits nothing"
        );
    }

    /// A store-commit failure is reported: the pass claims nothing landed.
    #[test]
    fn a_store_commit_failure_is_reported() {
        let (library, canned) = fixture();
        let mut wired = wire(library, FakeAnalyzer::new(canned));
        wired
            .mutations
            .lock()
            .unwrap()
            .fail
            .store(true, Ordering::Relaxed);

        let report = wired.pass.run(
            &PassCommand::Track(TrackId("music/a1.flac".to_string())),
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(report.measured, 0);
        assert_eq!(report.failed, 1);
        assert!(report.first_failure.unwrap().contains("store is dead"));
    }

    // --- Batching and interruption ------------------------------------------------------

    /// Commits are batched in tens, the scan's prior art.
    #[test]
    fn commits_are_batched_in_tens() {
        let mut library = FakeLibrary::default();
        for i in 0..25 {
            library
                .tracks
                .push(track(&format!("music/t{i:02}.flac"), None));
        }
        let mut wired = wire(library, FakeAnalyzer::new(HashMap::new()));

        let report = wired.pass.run(
            &PassCommand::LibraryWide {
                track_values: true,
                album_values: false,
                force: false,
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(report.measured, 25);
        let batches = wired.mutations.lock().unwrap().committed();
        let sizes: Vec<usize> = batches.iter().map(std::vec::Vec::len).collect();
        assert_eq!(sizes, vec![10, 10, 5], "the scan's batch shape");
    }

    /// An interrupted pass keeps everything it already committed: the store
    /// holds the first batch, the report says cancelled, and nothing after
    /// the interruption is claimed.
    #[test]
    fn an_interrupted_pass_keeps_its_committed_batches() {
        let mut library = FakeLibrary::default();
        for i in 0..25 {
            library
                .tracks
                .push(track(&format!("music/t{i:02}.flac"), None));
        }
        let cancel = CancelToken::new();
        let mut analyzer = FakeAnalyzer::new(HashMap::new());
        analyzer.cancel_after = Some((cancel.clone(), 10));
        let mut wired = wire(library, analyzer);

        let report = wired.pass.run(
            &PassCommand::LibraryWide {
                track_values: true,
                album_values: false,
                force: false,
            },
            &cancel,
            &serial_budget(),
            &mut no_progress(),
        );

        assert!(report.cancelled, "the pass reports its interruption");
        assert_eq!(report.measured, 10, "exactly the first committed batch");
        let batches = wired.mutations.lock().unwrap().committed();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].len(), 10);
    }

    /// Neither checkbox enabled: the pass is a no-op, not a full-library
    /// decode that writes nothing.
    #[test]
    fn a_library_wide_pass_with_neither_checkbox_enabled_does_nothing() {
        let (library, canned) = fixture();
        let mut wired = wire(library, FakeAnalyzer::new(canned));

        let report = wired.pass.run(
            &PassCommand::LibraryWide {
                track_values: false,
                album_values: false,
                force: false,
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(report.measured, 0);
        assert_eq!(wired.analyzer.lock().unwrap().calls(), [] as [String; 0]);
        assert!(
            wired.mutations.lock().unwrap().committed().is_empty(),
            "nothing is committed"
        );
    }

    // --- progress -------------------------------------------------------------------

    /// Tracks under an unavailable Library Path are excluded from a
    /// library-wide pass: never measured, never reported as failures, and
    /// absent from the progress total.
    #[test]
    fn library_wide_skips_unavailable_roots_without_reporting_failures() {
        let mut library = FakeLibrary::default();
        library.tracks.push(track("music/online.flac", None));
        library.tracks.push(track("offline/hidden.flac", None));
        let availability = Arc::new(FnRootAvailability::new(|path: &std::path::Path| {
            !path.to_string_lossy().starts_with("offline/")
        }));
        let mut wired =
            wire_with_availability(library, FakeAnalyzer::new(HashMap::new()), availability);
        let mut progress = Vec::new();

        let report = wired.pass.run(
            &PassCommand::LibraryWide {
                track_values: true,
                album_values: false,
                force: false,
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut |done, total| progress.push((done, total)),
        );

        assert_eq!(
            wired.analyzer.lock().unwrap().calls(),
            vec!["music/online.flac"]
        );
        assert_eq!(report.measured, 1);
        assert_eq!(report.failed, 0);
        assert_eq!(report.first_failure, None);
        assert_eq!(report.skipped, 1, "the unavailable Track is skipped");
        assert_eq!(
            progress,
            vec![(0, 1), (1, 1)],
            "the progress total counts only eligible Tracks"
        );
        let committed = wired.mutations.lock().unwrap().committed_flat();
        assert_eq!(committed.len(), 1);
        assert_eq!(committed[0].id.0, "music/online.flac");
    }

    #[test]
    fn targeted_track_and_album_skip_unavailable_roots_without_failures() {
        let (library, canned) = fixture();
        let availability = Arc::new(FnRootAvailability::new(|_path: &std::path::Path| false));
        let mut wired = wire_with_availability(library, FakeAnalyzer::new(canned), availability);

        let track_report = wired.pass.run(
            &PassCommand::Track(TrackId("music/a1.flac".to_string())),
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );
        let album_report = wired.pass.run(
            &PassCommand::AlbumTracks {
                album_artist: "Artist A".to_string(),
                album_title: "Album A".to_string(),
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut no_progress(),
        );

        assert_eq!(track_report.measured, 0);
        assert_eq!(track_report.skipped, 1);
        assert_eq!(track_report.failed, 0);
        assert_eq!(track_report.first_failure, None);
        assert_eq!(album_report.measured, 0);
        assert_eq!(album_report.skipped, 3);
        assert_eq!(album_report.failed, 0);
        assert_eq!(album_report.first_failure, None);
        assert!(
            wired.analyzer.lock().unwrap().calls().is_empty(),
            "an unavailable root is never decoded"
        );
        assert!(wired.mutations.lock().unwrap().committed().is_empty());
    }

    /// Progress counts measurement completions against the pass's targets.
    #[test]
    fn progress_counts_measurement_completions() {
        let (library, canned) = fixture();
        let mut wired = wire(library, FakeAnalyzer::new(canned));

        let mut seen = Vec::new();
        wired.pass.run(
            &PassCommand::LibraryWide {
                track_values: true,
                album_values: false,
                force: false,
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut |done, total| seen.push((done, total)),
        );
        assert_eq!(seen.first(), Some(&(0, 4)));
        assert_eq!(seen.last(), Some(&(4, 4)));
    }

    /// A boundary hook handed the pass mid-run can run one interactive Track
    /// command on the same pass object: the interleaved Track commits, the
    /// background pass keeps its own counts and progress, and the permit is
    /// held only around the analyzer call.
    #[test]
    fn a_boundary_hook_runs_an_interactive_track_command_mid_pass() {
        let (library, canned) = fixture();
        let mut wired = wire(library, FakeAnalyzer::new(canned));
        let budget = serial_budget();
        let mut progress = Vec::new();
        let mut interleaved: Option<PassReport> = None;
        let mut hook = |pass: &mut ReplayGainPass, _pause: &WorkPause| {
            if interleaved.is_none() {
                interleaved = Some(pass.run_track_interactive(
                    &TrackId("music/b1.flac".to_string()),
                    &CancelToken::new(),
                    &budget,
                    None,
                ));
            }
        };
        let report = wired.pass.run_with_boundary(
            &PassCommand::LibraryWide {
                track_values: true,
                album_values: false,
                force: false,
            },
            &CancelToken::new(),
            &budget,
            &mut |done, total| progress.push((done, total)),
            &mut hook,
        );

        let interleaved = interleaved.expect("the boundary hook ran");
        assert_eq!(interleaved.measured, 1);
        assert!(!interleaved.cancelled);
        assert_eq!(
            report.measured, 4,
            "the background pass measured every target"
        );
        assert_eq!(report.failed, 0);
        assert_eq!(progress.first(), Some(&(0, 4)));
        assert_eq!(progress.last(), Some(&(4, 4)));
        let committed = wired.mutations.lock().unwrap().committed_flat();
        assert_eq!(
            committed.len(),
            5,
            "four background Tracks plus the interleaved Track"
        );
        assert!(committed.iter().any(|track| track.id.0 == "music/b1.flac"));
    }
}
