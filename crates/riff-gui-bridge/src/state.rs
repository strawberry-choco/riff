//! The [`UiState`]: the signals the bridge owns.
//!
//! Every signal here is written on the engine thread and nowhere else — at
//! runtime through the pump (and the shell sidebar's selection handlers,
//! which own the nav signal), and in debug builds through the
//! fixture's variant switcher and the readout's toggles. The worker threads
//! hand results over by channel and never write (the plan's "Worker threads
//! never touch a signal"). nsh signals are `!Send`
//! (P0 correction 9), so this bundle lives and dies with the engine thread:
//! [`UiState`] is `Copy` because every field is a `Signal` handle, and the
//! app copies the handles it renders from once.

use nsh_core::Bounds;
use nsh_core::element::{Signal, signal};
use nsh_core::geometry::Points;
use riff_backend::app::events::NoticePayload;
use riff_backend::app::fingerprint_pass::FingerprintPhase;
use riff_backend::app::state::TrackSort;
use riff_backend::domain::messages::{CommonKey, DetailMessage, Message};
use riff_backend::domain::{MatchableField, PlaylistId, Track, TrackId};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use riff_gui_model::rules::{RuleProblem, SmartDraft};
use riff_gui_model::{
    AppearanceMode, CustomListRow, DuplicateSort, DuplicateView, FlaggedView, LeftTab,
    LibraryMemory, LibraryPathView, LocateCandidateView, NavView, PlaybackView, PlaylistDetail,
    RelocationDraftView, RightTab, SettingsPage, SettingsSnapshot, SidebarView, SmartListDetail,
    SmartListSelection, StageKind, StageRows, TagDraft, TagEditTarget,
};
use riff_gui_theme::Palette;

/// One group's ignored duplicate pairs, as the Duplicates pane's undo band
/// carries them.
pub type DuplicateIgnorePairs = Arc<[(TrackId, TrackId)]>;

/// The relocation job currently in flight on the background relocation
/// worker, so the Settings page can show `Preparing preview…`/`Relocating…`
/// while the job runs and ignore a stale outcome for a cancelled preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelocationPending {
    /// A preview is being computed for this Library Path record.
    Preview {
        /// The Library Path record id the preview was requested for.
        library_path_id: String,
    },
    /// A confirmation is being committed.
    Confirm,
}

impl RelocationPending {
    /// The pending sentence's key, rendered by the caller in the active
    /// locale.
    #[must_use]
    pub fn message(&self) -> CommonKey {
        match self {
            Self::Preview { .. } => CommonKey::RelocationPreviewPending,
            Self::Confirm => CommonKey::RelocationConfirmPending,
        }
    }
}

/// The number of typed notices the signal's history keeps. The notices
/// signal carries the recent history (the plan's `Signal<Vec<NoticePayload>>`);
/// N5's toast surface reads the newest entries off it.
pub const NOTICE_HISTORY: usize = 50;

/// One visible row of the Folders tree in display order: a folder row, or a
/// track directly inside its parent folder. The folders screen builds the
/// list once (one effect); the tree paints this list and the traversal
/// cursor addresses it, so the row on screen and the row under the cursor
/// cannot drift apart.
#[derive(Clone, Debug)]
pub enum FolderTarget {
    Folder {
        path: PathBuf,
        depth: usize,
        expanded: bool,
    },
    Track {
        track: Arc<Track>,
        depth: usize,
    },
}

impl FolderTarget {
    /// The tree level of the row: roots are 0; a folder's children and its
    /// direct tracks are one deeper.
    pub fn depth(&self) -> usize {
        match self {
            Self::Folder { depth, .. } | Self::Track { depth, .. } => *depth,
        }
    }
}

impl PartialEq for FolderTarget {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Folder {
                    path: a_path,
                    depth: a_depth,
                    expanded: a_expanded,
                },
                Self::Folder {
                    path: b_path,
                    depth: b_depth,
                    expanded: b_expanded,
                },
            ) => a_path == b_path && a_depth == b_depth && a_expanded == b_expanded,
            (
                Self::Track {
                    track: a_track,
                    depth: a_depth,
                },
                Self::Track {
                    track: b_track,
                    depth: b_depth,
                },
            ) => {
                a_depth == b_depth
                    && a_track.id == b_track.id
                    && a_track.file_path == b_track.file_path
                    && a_track.metadata == b_track.metadata
                    && a_track.duration == b_track.duration
                    && a_track.favorite == b_track.favorite
            }
            _ => false,
        }
    }
}

/// The live left-rail pointer drag: which tab is picked up and which
/// insertion gap the pointer currently names among the rail's measured tabs.
/// Session state only; the order commits on release and never during moves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RailDrag {
    pub tab: LeftTab,
    pub gap: usize,
}

/// How the Fidelity pane's targeted analysis stands for one Track. An
/// explicit open or Analyze submits a command and holds `Pending` until the
/// current Passport row lands on `fidelity_revision` or the worker's report
/// settles. A report that settles with no row (a missing Track or a store
/// failure) keeps its keyed message in `Failed`; a stored failed row is read
/// through the Passport instead.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FidelityAnalysisView {
    #[default]
    Idle,
    Pending {
        track_id: TrackId,
        /// The `fidelity_revision` when the command was submitted; the pane
        /// waits for a newer revision (or a settled report) before clearing
        /// the analyzing state, so a re-analysis does not mistake the old
        /// Passport for the new row.
        since_revision: u64,
    },
    Failed {
        track_id: TrackId,
        /// The keyed sentence over the report's opaque detail.
        message: DetailMessage,
    },
}

/// How the inspector data for the Fidelity pane's visual parts stands.
/// `Loading` holds while a request is in flight; `Ready` points at the one
/// pair of grid and RGBA frame held in the model; `Failed` keeps the
/// inspector's keyed message readable while the facts stay above it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FidelityInspectView {
    #[default]
    Idle,
    Loading {
        track_id: TrackId,
    },
    Ready {
        track_id: TrackId,
    },
    Failed {
        track_id: TrackId,
        /// The keyed sentence, with its named facts or the inspector's
        /// opaque detail argument.
        message: Message,
    },
}

/// The signals the bridge owns. One bundle, copied out of the model once per
/// consumer — never passed by reference across a `stored` borrow (P0
/// correction 20: a signal write inside the borrow re-borrows the `RefCell`
/// and panics).
#[derive(Clone, Copy)]
pub struct UiState {
    /// The playback snapshot, rebuilt and written only when the pump's cheap
    /// comparison moved.
    pub playback: Signal<PlaybackView>,
    /// The Library generation, as the event inbox last reported it. Moves
    /// with scans and other committed Library mutations.
    pub library_revision: Signal<u64>,
    /// The Fidelity generation, as the event inbox last reported it. Moves
    /// with committed Fidelity Passport batches.
    pub fidelity_revision: Signal<u64>,
    /// The Fidelity pane's analysis state, written by the explicit-open seam
    /// and the pump.
    pub fidelity_analysis: Signal<FidelityAnalysisView>,
    /// The Fidelity pane's inspector state for its visual parts.
    pub fidelity_inspect: Signal<FidelityInspectView>,
    /// Bumped whenever the pane's one held grid/RGBA pair is replaced,
    /// recoloured or dropped, so the render binding repaints from the model.
    pub fidelity_visual_rev: Signal<u64>,
    /// Whether the Fidelity pane's `Measurements` disclosure is open. Pane
    /// session state: reset to `false` with the held visuals whenever the
    /// shown Track changes, a new inspection replaces the pair, or the
    /// right pane folds or leaves the Fidelity tab.
    pub fidelity_measurements_expanded: Signal<bool>,
    /// Whether the Fidelity pane's `Why these flags?` disclosure is open.
    /// Reset beside [`Self::fidelity_measurements_expanded`].
    pub fidelity_findings_expanded: Signal<bool>,
    /// Bumped when the playlist projection's cached list is observed to have
    /// changed. The playlist generation has no event (the inbox carries
    /// Library generations only), so the pump observes the projection's
    /// cache through its read.
    pub playlist_revision: Signal<u64>,
    /// The sidebar's counts and last-scan freshness.
    pub sidebar: Signal<SidebarView>,
    /// The left rail's normalized visual tab order, hydrated from the
    /// persisted layout before first paint and normalized to the tabs
    /// available now.
    pub left_tool_order: Signal<Vec<LeftTab>>,
    /// The live pointer drag on the left rail, if any: the picked-up tab and
    /// its insertion gap. Session state only.
    pub rail_drag: Signal<Option<RailDrag>>,
    /// Whether the current press gesture was claimed as a drag: a press
    /// event landing after its release must not also click the tab. Cleared
    /// on the next press down or consumed with the suppressed click.
    pub rail_suppress_click: Signal<bool>,
    /// Each left tab's measured frame inside the rail, indexed by
    /// [`LeftTab::ALL`]'s order. Written by the tabs' own layout listeners so
    /// insertion gaps resolve against the real active and inactive heights.
    pub rail_tab_bounds: Signal<[Option<Bounds<Points>>; LeftTab::ALL.len()]>,
    /// The rail's measured page rectangle, so a release outside the rail
    /// (or on another rail) commits nothing.
    pub rail_page_bounds: Signal<Bounds<Points>>,
    /// The left rail's active tool tab, hydrated from the persisted layout
    /// before first paint (Library when the stored id is unknown).
    pub left_tab: Signal<LeftTab>,
    /// Whether the active left tab's pane shows. Hydrated from the persisted
    /// layout before first paint; defaults open.
    pub left_pane_open: Signal<bool>,
    /// The Library tab's remembered browse view, restored when the tab
    /// becomes active again. Session state only.
    pub library_memory: Signal<LibraryMemory>,
    /// The Smart Lists tab's remembered selection, restored when the tab
    /// becomes active again. Session state only.
    pub smart_list_selection: Signal<SmartListSelection>,
    /// The Playlists tab's remembered playlist; `None` resolves the first
    /// playlist for the session. Session state only.
    pub playlist_selection: Signal<Option<PlaylistId>>,
    /// Where the app's navigation stands: the selection handlers' own
    /// record of what they wrote. The pump never touches it — a selection
    /// write mutates no store, so the pump's sidebar rebuild cannot see it.
    pub nav: Signal<NavView>,
    /// A one-shot cursor move asked for by a handler whose own write is a
    /// stage switch — a browse drill opens a column, and the cursor must
    /// follow into it. The normalize effect consumes it: the requested slot
    /// is written instead of the ordinary stage-switch clear, then the
    /// shape's next normalize pass clamps it if the column has no rows.
    ///
    /// The payload is the bridge's own [`FocusRequest`]: the shell maps it
    /// onto its traversal slots, so the signal bundle carries no shell-crate
    /// type.
    pub focus_request: Signal<Option<FocusRequest>>,
    /// Whether the keyboard shortcut sheet covers the app (ticket 10).
    /// Written only by `shell::sheet::{open, dismiss}`: the F1/? bindings,
    /// the About action and the Escape layer all go through those two.
    pub shortcut_sheet: Signal<bool>,
    /// The sheet opener's one-shot request to move the platform's keyboard
    /// focus to the Close control. The control consumes it in its first
    /// layout, when its node exists; a pointer opener (About) still focuses
    /// Close, but the request is only a keyboard-path safeguard.
    pub shortcut_sheet_focus: Signal<u64>,
    /// Whether the license sheet covers the app. Written only by
    /// `shell::license_sheet::{open, dismiss}`: the About license name and
    /// the Escape layer go through those two, and each refuses while the
    /// keyboard reference's flag holds (the one-sheet rule).
    pub license_sheet: Signal<bool>,
    /// The license sheet's one-shot request to move the platform's keyboard
    /// focus to its Close control, consumed in its first layout the same
    /// way the keyboard reference's is.
    pub license_sheet_focus: Signal<u64>,
    /// Whether the enlarged spectrogram popup covers the app. Written only
    /// by `screens::fidelity::{open_spectrogram, dismiss_spectrogram}`: the
    /// pane chart's press, the Escape layer and the dialog's own cancel all
    /// go through those two, and each refuses while a shell sheet covers
    /// the app (the one-sheet rule).
    pub spectrogram_popup: Signal<bool>,
    /// The spectrogram popup's one-shot request to move the platform's
    /// keyboard focus to its Close control, consumed in its first layout
    /// the same way the two shell sheets' clocks are.
    pub spectrogram_popup_focus: Signal<u64>,
    /// Whether the enlarged cover popup covers the app. Written only by
    /// `screens::inspector::{open_cover_popup, dismiss_cover_popup}`: the
    /// Properties cover's press, the Escape layer and the dialog's own
    /// cancel all go through those two, and each refuses while another
    /// sheet covers the app (the one-sheet rule).
    pub cover_popup: Signal<bool>,
    /// The cover popup's one-shot request to move the platform's keyboard
    /// focus to its Close control, consumed in its first layout the same
    /// way the other sheets' clocks are.
    pub cover_popup_focus: Signal<u64>,
    /// The selected track, the Library session's `selected_track` as the
    /// row-press handlers last wrote it — the same mirror the nav signal
    /// is for the view fields (a selection write mutates no store, the
    /// render bindings lock no session). The list's row bands and the
    /// inspector read it; the pump never touches it.
    pub selection: Signal<Option<TrackId>>,
    /// The All Tracks listing's total, as the pump's cached `track_count`
    /// read last answered. The virtual list sizes itself with it.
    pub list_total: Signal<usize>,
    /// Bumped when the pump resets the list's warm row window — a
    /// committed Library mutation moved the rows behind the bindings. A
    /// row binding reads it beside the window so refreshed rows repaint
    /// (P0 correction 21: reading a signal is what re-runs a binding).
    pub list_revision: Signal<u64>,
    /// The scalar settings as the hydrated sessions carry them.
    pub settings: Signal<SettingsSnapshot>,
    /// The design system's runtime store (ADR 0004's N2 amendment). The
    /// bridge constructs it now that it owns the signals; every riff surface
    /// still reads its colors from it, and `theme.json` still only restyles
    /// `nsh_base` defaults.
    pub palette: Signal<Palette>,
    /// The typed notices' recent history, oldest first.
    pub notices: Signal<Vec<NoticePayload>>,
    /// The visible toast stack, oldest first. Written only by
    /// [`crate::toasts`].
    pub toasts: Signal<Vec<crate::toasts::Toast>>,
    /// The cover map's revision count: bumped on every arrival batch. A
    /// screen's `dynamic` block reads this signal so its closure re-runs
    /// when covers land (P0 correction 21); the pixels live in the model's
    /// [`riff_gui_model::CoverMap`].
    pub covers: Signal<u64>,
    /// The titlebar search field's needle, as the field's handler last
    /// wrote it — the session's `search_query` mirror (that write mutates no
    /// store, so the pump cannot carry it; the pump reads the session
    /// directly and retargets the listing, this signal is what the render
    /// bindings subscribe to). The stage empty copies and the folder tree's
    /// pruning read it; the pump never touches it.
    pub search: Signal<String>,
    /// The search remount epoch: Escape bumps it, and the titlebar field is
    /// keyed on it so the native input is made again with the cleared
    /// query — a controlled value alone cannot guarantee the field's
    /// visible text after an edit the user made. The field's own diff never
    /// touches it; only the Escape dispatcher does.
    pub search_epoch: Signal<u32>,
    /// Whether the search field holds the platform's keyboard focus. The
    /// titlebar's shortcut hint hides while the field is being typed in, so
    /// the hint never sits over the caret.
    pub search_focused: Signal<bool>,
    /// The active browse plan's entity stages' rows (the artists/albums/
    /// genres columns), read and shaped by the pump — one batched read per
    /// entity stage build. `Flat`/`Tracks` render track rows out of the row
    /// window instead and appear here only when the plan also holds entity
    /// columns.
    pub columns: Signal<Arc<[StageRows]>>,
    /// The stage plan whose entity batches and listing total the pump last
    /// read: the content the data signals currently hold. A stage drawn from
    /// a newer nav plan is still loading; its listing paints the loading
    /// block instead of an empty state or the previous stage's rows.
    pub stage_plan: Signal<Arc<[StageKind]>>,
    /// The Library session's folder roots, as the pump last read them —
    /// the Folders tree's top level. A session read a render binding cannot
    /// take (standing order 6); the pump already reads the paths every
    /// sidebar build and mirrors them here.
    pub folder_roots: Signal<Arc<[PathBuf]>>,
    /// The Folders tree's expanded directories — the row presses' own
    /// record, so the tree's dynamic rebuilds on a toggle and survives a
    /// stage switch (the egui `CollapsingState`'s persistence, as a signal).
    /// The children behind an expansion are read at expand time (lazy), so
    /// a deep tree only ever reads the levels the walk opened.
    pub folder_open: Signal<Arc<HashSet<PathBuf>>>,
    /// The Folders tree's selected directory, the session's
    /// `selected_folder` as the row presses last wrote it — the same mirror
    /// the nav signal is for the view fields (a folder select mutates no
    /// store). The row bands read it.
    pub folder_selected: Signal<Option<PathBuf>>,
    /// The Folders tree's visible rows in display order, cached once by the
    /// folders screen's one effect: each visible folder followed by its
    /// direct tracks when it is open, depth-first and pruned by the search
    /// needle exactly as the tree paints. The tree renders this list and
    /// the shell's traversal shape sizes the cursor from it, so the row identity
    /// and its traversal address cannot drift. A query, an expansion or a
    /// Library refresh rewrites it.
    pub folder_targets: Signal<Vec<FolderTarget>>,
    /// The Folders tree's last content offset in pixels. The tree is a plain
    /// scroll, not a virtual list, so its memory is the offset rather than a
    /// row address; the stage restores it once on mount.
    pub folder_scroll: Signal<f32>,
    /// What the tag editor shows; `None` = read-only. Set by the track menu's
    /// Edit Tags and the inspector's edit control, cleared by Cancel and by a
    /// successful save. The draft itself lives in the editor's own stored
    /// state.
    pub tag_edit: Signal<Option<TagEditTarget>>,
    /// The values the open tag session started from: the unsaved guard's
    /// baseline. Written once by `tag_editor::begin` and refreshed when a
    /// save settles clean, so a selection move can tell a typed correction
    /// from an untouched field.
    pub tag_baseline: Signal<TagDraft>,
    /// Whether a selection move found a dirty tag draft and is asking before
    /// it closes the editor. Raised by the inspector's selection effect,
    /// cleared by Begin, Cancel and a clean save. The panel keeps the editor
    /// open while it shows; the ask's own controls are the only way past it.
    pub tag_confirm_discard: Signal<bool>,
    /// An Edit Tags request that arrived while a dirty session was open: the
    /// target the draft would be replaced with. It lives exactly as long as
    /// [`Self::tag_confirm_discard`]; Discard opens it, Keep editing drops it
    /// and the open session stays.
    pub tag_pending_target: Signal<Option<TagEditTarget>>,
    /// The tag editor's session counter, bumped each time a new session
    /// opens. A settling batch names the session that submitted it, so a
    /// reopened editor on the same target is not closed by the old batch.
    pub tag_session: Signal<u64>,
    /// Whether the Up Next panel shows above the player bar, mirrored from
    /// the session's `queue_open` so the toggle's write repaints the shell.
    pub queue_open: Signal<bool>,
    /// A one-shot request to move the platform's keyboard focus into the
    /// Now Playing view, bumped only by the keyboard open paths. The close
    /// control consumes it in its first layout, when its node exists; a
    /// pointer press clears it so a pointer open does not steal focus.
    pub now_playing_focus: Signal<u64>,
    /// The right tool rail's active tab, hydrated from the persisted layout
    /// before first paint (Properties when the stored id is unknown).
    pub right_tab: Signal<RightTab>,
    /// Whether the right pane shows beside the stage, whichever right tab is
    /// active. The right tool rail's tabs and Ctrl+I toggle or open it; the
    /// state is shared by Properties and Fidelity and persisted at the next
    /// frame-end Preferences diff through `UiFlags::properties_open`.
    pub properties_open: Signal<bool>,
    /// Whether the tag editor's four measurement fields are expanded. The
    /// disclosure starts closed, so a tag edit opens on the six tag fields
    /// a collector edits daily.
    pub tag_measurements: Signal<bool>,
    /// Whether the queue's Clear control is asking for confirmation.
    pub queue_clear_confirm: Signal<bool>,
    /// The custom smart playlists the editor and the sidebar's SMART LISTS
    /// section read; written by the pump when the playlist generation or the
    /// library moves, and after a save.
    pub custom_lists: Signal<Arc<[CustomListRow]>>,
    /// The opened user playlist's detail, refreshed by the pump when the
    /// playlist or library generation moves.
    pub playlist_detail: Signal<Option<PlaylistDetail>>,
    /// The sidebar's inline create-playlist row is open.
    pub playlist_creating: Signal<bool>,
    /// The inline name draft (create and rename share it).
    pub playlist_draft: Signal<String>,
    /// The playlist header's inline rename field is open.
    pub playlist_renaming: Signal<bool>,
    /// The playlist header's delete confirmation is showing.
    pub playlist_delete_confirm: Signal<bool>,
    /// The name refusal the last create or rename produced, shown verbatim.
    pub playlist_error: Signal<Option<String>>,
    /// The opened built-in smart list's detail, refreshed by the pump.
    pub smart_list_detail: Signal<Option<SmartListDetail>>,
    /// The tag editor's draft and its save status.
    pub tag_draft: Signal<TagDraft>,
    pub tag_status: Signal<Option<String>>,
    /// The custom smart playlist editor: whether it is open, its draft, the
    /// saved baseline the unsaved guard compares against, a revision the
    /// tree's structural rebuild subscribes to, and its status line.
    pub smart_editing: Signal<bool>,
    pub smart_draft: Signal<Option<SmartDraft>>,
    pub smart_saved: Signal<Option<SmartDraft>>,
    pub smart_draft_rev: Signal<u64>,
    pub smart_status: Signal<Option<String>>,
    pub smart_confirm_discard: Signal<bool>,
    /// The editor's name buffer, mirrored by the header's name field and the
    /// draft. A separate signal so typing never rebuilds the tree.
    pub smart_name: Signal<String>,
    /// The reasons the last Save refused the draft's rows, each at the slot of
    /// the row it is about.
    pub smart_row_reasons: Signal<Vec<RuleProblem>>,
    /// The reason the last Save refused the name, painted under the field.
    pub smart_name_reason: Signal<Option<String>>,
    /// The Library values the open "Choose…" picker read, and the field they
    /// were read for — one read per open, never per frame.
    pub smart_picker_field: Signal<Option<MatchableField>>,
    pub smart_picker_texts: Signal<Arc<[String]>>,
    pub smart_picker_numbers: Signal<Arc<[i64]>>,
    /// The custom-list listing's sort, written by the pump and read by the
    /// listing's own row window.
    pub track_sort: Signal<TrackSort>,
    /// The entity columns' two directions — the section roots' then the
    /// drill columns' — as the session carries them. Written by the pump
    /// when the pair moves; the A–Z controls paint their label from it and
    /// the columns' rows re-read behind it.
    pub entity_desc: Signal<(bool, bool)>,
    /// The custom list header's rename band: whether it is open, its name
    /// draft, and the refusal the last Save produced.
    pub smart_renaming: Signal<bool>,
    pub smart_rename_draft: Signal<String>,
    pub smart_rename_error: Signal<Option<String>>,
    /// The custom list header's delete confirmation.
    pub smart_delete_confirm: Signal<bool>,
    /// The open custom list's live match total, built by the pump.
    pub custom_list_total: Signal<usize>,
    /// The Settings screen: the selected page, the appearance choice, the
    /// registered paths as the page lists them, the typed add-path draft,
    /// and the status lines the page's actions report.
    pub settings_page: Signal<SettingsPage>,
    pub appearance: Signal<AppearanceMode>,
    /// Bumped when the Language page writes the stored preference, so the
    /// selected ring repaints even when the active locale does not move.
    pub language_revision: Signal<u64>,
    pub library_paths: Signal<Arc<[LibraryPathView]>>,
    /// The registered Library Path roots the pump last saw scanning
    /// (`Scans::is_scanning`). Drives the Settings Library Cancel scans
    /// action and each scanning row's Cancel action.
    pub scanning_roots: Signal<Arc<[PathBuf]>>,
    pub library_add_draft: Signal<String>,
    pub settings_status: Signal<Option<String>>,
    pub clear_confirm: Signal<bool>,
    /// The Library Path row whose Locate candidate chooser is open, and the
    /// observed volumes it offered when it opened.
    pub library_locate_row: Signal<Option<String>>,
    pub library_locate_candidates: Signal<Arc<[LocateCandidateView]>>,
    /// The open relocation preview, kept until the listener confirms or
    /// cancels it.
    pub library_relocation: Signal<Option<RelocationDraftView>>,
    /// The relocation job in flight on the background worker, if any.
    pub library_relocation_pending: Signal<Option<RelocationPending>>,
    /// The Network identity text draft in Diagnostics.
    pub library_network_identity_draft: Signal<String>,
    /// The Library Path row whose Diagnostics block is open.
    pub library_diagnostics: Signal<Option<String>>,
    /// Whether the open Diagnostics block shows its technical details
    /// (path key and policy). Collapsed on every Diagnostics open.
    pub library_diagnostics_technical: Signal<bool>,
    /// The thumbnail cache clear's settled outcome, and the `ReplayGain`
    /// pass's progress and settled report.
    pub cache_status: Signal<Option<String>>,
    pub pass_progress: Signal<(usize, usize)>,
    pub pass_status: Signal<Option<String>>,
    /// The Fingerprint Pass's decode progress, current phase and settled
    /// status line.
    pub fingerprint_progress: Signal<(usize, usize)>,
    pub fingerprint_phase: Signal<FingerprintPhase>,
    pub fingerprint_status: Signal<Option<String>>,
    /// Whether the Fingerprint Pass worker is currently running.
    pub fingerprint_running: Signal<bool>,
    /// The Fidelity pass's `(done, total)` work progress, settled status line,
    /// and session-only force switch.
    pub fidelity_progress: Signal<(usize, usize)>,
    pub fidelity_status: Signal<Option<String>>,
    pub fidelity_force: Signal<bool>,
    /// The Duplicate Tracks scope: `None` = All folders, `Some(root)` = one
    /// registered Library Path. The pump and the stage's immediate refresh
    /// read it to choose the projection scope.
    pub duplicate_scope: Signal<Option<PathBuf>>,
    /// The selected Duplicate Group's key (its first Track's id). Stable
    /// across filtering, sorting and projection refreshes.
    pub duplicate_selected: Signal<Option<String>>,
    /// The pane's search needle over group title, artist and copy paths.
    pub duplicate_search: Signal<String>,
    /// The pane's group ordering.
    pub duplicate_sort: Signal<DuplicateSort>,
    /// The visible group indices after search, sort and the ignored filter,
    /// in display order. The pane list and the keyboard traversal both read
    /// it, so the row a gesture names and the row the list draws agree.
    pub duplicate_order: Signal<Arc<[usize]>>,
    /// Whether ignored groups are shown alongside the active ones.
    pub duplicate_show_ignored: Signal<bool>,
    /// The last copy a plain or Ctrl/Cmd click selected, or a checkbox
    /// ticked: the anchor Shift-click ranges from.
    pub duplicate_anchor: Signal<Option<TrackId>>,
    /// The copies selected for a bulk action in the selected group.
    pub duplicate_checked: Signal<Arc<[TrackId]>>,
    /// The copy ids an armed move-to-Trash confirmation holds. The snapshot
    /// is immutable, so a selection change cannot swap the targets.
    pub duplicate_confirm: Signal<Option<Arc<[TrackId]>>>,
    /// Whether the stage shows the failed-fingerprint list instead of the
    /// selected group.
    pub duplicate_failures_open: Signal<bool>,
    /// The ignored pairs a just-ignored group can restore with one press.
    pub duplicate_ignore_undo: Signal<Option<DuplicateIgnorePairs>>,
    /// The complete-coverage re-check confirmation for the Duplicates pane.
    pub duplicate_recheck_confirm: Signal<bool>,
    /// The complete-coverage re-check confirmation for the Settings card.
    pub settings_recheck_confirm: Signal<bool>,
    /// One stored Track count per registered root, for the scope selector.
    pub duplicate_scope_counts: Signal<Arc<[(PathBuf, usize)]>>,
    /// The navigation tab an Escape from the Duplicates tool returns to.
    /// Session state only; Library when the tool was restored directly.
    pub duplicate_return_tab: Signal<LeftTab>,
    /// The navigation tab an Escape from the Settings tool returns to.
    /// Session state only; Library when the tool was restored directly.
    pub settings_return_tab: Signal<LeftTab>,
    /// The Duplicate Tracks projection (groups + coverage) for the active
    /// scope, as the pump or an immediate refresh last read it.
    pub duplicates: Signal<DuplicateView>,
    /// The Flagged Tracks tab's projection: the four coverage counters and
    /// whether the coverage read has landed. The rows are the listing's own
    /// dynamic reads, so the signal
    /// holds only the header's facts.
    pub flagged: Signal<FlaggedView>,
    /// Bumped when a refresh re-read the flagged coverage, so a rebuild
    /// re-serves a signal the equality would otherwise absorb.
    pub flagged_revision: Signal<u64>,
    /// The `ReplayGain` pass's force switch (session state, like the egui
    /// Settings surface's).
    pub pass_force: Signal<bool>,
}

/// One cursor move a handler asks for when its own write is a stage switch —
/// a browse drill opens a column, and the cursor must follow into it.
///
/// The bridge publishes the request; the shell maps it onto its traversal
/// slots (the app crate's `Slot` is the shell's type, so the signal bundle
/// carries no shell-crate type).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FocusRequest {
    /// A stage row: `column` is the stage plan's index (0 = leftmost), `row`
    /// the listing's row.
    Stage {
        /// The stage plan's index the listing is drawn in.
        column: usize,
        /// The row's index in that listing.
        row: usize,
    },
    /// A pane row's index in the active tab's display order.
    Sidebar(usize),
}

impl UiState {
    /// The bundle a fresh model starts with: everything empty except the
    /// palette, which opens dark like the N1/N2 app did.
    #[allow(clippy::too_many_lines)]
    pub fn new() -> Self {
        Self {
            playback: signal(PlaybackView::default()),
            library_revision: signal(0),
            fidelity_revision: signal(0),
            fidelity_analysis: signal(FidelityAnalysisView::default()),
            fidelity_inspect: signal(FidelityInspectView::default()),
            fidelity_visual_rev: signal(0),
            fidelity_measurements_expanded: signal(false),
            fidelity_findings_expanded: signal(false),
            playlist_revision: signal(0),
            sidebar: signal(SidebarView::default()),
            left_tool_order: signal(LeftTab::ALL.to_vec()),
            rail_drag: signal(None),
            rail_suppress_click: signal(false),
            rail_tab_bounds: signal([None; LeftTab::ALL.len()]),
            rail_page_bounds: signal(Bounds::default()),
            left_tab: signal(LeftTab::default()),
            left_pane_open: signal(true),
            library_memory: signal(LibraryMemory::default()),
            smart_list_selection: signal(SmartListSelection::default()),
            playlist_selection: signal(None),
            nav: signal(NavView::default()),
            focus_request: signal(None),
            shortcut_sheet: signal(false),
            shortcut_sheet_focus: signal(0),
            license_sheet: signal(false),
            license_sheet_focus: signal(0),
            spectrogram_popup: signal(false),
            spectrogram_popup_focus: signal(0),
            cover_popup: signal(false),
            cover_popup_focus: signal(0),
            selection: signal(None),
            list_total: signal(0),
            list_revision: signal(0),
            settings: signal(SettingsSnapshot::default()),
            palette: signal(riff_gui_theme::palette::dark()),
            notices: signal(Vec::new()),
            toasts: signal(Vec::new()),
            covers: signal(0),
            search: signal(String::new()),
            search_epoch: signal(0),
            search_focused: signal(false),
            columns: signal(Arc::from([])),
            stage_plan: signal(Arc::from([])),
            folder_roots: signal(Arc::from([])),
            folder_open: signal(Arc::new(HashSet::new())),
            folder_selected: signal(None),
            folder_targets: signal(Vec::new()),
            folder_scroll: signal(0.0),
            tag_edit: signal(None),
            tag_baseline: signal(TagDraft::default()),
            tag_confirm_discard: signal(false),
            tag_pending_target: signal(None),
            tag_session: signal(0),
            queue_open: signal(false),
            now_playing_focus: signal(0),
            right_tab: signal(RightTab::default()),
            properties_open: signal(false),
            tag_measurements: signal(false),
            queue_clear_confirm: signal(false),
            custom_lists: signal(Arc::from([])),
            playlist_detail: signal(None),
            playlist_creating: signal(false),
            playlist_draft: signal(String::new()),
            playlist_renaming: signal(false),
            playlist_delete_confirm: signal(false),
            playlist_error: signal(None),
            smart_list_detail: signal(None),
            tag_draft: signal(TagDraft::default()),
            tag_status: signal(None),
            smart_editing: signal(false),
            smart_draft: signal(None),
            smart_saved: signal(None),
            smart_draft_rev: signal(0),
            smart_status: signal(None),
            smart_confirm_discard: signal(false),
            smart_name: signal(String::new()),
            smart_row_reasons: signal(Vec::new()),
            smart_name_reason: signal(None),
            smart_picker_field: signal(None),
            smart_picker_texts: signal(Arc::from([])),
            smart_picker_numbers: signal(Arc::from([])),
            track_sort: signal(TrackSort::default()),
            entity_desc: signal((false, false)),
            smart_renaming: signal(false),
            smart_rename_draft: signal(String::new()),
            smart_rename_error: signal(None),
            smart_delete_confirm: signal(false),
            custom_list_total: signal(0),
            settings_page: signal(SettingsPage::default()),
            appearance: signal(AppearanceMode::default()),
            language_revision: signal(0),
            library_paths: signal(Arc::from([])),
            scanning_roots: signal(Arc::from([])),
            library_add_draft: signal(String::new()),
            settings_status: signal(None),
            clear_confirm: signal(false),
            library_locate_row: signal(None),
            library_locate_candidates: signal(Arc::from([])),
            library_relocation: signal(None),
            library_relocation_pending: signal(None),
            library_network_identity_draft: signal(String::new()),
            library_diagnostics: signal(None),
            library_diagnostics_technical: signal(false),
            cache_status: signal(None),
            pass_progress: signal((0, 0)),
            pass_status: signal(None),
            fingerprint_progress: signal((0, 0)),
            fingerprint_phase: signal(FingerprintPhase::default()),
            fingerprint_status: signal(None),
            fingerprint_running: signal(false),
            fidelity_progress: signal((0, 0)),
            fidelity_status: signal(None),
            fidelity_force: signal(false),
            duplicate_scope: signal(None),
            duplicate_selected: signal(None),
            duplicate_search: signal(String::new()),
            duplicate_sort: signal(DuplicateSort::default()),
            duplicate_order: signal(Arc::from([])),
            duplicate_show_ignored: signal(false),
            duplicate_anchor: signal(None),
            duplicate_checked: signal(Arc::from([])),
            duplicate_confirm: signal(None),
            duplicate_failures_open: signal(false),
            duplicate_ignore_undo: signal(None),
            duplicate_recheck_confirm: signal(false),
            settings_recheck_confirm: signal(false),
            duplicate_scope_counts: signal(Arc::from([])),
            duplicate_return_tab: signal(LeftTab::default()),
            settings_return_tab: signal(LeftTab::default()),
            duplicates: signal(DuplicateView::default()),
            flagged: signal(FlaggedView::default()),
            flagged_revision: signal(0),
            pass_force: signal(false),
        }
    }

    /// Whether the pump's last completed stage read served `stage`: true
    /// once that stage's entity rows or track total are in the signals. A
    /// stage from a newer nav plan is still loading.
    #[must_use]
    pub fn stage_loaded(&self, stage: &StageKind) -> bool {
        self.stage_plan.get().iter().any(|served| served == stage)
    }

    /// The row count a stage currently shows: zero until its read lands, so
    /// a virtual list's empty slot paints the loading block, never an empty
    /// state or the previous stage's rows. Once loaded, the track stages
    /// read the listing total and every entity stage its pump batch.
    #[must_use]
    pub fn stage_row_count(&self, stage: &StageKind) -> usize {
        if !self.stage_loaded(stage) {
            return 0;
        }
        match stage {
            StageKind::Flat | StageKind::Tracks { .. } => self.list_total.get(),
            StageKind::Folders => self.folder_targets.get().len(),
            _ => self
                .columns
                .get()
                .iter()
                .find(|column| &column.stage == stage)
                .map_or(0, |column| column.rows.len()),
        }
    }
}

impl Default for UiState {
    fn default() -> Self {
        Self::new()
    }
}
