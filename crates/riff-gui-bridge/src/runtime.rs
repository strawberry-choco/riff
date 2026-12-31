//! The [`UiModel`]: the bridge's one owner of the backend runtime and the
//! signals. It lives in a `stored` on the engine thread — nsh signals are
//! `!Send` (P0 correction 9) and the model holds them, so the whole model is
//! engine-thread-only; worker threads never reach it, they hand results over
//! by channel and the pump lands them.
//!
//! The runtime is moved in whole from `AppRuntime::spawn`; the model does
//! not rebuild, re-hydrate or share any of its parts. `session_views` stays
//! the runtime's owned projection seam (P0 correction 6) and every read goes
//! through `&mut` under the model's single borrow.

use nsh_core::prelude::Stored;
use riff_backend::app::MutexExt;
use riff_backend::app::state::{BrowseMode, ViewMode};
use riff_backend::composition::{AppRuntime, RuntimeLifecycle};
use riff_backend::domain::Track;
use std::sync::Arc;

use crate::covers::CoverCache;
use crate::fidelity::{FidelityAnalysisQueue, FidelityVisuals};
use crate::pump::PumpCache;
use crate::state::UiState;
use riff_gui_model::{
    CoverViews, LeftTab, ListWindow, OpenedList, PlaylistRow, RightTab, ScrollMemory,
    SmartListSelection,
};

/// What a component renders with: the backend's handles, the signals, and
/// the cover halves. The pump and every handler reach the runtime through
/// the model's `stored` borrow; signal writes happen outside that borrow
/// (P0 correction 20).
pub struct UiModel {
    /// The composed application, moved in from `AppRuntime::spawn`.
    pub rt: AppRuntime,
    /// The worker threads' levers, kept so a future quit path can
    /// `shutdown()` explicitly (it has no `Drop`). `None` for a mock runtime
    /// (the headless bridge tests compose one from mock ports, whose engine
    /// thread is the test harness's own). Unread until that quit path lands:
    /// the process lifetime currently bounds the workers, exactly as the
    /// spike's did.
    #[allow(dead_code)]
    pub lifecycle: Option<RuntimeLifecycle>,
    /// The signals. Written on the engine thread only: the pump at runtime,
    /// the debug fixture and readout controls in debug builds.
    pub state: UiState,
    /// The covers decision half: what is wanted, in flight, arrived.
    pub covers: CoverCache,
    /// The covers View half: the pixels, bounded (N6's eviction policy,
    /// P0 corrections 10 and 24).
    pub cover_views: CoverViews,
    /// The Fidelity pane's one held spectrogram grid and RGBA frame,
    /// dropped on fold, tab leave, replacement or Track change. Never part
    /// of the cover cache or its byte budget.
    pub fidelity_visuals: FidelityVisuals,
    /// The submitted targeted analyses, matched FIFO to worker reports and
    /// row landings so an earlier Track never settles a later Track.
    pub fidelity_pending: FidelityAnalysisQueue,
    /// The list screen's warm row window, filled by the viewability handler
    /// (sequential reads, P0 correction 22) and reset by the pump when the
    /// listing's rows move.
    pub list_window: ListWindow,
    /// The track stage's display copy (an album's tracks, genre-scoped in
    /// the Genres section, filtered and sorted) — read once by the pump per
    /// stage build, indexed by the window's refill with no store read.
    pub album_rows: Vec<Arc<Track>>,
    /// The per-stage scroll memory (the egui contract, stage-keyed).
    pub scroll_memory: ScrollMemory,
    /// The pump's per-tick comparison cache.
    pub pump: PumpCache,
    /// The list the stage currently shows, written by the sidebar's selection
    /// handler (and cleared by every other navigation) so the pump can refresh
    /// its detail without reading the nav signal. One slot, because one list
    /// stands open (see [`riff_gui_model::OpenedList`]).
    pub open: Option<riff_gui_model::OpenedList>,
}

impl UiModel {
    /// A model over a spawned runtime. Runs on the engine thread: it creates
    /// signals, and resolves the hydrated appearance and tool layout into
    /// them before the first view is built, so a Light or High Contrast
    /// session never paints one Dark frame and a restored tab or folded pane
    /// never flashes its default while the shell mounts.
    #[must_use]
    pub fn new(mut rt: AppRuntime, lifecycle: Option<RuntimeLifecycle>) -> Self {
        let (appearance, flags) = {
            let library = rt.library.lock_or_recover();
            (library.ui_flags.appearance, library.ui_flags.clone())
        };
        let state = UiState::new();
        state.appearance.set(appearance);
        state
            .palette
            .set(riff_gui_model::appearance_palette(appearance));
        state
            .left_tool_order
            .set(LeftTab::normalize_order(&flags.left_tool_order));
        let active = LeftTab::from_id(&flags.left_tool_active).unwrap_or_default();
        state.left_tab.set(active);
        state.left_pane_open.set(flags.left_tool_open);
        state
            .right_tab
            .set(RightTab::from_id(&flags.right_tool_active).unwrap_or_default());
        state.properties_open.set(flags.properties_open);
        riff_gui_model::i18n::apply_language(
            &flags.language,
            riff_gui_model::appearance_variant(appearance),
        );

        // An active tab resolves its stage selection before the first paint,
        // so the first frame and the pump's detail read agree from the start:
        // Smart Lists opens its default built-in list, Playlists its first
        // playlist (or the empty state), and Settings its Settings view.
        // Duplicates and Library need no open list.
        let open = match active {
            LeftTab::SmartLists => {
                let selection = SmartListSelection::default();
                let opened = match &selection {
                    SmartListSelection::Builtin(kind) => OpenedList::SmartList(*kind),
                    SmartListSelection::Custom(id) => OpenedList::CustomList(id.clone()),
                };
                let mut nav = state.nav.get_untracked();
                nav.open = Some(opened.clone());
                state.nav.set(nav);
                state.smart_list_selection.set(selection);
                Some(opened)
            }
            LeftTab::Playlists => {
                let playlists = rt.session_views.playlists();
                let first = playlists.first().map(|playlist| playlist.id.clone());
                state.playlist_selection.set(first.clone());
                // Seed the pane's own rows from the same read before the
                // pump's first tick, so the reconciliation effect sees the
                // restored selection present instead of clearing it against
                // an unprimed sidebar.
                let mut sidebar = state.sidebar.get_untracked();
                sidebar.playlists = playlists
                    .iter()
                    .map(|playlist| PlaylistRow {
                        id: playlist.id.clone(),
                        name: playlist.name.clone(),
                        tracks: playlist.tracks.len(),
                    })
                    .collect::<Vec<_>>()
                    .into();
                state.sidebar.set(sidebar);
                let opened = first.map(OpenedList::Playlist);
                let mut nav = state.nav.get_untracked();
                nav = {
                    let mut library = rt.library.lock_or_recover();
                    library.view_mode = ViewMode::Library;
                    library.browse_mode = BrowseMode::Library;
                    library.reset_browser_path();
                    nav.open.clone_from(&opened);
                    riff_gui_model::mirror_view_fields(&library, &mut nav);
                    nav
                };
                state.nav.set(nav);
                opened
            }
            LeftTab::Settings => {
                let mut nav = state.nav.get_untracked();
                nav = {
                    let mut library = rt.library.lock_or_recover();
                    library.view_mode = ViewMode::Settings;
                    riff_gui_model::mirror_view_fields(&library, &mut nav);
                    nav
                };
                state.nav.set(nav);
                None
            }
            // Library, Duplicates and Flagged open no playlist detail at
            // launch; their own reads feed their stages.
            LeftTab::Library | LeftTab::Duplicates | LeftTab::Flagged => None,
        };

        Self {
            rt,
            lifecycle,
            state,
            covers: CoverCache::new(),
            cover_views: CoverViews::default(),
            fidelity_visuals: FidelityVisuals::default(),
            fidelity_pending: FidelityAnalysisQueue::default(),
            list_window: ListWindow::default(),
            album_rows: Vec::new(),
            scroll_memory: ScrollMemory::default(),
            pump: PumpCache::new(),
            open,
        }
    }

    /// The signal handles, copied out (the bundle is `Copy`). A consumer
    /// renders from the handles and never re-borrows the model to read a
    /// signal — re-borrowing inside a binding is what the spike's first
    /// pump got wrong (P0 correction 20).
    #[must_use]
    pub fn signals(&self) -> UiState {
        self.state
    }
}

/// One view-mode change, written on both sides: the session field the screens
/// and the pump read, and the nav mirror every render binding reads. A
/// view-mode write mutates no store row, so the pump cannot carry it — a
/// handler that wrote only one side would leave the shell showing one mode
/// while the session held another.
pub fn set_view_mode(model: Stored<UiModel>, state: UiState, mode: ViewMode) {
    // A view-mode move names the stage's occupant: the bridge publishes the
    // state change it already publishes (the nav signal's `view_mode`), and
    // the composition/choreography layer (the shell's tab-state effects)
    // closes the Smart Playlist editor and refreshes the Duplicate Tracks
    // projection when the override lands back on Library.
    let nav = state.nav;
    let mut view = nav.get();
    model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library.view_mode = mode;
        riff_gui_model::mirror_view_fields(&library, &mut view);
    });
    nav.set(view);
}

/// Flip the Up Next panel, written on both sides for [`set_view_mode`]'s
/// reason: the session's flag is the durable half, the signal is what repaints
/// the shell, and a caller that wrote only one would leave them disagreeing.
pub fn toggle_queue_open(model: Stored<UiModel>, state: UiState) {
    let open = state.queue_open;
    let next = model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library.queue_open = !library.queue_open;
        library.queue_open
    });
    open.set(next);
    if !next {
        state.queue_clear_confirm.set(false);
    }
}

/// Nudge the volume by `delta`, clamped to the session's 0..=1 range, through
/// the transport's `set_volume`.
pub fn nudge_volume(model: Stored<UiModel>, delta: f32) {
    model.with(|m| {
        let mut session = m.rt.playback.lock_or_recover();
        let next = (session.current_volume + delta).clamp(0.0, 1.0);
        m.rt.ui_transport.set_volume(&mut session, next);
    });
}

/// Spawn the runtime for the app's Application Store.
///
/// The store path is a parameter: the binary resolves it once (the app
/// crate's store-location rules) and hands it down, so the bridge never
/// reaches back into the app crate for it. An open/migration failure is
/// fatal at startup — logged, and the process exits non-zero (the plan's
/// "handle the error at startup").
pub fn spawn_runtime(store_path: &std::path::Path) -> (AppRuntime, RuntimeLifecycle) {
    match AppRuntime::spawn(store_path) {
        Ok(pair) => {
            tracing::info!("Backend runtime spawned over {}", store_path.display());
            pair
        }
        Err(e) => {
            tracing::error!(
                "Fatal: failed to open the Application Store at {}: {e}",
                store_path.display()
            );
            std::process::exit(1);
        }
    }
}
