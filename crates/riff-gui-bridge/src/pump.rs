//! The pump: one 16 ms poller on the engine thread. At runtime the
//! sidebar's selection handlers join it as writers of the
//! [`UiState`] signals (N5's nav signal, N6's
//! selection), and the list row-press handler joins for the selection; in
//! debug builds the fixture's variant switcher and the readout's toggles
//! also write, from the same thread. The invariant the plan states is
//! "worker threads never touch a signal", and no write anywhere leaves the
//! engine thread.
//!
//! Why a poller and not an event sink: `BackendEvent` has only typed notices
//! and coalesced Library and Fidelity generations (P0 correction 1) — there
//! is no playback event — so the pump locks `PlaybackSession` and reads it every
//! tick, and the inbox serves notices and generations only.
//!
//! The idle-CPU contract (the spike's pump measured 15.65% because it
//! cloned the whole 50k-track queue every tick): this tick never clones the
//! queue. `sync_playback` takes the guard's queue by reference; the cheap
//! comparison below compares scalars, queue shape and the current track's
//! id *string* without cloning it; the full [`PlaybackView`] is built only
//! when something moved, and its `current`/`up_next` `Arc`s are reused from
//! the previous snapshot whenever the playing identity is unchanged.
//!
//! Signal writes happen strictly after the `stored` borrow ends (P0
//! correction 20): the tick computes an outcome inside the borrow and the
//! interval closure writes it outside. The headless bridge test is the
//! regression gate.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use nsh_core::element::{Stored, set_interval};
use riff_backend::app::MutexExt;
use riff_backend::app::ScanOutcome;
use riff_backend::app::events::{BackendEvent, NoticePayload, NoticeSeverity};
use riff_backend::app::fidelity_pass::FidelityCommand;
use riff_backend::app::fingerprint_pass::FingerprintPhase;
use riff_backend::app::relocation_service::RelocationOutcome;
use riff_backend::app::state::{
    LibraryStatus, PlaybackSession, PlaybackState, RepeatMode, TrackSort, ViewMode, WatchState,
};
use riff_backend::app::update_check::UpdateCheckOutcome;
use riff_backend::app::views::{
    DuplicateCoverage, DuplicateFailureView, DuplicateGroupView, DuplicateScope,
};
use riff_backend::composition::AppRuntime;
use riff_backend::domain::TrackId;
use riff_backend::domain::messages::{CommonKey, Message};

use crate::covers::{CoverArrival, CoverCache};
use crate::fidelity::{FidelityAnalysisQueue, FidelityVisuals};
use crate::notifications::{NotificationIntent, notice_intent};
use crate::runtime::UiModel;
use crate::state::{FidelityAnalysisView, FidelityInspectView, RelocationPending, UiState};
use crate::toasts::{ToastBody, ToastEvent};
use riff_gui_model::i18n::{tr, tr_args, tr_plural};
use riff_gui_model::{
    CoverViews, DuplicateView, EntityView, LeftTab, ListWindow, PlaybackView, PlaylistRow,
    SettingsSnapshot, SidebarView, StageKind, StageRows, TagEditTarget, UpdateCheckState,
    album_rows, entity_rows, stage_plan_parts,
};

/// How far ahead of the current track the projection's Up Next window is
/// kept. One source of truth: the queue panel and the Now Playing screen
/// (the two surfaces that render the window) both read this — the old 8
/// hid 42 of the 50 rows those surfaces asked for, with no count to say so
/// (F8).
pub const UP_NEXT_LIMIT: usize = 50;

/// The pump tick's period: the plan's 16 ms.
const TICK: Duration = Duration::from_millis(16);

/// What one tick decided to write. Built inside the `stored` borrow, applied
/// outside it.
struct TickOutcome {
    playback: Option<PlaybackView>,
    library_revision: Option<u64>,
    fidelity_revision: Option<u64>,
    fidelity_inspect: Option<FidelityInspectView>,
    fidelity_analysis: Option<FidelityAnalysisView>,
    fidelity_visuals_changed: bool,
    playlist_revision: Option<u64>,
    sidebar: Option<SidebarView>,
    settings: Option<SettingsSnapshot>,
    notices: Option<Vec<NoticePayload>>,
    /// Only the notices drained this tick, so the install loop can push one
    /// toast per newly arrived notice. `notices` above stays the history.
    new_notices: Vec<NoticePayload>,
    covers_arrived: bool,
    list_total: Option<usize>,
    list_revision: Option<u64>,
    columns: Option<Arc<[StageRows]>>,
    stage_plan: Option<Arc<[StageKind]>>,
    flagged_view: Option<riff_gui_model::FlaggedView>,
    folder_roots: Option<Arc<[PathBuf]>>,
    custom_lists: Option<Arc<[riff_gui_model::CustomListRow]>>,
    #[allow(clippy::option_option)]
    // Some(None) clears the signal when the open list goes; None keeps it.
    playlist_detail: Option<Option<riff_gui_model::PlaylistDetail>>,
    #[allow(clippy::option_option)]
    smart_list_detail: Option<Option<riff_gui_model::SmartListDetail>>,
    custom_list_total: Option<usize>,
    library_paths: Option<Arc<[riff_gui_model::LibraryPathView]>>,
    #[allow(clippy::option_option)]
    /// Some(Some(view)) opens/replaces the relocation band, Some(None) closes it.
    relocation_preview: Option<Option<riff_gui_model::RelocationDraftView>>,
    #[allow(clippy::option_option)]
    /// Some(Some(pending)) sets the in-flight marker, Some(None) clears it.
    relocation_pending: Option<Option<RelocationPending>>,
    /// A page status line written by the backend outcome (relocation).
    settings_status: Option<String>,
    /// The settled outcomes this tick, each one toast.
    settled: Vec<ToastEvent>,
    /// The manual scan outcomes this tick, each one OS notification.
    desktop_notifications: Vec<NotificationIntent>,
    cache_status: Option<String>,
    pass_progress: Option<(usize, usize)>,
    pass_status: Option<String>,
    fingerprint_progress: Option<(usize, usize)>,
    fingerprint_phase: Option<FingerprintPhase>,
    fingerprint_status: Option<String>,
    fingerprint_running: Option<bool>,
    /// The registered roots currently scanning, when the set moved.
    scanning_roots: Option<Arc<[PathBuf]>>,
    fidelity_progress: Option<(usize, usize)>,
    fidelity_status: Option<String>,
    /// The Duplicate Tracks projection for the active scope, written only
    /// when the group list's identity, coverage or failed list moved.
    duplicates: Option<DuplicateView>,
    /// One stored Track count per registered root, written only when a
    /// duplicate surface is active and the counts moved.
    duplicate_scope_counts: Option<Arc<[(PathBuf, usize)]>>,
    /// The tag batch's inline line: progress after a drained outcome, or the
    /// settled line when the last one arrives.
    tag_status: Option<String>,
    /// The batch saved cleanly: close this editor session on the same tick,
    /// and only if the session counter and target still name it.
    tag_close: Option<(u64, TagEditTarget)>,
    track_sort: Option<TrackSort>,
    entity_desc: Option<(bool, bool)>,
    /// The settled manual update-check outcome for the About page, drained
    /// from the worker channel every tick and written outside the borrow.
    update_check: Option<UpdateCheckState>,
}

/// The content identity a stage rebuild is keyed against: the column plan,
/// the search needle, the listing's sort and the entity columns' two
/// directions (the section roots' first, then the drill columns'). One
/// value, because the listing moves when any part of it moves.
#[derive(Clone, PartialEq, Eq)]
struct StageStamp {
    plan: Vec<StageKind>,
    query: String,
    track_sort: TrackSort,
    entity_desc: (bool, bool),
}

/// One in-flight tag batch: the tracks still awaiting an outcome, oldest
/// first, the count saved so far, and the failures as `<track id>: <reason>`.
/// Seeded by the editor's Save; drained here so the batch settles even when
/// the inspector unmounts before the outcomes arrive. The saved target and
/// total let the settle close only the editor session that submitted it and
/// report the intermediate progress.
#[derive(Default)]
pub struct TagBatch {
    pub pending: Vec<TrackId>,
    pub saved: usize,
    pub failures: Vec<String>,
    /// The editor session that submitted the batch: its counter and target.
    pub session: u64,
    pub target: Option<TagEditTarget>,
    /// The request count, for the `Saving {done} of {total}` progress line.
    pub total: usize,
    /// The outcome count the last tick's progress line named.
    pub reported: usize,
}

/// The pump's per-tick comparison state: what the last tick saw, so a tick
/// where nothing moved writes nothing.
pub struct PumpCache {
    cheap: Option<CheapSnapshot>,
    last_view: Option<PlaybackView>,
    last_settings: Option<SettingsSnapshot>,
    last_playlists: Option<Arc<[riff_backend::domain::Playlist]>>,
    playlist_revision: u64,
    library_generation: u64,
    fidelity_generation: u64,
    /// The Library Paths revision the last Settings path rows were built for.
    library_paths_revision: u64,
    /// The active Library Path roots the last sidebar build saw, so a
    /// registration, forgot or removal refreshes the folder tree.
    path_roots: Option<Vec<PathBuf>>,
    notice_log: VecDeque<NoticePayload>,
    primed: bool,
    list_total: usize,
    list_revision: u64,
    /// The content identity the last build served — see [`StageStamp`].
    stage: Option<StageStamp>,
    /// The entity stages' rows the last build read, kept across a plan move
    /// so a drill-down reads only the column it added.
    entity_rows: Vec<(StageKind, Arc<[EntityView]>)>,
    /// The custom smart lists last read, as the id/name pairs the sidebar
    /// and editor paint.
    custom_lists: Option<Vec<riff_gui_model::CustomListRow>>,
    /// The list whose detail the last build served.
    open: Option<riff_gui_model::OpenedList>,
    /// The custom list's live total.
    custom_total: usize,
    /// The Library session's listing sort the last tick saw.
    track_sort: TrackSort,
    /// The entity columns' two directions the last tick saw.
    entity_desc: (bool, bool),
    /// The pass progress and outcome the last tick reported, and the
    /// thumbnail-cache clear's last reported outcome.
    pass_progress: (usize, usize),
    pass_status: Option<String>,
    fingerprint_progress: (usize, usize),
    fingerprint_phase: FingerprintPhase,
    fingerprint_status: Option<String>,
    fingerprint_running: bool,
    /// The registered roots the last tick saw in flight through
    /// `Scans::is_scanning`.
    scanning_roots: Vec<PathBuf>,
    fidelity_progress: (usize, usize),
    fidelity_status: Option<String>,
    cache_status: Option<String>,
    /// The Duplicate Tracks projection the last tick read: the scope it was
    /// read for, the group list's identity and the coverage.
    duplicate_groups: Option<Arc<[DuplicateGroupView]>>,
    duplicate_coverage: DuplicateCoverage,
    duplicate_failures: Option<Arc<[DuplicateFailureView]>>,
    duplicate_scope: Option<DuplicateScope>,
    duplicate_scope_counts: Option<Arc<[(PathBuf, usize)]>>,
    /// The Flagged review's header facts the last tick read and served.
    flagged: Option<riff_gui_model::FlaggedView>,
    /// The tag edit batch the last tick drained.
    pub tag: TagBatch,
}

impl PumpCache {
    pub fn new() -> Self {
        Self {
            cheap: None,
            last_view: None,
            last_settings: None,
            last_playlists: None,
            playlist_revision: 0,
            library_generation: 0,
            fidelity_generation: 0,
            library_paths_revision: 0,
            path_roots: None,
            notice_log: VecDeque::new(),
            // True so the first tick builds the sidebar once; the tick's
            // own `primed = false` makes every later tick event-gated. A
            // settled library never sends the LibraryChanged event the
            // event-gated path waits for.
            primed: true,
            list_total: 0,
            list_revision: 0,
            stage: None,
            entity_rows: Vec::new(),
            custom_lists: None,
            open: None,
            custom_total: 0,
            track_sort: TrackSort::default(),
            entity_desc: (false, false),
            pass_progress: (0, 0),
            pass_status: None,
            fingerprint_progress: (0, 0),
            fingerprint_phase: FingerprintPhase::default(),
            fingerprint_status: None,
            fingerprint_running: false,
            scanning_roots: Vec::new(),
            fidelity_progress: (0, 0),
            fidelity_status: None,
            cache_status: None,
            duplicate_groups: None,
            duplicate_coverage: DuplicateCoverage::default(),
            duplicate_failures: None,
            duplicate_scope: None,
            duplicate_scope_counts: None,
            flagged: None,
            tag: TagBatch::default(),
        }
    }

    /// Append one typed notice to the history and hand back the whole log —
    /// the shape the notices signal holds. The bound is the signal's own
    /// (`NOTICE_HISTORY`), so the ring and the OS notifier agree.
    fn push_notice(&mut self, notice: NoticePayload) -> Vec<NoticePayload> {
        self.notice_log.push_back(notice);
        while self.notice_log.len() > crate::state::NOTICE_HISTORY {
            self.notice_log.pop_front();
        }
        self.notice_log.iter().cloned().collect()
    }
}

impl Default for PumpCache {
    fn default() -> Self {
        Self::new()
    }
}

/// The cheap comparison snapshot: every field that decides whether the
/// [`PlaybackView`] moved, at the cost the tick can pay 60 times a second —
/// scalars, queue shape, and the current track's id compared by string
/// content without cloning it.
struct CheapSnapshot {
    state: PlaybackState,
    /// The session position rounded to a tenth of a second: while playing
    /// the raw position moves every tick, and the readout works in tenths.
    /// A whole number of tenths is exact in `f32`, so equality here is
    /// exact.
    position_tenth: f32,
    duration_bits: Option<u32>,
    volume_bits: u32,
    muted: bool,
    shuffle: bool,
    repeat: RepeatMode,
    replaygain_enabled: bool,
    replaygain_mode: riff_backend::app::state::ReplayGainMode,
    queue_len: usize,
    queue_index: usize,
    /// The live upcoming count (after the current track). Moves when a
    /// clear-upcoming drops rows while `tracks.len()` — which `queue_len`
    /// tracks — only changes when the *whole* queue changes, so shuffle
    /// mode needs this separate scalar to repaint.
    upcoming_len: usize,
    /// The current track's path, compared against the previous tick's to
    /// decide whether the view's identity moved. A one-`String` clone per
    /// tick is bounded and negligible; the contract is that no track, queue
    /// or up-next window is ever cloned.
    current_id: Option<String>,
}

impl CheapSnapshot {
    /// Read `session`'s scalars, carrying `prev`'s id `String` over when the
    /// id is unchanged (the no-clone contract above).
    fn of_session(session: &PlaybackSession, prev: Option<&Self>) -> Self {
        let id_now: Option<&str> = session
            .queue
            .current_index
            .and_then(|i| session.queue.tracks.get(i))
            .map(|id| id.0.as_str());
        let id_unchanged = match (prev.map(|p| p.current_id.as_deref()), id_now) {
            (Some(Some(a)), Some(b)) => a == b,
            (Some(None), None) => true,
            _ => false,
        };
        let current_id = if id_unchanged {
            prev.and_then(|p| p.current_id.clone())
        } else {
            id_now.map(str::to_owned)
        };
        Self {
            state: session.playback_state,
            position_tenth: (session.current_position.current.as_secs_f32() * 10.0).round(),
            duration_bits: session
                .current_position
                .total
                .map(|d| d.as_secs_f32().to_bits()),
            volume_bits: session.current_volume.to_bits(),
            muted: session.muted,
            shuffle: session.queue.shuffle,
            repeat: session.queue.repeat,
            replaygain_enabled: session.replaygain_enabled,
            replaygain_mode: session.replaygain_mode,
            queue_len: session.queue.tracks.len(),
            queue_index: session.queue.current_index.unwrap_or(0),
            upcoming_len: session.queue.upcoming_len(),
            current_id,
        }
    }

    /// Whether the fields the view renders from moved since `prev`.
    // `position_tenth` is `round()`'s output — whole tenths, exact in `f32`
    // at any position a track length reaches — so exact equality is the
    // correct comparison, not an epsilon.
    #[allow(clippy::float_cmp)]
    fn moved_from(&self, prev: &Self) -> bool {
        self.state != prev.state
            || self.position_tenth != prev.position_tenth
            || self.duration_bits != prev.duration_bits
            || self.volume_bits != prev.volume_bits
            || self.muted != prev.muted
            || self.shuffle != prev.shuffle
            || self.repeat != prev.repeat
            || self.queue_len != prev.queue_len
            || self.queue_index != prev.queue_index
            || self.upcoming_len != prev.upcoming_len
            || self.current_id != prev.current_id
    }
}

/// Install the pump on the engine thread: copy the signal handles out once
/// and poll every tick. Called once, by the app's root component (and by the
/// headless bridge tests over a mock runtime).
#[allow(clippy::too_many_lines)]
pub fn install(model: Stored<UiModel>) {
    // The handles, copied once (they are `Copy`): the interval closure never
    // re-borrows the store to reach them, so a write can never happen inside
    // the borrow (P0 correction 20).
    let sigs = model.with(|m| m.state);
    set_interval(TICK, move || {
        crate::toasts::sweep(sigs, nsh_core::time::now());
        let duplicates_active = sigs.left_tab.get_untracked() == LeftTab::Duplicates;
        let duplicate_scope = sigs.duplicate_scope.get_untracked();
        let flagged_active = sigs.left_tab.get_untracked() == LeftTab::Flagged;
        let settings_library = sigs.left_tab.get_untracked() == LeftTab::Settings
            && sigs.nav.get_untracked().view_mode == ViewMode::Settings
            && sigs.settings_page.get_untracked() == riff_gui_model::SettingsPage::Library;
        let outcome = model.with(|m| {
            let open = m.open.clone();
            tick(TickInputs {
                rt: &mut m.rt,
                state: sigs,
                cache: &mut m.pump,
                covers: &mut m.covers,
                cover_views: &mut m.cover_views,
                fidelity_visuals: &mut m.fidelity_visuals,
                fidelity_pending: &mut m.fidelity_pending,
                list_window: &mut m.list_window,
                album_rows_out: &mut m.album_rows,
                open: open.as_ref(),
                duplicate: DuplicateRead {
                    active: duplicates_active && !settings_library,
                    scope: duplicate_scope,
                    read: duplicates_active || settings_library,
                },
                flagged_view: flagged_active,
            })
        });
        // Every write below is outside the borrow: `set` notifies bindings
        // that may read the same store, and re-borrowing the `RefCell` here
        // would panic (the spike's first pump did exactly that).
        if let Some(view) = outcome.playback {
            sigs.playback.set(view);
        }
        if let Some(revision) = outcome.library_revision {
            sigs.library_revision.set(revision);
        }
        if let Some(revision) = outcome.fidelity_revision {
            sigs.fidelity_revision.set(revision);
        }
        if let Some(view) = outcome.fidelity_inspect {
            sigs.fidelity_inspect.set(view);
        }
        if let Some(view) = outcome.fidelity_analysis {
            sigs.fidelity_analysis.set(view);
        }
        if outcome.fidelity_visuals_changed {
            sigs.fidelity_visual_rev
                .update(|revision| *revision = revision.wrapping_add(1));
        }
        if let Some(revision) = outcome.playlist_revision {
            sigs.playlist_revision.set(revision);
        }
        if let Some(sidebar) = outcome.sidebar {
            sigs.sidebar.set(sidebar);
        }
        if let Some(settings) = outcome.settings {
            sigs.settings.set(settings);
        }
        if let Some(notices) = outcome.notices {
            sigs.notices.set(notices);
        }
        for notice in &outcome.new_notices {
            crate::toasts::notice(sigs, notice);
            crate::notifications::deliver(model, &notice_intent(notice));
        }
        for intent in &outcome.desktop_notifications {
            crate::notifications::deliver(model, intent);
        }
        for event in outcome.settled {
            event.emit(sigs);
        }
        if let Some(total) = outcome.list_total {
            sigs.list_total.set(total);
        }
        if let Some(revision) = outcome.list_revision {
            sigs.list_revision.set(revision);
        }
        if let Some(rows) = outcome.columns {
            sigs.columns.set(rows);
        }
        if let Some(plan) = outcome.stage_plan {
            sigs.stage_plan.set(plan);
        }
        if let Some(roots) = outcome.folder_roots {
            sigs.folder_roots.set(roots);
        }
        if let Some(rows) = outcome.custom_lists {
            // The editor reconciles its own draft from this signal (its
            // effect re-runs after the write lands); the pump writes the rows
            // and nothing else.
            sigs.custom_lists.set(rows);
        }
        if let Some(sort) = outcome.track_sort {
            sigs.track_sort.set(sort);
        }
        if let Some(pair) = outcome.entity_desc {
            sigs.entity_desc.set(pair);
        }
        if let Some(detail) = outcome.playlist_detail {
            sigs.playlist_detail.set(detail);
        }
        if let Some(detail) = outcome.smart_list_detail {
            sigs.smart_list_detail.set(detail);
        }
        if let Some(total) = outcome.custom_list_total {
            sigs.custom_list_total.set(total);
        }
        if let Some(paths) = outcome.library_paths {
            sigs.library_paths.set(paths);
        }
        if let Some(roots) = outcome.scanning_roots {
            sigs.scanning_roots.set(roots);
        }
        if let Some(preview) = outcome.relocation_preview {
            sigs.library_relocation.set(preview);
        }
        if let Some(pending) = outcome.relocation_pending {
            sigs.library_relocation_pending.set(pending);
        }
        if let Some(status) = outcome.settings_status {
            sigs.settings_status.set(Some(status));
        }
        if let Some(status) = outcome.cache_status {
            sigs.cache_status.set(Some(status));
        }
        if let Some(progress) = outcome.pass_progress {
            sigs.pass_progress.set(progress);
        }
        if let Some(status) = outcome.pass_status {
            sigs.pass_status.set(Some(status));
        }
        if let Some(progress) = outcome.fingerprint_progress {
            sigs.fingerprint_progress.set(progress);
        }
        if let Some(phase) = outcome.fingerprint_phase {
            sigs.fingerprint_phase.set(phase);
        }
        if let Some(status) = outcome.fingerprint_status {
            sigs.fingerprint_status.set(Some(status));
        }
        if let Some(running) = outcome.fingerprint_running {
            sigs.fingerprint_running.set(running);
        }
        if let Some(progress) = outcome.fidelity_progress {
            sigs.fidelity_progress.set(progress);
        }
        if let Some(status) = outcome.fidelity_status {
            sigs.fidelity_status.set(Some(status));
        }
        if let Some(view) = outcome.duplicates {
            sigs.duplicates.set(view);
        }
        if let Some(counts) = outcome.duplicate_scope_counts {
            sigs.duplicate_scope_counts.set(counts);
        }
        if let Some(view) = outcome.flagged_view {
            sigs.flagged.set(view);
            sigs.flagged_revision
                .update(|rev| *rev = rev.wrapping_add(1));
        }
        if let Some(status) = outcome.tag_status {
            sigs.tag_status.set(Some(status));
        }
        if let Some((session, target)) = outcome.tag_close {
            close_tag_session(sigs, session, target);
        }
        if outcome.covers_arrived {
            // `update` always notifies, which is right here: the count only
            // moves when covers landed (P0 correction 9).
            sigs.covers.update(|revision| *revision += 1);
        }
        if let Some(state) = outcome.update_check {
            sigs.update_check.set(state);
        }
    });
}

/// Close the tag editor only when the settling batch belongs to the session
/// still on screen: a reopened editor on the same target keeps its form.
fn close_tag_session(sigs: UiState, session: u64, target: TagEditTarget) {
    if sigs.tag_session.get_untracked() == session
        && sigs.tag_edit.get_untracked().as_ref() == Some(&target)
    {
        sigs.tag_edit.set(None);
    }
}

/// The direction one entity column sorts by: a section root reads the roots'
/// flag, a drill column the drills' — the two session flags the browser's
/// A–Z controls write.
fn entity_desc_of(stage: &StageKind, (root, drill): (bool, bool)) -> bool {
    if stage.is_root_listing() { root } else { drill }
}

/// A failed outcome's track label: the `TrackId` the request named, or a
/// neutral label when the service answered with more outcomes than requests.
fn path_label(id: Option<&TrackId>) -> String {
    id.map_or_else(|| tr(CommonKey::TagsUnknownFile), |id| id.0.clone())
}

/// The editor's settled status: a bare save count, or the failures with
/// their track ids.
fn status_line(saved: usize, failures: &[String]) -> Message {
    if failures.is_empty() {
        return if saved == 1 {
            Message::new(CommonKey::TagsSavedStatus)
        } else {
            Message::plural(CommonKey::TagsSavedTracks, saved as u64)
        };
    }
    Message::new(CommonKey::TagsSavedFailed)
        .arg("saved", tr_plural(CommonKey::SavedCount, saved as u64, &[]))
        .arg(
            "failed",
            tr_plural(CommonKey::FailedCount, failures.len() as u64, &[]),
        )
        .arg("failures", failures.join("; "))
}

/// The trailing parts of a pass status line: the cancelled marker first, then
/// the first failure as opaque detail.
fn status_suffix(cancelled: bool, first_failure: Option<&str>) -> String {
    let mut suffix = String::new();
    if cancelled {
        suffix.push_str(&tr(CommonKey::CancelledSuffix));
    }
    if let Some(detail) = first_failure {
        suffix.push_str(&tr_args(
            CommonKey::DetailSuffix,
            &[("detail", detail.to_owned())],
        ));
    }
    suffix
}

/// A reclaimed byte count in the status line's compact units: whole bytes
/// below a kibibyte, one decimal of KB or MB otherwise.
fn format_reclaimed_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        tr_args(
            CommonKey::Megabytes,
            &[(
                "value",
                format!("{}.{}", bytes / MIB, (bytes % MIB) * 10 / MIB),
            )],
        )
    } else if bytes >= KIB {
        tr_args(
            CommonKey::Kilobytes,
            &[(
                "value",
                format!("{}.{}", bytes / KIB, (bytes % KIB) * 10 / KIB),
            )],
        )
    } else {
        tr_plural(CommonKey::Bytes, bytes, &[])
    }
}

/// What one per-path clear outcome says on the Settings status line and in
/// its settled toast: the failure reason, "nothing to clear", or the removed
/// Track count and reclaimed bytes.
fn clear_report_line(
    report: &riff_backend::app::fingerprint_service::ClearReport,
) -> (Message, NoticeSeverity) {
    if let Some(error) = &report.error {
        return (
            Message::new(CommonKey::AnalysisClearFailed).arg("detail", error.clone()),
            NoticeSeverity::Error,
        );
    }
    if report.removed_tracks == 0 {
        return (
            Message::new(CommonKey::AnalysisNothingToClear),
            NoticeSeverity::Info,
        );
    }
    let tracks = tr_plural(CommonKey::TrackCount, report.removed_tracks as u64, &[]);
    (
        Message::new(CommonKey::AnalysisCleared)
            .arg("tracks", tracks)
            .arg("bytes", format_reclaimed_bytes(report.bytes_reclaimed)),
        NoticeSeverity::Success,
    )
}

/// What the tick should do about the Duplicate Tracks projection: whether the
/// Duplicates left tab is active (its scope applies), the stage's scope, and
/// whether any surface that shows the projection is visible. When not
/// reading, the cache stays as it was so unrelated screens pay no store query.
#[derive(Clone)]
struct DuplicateRead {
    active: bool,
    scope: Option<PathBuf>,
    read: bool,
}

/// The borrows one pump tick reads and writes, bundled so [`tick`] takes one
/// argument.
struct TickInputs<'a> {
    rt: &'a mut AppRuntime,
    state: UiState,
    cache: &'a mut PumpCache,
    covers: &'a mut CoverCache,
    cover_views: &'a mut CoverViews,
    fidelity_visuals: &'a mut FidelityVisuals,
    fidelity_pending: &'a mut FidelityAnalysisQueue,
    list_window: &'a mut ListWindow,
    album_rows_out: &'a mut Vec<Arc<riff_backend::domain::Track>>,
    open: Option<&'a riff_gui_model::OpenedList>,
    duplicate: DuplicateRead,
    /// Whether a surface that shows the Flagged review is visible; only
    /// that surface pays for the coverage read.
    flagged_view: bool,
}

/// One tick: read the backend, decide what moved, return the writes.
#[allow(clippy::too_many_lines)]
fn tick(inputs: TickInputs<'_>) -> TickOutcome {
    let TickInputs {
        rt,
        state,
        cache,
        covers,
        cover_views,
        fidelity_visuals,
        fidelity_pending,
        list_window,
        album_rows_out,
        open,
        duplicate,
        flagged_view,
    } = inputs;
    let mut outcome = TickOutcome {
        playback: None,
        library_revision: None,
        fidelity_revision: None,
        fidelity_inspect: None,
        fidelity_analysis: None,
        fidelity_visuals_changed: false,
        playlist_revision: None,
        sidebar: None,
        settings: None,
        notices: None,
        new_notices: Vec::new(),
        covers_arrived: false,
        list_total: None,
        list_revision: None,
        columns: None,
        stage_plan: None,
        folder_roots: None,
        custom_lists: None,
        playlist_detail: None,
        smart_list_detail: None,
        custom_list_total: None,
        library_paths: None,
        scanning_roots: None,
        relocation_preview: None,
        relocation_pending: None,
        settings_status: None,
        settled: Vec::new(),
        desktop_notifications: Vec::new(),
        cache_status: None,
        pass_progress: None,
        pass_status: None,
        fingerprint_progress: None,
        fingerprint_phase: None,
        fingerprint_status: None,
        fingerprint_running: None,
        fidelity_progress: None,
        fidelity_status: None,
        duplicates: None,
        duplicate_scope_counts: None,
        flagged_view: None,
        tag_status: None,
        tag_close: None,
        track_sort: None,
        entity_desc: None,
        update_check: None,
    };
    let mut sidebar_dirty = cache.primed;

    // 1. The inbox: notices and coalesced Library and Fidelity generations
    //    only (P0 correction 1).
    for event in rt.backend_events.lock_or_recover().events() {
        match event {
            BackendEvent::TypedNotice(notice) => {
                outcome.new_notices.push(notice.clone());
                outcome.notices = Some(cache.push_notice(notice));
            }
            BackendEvent::LibraryChanged { generation } => {
                if generation > cache.library_generation {
                    cache.library_generation = generation;
                    outcome.library_revision = Some(generation);
                    // The Library moved: the sidebar's counts and last-scan
                    // freshness are read off it.
                    sidebar_dirty = true;
                }
            }
            BackendEvent::FidelityChanged { generation } => {
                if generation > cache.fidelity_generation {
                    cache.fidelity_generation = generation;
                    outcome.fidelity_revision = Some(generation);
                }
            }
        }
    }

    // 1b. The Library Scan's outcomes: readiness bookkeeping must land before
    //     the path rows and the sidebar are built below, so the scan's row,
    //     freshness and progress move on the same tick. The titlebar line and
    //     the settled toasts are rendered later from the tracker.
    //
    //     A cancelled root publishes no outcome, so after draining outcomes
    //     read each registered root's in-flight state from the scan service
    //     every tick: a root still marked `Scanning` whose `is_scanning` is
    //     now false returns to `Idle`, and the roots that are scanning feed
    //     the Settings cancel controls. The set is compared with the previous
    //     tick's and published only when it moves.
    let scan_outcomes = rt.scans.poll();
    let had_scan_outcomes = !scan_outcomes.is_empty();
    let mut start_fidelity_pass = false;
    // Roots that might need their stale Scanning readiness reset, captured
    // under the library lock and queried against the scan service only
    // after the lock is dropped: repo standard forbids holding the session
    // lock while acquiring another lock (ScanService::is_scanning locks the
    // scan service's own active set).
    let roots_to_check: Vec<PathBuf>;
    {
        let mut library = rt.library.lock_or_recover();
        for scan_outcome in scan_outcomes {
            let scan_event = crate::notifications::scan_outcome_event(&scan_outcome);
            // A manual scan with OS notifications on settles as the system
            // notification only. With the setting off, the in-app card is the
            // only feedback left. Failures always keep the in-app Error card so
            // the reason stays readable when the OS cannot show one.
            let manual_notification = crate::notifications::scan_outcome_is_manual(&scan_outcome);
            let suppress_toast = manual_notification && library.ui_flags.system_notifications;
            if manual_notification && let Some(event) = &scan_event {
                outcome
                    .desktop_notifications
                    .push(crate::notifications::scan_intent(event));
            }
            match scan_outcome {
                ScanOutcome::Progress { path, files_found } => {
                    library
                        .library_paths
                        .report_readiness(&path, LibraryStatus::Scanning { files_found });
                }
                ScanOutcome::Complete {
                    path, total_files, ..
                } => {
                    library
                        .library_paths
                        .report_readiness(&path, LibraryStatus::Scanned(total_files));
                    if !suppress_toast && let Some(event) = scan_event.clone() {
                        outcome.settled.push(event);
                    }
                    // The after-scan preference is read under the library
                    // lock; the submission happens after the lock drops.
                    start_fidelity_pass = library.fidelity_prefs.analyze_after_scan;
                }
                ScanOutcome::Failed { path, .. } => {
                    // A failed scan must not leave the row claiming to still
                    // scan; the toast carries the reason.
                    library
                        .library_paths
                        .report_readiness(&path, LibraryStatus::Idle);
                    if let Some(event) = scan_event {
                        outcome.settled.push(event);
                    }
                }
            }
        }
        if had_scan_outcomes {
            sidebar_dirty = true;
        }
        roots_to_check = library
            .library_paths
            .records()
            .iter()
            .map(|record| record.last_mount_path.clone())
            .collect();
    }
    // Query each registered root's in-flight state outside the library lock,
    // then re-lock once to reset any cancelled root's readiness to Idle and
    // publish the scanning-roots set.
    let mut scanning = Vec::new();
    let mut idle_candidates = Vec::new();
    for root in roots_to_check {
        if rt.scans.is_scanning(&root) {
            scanning.push(root);
        } else {
            idle_candidates.push(root);
        }
    }
    if !idle_candidates.is_empty() {
        let mut library = rt.library.lock_or_recover();
        for root in idle_candidates {
            if matches!(
                library.library_paths.readiness(&root),
                LibraryStatus::Scanning { .. }
            ) {
                library
                    .library_paths
                    .report_readiness(&root, LibraryStatus::Idle);
            }
        }
    }
    if scanning != cache.scanning_roots {
        cache.scanning_roots = scanning;
        outcome.scanning_roots = Some(Arc::from(cache.scanning_roots.clone()));
    }
    // A completed scan starts a library-wide pass only when the listener
    // opted in and no pass is already queued or running. Progress and
    // Failed never reach this branch, and the library lock is already
    // released.
    if start_fidelity_pass && !rt.fidelity.is_running() {
        let deep_verify = rt.library.lock_or_recover().fidelity_prefs.deep_verify;
        rt.fidelity.submit(FidelityCommand::LibraryWide {
            force: false,
            deep_verify,
        });
    }
    // 1c. The relocation worker's settled outcomes: a preview opens the
    //     relocation band, a confirmation closes it with the moved-root
    //     status, a refusal keeps the band open with the error. A failed
    //     preview also drops its pinned Locate candidate.
    while let Some(relocation) = rt.relocations.poll() {
        match relocation {
            RelocationOutcome::PreviewReady { draft } => {
                let matches_pending = matches!(
                    state.library_relocation_pending.get_untracked(),
                    Some(RelocationPending::Preview { library_path_id })
                        if library_path_id == draft.library_path_id
                );
                if matches_pending {
                    outcome.relocation_preview =
                        Some(Some(riff_gui_model::RelocationDraftView::new(draft)));
                    outcome.relocation_pending = Some(None);
                }
            }
            RelocationOutcome::PreviewFailed {
                library_path_id,
                error,
            } => {
                {
                    let mut library = rt.library.lock_or_recover();
                    library
                        .library_paths
                        .clear_relocation_candidate(&library_path_id, rt.settings.as_mut());
                }
                let matches_pending = matches!(
                    state.library_relocation_pending.get_untracked(),
                    Some(RelocationPending::Preview { library_path_id: id })
                        if id == library_path_id
                );
                if matches_pending {
                    outcome.relocation_preview = Some(None);
                    outcome.relocation_pending = Some(None);
                    outcome.settings_status = Some(riff_gui_model::relocation_error_text(&error));
                }
            }
            RelocationOutcome::Confirmed { draft, result: _ } => {
                outcome.relocation_preview = Some(None);
                outcome.relocation_pending = Some(None);
                outcome.settings_status = Some(tr_args(
                    CommonKey::Relocated,
                    &[
                        ("label", draft.label.clone()),
                        ("path", draft.request.new_root.display().to_string()),
                    ],
                ));
            }
            RelocationOutcome::ConfirmFailed { draft, error } => {
                let pending = state.library_relocation_pending.get_untracked();
                if matches!(pending, Some(RelocationPending::Confirm)) {
                    outcome.relocation_preview = Some(Some(
                        riff_gui_model::RelocationDraftView::new(draft)
                            .with_error(riff_gui_model::relocation_error_text(&error)),
                    ));
                    outcome.relocation_pending = Some(None);
                }
            }
        }
    }

    // 2. Playback: one lock, a cheap comparison, and — every tick, because
    //    it is a stamp comparison when nothing moved — the projection's
    //    `sync_playback` over the queue *by reference* (P0 correction 2; the
    //    no-clone contract is the whole idle-CPU fix).
    let cheap;
    let reorder;
    {
        let session = rt.playback.lock_or_recover();
        cheap = CheapSnapshot::of_session(&session, cache.cheap.as_ref());
        // Its return tells whether the shape stamp (current + upcoming ids)
        // moved — the cheap comparison cannot see a reorder of equal length.
        reorder = rt
            .session_views
            .sync_playback(&session.queue, UP_NEXT_LIMIT);
    }

    // 3. The Library session's scalars: the sidebar's folder-root count when
    //    the sidebar is due, the listing's sort for the track list's reads,
    //    the stage the view state names (the mount table's and the row
    //    window's shared computation, from the same pure fn the layout
    //    reads), and the settings comparison (compare first, so a
    //    nothing-moved tick rebuilds nothing). The search needle is cloned
    //    only when it moved — a per-tick keystroke clone is the clone
    //    discipline's one exception, not a habit.
    let folder_roots;
    let track_sort;
    let plan;
    let entity_desc;
    let mut stage_query: Option<String> = None;
    let mut path_views: Option<Arc<[riff_gui_model::LibraryPathView]>> = None;
    let roots_moved;
    {
        let library = rt.library.lock_or_recover();
        folder_roots = library.library_paths.paths().len();
        roots_moved = cache
            .path_roots
            .as_deref()
            .is_none_or(|previous| previous != library.library_paths.paths());
        if roots_moved {
            cache.path_roots = Some(library.library_paths.paths().to_vec());
        }
        let paths_revision = library.library_paths.revision();
        if sidebar_dirty || cache.library_paths_revision != paths_revision {
            cache.library_paths_revision = paths_revision;
            path_views = Some(
                library
                    .library_paths
                    .records()
                    .iter()
                    .map(|record| {
                        let path = &record.last_mount_path;
                        let status = library.library_paths.readiness(path);
                        let watch_state = library.library_paths.watch_state(path);
                        let readiness = if record.forgotten {
                            tr_args(CommonKey::PathForgotten, &[("label", record.label.clone())])
                        } else {
                            riff_gui_model::LibraryPathView::availability_line(
                                &record.label,
                                &status,
                            )
                        };
                        let observed_identity =
                            library.library_paths.observed_volume(path).map(|volume| {
                                riff_gui_model::VolumeIdentityView {
                                    source: volume.identity.source,
                                    value: volume.identity.value.clone(),
                                }
                            });
                        let path_policy = riff_gui_model::policy_phrase(record.path_policy);
                        riff_gui_model::LibraryPathView {
                            id: record.id.clone(),
                            label: record.label.clone(),
                            kind: record.kind,
                            path: path.clone(),
                            readiness,
                            availability: library.library_paths.availability_by_id(&record.id),
                            watching: watch_state == WatchState::Enabled,
                            watch_warning: match watch_state {
                                WatchState::Warning(reason) => Some(reason),
                                _ => None,
                            },
                            last_seen: record.last_seen,
                            forgotten: record.forgotten,
                            suggested_kind: library.library_paths.suggested_kind(path),
                            identity_source: record.identity_source,
                            identity_value: record.identity_value.clone(),
                            observed_identity,
                            path_key: riff_backend::app::library_paths::path_key_for_record(record),
                            path_policy,
                            marker_opt_in: record.marker_opt_in,
                        }
                    })
                    .collect::<Vec<_>>()
                    .into(),
            );
        }
        track_sort = library.track_sort;
        plan = stage_plan_parts(
            library.browse_mode,
            library.library_section,
            &library.browser_path,
        );
        // The two directions the entity columns sort by: the section
        // roots' and the drill columns', independent of each other as
        // the egui frame's two flags were.
        entity_desc = (library.browser_sort_desc, library.drill_sort_desc);
        if cache
            .stage
            .as_ref()
            .is_none_or(|held| held.query != library.search_query.as_str())
        {
            stage_query = Some(library.search_query.clone());
        }
        let moved = cache.last_settings.as_ref().is_none_or(|last| {
            !last.matches_sessions(cheap.replaygain_enabled, cheap.replaygain_mode, &library)
        });
        if moved {
            outcome.settings = Some(SettingsSnapshot::of_sessions(
                cheap.replaygain_enabled,
                cheap.replaygain_mode,
                &library,
            ));
        }
    }
    if roots_moved {
        sidebar_dirty = true;
    }
    outcome.library_paths = path_views;

    // 3b. The listing sort the header's dropdown writes: published as the
    //     custom listing's own signal, and the reason its total is re-read
    //     below. The stage plan's own sort comparison above already reset the
    //     Library listing's row window when it moved.
    let sort_moved = track_sort != cache.track_sort;
    if sort_moved {
        cache.track_sort = track_sort;
        outcome.track_sort = Some(track_sort);
    }
    if entity_desc != cache.entity_desc {
        cache.entity_desc = entity_desc;
        outcome.entity_desc = Some(entity_desc);
    }

    // 4. PlaybackView: built only when the cheap comparison moved (or on the
    //    priming tick), with the identity `Arc`s reused when the playing
    //    identity is unchanged.
    let playback_moved = cache
        .cheap
        .as_ref()
        .is_none_or(|prev| cheap.moved_from(prev))
        || reorder;
    if playback_moved {
        let library_moved = outcome.library_revision.is_some();
        let identity_moved = library_moved
            || reorder
            || cache.cheap.as_ref().is_none_or(|prev| {
                prev.queue_len != cheap.queue_len
                    || prev.queue_index != cheap.queue_index
                    || prev.upcoming_len != cheap.upcoming_len
                    || prev.current_id != cheap.current_id
            });
        let (current, up_next) = if identity_moved {
            (
                rt.session_views.playback_current().cloned().map(Arc::new),
                Arc::from(rt.session_views.playback_up_next().to_vec()),
            )
        } else {
            // Refcount bumps only: the Arcs are the view's own equality
            // (see `PlaybackView`'s `PartialEq`).
            cache.last_view.as_ref().map_or_else(
                || (None, Arc::from(Vec::new())),
                |view| (view.current.clone(), view.up_next.clone()),
            )
        };
        let view = PlaybackView {
            state: cheap.state,
            position_secs: cheap.position_tenth / 10.0,
            duration_secs: cheap.duration_bits.map(f32::from_bits),
            volume: f32::from_bits(cheap.volume_bits),
            muted: cheap.muted,
            shuffle: cheap.shuffle,
            repeat: cheap.repeat,
            current,
            up_next,
            up_next_total: cheap.upcoming_len,
            queue_index: cheap.queue_index,
            queue_len: cheap.queue_len,
        };
        cache.last_view = Some(view.clone());
        outcome.playback = Some(view);
    }
    cache.cheap = Some(cheap);

    // 5. Playlists: the playlist generation has no inbox event, so the pump
    //    observes the projection's cache — a refetch (generation moved)
    //    hands out a fresh `Arc`, and pointer identity is the change. A
    //    moved list is also a sidebar change: the PLAYLISTS rows are the
    //    list's rows (N5), so it feeds the sidebar's dirty flag.
    let playlists = rt.session_views.playlists();
    let playlists_moved = cache
        .last_playlists
        .as_ref()
        .is_none_or(|last| !Arc::ptr_eq(last, &playlists));
    if playlists_moved {
        cache.last_playlists = Some(Arc::clone(&playlists));
        cache.playlist_revision += 1;
        outcome.playlist_revision = Some(cache.playlist_revision);
        sidebar_dirty = true;
    }

    // 6. Sidebar: built once on the first tick (a settled library never
    //    sends the LibraryChanged event the later ticks wait for), then
    //    refreshed when the Library generation moves or the playlists
    //    refetched. The signal's own equality absorbs a same-value rewrite.
    //    The folder roots ride the same build: the Folders tree's top level
    //    is the session's registered paths, and a render binding cannot
    //    lock the session to read them.
    if sidebar_dirty {
        let counts = rt.session_views.sidebar_counts(folder_roots);
        let roots: Arc<[PathBuf]> = rt
            .library
            .lock_or_recover()
            .library_paths
            .paths()
            .iter()
            .cloned()
            .collect();
        outcome.folder_roots = Some(roots);
        let rows = playlists
            .iter()
            .map(|playlist| PlaylistRow {
                id: playlist.id.clone(),
                name: playlist.name.clone(),
                tracks: playlist.tracks.len(),
            })
            .collect();
        let view = SidebarView {
            tracks: counts.tracks,
            artists: counts.artists,
            albums: counts.albums,
            genres: counts.genres,
            folder_roots,
            smart_lists: Arc::clone(&counts.smart_lists),
            playlists: rows,
            last_scan: rt.session_views.last_scan(),
        };
        outcome.sidebar = Some(view);
    }

    // 6b. The custom smart playlists: the sidebar's SMART LISTS rows and the
    //     editor's load both read them. They move with the playlist
    //     generation (names and identity) and with the Library generation
    //     (membership is a query over tracks), so the same dirty flag
    //     serves. A failed read writes nothing; the sidebar's empty SMART
    //     LISTS section is the failure's one representation.
    if (sidebar_dirty || cache.custom_lists.is_none())
        && let Ok(lists) = rt.session_views.try_custom_smart_playlists()
    {
        let rows: Vec<riff_gui_model::CustomListRow> = lists
            .into_iter()
            .map(|list| riff_gui_model::CustomListRow {
                id: list.id,
                name: list.name,
            })
            .collect();
        if cache.custom_lists.as_ref() != Some(&rows) {
            cache.custom_lists = Some(rows.clone());
            outcome.custom_lists = Some(rows.into());
        }
    }

    // 6c. The open list's detail. One slot stands open at a time, so one
    //     comparison serves all three surfaces: the detail is rebuilt when the
    //     slot changes or either generation behind its rows moves (a
    //     playlist's rows resolve track metadata through the Library, a
    //     custom list's membership is a Library query). The nav signal is not
    //     read here — the selection handler records the open list on the
    //     model instead. Every rebuild writes all three detail signals, so
    //     the ones that are not the open surface are cleared rather than left
    //     stale; a clear of an already-clear signal dedups.
    let open_moved = cache.open.as_ref() != open;
    if open_moved
        || sort_moved
        || outcome.playlist_revision.is_some()
        || outcome.library_revision.is_some()
    {
        cache.open = open.cloned();
        outcome.playlist_detail = Some(
            match open.and_then(riff_gui_model::OpenedList::as_playlist) {
                Some(id) => riff_gui_model::playlist_detail(&mut rt.session_views, id),
                None => None,
            },
        );
        outcome.smart_list_detail = Some(
            match open.and_then(riff_gui_model::OpenedList::as_smart_list) {
                Some(kind) => Some(riff_gui_model::smart_list_detail(
                    &mut rt.session_views,
                    kind,
                )),
                None => None,
            },
        );
        let total = open
            .and_then(riff_gui_model::OpenedList::as_custom_list)
            .map_or(0, |id| {
                rt.session_views
                    .custom_list_count(id, track_sort, None)
                    .unwrap_or_default()
            });
        if total != cache.custom_total {
            cache.custom_total = total;
            outcome.custom_list_total = Some(total);
        }
    }

    // 7. Covers: drain the service through the ported decision half; every
    //    arrival (artless verdicts included, as terminal non-answers) leaves
    //    the in-flight set, and the ones with pixels enter the View map,
    //    bounded — what the insert pushed out is forgotten by the decision
    //    half, so an evicted row's next ask re-requests.
    for arrival in covers.settle(rt.covers.as_ref()) {
        let CoverArrival { key, cover } = arrival;
        let bytes = cover.rgba.len();
        let evicted = cover_views.insert(key, crate::covers::arrival_image(cover), bytes);
        covers.forget(evicted);
        outcome.covers_arrived = true;
    }

    // 8. The stage's signals: the listing's total (the track stages' virtual
    //    list sizes with it; other stages size nothing), the warm row
    //    window's freshness, and every entity column's rows. The plan,
    //    search needle, listing sort and the entity columns' two directions
    //    form the content identity a move rebuilds against; a plan move that
    //    only appends the Tracks column reuses the parent columns' rows and
    //    reads just the stage it added.
    let listing_moved = match cache.stage.as_ref() {
        None => true,
        Some(held) => {
            stage_query
                .as_deref()
                .is_some_and(|needle| needle != held.query.as_str())
                || held.track_sort != track_sort
                || held.entity_desc != entity_desc
        }
    };
    let plan_moved = cache.stage.as_ref().is_none_or(|held| held.plan != plan);
    let stage_moved = listing_moved || plan_moved;
    // A committed Library mutation moved the rows behind the bindings even
    // when the listing's own identity (plan, query, sort) did not — the
    // favorite toggle is the standing case. The window holds `Track`
    // handles, so without this the row bindings keep the pre-mutation flag
    // and a second heart press re-sends the value already stored.
    let library_moved = outcome.library_revision.is_some();
    let entity_columns_moved = {
        let next: Vec<&StageKind> = plan.iter().filter(|s| s.is_entity_listing()).collect();
        let held: Vec<&StageKind> = cache.entity_rows.iter().map(|(stage, _)| stage).collect();
        listing_moved || next != held
    };
    let query: &str = stage_query
        .as_deref()
        .unwrap_or_else(|| cache.stage.as_ref().map_or("", |held| held.query.as_str()));
    let total = match plan.last() {
        Some(StageKind::Flat) => rt.session_views.track_count(query, track_sort),
        Some(deepest @ StageKind::Tracks { .. }) => {
            // The album listing's rows are the stage's display copy; a
            // Library mutation must refresh them alongside the window, or
            // the rows' fallback read serves the pre-mutation handles.
            if stage_moved || library_moved {
                *album_rows_out = album_rows(&mut rt.session_views, deepest, query, track_sort);
            }
            album_rows_out.len()
        }
        _ => 0,
    };
    if entity_columns_moved {
        let retained = std::mem::take(&mut cache.entity_rows);
        let mut rows = Vec::new();
        for stage in plan.iter().filter(|stage| stage.is_entity_listing()) {
            let held = retained
                .iter()
                .find(|(held, _)| held == stage)
                .map(|(_, rows)| rows.clone());
            let stage_rows = if listing_moved {
                entity_rows(
                    &mut rt.session_views,
                    stage,
                    query,
                    entity_desc_of(stage, entity_desc),
                )
            } else {
                held.unwrap_or_else(|| {
                    entity_rows(
                        &mut rt.session_views,
                        stage,
                        query,
                        entity_desc_of(stage, entity_desc),
                    )
                })
            };
            rows.push(StageRows {
                stage: stage.clone(),
                rows: stage_rows,
            });
        }
        cache.entity_rows = rows
            .iter()
            .map(|column| (column.stage.clone(), column.rows.clone()))
            .collect();
        outcome.columns = Some(Arc::from(rows));
    }
    if stage_moved {
        let needle = stage_query
            .clone()
            .or_else(|| cache.stage.as_ref().map(|held| held.query.clone()))
            .unwrap_or_default();
        cache.stage = Some(StageStamp {
            plan: plan.clone(),
            query: needle.clone(),
            track_sort,
            entity_desc,
        });
        list_window.set_query(needle.as_str());
        list_window.set_sort(track_sort);
    }
    // The reset is the one announcement a committed Library mutation and a
    // listing move share: the window's handles are the pre-mutation rows,
    // and the bindings repaint only when the revision they read moves.
    if stage_moved || library_moved {
        list_window.reset();
        cache.list_revision += 1;
        outcome.list_revision = Some(cache.list_revision);
    }
    if total != cache.list_total {
        cache.list_total = total;
        outcome.list_total = Some(total);
    }
    // The plan whose rows and total this build just read: the render side's
    // readiness key. Every entity batch above and the total are now in the
    // outcome, so a stage in this plan may leave its loading block.
    if plan_moved {
        outcome.stage_plan = Some(Arc::from(plan));
    }

    // 8c. The background services' settled reports: the ReplayGain pass's
    //     progress and outcome, and the thumbnail cache clear's verdict. The
    //     reads are non-blocking cell reads, cheap enough for every tick.
    let progress = rt.passes.poll_progress();
    if progress != cache.pass_progress {
        cache.pass_progress = progress;
        outcome.pass_progress = Some(progress);
    }
    if let Some(report) = rt.passes.poll() {
        let severity = if report.skipped > 0 || report.failed > 0 || report.cancelled {
            NoticeSeverity::Warning
        } else {
            NoticeSeverity::Success
        };
        outcome.settled.push(ToastEvent {
            severity,
            title: CommonKey::ReplayGainCompleteTitle.into(),
            body: ToastBody::Message(
                Message::new(CommonKey::ReplayGainCompleteBody)
                    .arg(
                        "analyzed",
                        tr_plural(CommonKey::AnalyzedCount, report.measured as u64, &[]),
                    )
                    .arg(
                        "skipped",
                        tr_plural(CommonKey::SkippedCount, report.skipped as u64, &[]),
                    ),
            ),
        });
        let mut line = tr_args(
            CommonKey::ReplayGainPassStatus,
            &[
                (
                    "measured",
                    tr_plural(CommonKey::MeasuredBefore, report.measured as u64, &[]),
                ),
                (
                    "skipped",
                    tr_plural(CommonKey::SkippedBefore, report.skipped as u64, &[]),
                ),
                (
                    "failed",
                    tr_plural(CommonKey::FailedBefore, report.failed as u64, &[]),
                ),
            ],
        );
        line.push_str(&status_suffix(
            report.cancelled,
            report.first_failure.as_deref(),
        ));
        if cache.pass_status.as_deref() != Some(line.as_str()) {
            cache.pass_status = Some(line.clone());
            outcome.pass_status = Some(line);
        }
    }
    let fingerprint_progress = rt.fingerprints.poll_progress();
    if fingerprint_progress != cache.fingerprint_progress {
        cache.fingerprint_progress = fingerprint_progress;
        outcome.fingerprint_progress = Some(fingerprint_progress);
    }
    let fingerprint_phase = rt.fingerprints.poll_phase();
    if fingerprint_phase != cache.fingerprint_phase {
        cache.fingerprint_phase = fingerprint_phase;
        outcome.fingerprint_phase = Some(fingerprint_phase);
    }
    let fingerprint_running = rt.fingerprints.is_running();
    if fingerprint_running != cache.fingerprint_running {
        cache.fingerprint_running = fingerprint_running;
        outcome.fingerprint_running = Some(fingerprint_running);
    }
    // The Duplicate Tracks projection: only a surface that shows it pays for
    // the read. The active Duplicates tab uses its selected scope; the
    // Settings card is always library-wide. The projection's second read
    // (coverage) is the same cached scoped view, so the pair costs one build.
    if duplicate.read {
        let scope = if duplicate.active {
            duplicate
                .scope
                .map_or(DuplicateScope::All, DuplicateScope::Root)
        } else {
            DuplicateScope::All
        };
        let view = rt.session_views.duplicate_view(&scope);
        let moved = cache
            .duplicate_groups
            .as_ref()
            .is_none_or(|held| !Arc::ptr_eq(held, &view.groups))
            || cache.duplicate_coverage != view.coverage
            || cache
                .duplicate_failures
                .as_ref()
                .is_none_or(|held| !Arc::ptr_eq(held, &view.failures))
            || cache.duplicate_scope.as_ref() != Some(&scope);
        if moved {
            cache.duplicate_groups = Some(Arc::clone(&view.groups));
            cache.duplicate_coverage = view.coverage;
            cache.duplicate_failures = Some(Arc::clone(&view.failures));
            cache.duplicate_scope = Some(scope);
            outcome.duplicates = Some(DuplicateView {
                groups: Arc::clone(&view.groups),
                coverage: view.coverage,
                failures: Arc::clone(&view.failures),
            });
        }
        if duplicate.active && (moved || cache.duplicate_scope_counts.is_none()) {
            let roots = cache.path_roots.clone().unwrap_or_default();
            let counts: Arc<[(PathBuf, usize)]> =
                rt.session_views.duplicate_scope_counts(&roots).into();
            if cache.duplicate_scope_counts.as_ref() != Some(&counts) {
                cache.duplicate_scope_counts = Some(Arc::clone(&counts));
                outcome.duplicate_scope_counts = Some(counts);
            }
        }
    }
    // The Flagged review's header facts: only a surface that shows them
    // pays for the read. Like the duplicate read, the equality is the
    // counters'; the screen's revision bump is what makes a same-value
    // re-read visible to a binding that must rebuild anyway.
    if flagged_view {
        let view = riff_gui_model::refresh_flagged_view(&mut rt.session_views);
        if cache.flagged.as_ref() != Some(&view) {
            cache.flagged = Some(view.clone());
            outcome.flagged_view = Some(view);
        }
    }
    let fidelity_progress = rt.fidelity.poll_progress();
    if fidelity_progress != cache.fidelity_progress {
        cache.fidelity_progress = fidelity_progress;
        outcome.fidelity_progress = Some(fidelity_progress);
    }
    let mut targeted_fidelity_reports = Vec::new();
    while let Some(report) = rt.fidelity.poll() {
        if !report.library_wide {
            targeted_fidelity_reports.push(report);
            continue;
        }
        let mut line = tr_args(
            CommonKey::FidelityPassStatus,
            &[
                (
                    "analyzed",
                    tr_plural(CommonKey::AnalyzedBefore, report.analyzed as u64, &[]),
                ),
                (
                    "skipped",
                    tr_plural(CommonKey::SkippedBefore, report.skipped as u64, &[]),
                ),
                (
                    "failed",
                    tr_plural(CommonKey::FailedBefore, report.failed as u64, &[]),
                ),
            ],
        );
        line.push_str(&status_suffix(
            report.cancelled,
            report.first_failure.as_deref(),
        ));
        if report.deep_analyzed + report.deep_skipped + report.deep_failed > 0 {
            let deep_line = tr_args(
                CommonKey::FidelityDeepPassStatus,
                &[
                    (
                        "analyzed",
                        tr_plural(CommonKey::AnalyzedBefore, report.deep_analyzed as u64, &[]),
                    ),
                    (
                        "skipped",
                        tr_plural(CommonKey::SkippedBefore, report.deep_skipped as u64, &[]),
                    ),
                    (
                        "failed",
                        tr_plural(CommonKey::FailedBefore, report.deep_failed as u64, &[]),
                    ),
                ],
            );
            line.push('\n');
            line.push_str(&deep_line);
        }
        if cache.fidelity_status.as_deref() != Some(line.as_str()) {
            cache.fidelity_status = Some(line.clone());
            outcome.fidelity_status = Some(line);
        }
        if report.analyzed + report.failed > 0 || report.cancelled {
            let severity = if report.failed > 0 || report.cancelled {
                NoticeSeverity::Warning
            } else {
                NoticeSeverity::Success
            };
            outcome.settled.push(ToastEvent {
                severity,
                title: CommonKey::FidelityCompleteTitle.into(),
                body: ToastBody::Message(
                    Message::new(CommonKey::FidelityCompleteBody)
                        .arg(
                            "analyzed",
                            tr_plural(CommonKey::AnalyzedCount, report.analyzed as u64, &[]),
                        )
                        .arg(
                            "failed",
                            tr_plural(CommonKey::FailedCount, report.failed as u64, &[]),
                        ),
                ),
            });
        }
    }
    if let Some(report) = rt.fingerprints.poll() {
        let severity = if report.failed > 0 || report.cancelled {
            NoticeSeverity::Warning
        } else {
            NoticeSeverity::Success
        };
        outcome.settled.push(ToastEvent {
            severity,
            title: CommonKey::FingerprintCompleteTitle.into(),
            body: ToastBody::Message(
                Message::new(CommonKey::FingerprintCompleteBody)
                    .arg(
                        "analyzed",
                        tr_plural(CommonKey::AnalyzedCount, report.fingerprinted as u64, &[]),
                    )
                    .arg(
                        "ready",
                        tr_plural(CommonKey::ReadyCount, report.ready as u64, &[]),
                    )
                    .arg(
                        "too_short",
                        tr_plural(CommonKey::TooShortCount, report.too_short as u64, &[]),
                    )
                    .arg(
                        "unreadable",
                        tr_plural(CommonKey::UnreadableCount, report.unreadable as u64, &[]),
                    )
                    .arg(
                        "skipped",
                        tr_plural(CommonKey::SkippedCount, report.skipped as u64, &[]),
                    ),
            ),
        });
        let mut line = tr_args(
            CommonKey::FingerprintPassStatus,
            &[
                (
                    "analyzed",
                    tr_plural(CommonKey::AnalyzedBefore, report.fingerprinted as u64, &[]),
                ),
                (
                    "skipped",
                    tr_plural(CommonKey::SkippedBefore, report.skipped as u64, &[]),
                ),
                (
                    "failed",
                    tr_plural(CommonKey::FailedBefore, report.failed as u64, &[]),
                ),
            ],
        );
        if report.match_pending > 0 {
            line.push_str(&tr_plural(
                CommonKey::FingerprintPendingMatch,
                report.match_pending as u64,
                &[],
            ));
        }
        line.push_str(&status_suffix(
            report.cancelled,
            report.first_failure.as_deref(),
        ));
        if cache.fingerprint_status.as_deref() != Some(line.as_str()) {
            cache.fingerprint_status = Some(line.clone());
            outcome.fingerprint_status = Some(line);
        }
    }
    if let Some(report) = rt.fingerprints.poll_clear() {
        let (message, severity) = clear_report_line(&report);
        let line = crate::toasts::message_text(&message);
        outcome.settled.push(ToastEvent {
            severity,
            title: CommonKey::AnalysisClearedTitle.into(),
            body: ToastBody::Message(message),
        });
        if cache.fingerprint_status.as_deref() != Some(line.as_str()) {
            cache.fingerprint_status = Some(line.clone());
            outcome.fingerprint_status = Some(line);
        }
    }
    if let Some(clear) = rt.covers.poll_cache_clear() {
        let (body, severity) = match clear {
            riff_backend::app::cover_service::ClearCacheOutcome::Cleared => (
                ToastBody::Message(Message::new(CommonKey::ThumbnailCacheCleared)),
                NoticeSeverity::Success,
            ),
            riff_backend::app::cover_service::ClearCacheOutcome::Failed { reason } => (
                ToastBody::Message(
                    Message::new(CommonKey::ThumbnailCacheClearFailed).arg("detail", reason),
                ),
                NoticeSeverity::Error,
            ),
        };
        let line = match &body {
            ToastBody::Message(message) => crate::toasts::message_text(message),
            ToastBody::Detail(detail) => detail.clone(),
        };
        outcome.settled.push(ToastEvent {
            severity,
            title: CommonKey::ThumbnailCacheClearedTitle.into(),
            body,
        });
        if cache.cache_status.as_deref() != Some(line.as_str()) {
            cache.cache_status = Some(line.clone());
            outcome.cache_status = Some(line);
        }
    }
    // 8d. The tag edit batch: the pump owns the drain, so closing the
    //     inspector before the outcomes arrive no longer strands the batch.
    //     Only a live batch polls; each outcome is paired with the track its
    //     request named, in submission order.
    if !cache.tag.pending.is_empty() {
        while let Some(tag_outcome) = rt.tag_edits.poll() {
            let path = if cache.tag.pending.is_empty() {
                None
            } else {
                Some(cache.tag.pending.remove(0))
            };
            match tag_outcome {
                riff_backend::app::tag_edit_service::TagEditOutcome::Saved => {
                    cache.tag.saved += 1;
                }
                riff_backend::app::tag_edit_service::TagEditOutcome::Failed { message } => {
                    cache.tag.failures.push(format!(
                        "{}: {}",
                        path_label(path.as_ref()),
                        riff_gui_model::i18n::error_text(&message)
                    ));
                }
            }
        }
        if cache.tag.pending.is_empty() {
            let batch = std::mem::take(&mut cache.tag);
            outcome.tag_status = Some(crate::toasts::message_text(&status_line(
                batch.saved,
                &batch.failures,
            )));
            if batch.failures.is_empty() {
                let session = batch.session;
                outcome.tag_close = batch.target.map(|target| (session, target));
                let body = Message::plural(CommonKey::TrackCount, batch.saved as u64);
                outcome.settled.push(ToastEvent {
                    severity: NoticeSeverity::Success,
                    title: CommonKey::TagsSavedTitle.into(),
                    body: ToastBody::Message(body),
                });
            } else {
                outcome.settled.push(ToastEvent {
                    severity: NoticeSeverity::Error,
                    title: CommonKey::TagsNotSavedTitle.into(),
                    body: ToastBody::Detail(batch.failures.join("; ")),
                });
            }
        } else {
            let done = cache.tag.saved + cache.tag.failures.len();
            if done != cache.tag.reported {
                cache.tag.reported = done;
                outcome.tag_status = Some(tr_plural(
                    CommonKey::TagsSaving,
                    cache.tag.total as u64,
                    &[
                        ("done", done.to_string()),
                        ("total", cache.tag.total.to_string()),
                    ],
                ));
            }
        }
    }

    // 8e. The Fidelity pane: settle the inspect and targeted analysis
    //     workers, drop stale results and reconcile the one held grid/RGBA
    //     pair with the open pane's Track and visibility.
    let fidelity = crate::fidelity::tick(
        rt,
        state,
        fidelity_visuals,
        fidelity_pending,
        &targeted_fidelity_reports,
    );
    outcome.fidelity_inspect = fidelity.inspect;
    outcome.fidelity_analysis = fidelity.analysis;
    outcome.fidelity_visuals_changed = fidelity.visuals_changed;

    // 8f. The manual update check: drain settled outcomes every tick and map
    //     them onto the page-local signal outside the `stored` borrow (P0
    //     correction 20). No toast or OS notification is emitted.
    while let Some(result) = rt.update_checks.poll() {
        outcome.update_check = Some(match result {
            UpdateCheckOutcome::UpToDate => UpdateCheckState::UpToDate,
            UpdateCheckOutcome::Available { version } => UpdateCheckState::Available { version },
            UpdateCheckOutcome::Unavailable => {
                tracing::debug!("Manual update check settled as unavailable");
                UpdateCheckState::Unavailable
            }
        });
    }

    // 9. The settings round-trip: the pump is this frontend's frame end.
    //    Both session locks, acquired in `hydrate`'s order (playback, then
    //    library — never the reverse), held only for the diff, which reads
    //    scalar fields and clones no queue.
    {
        let playback_guard = rt.playback.lock_or_recover();
        let library_guard = rt.library.lock_or_recover();
        rt.preferences
            .commit_if_changed(&playback_guard, &library_guard, rt.settings.as_mut());
    }

    cache.primed = false;
    outcome
}
