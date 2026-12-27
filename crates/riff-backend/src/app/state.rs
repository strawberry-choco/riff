use crate::app::library_paths::LibraryPaths;
use crate::domain::TrackId;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum LibraryStatus {
    #[default]
    Idle,
    Scanning {
        files_found: usize,
    },
    Scanned(usize),
    Unavailable,
    /// The Library Path's volume is not currently connected (probe-driven
    /// availability: the root is registered but unreachable).
    Offline,
    /// The Library Path's volume is connected at a different mount path and
    /// awaits an explicit relocation preview/commit.
    PendingRelocation {
        candidate: PathBuf,
    },
    /// A different volume occupies the Library Path's last mount path.
    Conflict {
        detail: String,
    },
    /// A scan or operation failed with this diagnostic.
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BrowseMode {
    #[default]
    Library,
    Folders,
}

/// Which LIBRARY section the sidebar has selected (design-handoff issue 07):
/// the browser variant the sidebar rows open. All Tracks, Artists, Albums,
/// and Genres browse the Library mode; Folders is its own
/// [`BrowseMode::Folders`] mode. The browser column (issue 08) renders one
/// listing per variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LibrarySection {
    /// The flat all-tracks list.
    #[default]
    AllTracks,
    /// The artist/album hierarchy.
    Artists,
    /// Album browsing (until the browser column lands, served by the
    /// artist/album hierarchy).
    Albums,
    /// Genre browsing backed by the genre read model.
    Genres,
}

/// What the listener selected in the browser column (design-handoff issue
/// 08): the identity the detail column (issue 09) and selection panel
/// (issue 10) resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserSelection {
    /// An artist row, by album-artist name.
    Artist(String),
    /// An album row, by the store's `(album artist, title)` identity.
    Album { artist: String, title: String },
    /// A genre row, by genre name.
    Genre(String),
}

/// Re-exported from `riff_playback::domain`.
pub use riff_playback::domain::{
    PlaybackCommand, PlaybackPosition, PlaybackQueue, PlaybackState, PlaybackUpdate, RepeatMode,
};

/// Re-exported from `riff_library::domain::load`: the Background load
/// profile the Settings Library card chooses and the persisted scalar row
/// encodes.
pub use riff_library::domain::load::LoadProfile;
/// Re-exported from `riff_persistence::store`.
pub use riff_persistence::store::{
    DEFAULT_LEFT_TOOL_ACTIVE, DEFAULT_LEFT_TOOL_ORDER, DEFAULT_RIGHT_TOOL_ACTIVE, ScalarSettings,
    WatchState,
};

/// The Library Scan preferences the Settings Library pane drives
/// (design-handoff issue 12), hydrated from the Application Store's scalar
/// row at startup and written back on every change. The default is the
/// persisted row's own default, so the scanner's historical behavior is
/// spelled once, in the row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanPrefs {
    /// Skip hidden (dot-prefixed) files and directories during scans.
    pub skip_hidden_files: bool,
    /// The enabled audio extensions, lowercase without dots — which file
    /// types are indexed on the next scan.
    pub scan_formats: Vec<String>,
    /// Read artwork embedded in track tags before filesystem fallbacks.
    pub read_embedded_artwork: bool,
}

impl Default for ScanPrefs {
    fn default() -> Self {
        Self::from(&ScalarSettings::default())
    }
}

impl From<&ScalarSettings> for ScanPrefs {
    /// The row's three Library Scan columns are the session's scan prefs:
    /// the one mapping both the hydrate path and the row's own write go
    /// through, so the two directions of the round-trip cannot drift.
    fn from(scalars: &ScalarSettings) -> Self {
        Self {
            skip_hidden_files: scalars.skip_hidden_files,
            scan_formats: scalars.scan_formats.clone(),
            read_embedded_artwork: scalars.read_embedded_artwork,
        }
    }
}

/// Re-exported from `riff_playback::app::state` — the canonical playback
/// session the Transport, coordinator, and engine all take. The backend keeps
/// the library-side session types (`LibrarySession`, `ViewMode`, `UiFlags`).
pub use riff_playback::app::state::{
    PlaybackSession, REPLAYGAIN_GAIN_LIMIT_DB, ReplayGainMode, replaygain_factor,
};

/// The sort mode of a track listing — the Tracks column, All Tracks, a user
/// playlist, or a smart list. The default is each listing's canonical order:
/// track-number ascending within an album, playlist order for a playlist,
/// path order for the flat list. `TrackSort::as_sort_key` feeds the Scroll
/// Memory's content fingerprint, so the discriminants are part of its
/// contract: a new order appends, it never renumbers the ones before it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TrackSort {
    /// The listing's canonical order, ascending.
    #[default]
    NumberAsc = 0,
    /// The canonical order reversed.
    NumberDesc = 1,
    /// Title A–Z (case-insensitive; ties keep the canonical order).
    TitleAsc = 2,
    /// Title Z–A (case-insensitive; ties keep the canonical order).
    TitleDesc = 3,
    /// Artist A–Z (case-insensitive; ties keep the canonical order).
    ArtistAsc = 4,
    /// Artist Z–A (case-insensitive; ties keep the canonical order).
    ArtistDesc = 5,
    /// Album A–Z (case-insensitive; ties keep the canonical order).
    AlbumAsc = 6,
    /// Album Z–A (case-insensitive; ties keep the canonical order).
    AlbumDesc = 7,
    /// Length, shortest first; unknown lengths lead (they sort as zero).
    DurationAsc = 8,
    /// Length, longest first; unknown lengths trail.
    DurationDesc = 9,
}

impl TrackSort {
    /// The Scroll Memory fingerprint key for this mode: two listings render
    /// the same content identity only when this value matches, so a sort
    /// change resets the remembered scroll instead of restoring a stale
    /// offset.
    #[must_use]
    pub fn as_sort_key(self) -> u8 {
        self as u8
    }
}

/// The Library Session: everything that is not playback — selection, views,
/// search, the registered [`LibraryPaths`] and their readiness and watch
/// states, browse mode, and UI flags. Lives behind its own
/// `Arc<Mutex<>>`.
pub struct LibrarySession {
    pub selected_track: Option<TrackId>,
    pub view_mode: ViewMode,
    pub search_query: String,
    /// The registered roots with their Readiness and Watch States — one value,
    /// because one fact-set moves together (see [`crate::app::library_paths`]).
    pub library_paths: LibraryPaths,
    pub browse_mode: BrowseMode,
    /// Which LIBRARY section the sidebar has selected (see
    /// [`LibrarySection`]) — the browser variant the sidebar rows open.
    pub library_section: LibrarySection,
    pub selected_folder: Option<PathBuf>,
    /// `true` when the browser column's A–Z sort is flipped to Z–A (issue
    /// 08). Session state, not persisted — the design pins no default past
    /// A–Z. Shared by the section root columns (Artists, Albums, Genres),
    /// exactly like the one sort control they render.
    pub browser_sort_desc: bool,
    /// `true` when the browser's drill columns' A–Z sort is flipped to Z–A.
    /// Session state, not persisted, and shared across the drill columns
    /// (an artist's Albums, a Genre's Artists, a Genre artist's Albums) the
    /// same way [`Self::browser_sort_desc`] is shared across the roots —
    /// every drill column's rows are name-keyed, so one direction answers
    /// for all of them.
    pub drill_sort_desc: bool,
    /// The track listings' sort mode (the Tracks column, All Tracks, user
    /// playlists, smart lists). Session state, not persisted; the default is
    /// each listing's canonical order. One mode answers for every track
    /// listing, like the one shared direction the entity columns share.
    pub track_sort: TrackSort,
    /// The ordered drill-down path of entity selections (issue 08), deepest
    /// entry last: what the detail column (issue 09) resolves from the
    /// current (deepest) selection. Selecting at a level truncates any
    /// deeper entries; section or browse-mode navigation resets the path.
    /// Volatile session state, never persisted.
    pub browser_path: Vec<BrowserSelection>,
    /// Whether the player bar's queue panel (design-handoff issue 13) is
    /// open over the shell. Session state, not persisted — the design pins
    /// no default past closed.
    pub queue_open: bool,
    /// Library-browser and accessibility flags, grouped to keep the session
    /// cohesive (see [`UiFlags`]).
    pub ui_flags: UiFlags,
    /// The Library Scan preferences (see [`ScanPrefs`]) the Settings Library
    /// pane drives and the scan/cover workers honor.
    pub scan_prefs: ScanPrefs,
    /// The `ReplayGain` Pass's Settings gating (see [`PassPrefs`]): which value
    /// kinds a library-wide pass writes, on demand and after every Library
    /// Scan. Force is not persisted and lives with the Settings surface.
    pub pass_prefs: PassPrefs,
    /// The Fidelity Pass's Settings gating (see [`FidelityPrefs`]): whether a
    /// completed Library Scan starts a library-wide pass automatically. Force
    /// is not persisted and lives with the Settings surface.
    pub fidelity_prefs: FidelityPrefs,
    /// The Background load preference (see [`LoadPrefs`]): the profile the
    /// Settings Library card edits, hydrated from the Application Store's
    /// scalar row and written back at frame end.
    pub load_prefs: LoadPrefs,
}

/// The `ReplayGain` Pass's Settings gating, hydrated from the Application
/// Store's scalar row at startup and written back on every change. Both
/// default off: a scan's behavior is unchanged until the listener opts in.
/// Menu commands never read this — a targeted pass always does exactly what
/// its label says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PassPrefs {
    /// Library-wide passes write each measured Track's own pair.
    pub track_values: bool,
    /// Library-wide passes write each affected Album's aggregate to its
    /// Tracks.
    pub album_values: bool,
}

/// The Fidelity Pass's Settings gating, hydrated from the Application Store's
/// scalar row at startup and written back on every change. Defaults off: a
/// scan's behavior is unchanged until the listener opts in. Force is not
/// persisted and lives with the Settings surface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FidelityPrefs {
    /// A completed Library Scan starts a library-wide Fidelity Pass.
    pub analyze_after_scan: bool,
}

/// The Background load preference (see [`LoadProfile`]): how much of the
/// machine background scans and analysis may use. Hydrated from the
/// Application Store's scalar row at startup and written back on every
/// change. Balanced is the default, and an unknown stored code reads as
/// Balanced. The profile caps scans and analysis only — playback is never
/// limited by it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoadPrefs {
    /// The chosen Background load profile.
    pub profile: LoadProfile,
}

/// The appearance choice Settings → Appearance offers: the palette family
/// and its High Contrast variant as one preference. The frontend resolves
/// each mode to its palette; `System` takes the family from the platform's
/// current color scheme, so the choice stays live rather than freezing the
/// scheme it launched under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppearanceMode {
    /// The warm-black dark family (the default).
    #[default]
    Dark,
    /// The derived light family.
    Light,
    /// Follow the OS color scheme.
    System,
    /// The High Contrast variant over the dark family.
    DarkHighContrast,
    /// The High Contrast variant over the light family.
    LightHighContrast,
}

/// UI display flags grouped out of [`LibrarySession`] so the top-level state
/// struct stays cohesive.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each persisted display preference is independent, including the appearance mode"
)]
pub struct UiFlags {
    /// Progressive disclosure flag (REQ-UI-006): when `false` the UI stays
    /// minimal and hides power features (tag editing, the Advanced-only
    /// smart lists, stop/repeat transport controls) behind an explicit,
    /// persisted toggle.
    pub advanced_mode: bool,
    /// The persisted appearance choice (REQ-UI-007): which palette family
    /// the UI paints, and whether the High Contrast variant (extreme text,
    /// strong borders, bright focus outlines) is applied over it. `System`
    /// follows the platform's color scheme.
    pub appearance: AppearanceMode,
    /// `true` = the Smart Lists sidebar section is folded to its header
    /// (persisted display preference, restored on launch).
    pub smart_lists_collapsed: bool,
    /// `true` = the custom title-bar close button quits the app instead of
    /// minimizing it to the system tray (persisted). `false` (the default)
    /// keeps the minimize-to-tray behavior.
    pub close_quits_app: bool,
    /// Accessibility flag: when `true` the UI suppresses non-essential motion
    /// (view transitions, animated reveals) in favor of instant changes,
    /// honouring the listener's system reduce-motion preference. `false`
    /// (the default) leaves motion as it is (persisted, restored on launch).
    pub reduce_motion: bool,
    /// `true` = finished background work (a Library Scan, a `ReplayGain`
    /// Pass, a playback failure) raises an OS notification in addition to
    /// the in-app status line (persisted). `true` (the default) matches the
    /// store column's default of 1, so a session that predates the first
    /// hydrate and a fresh store agree before the first read ever happens.
    pub system_notifications: bool,
    /// The left tool rail's tab order as the opaque persisted string. The
    /// frontend owns parsing, normalization and encoding; the backend only
    /// round-trips the value. Defaults to the five-tab order.
    pub left_tool_order: String,
    /// The active left tool tab's stable id. The frontend falls back to
    /// Library when the value is unknown or missing. Defaults to `library`.
    pub left_tool_active: String,
    /// Whether the active left tool tab's pane is open. Defaults open.
    pub left_tool_open: bool,
    /// The right tool rail's active tab's stable id. The frontend falls back
    /// to Properties when the value is unknown or missing. Defaults to
    /// `properties`.
    pub right_tool_active: String,
    /// Whether the right pane (Properties or Fidelity, whichever tab is
    /// active) is open. Defaults folded.
    pub properties_open: bool,
}

/// Manual because one flag breaks the all-false pattern: the store column
/// `system_notifications` defaults to 1, and a derived `Default` here would
/// make an un-hydrated session silently run notifications-off until the
/// first `Preferences::hydrate` lands.
impl Default for UiFlags {
    fn default() -> Self {
        Self {
            advanced_mode: false,
            appearance: AppearanceMode::Dark,
            smart_lists_collapsed: false,
            close_quits_app: false,
            reduce_motion: false,
            system_notifications: true,
            left_tool_order: DEFAULT_LEFT_TOOL_ORDER.to_owned(),
            left_tool_active: DEFAULT_LEFT_TOOL_ACTIVE.to_owned(),
            left_tool_open: true,
            right_tool_active: DEFAULT_RIGHT_TOOL_ACTIVE.to_owned(),
            properties_open: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Library,
    NowPlaying,
    Settings,
}

impl Default for LibrarySession {
    fn default() -> Self {
        Self {
            selected_track: None,
            view_mode: ViewMode::Library,
            search_query: String::new(),
            library_paths: LibraryPaths::default(),
            browse_mode: BrowseMode::default(),
            library_section: LibrarySection::default(),
            selected_folder: None,
            browser_sort_desc: false,
            drill_sort_desc: false,
            track_sort: TrackSort::default(),
            browser_path: Vec::new(),
            queue_open: false,
            ui_flags: UiFlags::default(),
            scan_prefs: ScanPrefs::default(),
            pass_prefs: PassPrefs::default(),
            fidelity_prefs: FidelityPrefs::default(),
            load_prefs: LoadPrefs::default(),
        }
    }
}

impl LibrarySession {
    /// Select an entity at drill-down level `level`: truncates the path to
    /// its first `level` entries (dropping any deeper ones) and appends
    /// `selection`, so the path ends at `level + 1` entries with the new
    /// selection deepest. An entity selection also clears the selected track:
    /// the two selections are mutually exclusive, so the detail panel follows
    /// whichever the user clicked last — a track row or an entity row.
    pub fn select_at(&mut self, level: usize, selection: BrowserSelection) {
        self.browser_path.truncate(level);
        self.browser_path.push(selection);
        self.selected_track = None;
    }

    /// The deepest entity in the drill-down path — the selection the detail
    /// column resolves — or `None` while the path is empty.
    pub fn current_selection(&self) -> Option<&BrowserSelection> {
        self.browser_path.last()
    }

    /// Clear the drill-down path entirely (a section or browse-mode switch
    /// starts navigation over at the root listing).
    pub fn reset_browser_path(&mut self) {
        self.browser_path.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{LoadPrefs, ScanPrefs};
    use riff_library::domain::load::LoadProfile;
    use riff_persistence::store::{AUDIO_EXTENSIONS, ScalarSettings, ScanOptions};

    /// The three Library Scan columns resolve to the same values wherever
    /// they are read: the persisted row's own default, the Library Scan's
    /// default options, and the session's `ScanPrefs` default. That agreement
    /// is what lets the composition root fall back to `ScanOptions::default()`
    /// on a settings read failure, so the guard belongs in one place rather
    /// than in each site's own test.
    ///
    /// `read_embedded_artwork` is the artwork policy's flag, not a scan knob,
    /// so the scan's two-field options legitimately carry only two of the
    /// three; the row and the session prefs must agree on all three.
    #[test]
    fn the_scan_defaults_agree_at_every_site() {
        let scalars = ScalarSettings::default();
        let from_row = ScanPrefs::from(&scalars);

        assert_eq!(
            from_row.read_embedded_artwork, scalars.read_embedded_artwork,
            "the row's artwork flag rides the mapping into the session prefs"
        );
        assert_eq!(
            from_row.skip_hidden_files, scalars.skip_hidden_files,
            "the row's hidden-files flag rides the mapping into the session prefs"
        );
        assert_eq!(
            from_row.scan_formats, scalars.scan_formats,
            "the row's format list rides the mapping into the session prefs"
        );

        assert_eq!(
            ScanPrefs::default().skip_hidden_files,
            ScanOptions::default().skip_hidden_files,
            "the session prefs and the scan options default to the same hidden-files flag"
        );
        assert_eq!(
            ScanPrefs::default().scan_formats,
            ScanOptions::default().formats,
            "the session prefs and the scan options default to the same format list"
        );

        assert_eq!(
            from_row,
            ScanPrefs::default(),
            "the row's default and the prefs' own default are the same values"
        );

        assert_eq!(
            LoadPrefs::default().profile,
            LoadProfile::from_store_code(scalars.load_profile),
            "the row's load-profile code and the session prefs' default name the same profile"
        );
        assert_eq!(
            LoadPrefs::default().profile,
            LoadProfile::Balanced,
            "the session's Background load defaults to Balanced"
        );
        assert_eq!(
            LoadPrefs::default().profile.store_code(),
            scalars.load_profile,
            "the session default round-trips to the row's own default code"
        );
    }

    /// The row → prefs mapping carries all three columns through unchanged,
    /// with distinct values per field so a mapping that swaps two of them
    /// cannot pass by coincidence.
    #[test]
    fn scan_prefs_from_the_row_carries_all_three_columns() {
        let scalars = ScalarSettings {
            skip_hidden_files: false,
            scan_formats: vec!["flac".to_string(), "mp3".to_string()],
            read_embedded_artwork: true,
            ..Default::default()
        };

        assert_eq!(
            ScanPrefs::from(&scalars),
            ScanPrefs {
                skip_hidden_files: false,
                scan_formats: vec!["flac".to_string(), "mp3".to_string()],
                read_embedded_artwork: true,
            },
            "the row's three Library Scan columns are the prefs, unchanged"
        );
    }

    /// `ScanPrefs::default()` used to spell its own copy of the audio
    /// extension list; it now derives that list from the one canonical
    /// constant, so a format added there reaches the scan's defaults too.
    /// The resolved values are what lock that: a reintroduced private copy
    /// would have to carry these same seven, in this same order.
    #[test]
    fn scan_prefs_default_resolves_the_canonical_extensions() {
        let expected: Vec<String> = AUDIO_EXTENSIONS
            .iter()
            .map(|extension| (*extension).to_string())
            .collect();

        let prefs = ScanPrefs::default();
        assert_eq!(
            prefs.scan_formats, expected,
            "the scan defaults derive from the one canonical list"
        );
        assert!(
            prefs.skip_hidden_files,
            "the scan default keeps skipping hidden entries"
        );
        assert!(
            prefs.read_embedded_artwork,
            "the scan default keeps reading embedded artwork"
        );
    }
}
