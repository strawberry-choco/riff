#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        reason = "tests assert by unwrap/expect/panic"
    )
)]
//! The view vocabulary: the shapes the bridge populates from the backend and
//! the screens render from (plan "Bridge surface"). Every type here is what
//! one signal carries — [`PlaybackView`] the plan's literal, the rest only as
//! wide as today's reads can fill them. N13 widens [`SettingsSnapshot`] to
//! the settings pages; the deferred fields are listed on each type.
//!
//! This crate is a leaf of the frontend above the theme: it names
//! `riff-backend`, the compiled translation dictionaries and `riff-gui-theme`
//! and no other frontend crate — no components, no bridge, no shell and no
//! screens. The modules beside this root are:
//!
//! - [`i18n`] — the translation helpers: typed key in, the active locale's
//!   text out, the keyed-error renderer and the language application.
//! - [`rules`] — the Smart Playlist draft vocabulary: the editable mirror of
//!   the Rule Box tree, its typed value buffers, the save gate and its keyed
//!   refusal sentences.
//! - [`date_picker`] — the date and duration value helpers the draft's value
//!   half reads.
//! - [`intent`] — the row-verb and Track-menu intent vocabulary: the typed
//!   values the shell, the screens and the bridge's effect registry dispatch
//!   through.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use nsh_core::element::ImageSrc;
use riff_backend::app::cover_service::lru_insert;
use riff_backend::app::library_paths::{Availability, RelocationDraft, RelocationError};
use riff_backend::app::state::{
    BrowseMode, BrowserSelection, FidelityPrefs, LibrarySection, LibrarySession, LoadPrefs,
    PlaybackState, RepeatMode, ReplayGainMode, ScanPrefs, TrackSort, UiFlags, ViewMode,
};

use riff_backend::app::store::{
    FidelityCoverage, LibraryPathKind, RelocationCollision, SortDirection,
};
use riff_backend::app::traits::{ReplayGainTags, RequestedSize, TagEdit, VolumeIdentitySource};
use riff_backend::app::views::{
    DuplicateCoverage, DuplicateFailureView, DuplicateGroupView, SessionViews,
};
use riff_backend::domain::TagChange;
use riff_backend::domain::messages::{CommonKey, Key, ModelKey, SettingsKey, TextOrKey};
use riff_backend::domain::{Album, PlaylistId, SmartPlaylistKind, Track, TrackId};

use crate::i18n::{error_text, tr, tr_args, tr_plural};
use riff_gui_theme::icons::Icon;

pub mod date_picker;
pub mod i18n;
pub mod intent;
pub mod rules;

/// The page-local state of the manual update check on Settings → About.
///
/// One pure data enum carried by `UiState::update_check`: the trigger sets
/// `Checking`, and the pump lands the worker's settled result outside the
/// `stored` borrow. No notification or persisted state is attached to it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateCheckState {
    /// No check has been requested during this Settings visit.
    #[default]
    Idle,
    /// A check is in flight; a second press is ignored.
    Checking,
    /// The fetched version is not newer than this build.
    UpToDate,
    /// A newer release version is available, normalized without a leading `v`.
    Available { version: String },
    /// The check could not be completed (offline, timeout, invalid payload).
    Unavailable,
}

/// One playback snapshot, exactly the plan's lines 200-213.
///
/// [`PartialEq`] is manual on purpose: `Track` carries no `PartialEq`, and
/// the pump reuses the previous snapshot's `Arc`s whenever the playing
/// identity is unchanged, so pointer identity *is* the view's equality — a
/// refetched-but-unequal `Arc` means fresh metadata that a binding must see.
#[derive(Debug, Clone)]
pub struct PlaybackView {
    pub state: PlaybackState,
    /// Quantized to a tenth of a second by the pump: while playing, the
    /// session's position moves every tick, and the signal's equality would
    /// otherwise notify sixty times a second for the same tenth on screen.
    pub position_secs: f32,
    pub duration_secs: Option<f32>,
    pub volume: f32,
    pub muted: bool,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub current: Option<Arc<Track>>,
    pub up_next: Arc<[Track]>,
    /// How many tracks the window really represents — the live
    /// `upcoming_len` (after the current track; everything queued when
    /// nothing plays). The surfaces show it as the count and the "N more"
    /// footer, so a queue longer than the window is a fact, not a mystery.
    pub up_next_total: usize,
    /// The playing position in the queue; the session's `None` (nothing
    /// playing) reads as `0`.
    pub queue_index: usize,
    pub queue_len: usize,
}

impl PartialEq for PlaybackView {
    fn eq(&self, other: &Self) -> bool {
        self.state == other.state
            && self.position_secs == other.position_secs
            && self.duration_secs == other.duration_secs
            && self.volume == other.volume
            && self.muted == other.muted
            && self.shuffle == other.shuffle
            && self.repeat == other.repeat
            && match (&self.current, &other.current) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && Arc::ptr_eq(&self.up_next, &other.up_next)
            && self.up_next_total == other.up_next_total
            && self.queue_index == other.queue_index
            && self.queue_len == other.queue_len
    }
}

impl Default for PlaybackView {
    fn default() -> Self {
        Self {
            state: PlaybackState::Stopped,
            position_secs: 0.0,
            duration_secs: None,
            volume: 1.0,
            muted: false,
            shuffle: false,
            repeat: RepeatMode::None,
            current: None,
            up_next: Arc::from([]),
            up_next_total: 0,
            queue_index: 0,
            queue_len: 0,
        }
    }
}

/// The sidebar's counts, row lists and freshness — the facts `SessionViews`
/// serves. [`NavView`] carries where the app stands (the selection writes);
/// this view carries only what the store answers.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SidebarView {
    pub tracks: usize,
    pub artists: usize,
    pub albums: usize,
    pub genres: usize,
    pub folder_roots: usize,
    /// Each built-in smart list's total, in `SmartPlaylistKind::ALL` order —
    /// `SessionViews::sidebar_counts`'s own shape.
    pub smart_lists: Arc<[(SmartPlaylistKind, usize)]>,
    /// The user playlists' rows, in creation order.
    pub playlists: Arc<[PlaylistRow]>,
    /// When the last full scan finished; `None` = never.
    pub last_scan: Option<SystemTime>,
}

/// One PLAYLISTS row: the identity a selection write opens the list with,
/// the name it paints, and its entry count — the egui sidebar's
/// `"Name (count)"` label facts. The full entry list stays in the
/// projection; a nav row needs none of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistRow {
    pub id: PlaylistId,
    pub name: String,
    /// Entry count, dangling references included — the egui row's
    /// `playlist.tracks.len()`.
    pub tracks: usize,
}

/// The static presentation facts of one left tool tab: its stable storage
/// id, its visible/accessible label, its automation id and its glyph. One
/// record per tab so adding a tool edits its behavior matches and this
/// metadata table, never separate id/label/icon matches across modules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabSpec {
    pub id: &'static str,
    pub label: ModelKey,
    pub test_id: &'static str,
    pub icon: Icon,
}

/// One tab in the left tool rail. The rail's tab registry: each tab names
/// its stable id, its visible/accessible label and the stage family it owns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum LeftTab {
    #[default]
    Library,
    SmartLists,
    Playlists,
    Duplicates,
    Flagged,
    Settings,
}

impl LeftTab {
    /// The default tab order.
    pub const ALL: [Self; 6] = [
        Self::Library,
        Self::SmartLists,
        Self::Playlists,
        Self::Duplicates,
        Self::Flagged,
        Self::Settings,
    ];

    /// The tab's static presentation metadata: storage id, label, test id
    /// and glyph.
    #[must_use]
    pub fn spec(self) -> TabSpec {
        match self {
            Self::Library => TabSpec {
                id: "library",
                label: ModelKey::TabLibrary,
                test_id: "rail-tab-library",
                icon: Icon::Library,
            },
            Self::SmartLists => TabSpec {
                id: "smart_lists",
                label: ModelKey::TabSmartLists,
                test_id: "rail-tab-smart-lists",
                icon: Icon::Sparkles,
            },
            Self::Playlists => TabSpec {
                id: "playlists",
                label: ModelKey::TabPlaylists,
                test_id: "rail-tab-playlists",
                icon: Icon::List,
            },
            Self::Duplicates => TabSpec {
                id: "duplicates",
                label: ModelKey::TabDuplicates,
                test_id: "rail-tab-duplicates",
                icon: Icon::Copy,
            },
            Self::Flagged => TabSpec {
                id: "flagged",
                label: ModelKey::TabFlagged,
                test_id: "rail-tab-flagged-tracks",
                icon: Icon::TriangleAlert,
            },
            Self::Settings => TabSpec {
                id: "settings",
                label: ModelKey::TabSettings,
                test_id: "rail-tab-settings",
                icon: Icon::Settings,
            },
        }
    }

    /// The tab's stable storage id.
    #[must_use]
    pub fn id(self) -> &'static str {
        self.spec().id
    }

    /// The tab's visible and accessible name key.
    #[must_use]
    pub fn label(self) -> ModelKey {
        self.spec().label
    }

    /// The tab's automation test id.
    #[must_use]
    pub fn test_id(self) -> &'static str {
        self.spec().test_id
    }

    /// The tab's glyph on the rail.
    #[must_use]
    pub fn icon(self) -> Icon {
        self.spec().icon
    }

    /// The tab a stable storage id names, or `None` for an unknown or empty
    /// id. Surrounding whitespace is tolerated so a hand-edited list still
    /// resolves.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim() {
            "library" => Some(Self::Library),
            "smart_lists" => Some(Self::SmartLists),
            "playlists" => Some(Self::Playlists),
            "duplicates" => Some(Self::Duplicates),
            "flagged" => Some(Self::Flagged),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }

    /// Encode a tab order as the persisted comma-separated id list.
    #[must_use]
    pub fn encode_order(tabs: &[Self]) -> String {
        tabs.iter()
            .map(|tab| tab.id())
            .collect::<Vec<_>>()
            .join(",")
    }

    /// Normalize a persisted order for the tabs available now: split on
    /// commas, drop unknown and duplicate ids, then append every missing
    /// available tab in default order. An empty or all-unknown string
    /// therefore yields the full default order.
    #[must_use]
    pub fn normalize_order(stored: &str) -> Vec<Self> {
        let mut order: Vec<Self> = Vec::with_capacity(Self::ALL.len());
        for id in stored.split(',') {
            if let Some(tab) = Self::from_id(id)
                && !order.contains(&tab)
            {
                order.push(tab);
            }
        }
        for tab in Self::ALL {
            if order.contains(&tab) {
                continue;
            }
            // The new Flagged tab joins the default rail just before
            // Settings: an older stored order that already names Settings
            // keeps its arrangement and gains the tab in that slot instead
            // of after Settings.
            if tab == Self::Flagged
                && let Some(at) = order.iter().position(|known| *known == Self::Settings)
            {
                order.insert(at, tab);
            } else {
                order.push(tab);
            }
        }
        order
    }
}

/// One tab in the right tool rail. Both tabs share the one 300 px right
/// pane and its open/folded state; Properties is the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum RightTab {
    #[default]
    Properties,
    Fidelity,
}

impl RightTab {
    /// The right rail's fixed order: Properties, then Fidelity. The right
    /// rail has no reordering.
    pub const ALL: [Self; 2] = [Self::Properties, Self::Fidelity];

    /// The tab's static presentation metadata: storage id, label, test id
    /// and glyph.
    #[must_use]
    pub fn spec(self) -> TabSpec {
        match self {
            Self::Properties => TabSpec {
                id: "properties",
                label: ModelKey::TabProperties,
                test_id: "rail-tab-properties",
                icon: Icon::Info,
            },
            Self::Fidelity => TabSpec {
                id: "fidelity",
                label: ModelKey::TabFidelity,
                test_id: "rail-tab-fidelity",
                icon: Icon::AudioLines,
            },
        }
    }

    /// The tab's stable storage id.
    #[must_use]
    pub fn id(self) -> &'static str {
        self.spec().id
    }

    /// The tab's visible and accessible name key.
    #[must_use]
    pub fn label(self) -> ModelKey {
        self.spec().label
    }

    /// The tab's automation test id.
    #[must_use]
    pub fn test_id(self) -> &'static str {
        self.spec().test_id
    }

    /// The tab's glyph on the rail.
    #[must_use]
    pub fn icon(self) -> Icon {
        self.spec().icon
    }

    /// The tab a stable storage id names, or `None` for an unknown or empty
    /// id. Surrounding whitespace is tolerated so a hand-edited value still
    /// resolves; callers fall back to [`RightTab::Properties`].
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim() {
            "properties" => Some(Self::Properties),
            "fidelity" => Some(Self::Fidelity),
            _ => None,
        }
    }
}

/// The Library tab's remembered browse view: the section, browse mode and
/// drill-down path the tab returns to when it becomes active again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryMemory {
    pub browse_mode: BrowseMode,
    pub library_section: LibrarySection,
    pub browser_path: Vec<BrowserSelection>,
}

impl LibraryMemory {
    /// The default: All Tracks in the Library browse mode with no drill-down.
    #[must_use]
    pub fn all_tracks() -> Self {
        Self {
            browse_mode: BrowseMode::Library,
            library_section: LibrarySection::AllTracks,
            browser_path: Vec::new(),
        }
    }

    /// The browse view a nav state names.
    #[must_use]
    pub fn of(nav: &NavView) -> Self {
        Self {
            browse_mode: nav.browse_mode,
            library_section: nav.library_section,
            browser_path: nav.browser_path.clone(),
        }
    }
}

impl Default for LibraryMemory {
    fn default() -> Self {
        Self::all_tracks()
    }
}

/// The Smart Lists tab's remembered selection: a built-in list's kind or a
/// saved custom smart playlist's id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmartListSelection {
    Builtin(SmartPlaylistKind),
    Custom(PlaylistId),
}

impl Default for SmartListSelection {
    fn default() -> Self {
        Self::Builtin(SmartPlaylistKind::RecentlyAdded)
    }
}

/// Where the app's navigation stands: the Library session's view fields as
/// the shell's selection handlers last wrote them, plus the list a selection
/// opened over the Library view (the egui frame's `parts::smart_playlist_view`
/// and `parts::playlist_view`, as one slot). The handlers write both sides
/// together — the session through its guard, this view through the signal — so
/// the sidebar's active-row highlight survives a pump tick without any session
/// lock in a render binding (the pump never writes this signal; a selection
/// write mutates no store, so its sidebar rebuild would not fire).
#[derive(Debug, Clone, PartialEq)]
pub struct NavView {
    pub view_mode: ViewMode,
    pub browse_mode: BrowseMode,
    pub library_section: LibrarySection,
    /// The ordered drill-down path, deepest entry last — the session's
    /// `browser_path` as the selection handlers last wrote it (a drill-down
    /// write mutates no store, so the pump cannot see it; the mirror is the
    /// same contract the other view fields ride). The stage table reads it.
    pub browser_path: Vec<BrowserSelection>,
    /// The list opened over the Library view; `None` = the Library's own
    /// stage. One at a time, which [`OpenedList`] makes the only state a
    /// writer can express.
    pub open: Option<OpenedList>,
}

/// What a selection opened over the Library view: a user playlist, a built-in
/// smart list, or a saved custom smart playlist.
///
/// The shell renders exactly one of them, and every reader used to re-derive
/// which of the parallel slots had won; the enum is that rule, and a writer
/// can no longer leave two open at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenedList {
    /// A user playlist.
    Playlist(PlaylistId),
    /// A built-in smart list.
    SmartList(SmartPlaylistKind),
    /// A saved custom smart playlist.
    CustomList(PlaylistId),
}

impl OpenedList {
    /// The user playlist this opens, when it is one.
    #[must_use]
    pub fn as_playlist(&self) -> Option<&PlaylistId> {
        match self {
            Self::Playlist(id) => Some(id),
            Self::SmartList(_) | Self::CustomList(_) => None,
        }
    }

    /// The built-in smart list this opens, when it is one.
    #[must_use]
    pub fn as_smart_list(&self) -> Option<SmartPlaylistKind> {
        match self {
            Self::SmartList(kind) => Some(*kind),
            Self::Playlist(_) | Self::CustomList(_) => None,
        }
    }

    /// The saved custom list this opens, when it is one.
    #[must_use]
    pub fn as_custom_list(&self) -> Option<&PlaylistId> {
        match self {
            Self::CustomList(id) => Some(id),
            Self::Playlist(_) | Self::SmartList(_) => None,
        }
    }
}

impl NavView {
    /// The user playlist the stage shows, if that is what is open.
    #[must_use]
    pub fn playlist(&self) -> Option<PlaylistId> {
        self.open
            .as_ref()
            .and_then(OpenedList::as_playlist)
            .cloned()
    }

    /// The built-in smart list the stage shows, if that is what is open.
    #[must_use]
    pub fn smart_list(&self) -> Option<SmartPlaylistKind> {
        self.open.as_ref().and_then(OpenedList::as_smart_list)
    }

    /// The saved custom list the stage shows, if that is what is open.
    #[must_use]
    pub fn custom_list(&self) -> Option<PlaylistId> {
        self.open
            .as_ref()
            .and_then(OpenedList::as_custom_list)
            .cloned()
    }
}

/// Re-read the Library session's view fields into the nav mirror — the write a
/// handler makes after it has changed the session, because those fields mutate
/// no store row and so the pump's rebuild cannot carry them.
///
/// The one place the mirrored set is named: a field added to
/// [`LibrarySession`]'s view state reaches every handler by landing here.
pub fn mirror_view_fields(library: &LibrarySession, nav: &mut NavView) {
    nav.view_mode = library.view_mode;
    nav.browse_mode = library.browse_mode;
    nav.library_section = library.library_section;
    library.browser_path.clone_into(&mut nav.browser_path);
}

impl Default for NavView {
    /// The values `LibrarySession::default()` carries — the view fields
    /// themselves have no `Default` (`ViewMode` is the backend's), so the
    /// fresh session's own defaults are spelled here once.
    fn default() -> Self {
        Self {
            view_mode: ViewMode::Library,
            browse_mode: BrowseMode::default(),
            library_section: LibrarySection::default(),
            browser_path: Vec::new(),
            open: None,
        }
    }
}

/// The Library view's stages: one variant per listing the browser can render.
/// The pure [`stage_plan_parts`] lays the active section's stages out left to
/// right, the pump reads a row batch per entity stage, and the stage renders
/// one column per entry.
///
/// One variant per listing the pump sizes and refreshes: the stage key the
/// pump's step-8 comparison and the scroll memory's slots both name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum StageKind {
    /// The flat All Tracks listing (the search query rides the row window).
    Flat,
    /// A selected album's tracks — the stage's last column everywhere. In
    /// the Genres section the listing is genre-scoped.
    Tracks {
        artist: String,
        title: String,
        genre: Option<String>,
    },
    /// The Artists root: every artist, name-ordered.
    ArtistsRoot,
    /// An artist's albums.
    ArtistAlbums { artist: String },
    /// The Albums root.
    AlbumsRoot,
    /// The Genres root.
    GenresRoot,
    /// The artists carrying a genre.
    GenreArtists { genre: String },
    /// One artist's albums within a genre.
    GenreArtistAlbums { artist: String, genre: String },
    /// The Folders browse mode's tree (folders.rs's own renderer).
    Folders,
}

impl StageKind {
    /// Whether the stage's rows are the entity list the pump reads in one
    /// batch. `Flat`, `Tracks` and `Folders` render from other sources.
    #[must_use]
    pub fn is_entity_listing(&self) -> bool {
        matches!(
            self,
            Self::ArtistsRoot
                | Self::AlbumsRoot
                | Self::GenresRoot
                | Self::ArtistAlbums { .. }
                | Self::GenreArtists { .. }
                | Self::GenreArtistAlbums { .. }
        )
    }

    /// Whether the stage is a section root's entity listing (Artists,
    /// Albums, Genres) rather than a drill column's — the split the browser's
    /// two A–Z directions follow, so each group can be flipped on its own.
    #[must_use]
    pub fn is_root_listing(&self) -> bool {
        matches!(
            self,
            Self::ArtistsRoot | Self::AlbumsRoot | Self::GenresRoot
        )
    }

    /// Whether the stage keeps a remembered scroll position. Section roots
    /// remember; every deeper column, the Tracks column included, resets on
    /// a selection or content change (the egui scroll-memory contract).
    #[must_use]
    pub fn remembers_scroll(&self) -> bool {
        matches!(
            self,
            Self::Flat | Self::ArtistsRoot | Self::AlbumsRoot | Self::GenresRoot
        )
    }
}

/// The Library stage's column plan, left to right, the egui `column_plan`
/// shape ported: the Section's root, one stage per valid drill-down level,
/// and the Tracks column when an album is selected. Path entries of the
/// wrong kind for their level are ignored (section switches reset the path,
/// but the plan stays defensive), so a stale or foreign entry falls back to
/// the deepest valid prefix.
#[must_use]
pub fn stage_plan_parts(
    browse_mode: BrowseMode,
    section: LibrarySection,
    path: &[BrowserSelection],
) -> Vec<StageKind> {
    match browse_mode {
        BrowseMode::Folders => vec![StageKind::Folders],
        BrowseMode::Library => match section {
            LibrarySection::AllTracks => vec![StageKind::Flat],
            LibrarySection::Artists => {
                let mut plan = vec![StageKind::ArtistsRoot];
                if let Some(BrowserSelection::Artist(artist)) = path.first() {
                    plan.push(StageKind::ArtistAlbums {
                        artist: artist.clone(),
                    });
                    if let Some(BrowserSelection::Album { artist, title }) = path.get(1) {
                        plan.push(StageKind::Tracks {
                            artist: artist.clone(),
                            title: title.clone(),
                            genre: None,
                        });
                    }
                }
                plan
            }
            LibrarySection::Albums => {
                let mut plan = vec![StageKind::AlbumsRoot];
                if let Some(BrowserSelection::Album { artist, title }) = path.first() {
                    plan.push(StageKind::Tracks {
                        artist: artist.clone(),
                        title: title.clone(),
                        genre: None,
                    });
                }
                plan
            }
            LibrarySection::Genres => {
                let mut plan = vec![StageKind::GenresRoot];
                if let Some(BrowserSelection::Genre(genre)) = path.first() {
                    plan.push(StageKind::GenreArtists {
                        genre: genre.clone(),
                    });
                    if let Some(BrowserSelection::Artist(artist)) = path.get(1) {
                        plan.push(StageKind::GenreArtistAlbums {
                            artist: artist.clone(),
                            genre: genre.clone(),
                        });
                        if let Some(BrowserSelection::Album { artist, title }) = path.get(2) {
                            plan.push(StageKind::Tracks {
                                artist: artist.clone(),
                                title: title.clone(),
                                genre: Some(genre.clone()),
                            });
                        }
                    }
                }
                plan
            }
        },
    }
}

/// The stage the shell mounts for the nav state — the plan's last entry:
/// `None` when the Library stage table does not own the view — a list opened
/// over it, or a non-Library view mode (Now Playing, Settings; their own
/// units).
///
/// Path entries of the wrong kind for their level are ignored, so a stale or
/// foreign entry falls back to the deepest valid prefix.
#[must_use]
pub fn stage_of(nav: &NavView) -> Option<StageKind> {
    if nav.open.is_some() || nav.view_mode != ViewMode::Library {
        return None;
    }
    stage_plan_parts(nav.browse_mode, nav.library_section, &nav.browser_path).pop()
}

/// One entity row of a browse stage — the egui `BrowserItem`'s facts minus
/// the two the render resolves itself (the selection, from the path; the
/// pixels, from the covers cache): the identity a press selects by, the
/// label and muted detail line it paints, and the track whose cover the row
/// asks for (`None` paints the placeholder).
///
/// An album's key carries the `artist\u{1f}title` separator — the store's
/// album identity joined, the egui `album_item`'s key bytes — so a press
/// selects and the dispatch reads the same value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityView {
    pub key: String,
    pub label: String,
    pub detail: String,
    pub cover_track: Option<TrackId>,
}

/// One entity column's batched rows, keyed by the stage that reads them.
/// The pump publishes the active plan's entity stages as one vector; a
/// column looks its own stage up and never reads the store per row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageRows {
    pub stage: StageKind,
    pub rows: Arc<[EntityView]>,
}

/// The track listings' display sort, the egui `sort_tracks` ported: the
/// canonical order the store served is the `NumberAsc` anchor, `NumberDesc`
/// its exact reversal, the column modes compare case-insensitively (lengths
/// by their value, an unknown length as zero) and — being stable sorts —
/// keep the canonical order on ties. The store's `ORDER BY` spells the same
/// keys for the listings that page from it; this is the display vocabulary's
/// one crossing onto a copy the caller owns.
pub(crate) fn sort_tracks(rows: &mut [Arc<Track>], sort: TrackSort) {
    match sort {
        TrackSort::NumberAsc => {}
        TrackSort::NumberDesc => rows.reverse(),
        TrackSort::TitleAsc => rows.sort_by_key(|track| {
            track
                .metadata
                .display_title(&track.file_path)
                .to_lowercase()
        }),
        TrackSort::TitleDesc => rows.sort_by_key(|track| {
            std::cmp::Reverse(
                track
                    .metadata
                    .display_title(&track.file_path)
                    .to_lowercase(),
            )
        }),
        TrackSort::ArtistAsc => {
            rows.sort_by_key(|track| track.metadata.display_artist().to_lowercase());
        }
        TrackSort::ArtistDesc => {
            rows.sort_by_key(|track| {
                std::cmp::Reverse(track.metadata.display_artist().to_lowercase())
            });
        }
        TrackSort::AlbumAsc => {
            rows.sort_by_key(|track| track.metadata.display_album().to_lowercase());
        }
        TrackSort::AlbumDesc => {
            rows.sort_by_key(|track| {
                std::cmp::Reverse(track.metadata.display_album().to_lowercase())
            });
        }
        TrackSort::DurationAsc => rows.sort_by_key(|track| track.duration.unwrap_or_default()),
        TrackSort::DurationDesc => {
            rows.sort_by_key(|track| std::cmp::Reverse(track.duration.unwrap_or_default()));
        }
    }
}

/// The scalar settings as the two sessions carry them after hydration —
/// `AppRuntime::spawn` has already run `Preferences::hydrate`, so this is a
/// read of hydrated state, never a second hydrate. Deferred to N13: the
/// Library Paths detail, the scan formats as an editable list, and the
/// per-pass value fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SettingsSnapshot {
    pub flags: UiFlags,
    pub scan_prefs: ScanPrefs,
    /// The Background load preference the Settings Library card renders and
    /// edits, read straight off the library session.
    pub load_prefs: LoadPrefs,
    /// The Fidelity pass settings the Settings Advanced card renders and
    /// edits: the after-scan switch and the deep verification switch.
    pub fidelity_prefs: FidelityPrefs,
    pub replaygain_enabled: bool,
    pub replaygain_mode: ReplayGainMode,
}

impl SettingsSnapshot {
    /// The snapshot the sessions currently imply, from the playback scalars
    /// the pump already read and the library session it is holding. `volume`
    /// and `muted` live on [`PlaybackView`] and are not duplicated here.
    pub fn of_sessions(
        replaygain_enabled: bool,
        replaygain_mode: ReplayGainMode,
        library: &LibrarySession,
    ) -> Self {
        Self {
            flags: library.ui_flags.clone(),
            scan_prefs: library.scan_prefs.clone(),
            load_prefs: library.load_prefs,
            fidelity_prefs: library.fidelity_prefs,
            replaygain_enabled,
            replaygain_mode,
        }
    }

    /// Whether the sessions still imply this snapshot — the pump's cheap
    /// comparison, which avoids rebuilding (and re-allocating the
    /// scan-format list) on ticks where nothing moved.
    pub fn matches_sessions(
        &self,
        replaygain_enabled: bool,
        replaygain_mode: ReplayGainMode,
        library: &LibrarySession,
    ) -> bool {
        self.flags == library.ui_flags
            && self.scan_prefs == library.scan_prefs
            && self.load_prefs == library.load_prefs
            && self.fidelity_prefs == library.fidelity_prefs
            && self.replaygain_enabled == replaygain_enabled
            && self.replaygain_mode == replaygain_mode
    }
}

/// One SMART LISTS custom row: the identity a selection write opens the
/// list with and the name the sidebar and editor paint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomListRow {
    pub id: PlaylistId,
    pub name: String,
}

/// One user playlist's detail: its identity, saved name and resolved
/// entries, in playlist order. Dangling entries stay listed with
/// `track: None` (ADR 0001) and are skipped by playback.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaylistDetail {
    pub id: PlaylistId,
    pub name: String,
    pub rows: Arc<[PlaylistRowView]>,
}

/// One playlist entry as the row renders it: the identity written through
/// any reorder, the resolved track when the Library still holds it, and
/// whether the store's valid verdict says so.
#[derive(Debug, Clone)]
pub struct PlaylistRowView {
    pub id: TrackId,
    pub track: Option<Arc<Track>>,
    pub valid: bool,
}

impl PartialEq for PlaylistRowView {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.valid == other.valid
            && match (&self.track, &other.track) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

/// Why a sidebar-row name draft was refused: an empty name (the caller's own
/// wording key) or a Built-in Smart Playlist already holding the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameRefusal {
    /// The trimmed draft was empty; the key is the surface's wording.
    Empty(ModelKey),
    /// A Built-in Smart Playlist already answers to the name.
    BuiltinConflict(riff_backend::app::playlist_name::BuiltinNameConflict),
}

impl NameRefusal {
    /// Render the refusal in the active locale.
    #[must_use]
    pub fn render(self) -> String {
        match self {
            Self::Empty(key) => tr(key),
            Self::BuiltinConflict(conflict) => {
                tr_args(conflict.key, &[("name", tr(conflict.name_key()))])
            }
        }
    }

    /// [`Self::render`] in an explicit locale, for unit tests without a
    /// reactive runtime.
    #[cfg(test)]
    pub(crate) fn render_in(self, locale: &str) -> String {
        match self {
            Self::Empty(key) => crate::i18n::tr_in(locale, key, &[]),
            Self::BuiltinConflict(conflict) => crate::i18n::tr_in(
                locale,
                conflict.key,
                &[("name", crate::i18n::tr_in(locale, conflict.name_key(), &[]))],
            ),
        }
    }
}

/// The name a sidebar-row draft stands for, or the typed refusal to show
/// instead: the trimmed text, refused when nothing is left of it (`empty` is
/// the surface's own wording) or when a Built-in Smart Playlist already answers
/// to it.
///
/// Every gesture that names a row asks this one function: the sidebar's inline
/// create, the playlist header's rename, and the smart-list editor's save. The
/// store's own cross-table half of the rule sits behind the commit calls, so a
/// caller that asks this cannot ship half a check.
pub fn judged_name(draft: &str, empty: ModelKey) -> Result<String, NameRefusal> {
    let name = draft.trim().to_owned();
    if name.is_empty() {
        return Err(NameRefusal::Empty(empty));
    }
    match riff_backend::app::playlist_name::builtin_smart_list_name_conflict(&name) {
        Some(conflict) => Err(NameRefusal::BuiltinConflict(conflict)),
        None => Ok(name),
    }
}

/// Every track id one custom smart list matches, in listing order — the walk
/// the collection menu's Play/Queue batch and the open list's own Play/Shuffle
/// both need. Rows are read ascending through the seam's bounded window, the
/// same order the list renders in.
pub fn custom_list_ids(views: &mut SessionViews, id: &PlaylistId) -> Vec<TrackId> {
    custom_list_ids_sorted(views, id, TrackSort::NumberAsc)
}

/// Every track id one custom smart list matches under `sort`, in the order the
/// listing renders them — what the header's Play/Shuffle batch needs so it
/// plays the order on screen. Rows are read through the same bounded window
/// the virtual list reads.
pub fn custom_list_ids_sorted(
    views: &mut SessionViews,
    id: &PlaylistId,
    sort: TrackSort,
) -> Vec<TrackId> {
    let total = views.custom_list_count(id, sort, None).unwrap_or_default();
    (0..total)
        .filter_map(|at| views.custom_list_row(id, sort, None, at).ok().flatten())
        .map(|track| track.id.clone())
        .collect()
}

/// Build one playlist's detail from the read seam, or `None` when the store
/// no longer knows the list.
pub fn playlist_detail(views: &mut SessionViews, id: &PlaylistId) -> Option<PlaylistDetail> {
    let name = views
        .playlists()
        .iter()
        .find(|playlist| &playlist.id == id)
        .map(|playlist| playlist.name.clone())?;
    let view = views.playlist_view(id)?;
    let rows = view
        .rows
        .iter()
        .map(|(id, track, valid)| PlaylistRowView {
            id: id.clone(),
            track: track.clone().map(Arc::new),
            valid: *valid,
        })
        .collect::<Vec<_>>();
    Some(PlaylistDetail {
        id: id.clone(),
        name,
        rows: rows.into(),
    })
}

/// One built-in smart list's detail: the kind, its display name and its
/// tracks under the list's own bound.
#[derive(Debug, Clone)]
pub struct SmartListDetail {
    pub kind: SmartPlaylistKind,
    pub name: Key,
    pub tracks: Arc<[Track]>,
}

impl PartialEq for SmartListDetail {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.name == other.name
            && Arc::ptr_eq(&self.tracks, &other.tracks)
    }
}

/// The Duplicate Tracks projection as the pump last read it: the verified
/// groups in the selected scope, that scope's coverage and the Tracks whose
/// fingerprint read failed. Equality is the `Arc`s' pointer identity (a
/// refetched list means fresh `Track` rows) plus the coverage counters,
/// mirroring [`PlaybackView`].
#[derive(Debug, Clone)]
pub struct DuplicateView {
    pub groups: Arc<[DuplicateGroupView]>,
    pub coverage: DuplicateCoverage,
    pub failures: Arc<[DuplicateFailureView]>,
}

impl PartialEq for DuplicateView {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.groups, &other.groups)
            && self.coverage == other.coverage
            && Arc::ptr_eq(&self.failures, &other.failures)
    }
}

impl Default for DuplicateView {
    fn default() -> Self {
        Self {
            groups: Arc::from([]),
            coverage: DuplicateCoverage::default(),
            failures: Arc::from([]),
        }
    }
}

/// The Duplicate Group ordering the pane's sort control selects. The default
/// is the projection's stable path order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DuplicateSort {
    /// File path, the projection's own order.
    #[default]
    Path,
    /// Most Tracks in the group first.
    Tracks,
    /// Most reclaimable bytes first.
    Wasted,
    /// Lowest matcher confidence first.
    Confidence,
}

/// The Flagged Tracks review's header facts as the last read left them: the
/// four coverage counters, whether that read has landed, and whether the
/// last attempt failed with nothing ever cached. The rows are the listing's
/// own dynamic reads through the flagged projection — a signal of row
/// handles would only duplicate what the projection already caches — so
/// this view carries the header alone. Before the first read lands the
/// view is the loading block; a failed first read is the screen's
/// read-error state, never the spinner and never a default-coverage empty
/// state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FlaggedView {
    pub coverage: FidelityCoverage,
    pub loaded: bool,
    /// The last read failed and nothing was ever cached: the listing slot
    /// shows the read-error state instead of the loading block.
    pub read_failed: bool,
}

/// Refresh the Flagged review's header facts through the read seam: the
/// coverage when the store answered (fresh or its last good cache), or the
/// failed state when the store did not answer and nothing was ever cached —
/// so the screen's loading block holds only until a read lands and a failed
/// first read shows the error state. Shared by the pump (the view's own
/// freshness) and the screen's mount refresh (the first paint's read).
pub fn refresh_flagged_view(views: &mut SessionViews) -> FlaggedView {
    match views.try_flagged_coverage() {
        Some(coverage) => FlaggedView {
            coverage,
            loaded: true,
            read_failed: false,
        },
        None => FlaggedView {
            coverage: FidelityCoverage::default(),
            loaded: false,
            read_failed: true,
        },
    }
}

/// The bounded lists cap at 50 entries; open-ended ones list all (the egui
/// smart-list listing's own limit choice).
#[must_use]
pub fn smart_list_limit(kind: SmartPlaylistKind) -> usize {
    match kind {
        SmartPlaylistKind::RecentlyAdded
        | SmartPlaylistKind::MostPlayed
        | SmartPlaylistKind::RecentlyPlayed => 50,
        SmartPlaylistKind::Favorites
        | SmartPlaylistKind::NeverPlayed
        | SmartPlaylistKind::LostGems => usize::MAX,
    }
}

/// Build one built-in smart list's detail through the seam.
pub fn smart_list_detail(views: &mut SessionViews, kind: SmartPlaylistKind) -> SmartListDetail {
    SmartListDetail {
        kind,
        name: kind.display_name_key(),
        tracks: views.smart_list(kind, smart_list_limit(kind)),
    }
}

/// The target one inline tag-edit session writes: the pressed track, or the
/// selected album and therefore every track in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagEditTarget {
    Track(TrackId),
    Album { artist: String, title: String },
}

/// The tag editor's draft: the eleven editable values as the fields show
/// them (empty = unset), plus the album aggregate's per-field `(different)`
/// marks. The draft is engine-thread state in the bridge signals; the save
/// builds one request per written track.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TagDraft {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub genre: String,
    pub year: String,
    pub track_number: String,
    pub track_gain: String,
    pub track_peak: String,
    pub album_gain: String,
    pub album_peak: String,
    /// Which fields the album's tracks disagree on, in the field order
    /// above. A marked field shows `(different)` until edited.
    pub different: [bool; 11],
}

/// The draft field order, the one place the eleven names live.
pub const TAG_FIELDS: [ModelKey; 11] = [
    ModelKey::TagTitle,
    ModelKey::TagArtist,
    ModelKey::TagAlbum,
    ModelKey::TagAlbumArtist,
    ModelKey::TagGenre,
    ModelKey::TagYear,
    ModelKey::TagTrackNumber,
    ModelKey::TagTrackGain,
    ModelKey::TagTrackPeak,
    ModelKey::TagAlbumGain,
    ModelKey::TagAlbumPeak,
];

impl TagDraft {
    /// The draft from one track's metadata.
    #[must_use]
    pub fn of_track(track: &Track) -> Self {
        Self {
            title: track.metadata.title.clone().unwrap_or_default(),
            artist: track.metadata.artist.clone().unwrap_or_default(),
            album: track.metadata.album.clone().unwrap_or_default(),
            album_artist: track.metadata.album_artist.clone().unwrap_or_default(),
            genre: track.metadata.genre.clone().unwrap_or_default(),
            year: track
                .metadata
                .year
                .map(|y| y.to_string())
                .unwrap_or_default(),
            track_number: track
                .metadata
                .track_number
                .map(|n| n.to_string())
                .unwrap_or_default(),
            track_gain: number(track.metadata.replaygain_track_gain),
            track_peak: number(track.metadata.replaygain_track_peak),
            album_gain: number(track.metadata.replaygain_album_gain),
            album_peak: number(track.metadata.replaygain_album_peak),
            different: [false; 11],
        }
    }

    /// The album aggregate: a field all tracks share keeps its value; one
    /// they disagree on is blanked and marked `(different)`.
    #[must_use]
    pub fn of_album(tracks: &[Track]) -> Self {
        let Some(first) = tracks.first() else {
            return Self::default();
        };
        let mut draft = Self::of_track(first);
        for track in &tracks[1..] {
            let other = Self::of_track(track);
            let pairs = [
                (&mut draft.title, &other.title),
                (&mut draft.artist, &other.artist),
                (&mut draft.album, &other.album),
                (&mut draft.album_artist, &other.album_artist),
                (&mut draft.genre, &other.genre),
                (&mut draft.year, &other.year),
                (&mut draft.track_number, &other.track_number),
                (&mut draft.track_gain, &other.track_gain),
                (&mut draft.track_peak, &other.track_peak),
                (&mut draft.album_gain, &other.album_gain),
                (&mut draft.album_peak, &other.album_peak),
            ];
            for (index, (held, incoming)) in pairs.into_iter().enumerate() {
                if held != incoming {
                    draft.different[index] = true;
                    held.clear();
                }
            }
        }
        draft
    }

    /// The field at `index`, for the render and the save.
    #[must_use]
    pub fn field(&self, index: usize) -> &str {
        match index {
            0 => &self.title,
            1 => &self.artist,
            2 => &self.album,
            3 => &self.album_artist,
            4 => &self.genre,
            5 => &self.year,
            6 => &self.track_number,
            7 => &self.track_gain,
            8 => &self.track_peak,
            9 => &self.album_gain,
            _ => &self.album_peak,
        }
    }

    /// Write the field at `index` from the input's text and clear its
    /// `(different)` mark (the user typed a value the album now shares).
    pub fn set_field(&mut self, index: usize, value: String) {
        match index {
            0 => self.title = value,
            1 => self.artist = value,
            2 => self.album = value,
            3 => self.album_artist = value,
            4 => self.genre = value,
            5 => self.year = value,
            6 => self.track_number = value,
            7 => self.track_gain = value,
            8 => self.track_peak = value,
            9 => self.album_gain = value,
            _ => self.album_peak = value,
        }
        if let Some(mark) = self.different.get_mut(index) {
            *mark = false;
        }
    }

    /// The placeholder key a field shows: `(different)` when the album
    /// disagrees, `(none)` when the value is unset.
    #[must_use]
    pub fn placeholder(&self, index: usize) -> ModelKey {
        if self.different.get(index).copied().unwrap_or(false) {
            ModelKey::TagDifferent
        } else {
            ModelKey::TagNone
        }
    }

    /// The payload of a save: only the fields the user changed against
    /// `baseline`. In album mode the baseline is the aggregate `of_album`, so a
    /// `(different)` field left blank stays out and the batch can never blank a
    /// shared tag or copy one track's value onto another.
    ///
    /// A dirty field emptied in the editor clears a baseline value that was
    /// present; typing spaces into a field that had none is not a write.
    #[must_use]
    pub fn changed_from(&self, baseline: &Self) -> (TagEdit, ReplayGainTags) {
        let mut edit = TagEdit::default();
        let mut replaygain = ReplayGainTags::default();
        for index in 0..TAG_FIELDS.len() {
            let current = self.field(index);
            let dirty = if baseline.different.get(index).copied().unwrap_or(false) {
                non_empty(current).is_some()
            } else {
                current != baseline.field(index)
            };
            if !dirty {
                continue;
            }
            let cleared = current.trim().is_empty() && !baseline.field(index).is_empty();
            match index {
                0 => edit.title = text_change(current, cleared),
                1 => edit.artist = text_change(current, cleared),
                2 => edit.album = text_change(current, cleared),
                3 => edit.album_artist = text_change(current, cleared),
                4 => edit.genre = text_change(current, cleared),
                5 => edit.year = number_change(current, cleared),
                6 => edit.track_number = number_change(current, cleared),
                7 => replaygain.track_gain = current.trim().parse().ok(),
                8 => replaygain.track_peak = current.trim().parse().ok(),
                9 => replaygain.album_gain = current.trim().parse().ok(),
                _ => replaygain.album_peak = current.trim().parse().ok(),
            }
        }
        (edit, replaygain)
    }
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn text_change(value: &str, cleared: bool) -> Option<TagChange<String>> {
    let trimmed = value.trim();
    if !trimmed.is_empty() {
        Some(TagChange::Set(trimmed.to_owned()))
    } else if cleared {
        Some(TagChange::Clear)
    } else {
        None
    }
}

fn number_change(value: &str, cleared: bool) -> Option<TagChange<u32>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        cleared.then_some(TagChange::Clear)
    } else {
        trimmed.parse().ok().map(TagChange::Set)
    }
}

fn number(value: Option<f32>) -> String {
    value.map_or_else(String::new, |v| v.to_string())
}

/// One registered library path as the Settings page shows it: its label and
/// last mount path, the readable readiness state, the watch state, the Path
/// Type choice with its automatic suggestion, the last-seen stamp, and the
/// Diagnostics facts (the identity source is typed and the observed
/// identity carries its raw parts, so Diagnostics composes the wording).
/// The UI renders these fields and never recomputes availability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryPathView {
    /// The durable record id (Locate, Path Type, and Diagnostics address it).
    pub id: String,
    /// The user-facing label; kept visible while the root is unavailable.
    pub label: String,
    /// The chosen Path Type.
    pub kind: LibraryPathKind,
    /// The last mount path the record names.
    pub path: PathBuf,
    /// The readiness sentence including the label, e.g.
    /// `Vacation Drive · not connected` or `Backup Drive · connected at a
    /// different path (/mnt/backup-2)`; forgotten rows read
    /// `<label> · Forgotten`.
    pub readiness: String,
    /// The availability result the readiness came from, when evaluated.
    pub availability: Option<Availability>,
    pub watching: bool,
    /// The watcher's refusal, when its last attempt failed.
    pub watch_warning: Option<String>,
    /// When the root was last observed available.
    pub last_seen: Option<SystemTime>,
    /// Forgotten records live in the Forgotten subsection, keeping their
    /// record and rows until Locate re-enables them or Remove deletes them.
    pub forgotten: bool,
    /// The automatic Path Type suggestion (advisory only).
    pub suggested_kind: LibraryPathKind,
    /// Diagnostics: the record's configured identity source.
    pub identity_source: VolumeIdentitySource,
    /// Diagnostics: the record's last-known or configured identity value,
    /// raw as stored (never peeled).
    pub identity_value: Option<String>,
    /// Diagnostics: the observed volume's identity at the mount, when one is
    /// mounted.
    pub observed_identity: Option<VolumeIdentityView>,
    /// Diagnostics: the normalized path key under the record's policy.
    pub path_key: String,
    /// Diagnostics: the path identity policy in words.
    pub path_policy: String,
    /// Whether the opt-in collection marker is enabled for this Library Path.
    pub marker_opt_in: bool,
}

/// The one wording source for a `LibraryStatus`: the bare readiness
/// sentence (`Not connected`) and the inline state phrase after a label
/// (`not connected`). `readiness_of` and `availability_line` both read this
/// pair so their wording cannot drift apart.
#[must_use]
fn status_wording(status: &riff_backend::app::state::LibraryStatus) -> (String, String) {
    status_wording_with(status, tr, tr_args, |key, count| tr_plural(key, count, &[]))
}

/// [`status_wording`] rendering the keys through explicit lookups.
fn status_wording_with(
    status: &riff_backend::app::state::LibraryStatus,
    text: impl Fn(ModelKey) -> String,
    text_args: impl Fn(ModelKey, &[(&'static str, String)]) -> String,
    counted: impl Fn(ModelKey, u64) -> String,
) -> (String, String) {
    use riff_backend::app::state::LibraryStatus;
    match status {
        LibraryStatus::Idle => (
            text(ModelKey::StatusRegistered),
            text(ModelKey::StatusRegisteredInline),
        ),
        LibraryStatus::Scanning { files_found } => (
            counted(ModelKey::StatusScanning, *files_found as u64),
            counted(ModelKey::StatusScanningInline, *files_found as u64),
        ),
        LibraryStatus::Scanned(count) => (
            counted(ModelKey::StatusScanned, *count as u64),
            counted(ModelKey::StatusScannedInline, *count as u64),
        ),
        LibraryStatus::Unavailable => (
            text(ModelKey::StatusUnavailable),
            text(ModelKey::StatusUnavailableInline),
        ),
        LibraryStatus::Offline => (
            text(ModelKey::StatusOffline),
            text(ModelKey::StatusOfflineInline),
        ),
        LibraryStatus::PendingRelocation { candidate } => {
            let args = [("path", candidate.display().to_string())];
            (
                text_args(ModelKey::StatusPendingRelocation, &args),
                text_args(ModelKey::StatusPendingRelocationInline, &args),
            )
        }
        LibraryStatus::Conflict { detail } => (
            detail.clone(),
            text_args(
                ModelKey::StatusConflictInline,
                &[("detail", detail.clone())],
            ),
        ),
        LibraryStatus::Failed(reason) => {
            let args = [("reason", reason.clone())];
            (
                text_args(ModelKey::StatusFailed, &args),
                text_args(ModelKey::StatusFailedInline, &args),
            )
        }
    }
}

/// The path identity policy in words: the one wording source used by
/// Diagnostics and the relocation preview band.
#[must_use]
pub fn policy_phrase(policy: riff_backend::app::traits::PathIdentityPolicy) -> String {
    let case = if policy.case_insensitive {
        tr(ModelKey::PolicyCaseInsensitive)
    } else {
        tr(ModelKey::PolicyCaseSensitive)
    };
    let unicode = if policy.unicode_normalizing {
        tr(ModelKey::PolicyUnicodeNormalizing)
    } else {
        tr(ModelKey::PolicyByteExactUnicode)
    };
    format!("{case}, {unicode}")
}

/// The human words of a volume identity source through an explicit lookup.
fn identity_source_phrase_with(
    source: VolumeIdentitySource,
    text: impl Fn(ModelKey) -> String,
) -> String {
    text(LibraryPathView::identity_source_label(source))
}

/// [`LibraryPathView::registered_identity_line`] rendering the keys through
/// explicit lookups.
fn registered_identity_line_with(
    source: VolumeIdentitySource,
    value: Option<&str>,
    text: impl Fn(ModelKey) -> String,
    text_args: impl Fn(ModelKey, &[(&'static str, String)]) -> String,
) -> String {
    let phrase = identity_source_phrase_with(source, &text);
    match value.filter(|value| !value.trim().is_empty()) {
        Some(value) => text_args(
            ModelKey::IdentityWithValue,
            &[("source", phrase), ("value", value.to_owned())],
        ),
        None => text_args(ModelKey::IdentityNotSet, &[("source", phrase)]),
    }
}

/// [`LibraryPathView::observed_identity_line`] rendering the keys through
/// explicit lookups.
fn observed_identity_line_with(
    observed: Option<&VolumeIdentityView>,
    text: impl Fn(ModelKey) -> String,
    text_args: impl Fn(ModelKey, &[(&'static str, String)]) -> String,
) -> String {
    match observed {
        Some(identity) => text_args(
            ModelKey::IdentityWithValue,
            &[
                (
                    "source",
                    identity_source_phrase_with(identity.source, &text),
                ),
                ("value", identity.value.clone()),
            ],
        ),
        None => text(ModelKey::IdentityObservedNone),
    }
}

/// [`LibraryPathView::verdict_line`] rendering the keys through explicit
/// lookups.
fn verdict_line_with(
    availability: Option<&Availability>,
    text: impl Fn(ModelKey) -> String,
    text_args: impl Fn(ModelKey, &[(&'static str, String)]) -> String,
) -> String {
    match availability {
        None => String::new(),
        Some(Availability::Available { .. }) => text(ModelKey::VerdictAvailable),
        Some(Availability::Unavailable) => text(ModelKey::VerdictUnavailable),
        Some(Availability::Conflict { .. }) => text(ModelKey::VerdictConflict),
        Some(Availability::RelocationPending { candidate_path, .. }) => text_args(
            ModelKey::VerdictRelocationPending,
            &[("path", display_path(candidate_path))],
        ),
    }
}

impl LibraryPathView {
    /// The readiness column for a session status. `Idle` means "registered,
    /// no scan has reported this session" — at launch that includes a
    /// restored, already-indexed library, and after Clear Library it means
    /// the collection is empty — so it reads "Registered", never "Ready".
    #[must_use]
    pub fn readiness_of(status: &riff_backend::app::state::LibraryStatus) -> String {
        status_wording(status).0
    }

    /// The row's readiness sentence: the Library Path's label joined with
    /// the readiness state (`Vacation Drive · not connected`), so an
    /// unavailable root is understandable without opening Diagnostics. An
    /// empty label falls back to the bare [`Self::readiness_of`] wording.
    #[must_use]
    pub fn availability_line(
        label: &str,
        status: &riff_backend::app::state::LibraryStatus,
    ) -> String {
        let label = label.trim();
        if label.is_empty() {
            return Self::readiness_of(status);
        }
        format!("{label} \u{b7} {}", status_wording(status).1)
    }

    /// The row's last-seen sentence: `never seen` or
    /// `last seen 5 minutes ago`.
    #[must_use]
    pub fn last_seen_line(last_seen: Option<SystemTime>, now: SystemTime) -> String {
        match last_seen {
            None => tr(ModelKey::PathNeverSeen),
            Some(_) => tr_args(
                ModelKey::PathLastSeen,
                &[("age", relative_age(last_seen, now))],
            ),
        }
    }

    /// The display label key of a Path Type.
    #[must_use]
    pub fn kind_label(kind: LibraryPathKind) -> ModelKey {
        match kind {
            LibraryPathKind::Local => ModelKey::PathKindLocal,
            LibraryPathKind::Removable => ModelKey::PathKindRemovable,
            LibraryPathKind::Network => ModelKey::PathKindNetwork,
        }
    }

    /// The human words of a volume identity source: what the OS or the
    /// configuration looked at to identify the volume.
    #[must_use]
    pub fn identity_source_label(source: VolumeIdentitySource) -> ModelKey {
        match source {
            VolumeIdentitySource::StableVolumeId => ModelKey::IdentitySourceStableVolumeId,
            VolumeIdentitySource::RemovableLabel => ModelKey::IdentitySourceRemovableLabel,
            VolumeIdentitySource::CollectionMarker => ModelKey::IdentitySourceCollectionMarker,
            VolumeIdentitySource::NetworkIdentity => ModelKey::IdentitySourceNetworkIdentity,
            VolumeIdentitySource::LocalPath => ModelKey::IdentitySourceLocalPath,
        }
    }

    /// Diagnostics' Registered line: the record's identity source in human
    /// words followed by its raw identity value (`Windows volume ID ·
    /// 4A2F-11C0`), or the source with "none set" when no value is known.
    #[must_use]
    pub fn registered_identity_line(source: VolumeIdentitySource, value: Option<&str>) -> String {
        registered_identity_line_with(source, value, tr, tr_args)
    }

    /// Diagnostics' Observed line: the observed volume's identity in human
    /// words with its raw value, or the no-volume sentence when nothing is
    /// mounted at the root.
    #[must_use]
    pub fn observed_identity_line(observed: Option<&VolumeIdentityView>) -> String {
        observed_identity_line_with(observed, tr, tr_args)
    }

    /// Diagnostics' verdict sentence for an availability decision: the next
    /// step for a missing or conflicting volume, the relocation preview for
    /// a moved volume, identity confirmation for an available one, and
    /// nothing while no decision has been made.
    #[must_use]
    pub fn verdict_line(availability: Option<&Availability>) -> String {
        verdict_line_with(availability, tr, tr_args)
    }
}

/// One volume identity as Diagnostics shows it: where the value came from
/// and the raw value the OS or the configuration reports. The value is an
/// exact identity (for example `\\?\Volume{GUID}\`), never a path to peel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeIdentityView {
    /// Where the identity value came from.
    pub source: VolumeIdentitySource,
    /// The raw identity value.
    pub value: String,
}

/// The open relocation preview the Library Settings band renders: the
/// Store's read-only draft plus the display wording for its policy and
/// collisions and the failure message of the last refused confirmation.
/// The draft stays open until the listener confirms or cancels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocationDraftView {
    /// The Library Path's user-facing label.
    pub label: String,
    /// The Store draft the band previews and confirms.
    pub draft: RelocationDraft,
    /// The candidate volume's path identity policy in words.
    pub policy: String,
    /// Every blocking collision in user-facing words naming both spellings.
    pub collisions: Vec<String>,
    /// Why the last confirmation attempt was refused, when one was.
    pub error: Option<String>,
}

impl RelocationDraftView {
    /// Build the band's view over `draft`.
    #[must_use]
    pub fn new(draft: RelocationDraft) -> Self {
        let policy = policy_phrase(draft.request.new_policy);
        let collisions = draft
            .preview
            .collisions
            .iter()
            .map(describe_collision)
            .collect();
        Self {
            label: draft.label.clone(),
            draft,
            policy,
            collisions,
            error: None,
        }
    }

    /// The same draft carrying `error` as the last confirmation refusal.
    #[must_use]
    pub fn with_error(&self, error: String) -> Self {
        let mut next = self.clone();
        next.error = Some(error);
        next
    }

    /// Whether the Store preview reported no blocking collisions.
    #[must_use]
    pub fn is_confirmable(&self) -> bool {
        self.draft.preview.is_confirmable()
    }

    /// The missing-files sentence: how many mapped destinations did not exist
    /// on disk when the preview was taken.
    #[must_use]
    pub fn missing_files_line(&self) -> String {
        tr_plural(
            CommonKey::MissingFiles,
            self.draft.preview.missing_files as u64,
            &[],
        )
    }
}

/// One relocation collision in the active locale.
fn describe_collision(collision: &RelocationCollision) -> String {
    match collision {
        RelocationCollision::DestinationExists {
            source,
            destination,
        } => tr_args(
            SettingsKey::LibraryCollisionDestinationExists,
            &[
                ("source", source.display().to_string()),
                ("destination", destination.display().to_string()),
            ],
        ),
        RelocationCollision::DuplicateDestination {
            source_a,
            source_b,
            destination,
        } => tr_args(
            SettingsKey::LibraryCollisionDuplicateDestination,
            &[
                ("source_a", source_a.display().to_string()),
                ("source_b", source_b.display().to_string()),
                ("destination", destination.display().to_string()),
            ],
        ),
        RelocationCollision::RootOverlap { other_root, detail } => tr_args(
            SettingsKey::LibraryCollisionRootOverlap,
            &[
                ("other_root", other_root.display().to_string()),
                ("detail", detail.clone()),
            ],
        ),
        RelocationCollision::PolicyReinterpretation { path_a, path_b } => tr_args(
            SettingsKey::LibraryCollisionPolicyReinterpretation,
            &[
                ("path_a", path_a.display().to_string()),
                ("path_b", path_b.display().to_string()),
            ],
        ),
    }
}

/// Render a relocation failure in the active locale, feeding any Store
/// failure through the keyed error sentence.
#[must_use]
pub fn relocation_error_text(error: &RelocationError) -> String {
    match error {
        RelocationError::Store(error) => error_text(&error.to_detail()),
        RelocationError::PreviewFailed { label, error } => tr_args(
            SettingsKey::LibraryRelocationErrorPreviewFailed,
            &[
                ("label", label.clone()),
                ("detail", error_text(&error.to_detail())),
            ],
        ),
        RelocationError::NotActive { id } => tr_args(
            SettingsKey::LibraryRelocationErrorNotActive,
            &[("id", id.clone())],
        ),
        RelocationError::NoObservedVolume { candidate, label } => tr_args(
            SettingsKey::LibraryRelocationErrorNoObservedVolume,
            &[
                ("path", candidate.display().to_string()),
                ("label", label.clone()),
            ],
        ),
        RelocationError::VolumeMismatch { mount, label } => tr_args(
            SettingsKey::LibraryRelocationErrorVolumeMismatch,
            &[
                ("path", mount.display().to_string()),
                ("label", label.clone()),
            ],
        ),
        RelocationError::NotConfirmable { collisions } => tr_args(
            SettingsKey::LibraryRelocationErrorNotConfirmable,
            &[("count", collisions.to_string())],
        ),
        RelocationError::Stale(message) | RelocationError::Blocked(message) => message.clone(),
    }
}

/// How long before `now` a stamp was, in the list rows' words: `just now`,
/// `5 minutes ago`, `2 days ago`; `None` reads `Never`.
#[must_use]
pub fn relative_age(then: Option<SystemTime>, now: SystemTime) -> String {
    match age_of(then, now) {
        Age::Never => tr(CommonKey::AgeNever),
        Age::JustNow => tr(CommonKey::AgeJustNow),
        Age::Minutes(count) => tr_plural(CommonKey::AgeMinutes, count, &[]),
        Age::Hours(count) => tr_plural(CommonKey::AgeHours, count, &[]),
        Age::Days(count) => tr_plural(CommonKey::AgeDays, count, &[]),
    }
}

/// [`relative_age`] in an explicit locale from the compiled dictionaries.
///
/// A test seam: unit tests have no engine environment for the ambient locale.
pub fn relative_age_in(locale: &str, then: Option<SystemTime>, now: SystemTime) -> String {
    match age_of(then, now) {
        Age::Never => crate::i18n::tr_in(locale, CommonKey::AgeNever, &[]),
        Age::JustNow => crate::i18n::tr_in(locale, CommonKey::AgeJustNow, &[]),
        Age::Minutes(count) => crate::i18n::tr_plural_in(locale, CommonKey::AgeMinutes, count, &[]),
        Age::Hours(count) => crate::i18n::tr_plural_in(locale, CommonKey::AgeHours, count, &[]),
        Age::Days(count) => crate::i18n::tr_plural_in(locale, CommonKey::AgeDays, count, &[]),
    }
}

/// The unit an age falls into, before it is rendered.
enum Age {
    Never,
    JustNow,
    Minutes(u64),
    Hours(u64),
    Days(u64),
}

fn age_of(then: Option<SystemTime>, now: SystemTime) -> Age {
    let Some(then) = then else {
        return Age::Never;
    };
    let age = now.duration_since(then).map_or(0, |age| age.as_secs());
    match age {
        0..60 => Age::JustNow,
        60..3_600 => Age::Minutes(age / 60),
        3_600..86_400 => Age::Hours(age / 3_600),
        _ => Age::Days(age / 86_400),
    }
}

/// The Settings pages, in sidebar order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsPage {
    #[default]
    Library,
    Playback,
    Appearance,
    Language,
    Advanced,
    About,
}

impl SettingsPage {
    pub const ALL: [Self; 6] = [
        Self::Library,
        Self::Playback,
        Self::Appearance,
        Self::Language,
        Self::Advanced,
        Self::About,
    ];

    #[must_use]
    pub fn label(self) -> ModelKey {
        match self {
            Self::Library => ModelKey::SettingsPageLibrary,
            Self::Playback => ModelKey::SettingsPagePlayback,
            Self::Appearance => ModelKey::SettingsPageAppearance,
            Self::Advanced => ModelKey::SettingsPageAdvanced,
            Self::About => ModelKey::SettingsPageAbout,
            Self::Language => ModelKey::SettingsPageLanguage,
        }
    }
}

/// The appearance choice the Settings page drives. The type belongs to the
/// backend session (it is a persisted preference), so the stored choice and
/// the signal the UI paints from cannot drift; this module is where the
/// frontend resolves it to a palette and a label.
pub use riff_backend::app::state::AppearanceMode;

/// Every appearance choice, in the Settings page's order.
pub const APPEARANCE_MODES: [AppearanceMode; 5] = [
    AppearanceMode::Dark,
    AppearanceMode::Light,
    AppearanceMode::System,
    AppearanceMode::DarkHighContrast,
    AppearanceMode::LightHighContrast,
];

/// The choice's Settings label.
#[must_use]
pub fn appearance_label(mode: AppearanceMode) -> ModelKey {
    match mode {
        AppearanceMode::Dark => ModelKey::AppearanceDark,
        AppearanceMode::Light => ModelKey::AppearanceLight,
        AppearanceMode::System => ModelKey::AppearanceSystem,
        AppearanceMode::DarkHighContrast => ModelKey::AppearanceDarkHighContrast,
        AppearanceMode::LightHighContrast => ModelKey::AppearanceLightHighContrast,
    }
}

/// The stable id slug for an appearance choice, used by test ids so a
/// translated label never moves a selector.
#[must_use]
pub fn appearance_id(mode: AppearanceMode) -> &'static str {
    match mode {
        AppearanceMode::Dark => "dark",
        AppearanceMode::Light => "light",
        AppearanceMode::System => "system",
        AppearanceMode::DarkHighContrast => "dark-high-contrast",
        AppearanceMode::LightHighContrast => "light-high-contrast",
    }
}

/// The token set a choice resolves to. `System` reads the platform's current
/// scheme, so calling this inside an effect subscribes it to OS light/dark
/// changes; every other mode is a fixed family and variant.
#[must_use]
pub fn appearance_variant(mode: AppearanceMode) -> riff_gui_theme::Variant {
    use riff_gui_theme::Variant;
    match mode {
        AppearanceMode::Dark => Variant::Dark,
        AppearanceMode::Light => Variant::Light,
        AppearanceMode::System => {
            if nsh_core::element::dark() {
                Variant::Dark
            } else {
                Variant::Light
            }
        }
        AppearanceMode::DarkHighContrast => Variant::HighContrastDark,
        AppearanceMode::LightHighContrast => Variant::HighContrastLight,
    }
}

/// The palette a choice resolves to: the one token set behind
/// [`appearance_variant`], so the compiler-enforced palette signal and the
/// `nsh_base` token set never disagree about which variant is active.
#[must_use]
pub fn appearance_palette(mode: AppearanceMode) -> riff_gui_theme::Palette {
    riff_gui_theme::palette::of(appearance_variant(mode))
}

/// Key of the Cover Cache: one artwork identity at one requested box.
///
/// The identity is a track path — albums and artists resolve through their
/// first track — so it is a `String` rather than a `TrackId`. The size is
/// part of the key because a hero upload and a thumbnail upload of the same
/// track are different pixels, and neither may stand in for the other.
///
/// Both halves of the Cover Cache key on this one type: the decision half
/// (the bridge's in-flight and arrived sets) and the View half ([`CoverMap`]).
pub type CoverCacheKey = (String, u32, u32);

/// The cache key for one artwork identity at one requested box.
#[must_use]
pub fn cover_cache_key(identity: &str, size: RequestedSize) -> CoverCacheKey {
    (identity.to_string(), size.width, size.height)
}

/// The canonical display boxes, one per kind of surface, ported from the
/// egui crate's `artwork.rs` unchanged.
///
/// Surfaces ask for the nearest of these rather than their own exact pixel
/// size: every distinct `(identity, size)` pair is a separate worker job and
/// a separate cache entry, so an unbounded set of boxes would multiply both.
/// The View half's byte budget that bounded the egui map has no port here —
/// nsh's image cache carries no numeric bound, and the eviction policy that
/// replaces it is N6's to build and measure (P0 corrections 10 and 24).
pub const COVER_THUMB: RequestedSize = RequestedSize {
    width: 56,
    height: 56,
};
/// The card box (a grid tile), as the egui store defines it.
pub const COVER_CARD: RequestedSize = RequestedSize {
    width: 200,
    height: 200,
};
/// The hero box (Now Playing), as the egui store defines it.
pub const COVER_HERO: RequestedSize = RequestedSize {
    width: 512,
    height: 512,
};

/// The covers the View half holds, keyed by [`CoverCacheKey`]: one artwork
/// identity at one requested box.
///
/// Not a `Signal<CoverMap>` as the plan sketched: nsh signals dedup by
/// `PartialEq`, which would compare every image's bytes per write, and the
/// `ImageSrc` values are not `PartialEq` anyway. The map lives in the
/// engine-thread-only model (`stored`; P0 correction 9) and the `UiState`
/// `covers` signal carries a revision count that screens read inside
/// `dynamic` blocks — reading a signal is what re-runs a block on arrival
/// (P0 correction 21). The map itself is [`CoverViews`], the bounded View
/// half.
pub type CoverMap = std::collections::HashMap<CoverCacheKey, ImageSrc>;

/// The View half's bounds, ported from the egui crate (`ui/artwork.rs`) so
/// the nsh map keeps the entry cap and the byte budget the texture map
/// obeyed: nsh's own image cache carries no numeric bound (P0 correction
/// 10), so the policy lives here. A 56x56 thumbnail decodes to 12.5 KB of
/// RGBA and a 200x200 card to 160 KB, so in practice the entry cap binds
/// first — the budget is the heroes' guard (N9's 512x512 box is 1 MB a
/// piece, 80x a thumbnail, exactly the spread the egui budget existed for).
pub const COVER_VIEWS_CAP: usize = 200;
/// The View half's RGBA byte budget, the egui store's 64 MB carried over.
pub const COVER_VIEWS_BYTE_BUDGET: usize = 64 * 1024 * 1024;

/// The covers View half: the decoded pixels as [`ImageSrc`]s, bounded where
/// the egui texture map was bounded. One writer (the pump, on arrivals), one
/// reader (the screens' bindings); eviction runs on insert and reports the
/// dropped keys to the decision half, whose `arrived` set is the mirror — a
/// row that asks again after eviction gets a request, not a blank.
///
/// The eviction order is insertion order (`lru_insert`, no touch on read):
/// a read inside a render binding stays read-only. That order is sound only
/// because the list's ask window is bounded by this cap
/// (`screens::library::list::COVER_LOOKAHEAD`): the list never wants
/// more covers than the map holds around the viewport, so what an arrival
/// pushes out is a cover the scroll walked away from, not one on screen.
/// The order's pairs carry each entry's byte cost, the number the budget is
/// enforced against, so the map needs no second index.
#[derive(Default)]
pub struct CoverViews {
    map: CoverMap,
    order: Vec<(CoverCacheKey, usize)>,
    bytes: usize,
}

impl CoverViews {
    /// File one arrival: `rgba_bytes` is the buffer's length, the entry's
    /// cost. A re-arrival of a key still held replaces in place — the key
    /// names the decode box, so the old entry cost the same bytes — and
    /// keeps its original insertion slot. Hands back the keys this insert
    /// pushed out.
    pub fn insert(
        &mut self,
        key: CoverCacheKey,
        image: ImageSrc,
        rgba_bytes: usize,
    ) -> Vec<CoverCacheKey> {
        let replaced = self.map.insert(key.clone(), image).is_some();
        if !replaced {
            self.bytes += rgba_bytes;
        }
        let mut evicted = lru_insert(&mut self.order, (key, rgba_bytes), COVER_VIEWS_CAP);
        for (old, cost) in &evicted {
            self.map.remove(old);
            self.bytes = self.bytes.saturating_sub(*cost);
        }
        evicted.extend(self.enforce_byte_budget());
        evicted.into_iter().map(|(key, _)| key).collect()
    }

    /// The pixels under `key`, if held. Read-only: a render binding's read
    /// never mutates the eviction order.
    #[must_use]
    pub fn get(&self, key: &CoverCacheKey) -> Option<&ImageSrc> {
        self.map.get(key)
    }

    /// How many entries the View half holds — the bound's live read (the
    /// eviction tests read it; no screen does).
    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether the View half holds no cover at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// The RGBA bytes the cover View half currently accounts for, for the
    /// isolation test proving Fidelity pixels never enter its budget.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Drop entries oldest-first until the map fits the byte budget,
    /// reporting what went.
    fn enforce_byte_budget(&mut self) -> Vec<(CoverCacheKey, usize)> {
        let mut dropped = Vec::new();
        while self.bytes > COVER_VIEWS_BYTE_BUDGET {
            let Some((key, cost)) = self.order.first().cloned() else {
                break;
            };
            self.map.remove(&key);
            self.order.remove(0);
            self.bytes = self.bytes.saturating_sub(cost);
            dropped.push((key, cost));
        }
        dropped
    }
}

/// The list screen's warm row window: the rows the prefetch handler read,
/// held as shared handles the row bindings index into with no store read.
///
/// The window covers `[start, start + rows.len())` of one listing, stamped
/// with the listing's sort — the row bindings' fallback read (a row the
/// window does not hold) uses the stamp, never a session lock. It is
/// filled by the viewability handler (ascending reads, P0 correction 22's
/// sequential discipline) and reset by the pump when the listing's content
/// identity moves (a committed Library mutation, or a sort change) — a
/// reset the `bridge::state::UiState::list_revision` bump
/// announces to the bindings, which re-read the window when it fires.
#[derive(Default)]
pub struct ListWindow {
    sort: TrackSort,
    query: String,
    start: usize,
    rows: Vec<Option<Arc<Track>>>,
}

impl ListWindow {
    /// The stamped sort — the bindings' fallback read's key.
    #[must_use]
    pub fn sort(&self) -> TrackSort {
        self.sort
    }

    /// The stamped query — the flat listing's needle (empty = the whole
    /// library), the bindings' fallback read's other key.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Re-stamp the listing's sort; the rows behind a sort change are a
    /// different listing, so they drop. Returns whether rows were dropped —
    /// the pump answers a drop with the list-revision bump that repaints
    /// the bindings reading the window.
    pub fn set_sort(&mut self, sort: TrackSort) -> bool {
        if self.sort == sort {
            return false;
        }
        self.sort = sort;
        self.rows.clear();
        self.start = 0;
        true
    }

    /// Re-stamp the listing's search needle; a keystroke retargets the
    /// projection like a sort change does, so the rows drop the same way.
    /// Returns whether rows were dropped.
    pub fn set_query(&mut self, query: &str) -> bool {
        if self.query == query {
            return false;
        }
        query.clone_into(&mut self.query);
        self.rows.clear();
        self.start = 0;
        true
    }

    /// Drop the rows: the listing behind them moved.
    pub fn reset(&mut self) {
        self.rows.clear();
        self.start = 0;
    }

    /// Whether any row is held (the reset tests read it; no screen does).
    #[must_use]
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Row `index` when the window covers it.
    #[must_use]
    pub fn row(&self, index: usize) -> Option<Arc<Track>> {
        if index < self.start {
            return None;
        }
        self.rows.get(index - self.start).and_then(Clone::clone)
    }

    /// The covered range, `first..=last` — the prefetch handler's skip set.
    #[must_use]
    pub fn covers(&self) -> Option<(usize, usize)> {
        (!self.rows.is_empty()).then(|| (self.start, self.start + self.rows.len() - 1))
    }

    /// Hand the window's rows over (its covered range dies with them) —
    /// the incremental refill's starting point.
    #[must_use]
    pub fn take(&mut self) -> (usize, Vec<Option<Arc<Track>>>) {
        let rows = std::mem::take(&mut self.rows);
        let start = std::mem::replace(&mut self.start, 0);
        (start, rows)
    }

    /// Record the rows read for `[start..=start + rows.len())` under the
    /// listing's current sort.
    pub fn fill(&mut self, start: usize, rows: Vec<Option<Arc<Track>>>) {
        self.start = start;
        self.rows = rows;
    }
}

/// Per-stage scroll memory, the egui `ui/scroll_memory.rs` contract adapted
/// to the stage table. Only the stages that keep a position ask for it
/// ([`StageKind::remembers_scroll`]): a Section root or the flat list, whose
/// list remounts after a section switch. Every deeper column resets on a
/// selection or content change, so it never reads or writes a slot.
///
/// The slot key is the stage's own identity ([`StageKind`], entity names
/// included), the content fingerprint is the search query, the sort key and
/// the Library generation the UI last saw. A fingerprint mismatch on restore
/// resets to the top instead of restoring a stale offset, exactly the egui
/// contract. Slots are bounded (oldest evicted); a restart starts every
/// stage at the top.
#[derive(Default)]
pub struct ScrollMemory {
    slots: Vec<(StageKind, ScrollSlot)>,
}

/// How many stage slots the memory keeps — deeper than any real walk goes,
/// bounded so a pathological session cannot grow it without end.
const SCROLL_SLOTS: usize = 32;

/// One stage's remembered position, under the fingerprint it was captured
/// with.
#[derive(Clone)]
struct ScrollSlot {
    query: String,
    sort_key: u8,
    generation: u64,
    row: usize,
}

impl ScrollMemory {
    /// Record the stage's first viewable row under the content identity it
    /// was rendered with. One slot per stage: the same stage overwrites.
    pub fn remember(
        &mut self,
        stage: &StageKind,
        query: &str,
        sort_key: u8,
        generation: u64,
        row: usize,
    ) {
        let slot = ScrollSlot {
            query: query.to_owned(),
            sort_key,
            generation,
            row,
        };
        if let Some((_, held)) = self.slots.iter_mut().find(|(held, _)| held == stage) {
            *held = slot;
        } else {
            if self.slots.len() >= SCROLL_SLOTS {
                self.slots.remove(0);
            }
            self.slots.push((stage.clone(), slot));
        }
    }

    /// The row to restore the stage to, when a slot is held whose
    /// fingerprint still matches the stage's content identity. A stale
    /// fingerprint (the query, the sort or the Library moved behind the
    /// position) answers `None` — the stage opens at the top.
    #[must_use]
    pub fn restore(
        &self,
        stage: &StageKind,
        query: &str,
        sort_key: u8,
        generation: u64,
    ) -> Option<usize> {
        let slot = self
            .slots
            .iter()
            .find(|(held, _)| held == stage)
            .map(|(_, slot)| slot)?;
        (slot.query == query && slot.sort_key == sort_key && slot.generation == generation)
            .then_some(slot.row)
    }
}

/// The active entity stage's rows, read through the seam and shaped into
/// [`EntityView`]s. One batched read per stage build (the pump rebuilds on
/// a stage, query, direction or generation move) — never per row: the
/// drill reads are one generation-cached list each, the roots' rows are
/// read ascending so the paged projections' window fetches stay sequential
/// (the same discipline the row window keeps). The query filters per the
/// backend's matching rules, and every stage honors it: the hit roots under
/// a query, the Genres root and its drills through the genre-scoped hit
/// reads, a name-hit drill expanding to its full list.
#[allow(clippy::too_many_lines)]
pub fn entity_rows(
    views: &mut SessionViews,
    stage: &StageKind,
    query: &str,
    desc: bool,
) -> Arc<[EntityView]> {
    let direction = if desc {
        SortDirection::Descending
    } else {
        SortDirection::Ascending
    };
    let mut rows: Vec<EntityView> = match stage {
        StageKind::ArtistsRoot => {
            let count = if query.is_empty() {
                views.artist_count(direction)
            } else {
                views.hit_artist_count(query)
            };
            (0..count)
                .filter_map(|at| {
                    let artist = if query.is_empty() {
                        views.artist_row(direction, at)
                    } else {
                        views.hit_artist_row(query, at)
                    }?;
                    Some(EntityView {
                        // The artist row's cover is resolved lazily — the
                        // first-track read per artist is the stage's
                        // dominant cost on a big library, and only the
                        // visible rows ever show one (the egui root asked
                        // per visible row too). The row view and the
                        // viewability handler resolve it for the rows they
                        // serve, through the seam's own per-artist cache.
                        cover_track: None,
                        key: artist.name.clone(),
                        label: artist.name.clone(),
                        detail: album_word(artist.albums.len()),
                    })
                })
                .collect()
        }
        StageKind::AlbumsRoot => {
            let count = if query.is_empty() {
                views.album_count(direction)
            } else {
                views.hit_album_count(query)
            };
            (0..count)
                .filter_map(|at| {
                    let album = if query.is_empty() {
                        views.album_row(direction, at)
                    } else {
                        views.hit_album_row(query, at)
                    }?;
                    Some(album_view(&album, None))
                })
                .collect()
        }
        StageKind::GenresRoot => {
            let genres = if query.is_empty() {
                views.genres()
            } else {
                views.hit_genres(query)
            };
            genres
                .iter()
                .map(|genre| EntityView {
                    cover_track: None,
                    key: genre.genre.clone(),
                    label: genre.genre.clone(),
                    detail: track_word(genre.tracks),
                })
                .collect()
        }
        StageKind::ArtistAlbums { artist } => {
            let all = views.artist_albums(artist);
            // A name-hit artist drills to *all* its albums (the downward
            // name-hit expansion); a track-hit artist's hit albums show —
            // the albums that are themselves name-hits or carry a matching
            // track. The name-hit decision is the store's, asked through
            // the read seam; the drill holds no hit rule of its own.
            let albums: Vec<Album> = if query.is_empty() || views.artist_is_name_hit(artist, query)
            {
                all.iter().cloned().collect()
            } else {
                all.iter()
                    .filter(|album| {
                        views.album_is_name_hit(&album.artist, &album.title, query)
                            || !views
                                .album_hit_tracks(&album.artist, &album.title, query)
                                .is_empty()
                    })
                    .cloned()
                    .collect()
            };
            albums.iter().map(|album| album_view(album, None)).collect()
        }
        StageKind::GenreArtists { genre } => {
            let artists = if query.is_empty() {
                views.artists_in_genre(genre)
            } else {
                views.hit_genre_artists(genre, query)
            };
            artists
                .iter()
                .map(|artist| {
                    let albums = views.artist_albums_in_genre(&artist.name, genre);
                    EntityView {
                        cover_track: albums
                            .first()
                            .and_then(|album| album.tracks.first())
                            .cloned(),
                        key: artist.name.clone(),
                        label: artist.name.clone(),
                        detail: album_word(artist.albums.len()),
                    }
                })
                .collect()
        }
        StageKind::GenreArtistAlbums { artist, genre } => {
            let albums: Vec<Album> = if query.is_empty() {
                views
                    .artist_albums_in_genre(artist, genre)
                    .as_ref()
                    .to_vec()
            } else {
                // A genre-scoped hit album may belong to another artist in
                // the same genre, so the genre's hit list is filtered down to
                // this column's artist; a name-hit artist's albums all hit
                // through their album artist, so the drill never dead-ends.
                views
                    .hit_genre_albums(genre, query)
                    .iter()
                    .filter(|album| &album.artist == artist)
                    .cloned()
                    .collect()
            };
            albums.iter().map(|album| album_view(album, None)).collect()
        }
        // Track stages ride the row window; the folder tree renders itself.
        StageKind::Flat | StageKind::Tracks { .. } | StageKind::Folders => Vec::new(),
    };
    // The two roots ask their paged reads for the direction, so they arrive
    // ordered. Every other entity stage reads its whole list in canonical
    // order, and the descending order is that list's **exact reversal** —
    // the view seam's own contract for the albums, the genres and both genre
    // drills — so the reversal is the honest Z–A, not a second collation
    // that could disagree with the roots beside it.
    if desc && !matches!(stage, StageKind::ArtistsRoot | StageKind::AlbumsRoot) {
        rows.reverse();
    }
    rows.into()
}

/// One track stage's rows: the album's tracks in canonical order (or their
/// genre-scoped set in the Genres section), filtered per the backend's
/// matching rules under a query — a name-hit album opening its full list so
/// the drill never dead-ends empty — then sorted into the display order the
/// session's track sort names. One read per stage build; the row window
/// copies from it.
pub fn album_rows(
    views: &mut SessionViews,
    stage: &StageKind,
    query: &str,
    sort: TrackSort,
) -> Vec<Arc<Track>> {
    let StageKind::Tracks {
        artist,
        title,
        genre,
    } = stage
    else {
        return Vec::new();
    };
    let name_hit = !query.is_empty() && views.album_is_name_hit(artist, title, query);
    let tracks = match genre {
        Some(genre) if !name_hit => {
            if query.is_empty() {
                views.album_tracks_in_genre(artist, title, genre)
            } else {
                views.album_hit_tracks_in_genre(artist, title, genre, query)
            }
        }
        Some(genre) => views.album_tracks_in_genre(artist, title, genre),
        None if !name_hit && !query.is_empty() => views.album_hit_tracks(artist, title, query),
        None => views.album_tracks(artist, title),
    };
    let mut rows: Vec<Arc<Track>> = tracks.iter().map(|track| Arc::new(track.clone())).collect();
    sort_tracks(&mut rows, sort);
    rows
}

/// One album entity row: the egui `album_item`'s shape — the store's
/// `(album artist, title)` identity joined as the key, the title as the
/// label, the `artist · year` line as the detail, the caller's cover track
/// override.
fn album_view(album: &Album, cover: Option<TrackId>) -> EntityView {
    EntityView {
        cover_track: cover.or_else(|| album.tracks.first().cloned()),
        key: format!("{}\u{1f}{}", album.artist, album.title),
        label: album.title.clone(),
        detail: album.year.map_or_else(
            || album.artist.clone(),
            |year| format!("{} \u{b7} {year}", album.artist),
        ),
    }
}

/// The "N albums" detail line's plural shape, the egui count line's.
pub fn album_word(count: usize) -> String {
    tr_plural(CommonKey::AlbumCount, count as u64, &[])
}

/// The "N tracks" detail line's plural shape.
pub fn track_word(count: usize) -> String {
    tr_plural(CommonKey::TrackCount, count as u64, &[])
}

/// Render a backend display value: user data verbatim, a key in the active
/// locale.
#[must_use]
pub fn render_text_or_key(value: TextOrKey) -> String {
    match value {
        TextOrKey::Text(text) => text,
        TextOrKey::Key(key) => tr(key),
    }
}

/// The path as a person reads it: the convertible Windows verbatim prefixes
/// (`\\?\<drive>:\...` and `\\?\UNC\...`) are peeled off by the one shared
/// helper in `riff-persistence::path_identity`, re-exported at this
/// historical path for the model's and the screens' callers.
pub use riff_backend::app::display_path;

#[cfg(test)]
mod tests {
    use super::*;

    /// The right rail's two tabs carry stable ids, labels, automation ids
    /// and glyphs; Properties is the default and an unknown id resolves to
    /// `None` so the caller falls back to Properties.
    #[test]
    fn right_tab_metadata_and_ids_match_the_rail_contract() {
        assert_eq!(RightTab::default(), RightTab::Properties);
        assert_eq!(RightTab::ALL, [RightTab::Properties, RightTab::Fidelity]);
        assert_eq!(RightTab::Properties.id(), "properties");
        assert_eq!(RightTab::Properties.label(), ModelKey::TabProperties);
        assert_eq!(
            crate::i18n::tr_in("en", RightTab::Properties.label(), &[]),
            "Properties"
        );
        assert_eq!(RightTab::Properties.test_id(), "rail-tab-properties");
        assert_eq!(RightTab::Properties.icon(), Icon::Info);
        assert_eq!(RightTab::Fidelity.id(), "fidelity");
        assert_eq!(RightTab::Fidelity.label(), ModelKey::TabFidelity);
        assert_eq!(
            crate::i18n::tr_in("pl", RightTab::Fidelity.label(), &[]),
            "Wierność"
        );
        assert_eq!(RightTab::Fidelity.test_id(), "rail-tab-fidelity");
        assert_eq!(RightTab::Fidelity.icon(), Icon::AudioLines);
        assert_eq!(RightTab::from_id("properties"), Some(RightTab::Properties));
        assert_eq!(RightTab::from_id(" fidelity "), Some(RightTab::Fidelity));
        assert_eq!(RightTab::from_id(""), None);
        assert_eq!(RightTab::from_id("future_tab"), None);
    }

    /// Saved rail orders drop unknown and duplicate ids and append any
    /// missing known tabs in default order; an empty string restores all.
    #[test]
    fn left_tab_order_normalizes_unknown_duplicates_and_missing() {
        assert_eq!(
            LeftTab::normalize_order("duplicates, bogus, duplicates, smart_lists,"),
            vec![
                LeftTab::Duplicates,
                LeftTab::SmartLists,
                LeftTab::Library,
                LeftTab::Playlists,
                LeftTab::Flagged,
                LeftTab::Settings,
            ]
        );
        assert_eq!(
            LeftTab::normalize_order("library,smart_lists,playlists,duplicates,settings"),
            vec![
                LeftTab::Library,
                LeftTab::SmartLists,
                LeftTab::Playlists,
                LeftTab::Duplicates,
                LeftTab::Flagged,
                LeftTab::Settings,
            ]
        );
        assert_eq!(LeftTab::normalize_order(""), LeftTab::ALL.to_vec());
        assert_eq!(
            LeftTab::encode_order(&LeftTab::ALL),
            "library,smart_lists,playlists,duplicates,flagged,settings"
        );
    }

    /// The View half's eviction holds both bounds, and every eviction is
    /// reported so the decision half's `arrived` set stays the mirror.
    #[test]
    fn the_view_half_evicts_to_its_cap_and_reports_the_drops() {
        let mut views = CoverViews::default();
        let key = |n: usize| cover_cache_key(&format!("cover-{n}"), COVER_THUMB);
        let image = |n: usize| {
            ImageSrc::rgba(
                56,
                56,
                vec![u8::try_from(n % 256).unwrap_or(0); 56 * 56 * 4],
            )
        };
        for n in 0..(COVER_VIEWS_CAP + 10) {
            let dropped = views.insert(key(n), image(n), 56 * 56 * 4);
            assert!(
                dropped.len() <= 1,
                "one insert pushes out at most one entry"
            );
            assert!(
                !dropped.iter().any(|k| *k == key(n)),
                "the fresh key never drops"
            );
        }
        assert_eq!(views.len(), COVER_VIEWS_CAP, "the cap holds");
        assert!(views.get(&key(0)).is_none(), "the oldest entry went");
        assert!(
            views.get(&key(COVER_VIEWS_CAP + 9)).is_some(),
            "the newest entry stands"
        );
    }

    /// A re-arrival replaces in place: no growth, no eviction of the
    /// entry's own slot-mates.
    #[test]
    fn a_re_arrival_replaces_without_growth() {
        let mut views = CoverViews::default();
        let key = cover_cache_key("one", COVER_THUMB);
        views.insert(
            key.clone(),
            ImageSrc::rgba(56, 56, vec![0; 56 * 56 * 4]),
            56 * 56 * 4,
        );
        views.insert(
            key.clone(),
            ImageSrc::rgba(56, 56, vec![1; 56 * 56 * 4]),
            56 * 56 * 4,
        );
        assert_eq!(views.len(), 1);
    }

    /// The byte budget evicts oldest-first beyond the cap's reach — the
    /// heroes' guard, exercised with entries a thumbnail budget can pass.
    #[test]
    fn the_byte_budget_evicts_oldest_first() {
        let mut views = CoverViews::default();
        // A tiny budget of one 56x56 entry, reached through the real
        // constant by scaling the entries: each arrival carries one entry's
        // bytes, so the budget passed here is the real one divided.
        let key = |n: usize| cover_cache_key(&format!("big-{n}"), COVER_HERO);
        let bytes = COVER_VIEWS_BYTE_BUDGET / 2;
        let mut dropped = Vec::new();
        for n in 0..4 {
            dropped = views.insert(
                key(n),
                ImageSrc::rgba(512, 512, vec![0; 512 * 512 * 4]),
                bytes,
            );
        }
        assert!(
            views.len() <= 3,
            "the budget capped the hold, got {}",
            views.len()
        );
        assert!(
            views.get(&key(0)).is_none(),
            "the oldest big entry went first"
        );
        let _ = dropped;
    }

    /// The warm window answers only what it covers, and a re-stamp drops
    /// the rows behind a sort change.
    #[test]
    fn the_list_window_answers_its_covered_range_only() {
        let mut window = ListWindow::default();
        assert!(window.row(5).is_none());
        window.set_sort(TrackSort::NumberAsc);
        window.fill(10, vec![None, None, None]);
        assert!(window.row(9).is_none());
        assert!(window.row(10).is_none(), "a held None reads as no row");
        assert!(window.row(12).is_none());
        assert!(window.row(13).is_none());
        assert_eq!(window.covers(), Some((10, 12)));
        assert_eq!(window.sort(), TrackSort::NumberAsc);
        window.set_sort(TrackSort::TitleAsc);
        assert!(window.is_empty(), "the sort change dropped the rows");
        assert_eq!(window.sort(), TrackSort::TitleAsc);
    }

    /// A query re-stamp drops the rows the same way a sort change does: the
    /// search retarget is a different listing.
    #[test]
    fn a_query_change_drops_the_window_rows() {
        let mut window = ListWindow::default();
        window.fill(0, vec![None, None]);
        assert!(window.set_query("amber"), "the needle moved");
        assert!(window.is_empty(), "the query change dropped the rows");
        assert_eq!(window.query(), "amber");
        assert!(!window.set_query("amber"), "the same needle keeps the rows");
    }

    /// The scroll memory: a stage's position survives navigation away and
    /// back under a matching fingerprint, and a stale one (query, sort or
    /// generation moved) resets to the top.
    #[test]
    fn the_scroll_memory_restores_only_under_a_matching_fingerprint() {
        let mut memory = ScrollMemory::default();
        let stage = StageKind::ArtistAlbums {
            artist: "Amber Signals".to_owned(),
        };
        memory.remember(&stage, "", 0, 7, 42);
        assert_eq!(
            memory.restore(&stage, "", 0, 7),
            Some(42),
            "the same content restores"
        );
        assert_eq!(
            memory.restore(&stage, "amber", 0, 7),
            None,
            "a moved query resets"
        );
        assert_eq!(
            memory.restore(&stage, "", 1, 7),
            None,
            "a moved sort resets"
        );
        assert_eq!(
            memory.restore(&stage, "", 0, 8),
            None,
            "a moved library resets"
        );
        let other = StageKind::ArtistAlbums {
            artist: "Paper Lanterns".to_owned(),
        };
        assert_eq!(
            memory.restore(&other, "", 0, 7),
            None,
            "another stage's slot is its own"
        );
        memory.remember(&stage, "", 0, 7, 10);
        assert_eq!(
            memory.restore(&stage, "", 0, 7),
            Some(10),
            "the same stage overwrites its slot"
        );
    }

    /// The stage plan: the side-by-side columns each section and path opens,
    /// and a path entry of the wrong kind for its level adds no column.
    #[test]
    fn the_stage_plan_walks_the_drill_down_paths() {
        let artist = BrowserSelection::Artist("Amber Signals".to_owned());
        let album = BrowserSelection::Album {
            artist: "Amber Signals".to_owned(),
            title: "Neon Tide".to_owned(),
        };
        let genre = BrowserSelection::Genre("Ambient".to_owned());
        assert_eq!(
            stage_plan_parts(BrowseMode::Library, LibrarySection::AllTracks, &[]),
            vec![StageKind::Flat]
        );
        assert_eq!(
            stage_plan_parts(BrowseMode::Folders, LibrarySection::AllTracks, &[]),
            vec![StageKind::Folders]
        );
        assert_eq!(
            stage_plan_parts(BrowseMode::Library, LibrarySection::Artists, &[]),
            vec![StageKind::ArtistsRoot]
        );
        assert_eq!(
            stage_plan_parts(
                BrowseMode::Library,
                LibrarySection::Artists,
                std::slice::from_ref(&artist)
            ),
            vec![
                StageKind::ArtistsRoot,
                StageKind::ArtistAlbums {
                    artist: "Amber Signals".to_owned()
                },
            ]
        );
        assert_eq!(
            stage_plan_parts(
                BrowseMode::Library,
                LibrarySection::Artists,
                &[artist.clone(), album.clone()]
            ),
            vec![
                StageKind::ArtistsRoot,
                StageKind::ArtistAlbums {
                    artist: "Amber Signals".to_owned()
                },
                StageKind::Tracks {
                    artist: "Amber Signals".to_owned(),
                    title: "Neon Tide".to_owned(),
                    genre: None,
                },
            ]
        );
        assert_eq!(
            stage_plan_parts(
                BrowseMode::Library,
                LibrarySection::Genres,
                &[genre.clone(), artist.clone(), album]
            ),
            vec![
                StageKind::GenresRoot,
                StageKind::GenreArtists {
                    genre: "Ambient".to_owned()
                },
                StageKind::GenreArtistAlbums {
                    artist: "Amber Signals".to_owned(),
                    genre: "Ambient".to_owned(),
                },
                StageKind::Tracks {
                    artist: "Amber Signals".to_owned(),
                    title: "Neon Tide".to_owned(),
                    genre: Some("Ambient".to_owned()),
                },
            ]
        );
        // A foreign entry at the album level (a genre there, say) adds no
        // track column: the plan keeps the root.
        assert_eq!(
            stage_plan_parts(BrowseMode::Library, LibrarySection::Albums, &[genre]),
            vec![StageKind::AlbumsRoot]
        );
        let deepest = stage_plan_parts(
            BrowseMode::Library,
            LibrarySection::Artists,
            &[
                BrowserSelection::Artist("Amber Signals".to_owned()),
                BrowserSelection::Album {
                    artist: "Amber Signals".to_owned(),
                    title: "Neon Tide".to_owned(),
                },
            ],
        );
        assert_eq!(
            deepest.last(),
            Some(&StageKind::Tracks {
                artist: "Amber Signals".to_owned(),
                title: "Neon Tide".to_owned(),
                genre: None,
            })
        );
    }

    fn tag_track(title: &str, year: u32) -> Track {
        Track::fresh_scan(
            crate::TrackId(format!("/music/{title}.wav")),
            std::path::PathBuf::from(format!("/music/{title}.wav")),
            riff_backend::domain::TrackMetadata {
                title: Some(title.to_owned()),
                artist: Some("Shared Artist".to_owned()),
                album: Some("Shared Album".to_owned()),
                year: Some(year),
                ..riff_backend::domain::TrackMetadata::default()
            },
            None,
            None,
            None,
            None,
        )
    }

    /// The album aggregate keeps a shared value and blanks a field the
    /// tracks disagree on, marking it `(different)`.
    #[test]
    fn the_album_draft_marks_what_the_tracks_disagree_on() {
        let tracks = [tag_track("One", 2001), tag_track("Two", 2002)];
        let draft = TagDraft::of_album(&tracks);
        assert_eq!(draft.artist, "Shared Artist");
        assert_eq!(draft.album, "Shared Album");
        assert!(draft.title.is_empty(), "the title differs");
        assert!(draft.different[0], "the title is marked");
        assert!(!draft.different[1], "the artist is shared");
        assert_eq!(draft.placeholder(0), ModelKey::TagDifferent);
        assert_eq!(
            crate::i18n::tr_in("en", draft.placeholder(0), &[]),
            "(different)"
        );
        assert_eq!(draft.placeholder(1), ModelKey::TagNone);
        assert_eq!(
            crate::i18n::tr_in("en", draft.placeholder(1), &[]),
            "(none)",
            "the field is shared but unset"
        );
    }

    /// Only dirty fields travel: a typed field goes, a blank field and an
    /// unreadable number do not, and an untouched field stays out.
    #[test]
    fn the_draft_writes_only_what_it_carries() {
        let track = tag_track("One", 2001);
        let baseline = TagDraft::of_track(&track);
        let mut draft = baseline.clone();
        draft.title = "Renamed".to_owned();
        draft.genre = "  ".to_owned();
        draft.track_number = "not a number".to_owned();
        let (edit, replaygain) = draft.changed_from(&baseline);
        assert_eq!(edit.title, Some(TagChange::Set("Renamed".to_owned())));
        assert_eq!(edit.genre, None, "blank text is not written");
        assert_eq!(
            edit.track_number, None,
            "an unreadable number is not written"
        );
        assert_eq!(edit.year, None, "the untouched year stays out");
        assert_eq!(edit.artist, None, "the untouched artist stays out");
        assert!(replaygain.is_empty(), "no ReplayGain field was typed");
    }

    /// Emptying a field that had a baseline value clears it; a field that was
    /// already empty stays out.
    #[test]
    fn the_draft_clears_fields_emptied_from_a_value() {
        let track = tag_track("One", 2001);
        let baseline = TagDraft::of_track(&track);
        let mut draft = baseline.clone();
        draft.title.clear();
        draft.artist = "   ".to_owned();
        draft.year.clear();
        draft.track_number = "  ".to_owned();
        let (edit, replaygain) = draft.changed_from(&baseline);
        assert_eq!(edit.title, Some(TagChange::Clear));
        assert_eq!(edit.artist, Some(TagChange::Clear));
        assert_eq!(edit.year, Some(TagChange::Clear));
        assert_eq!(
            edit.track_number, None,
            "an absent numeric field is not cleared"
        );
        assert_eq!(edit.album, None, "an untouched field stays out");
        assert!(replaygain.is_empty());
    }

    /// The album baseline: a field the tracks disagree on is marked, stays
    /// out of the payload when untouched, and is written when typed; a shared
    /// field the user never changed never travels.
    #[test]
    fn the_album_draft_saves_the_changed_fields_only() {
        let tracks = [tag_track("One", 2001), tag_track("Two", 2002)];
        let baseline = TagDraft::of_album(&tracks);
        assert!(baseline.different[0], "the titles differ");

        let untouched = baseline.clone();
        assert_eq!(untouched, baseline, "an opened draft is the baseline");
        let (edit, replaygain) = untouched.changed_from(&baseline);
        assert_eq!(edit.title, None, "an untouched (different) field stays out");
        assert_eq!(edit.album, None, "a shared field the user kept stays out");
        assert_eq!(edit.year, None, "the differing year stays out");
        assert!(
            edit.is_empty() && replaygain.is_empty(),
            "nothing is written"
        );

        let mut typed = baseline.clone();
        typed.title = "Both".to_owned();
        let (edit, _) = typed.changed_from(&baseline);
        assert_eq!(
            edit.title,
            Some(TagChange::Set("Both".to_owned())),
            "the typed title travels"
        );
        assert_eq!(edit.artist, None, "the shared artist stays out");
    }

    fn status_wording_in(
        locale: &str,
        status: &riff_backend::app::state::LibraryStatus,
    ) -> (String, String) {
        status_wording_with(
            status,
            |key| crate::i18n::tr_in(locale, key, &[]),
            |key, args| crate::i18n::tr_in(locale, key, args),
            |key, count| crate::i18n::tr_plural_in(locale, key, count, &[]),
        )
    }

    fn readiness_in(locale: &str, status: &riff_backend::app::state::LibraryStatus) -> String {
        status_wording_in(locale, status).0
    }

    fn availability_line_in(
        locale: &str,
        label: &str,
        status: &riff_backend::app::state::LibraryStatus,
    ) -> String {
        let label = label.trim();
        if label.is_empty() {
            return readiness_in(locale, status);
        }
        format!("{label} \u{b7} {}", status_wording_in(locale, status).1)
    }

    fn last_seen_line_in(locale: &str, last_seen: Option<SystemTime>, now: SystemTime) -> String {
        match last_seen {
            None => crate::i18n::tr_in(locale, ModelKey::PathNeverSeen, &[]),
            Some(_) => crate::i18n::tr_in(
                locale,
                ModelKey::PathLastSeen,
                &[("age", relative_age_in(locale, last_seen, now))],
            ),
        }
    }

    #[test]
    fn library_path_readiness_wording_names_each_availability_state() {
        use riff_backend::app::state::LibraryStatus;

        assert_eq!(readiness_in("en", &LibraryStatus::Idle), "Registered");
        assert_eq!(readiness_in("pl", &LibraryStatus::Idle), "Zarejestrowana");
        assert_eq!(
            readiness_in("en", &LibraryStatus::Unavailable),
            "Folder unavailable"
        );
        assert_eq!(readiness_in("en", &LibraryStatus::Offline), "Not connected");
        let candidate = std::path::PathBuf::from("/mnt/vacation-2");
        assert_eq!(
            readiness_in(
                "en",
                &LibraryStatus::PendingRelocation {
                    candidate: candidate.clone()
                }
            ),
            format!("Connected at a different path ({})", candidate.display())
        );
        let detail = "different volume at /mnt/vacation (Other Drive)".to_owned();
        assert_eq!(
            readiness_in(
                "en",
                &LibraryStatus::Conflict {
                    detail: detail.clone()
                }
            ),
            detail
        );
        assert_eq!(
            readiness_in("en", &LibraryStatus::Failed("disk error".to_owned())),
            "Failed: disk error"
        );
        assert_eq!(
            readiness_in("pl", &LibraryStatus::Failed("disk error".to_owned())),
            "Niepowodzenie: disk error"
        );
    }

    #[test]
    fn library_path_availability_line_names_the_label_and_state() {
        use riff_backend::app::state::LibraryStatus;

        assert_eq!(
            availability_line_in("en", "Vacation Drive", &LibraryStatus::Offline),
            "Vacation Drive \u{b7} not connected"
        );
        let candidate = std::path::PathBuf::from("/mnt/backup-2");
        assert_eq!(
            availability_line_in(
                "en",
                "Backup Drive",
                &LibraryStatus::PendingRelocation {
                    candidate: candidate.clone()
                }
            ),
            format!(
                "Backup Drive \u{b7} connected at a different path ({})",
                candidate.display()
            )
        );
        assert_eq!(
            availability_line_in(
                "en",
                "Conflict Drive",
                &LibraryStatus::Conflict {
                    detail: "different volume at /mnt/x (Other)".to_owned()
                }
            ),
            "Conflict Drive \u{b7} conflict: different volume at /mnt/x (Other)"
        );
        assert_eq!(
            availability_line_in("en", "Studio Drive", &LibraryStatus::Idle),
            "Studio Drive \u{b7} registered"
        );
        assert_eq!(
            availability_line_in(
                "en",
                "Studio Drive",
                &LibraryStatus::Failed("disk error".to_owned())
            ),
            "Studio Drive \u{b7} failed: disk error"
        );
        assert_eq!(
            availability_line_in("en", "", &LibraryStatus::Offline),
            "Not connected",
            "an empty label falls back to the bare readiness wording"
        );
    }

    #[test]
    fn library_path_last_seen_line_reads_relative_age() {
        use std::time::Duration;

        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert_eq!(
            relative_age_in("en", None, now),
            "Never",
            "a missing stamp reads Never"
        );
        assert_eq!(
            relative_age_in("en", Some(now - Duration::from_secs(300)), now),
            "5 minutes ago"
        );
        assert_eq!(
            relative_age_in("en", Some(now - Duration::from_secs(60)), now),
            "1 minute ago"
        );
        assert_eq!(
            relative_age_in("en", Some(now - Duration::from_secs(3_600)), now),
            "1 hour ago"
        );
        assert_eq!(last_seen_line_in("en", None, now), "never seen");
        assert_eq!(
            last_seen_line_in("en", Some(now - Duration::from_secs(300)), now),
            "last seen 5 minutes ago"
        );
        assert_eq!(
            last_seen_line_in("pl", Some(now - Duration::from_secs(300)), now),
            "ostatnio widziano 5 minut temu"
        );
    }

    fn identity_phrase_in(
        locale: &str,
        source: riff_backend::app::traits::VolumeIdentitySource,
    ) -> String {
        identity_source_phrase_with(source, |key| crate::i18n::tr_in(locale, key, &[]))
    }

    fn registered_identity_line_in(
        locale: &str,
        source: riff_backend::app::traits::VolumeIdentitySource,
        value: Option<&str>,
    ) -> String {
        registered_identity_line_with(
            source,
            value,
            |key| crate::i18n::tr_in(locale, key, &[]),
            |key, args| crate::i18n::tr_in(locale, key, args),
        )
    }

    fn observed_identity_line_in(locale: &str, observed: Option<&VolumeIdentityView>) -> String {
        observed_identity_line_with(
            observed,
            |key| crate::i18n::tr_in(locale, key, &[]),
            |key, args| crate::i18n::tr_in(locale, key, args),
        )
    }

    fn verdict_line_in(locale: &str, availability: Option<&Availability>) -> String {
        verdict_line_with(
            availability,
            |key| crate::i18n::tr_in(locale, key, &[]),
            |key, args| crate::i18n::tr_in(locale, key, args),
        )
    }

    #[test]
    fn identity_phrases_name_each_volume_identity_source() {
        use riff_backend::app::traits::VolumeIdentitySource;

        assert_eq!(
            identity_phrase_in("en", VolumeIdentitySource::StableVolumeId),
            "Windows volume ID"
        );
        assert_eq!(
            identity_phrase_in("en", VolumeIdentitySource::RemovableLabel),
            "Drive label"
        );
        assert_eq!(
            identity_phrase_in("en", VolumeIdentitySource::CollectionMarker),
            "Folder marker (.riff-library)"
        );
        assert_eq!(
            identity_phrase_in("en", VolumeIdentitySource::NetworkIdentity),
            "Configured network identity"
        );
        assert_eq!(
            identity_phrase_in("en", VolumeIdentitySource::LocalPath),
            "Path only"
        );
        assert_eq!(
            identity_phrase_in("pl", VolumeIdentitySource::StableVolumeId),
            "Identyfikator woluminu Windows"
        );
    }

    #[test]
    fn registered_and_observed_identity_lines_keep_the_value_raw() {
        use riff_backend::app::traits::VolumeIdentitySource;

        assert_eq!(
            registered_identity_line_in(
                "en",
                VolumeIdentitySource::StableVolumeId,
                Some("4A2F-11C0")
            ),
            "Windows volume ID · 4A2F-11C0"
        );
        assert_eq!(
            registered_identity_line_in(
                "en",
                VolumeIdentitySource::StableVolumeId,
                Some(r"\\?\Volume{4a2f-11c0}\")
            ),
            r"Windows volume ID · \\?\Volume{4a2f-11c0}\",
            "a volume GUID root is an exact identity, never a path to peel"
        );
        assert_eq!(
            registered_identity_line_in("en", VolumeIdentitySource::LocalPath, None),
            "Path only · none set"
        );
        assert_eq!(
            registered_identity_line_in("en", VolumeIdentitySource::NetworkIdentity, None),
            "Configured network identity · none set"
        );
        assert_eq!(
            registered_identity_line_in(
                "en",
                VolumeIdentitySource::NetworkIdentity,
                Some("//server/music")
            ),
            "Configured network identity · //server/music"
        );

        let observed = VolumeIdentityView {
            source: VolumeIdentitySource::StableVolumeId,
            value: "vol-studio".to_owned(),
        };
        assert_eq!(
            observed_identity_line_in("en", Some(&observed)),
            "Windows volume ID · vol-studio"
        );
        assert_eq!(observed_identity_line_in("en", None), "— no volume mounted");
        assert_eq!(
            observed_identity_line_in("pl", None),
            "— nie podłączono żadnego woluminu"
        );
    }

    #[test]
    fn verdict_line_names_the_next_step_for_each_availability() {
        use riff_backend::app::library_paths::Availability;

        assert_eq!(
            verdict_line_in(
                "en",
                Some(&Availability::Available {
                    mount_path: std::path::PathBuf::from("/mnt/studio")
                })
            ),
            "Connected — identity confirmed."
        );
        assert_eq!(
            verdict_line_in("en", Some(&Availability::Unavailable)),
            "Not connected — the drive isn't mounted. Reconnect it, or use Locate if it moved."
        );
        assert_eq!(
            verdict_line_in(
                "en",
                Some(&Availability::Conflict {
                    detail: "different volume at /mnt/conflict (Other Drive)".to_owned()
                })
            ),
            "Another volume is at this path. Use Locate to choose the right volume."
        );
        assert_eq!(
            verdict_line_in(
                "en",
                Some(&Availability::RelocationPending {
                    candidate_path: std::path::PathBuf::from("/mnt/vacation-moved"),
                    identity: "vol-vac".to_owned()
                })
            ),
            "This volume is mounted at /mnt/vacation-moved. Open the relocation preview to confirm the move."
        );
        assert_eq!(
            verdict_line_in("en", None),
            "",
            "no decision yet, or a forgotten record: no verdict line"
        );
        assert_eq!(
            verdict_line_in("pl", Some(&Availability::Unavailable)),
            "Nie połączono — dysk nie jest podłączony. Podłącz go ponownie lub użyj Zlokalizuj, jeśli został przeniesiony."
        );
    }

    #[test]
    fn name_refusals_render_in_both_locales() {
        let empty = judged_name("   ", ModelKey::EnterPlaylistName).unwrap_err();
        assert_eq!(empty.render_in("en"), "Enter a playlist name");
        assert_eq!(empty.render_in("pl"), "Podaj nazwę playlisty");

        let conflict = judged_name("  most played ", ModelKey::EnterListName).unwrap_err();
        assert_eq!(
            conflict.render_in("en"),
            "a Built-in Smart Playlist is already named \"Most Played\""
        );
        assert_eq!(
            conflict.render_in("pl"),
            "Wbudowana playlista inteligentna ma już nazwę „Najczęściej odtwarzane”"
        );
        assert_eq!(
            judged_name("  New list  ", ModelKey::EnterListName).unwrap(),
            "New list"
        );
    }

    #[test]
    fn a_verbatim_path_displays_without_the_prefix() {
        use std::path::Path;
        assert_eq!(
            display_path(Path::new(r"\\?\C:\Music\Neon\a.flac")),
            r"C:\Music\Neon\a.flac"
        );
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\server\share\a.flac")),
            r"\\server\share\a.flac"
        );
        assert_eq!(display_path(Path::new("/music/a.flac")), "/music/a.flac");
    }
}
