//! The Preferences module: owns the Settings round-trip.
//!
//! A preference change is durable by construction, never by call-site
//! discipline: [`Preferences::hydrate`] loads the Application Store's
//! Settings into the two sessions once at launch and seeds the
//! last-committed snapshot, and [`Preferences::commit_if_changed`] runs at
//! frame end and saves exactly when the sessions have drifted from that
//! snapshot. There is no per-handler persist call to forget — a handler only
//! mutates a session, and the next frame-end commit lands it in the store.
//!
//! Hydration is the Composition Root's work, not a frame's: the App Runtime
//! calls it while it is still composing, so the restored Library Paths are
//! being watched before the frontend exists and the engine starts at the
//! restored volume before a window opens. The handle this returns rides on
//! the runtime; the frontend only diff-commits.
//!
//! Scalars only: Library Paths and Watch States are structural preferences
//! with their own single mutation sites (`save_library_path_records` /
//! `save_watch_states`), not part of the scalar diff.
//!
//! The Background load profile is the one scalar with a live consequence
//! beyond the store: after a successful save, a changed profile is published
//! to the attached load coordinator so the shared budget follows it
//! immediately. A failed save publishes nothing and leaves the previous live
//! profile in place until a later frame commits the change.
//!
//! The enum↔store-code maps (`RepeatMode` ↔ 0/1/2, the appearance mode ↔
//! 0–4, the scan-pref fields) live here beside their [`ScalarSettings`]
//! semantics, so this module is the only place that knows both the session
//! shapes and the persisted row.

use std::sync::{Arc, Mutex};

use riff_persistence::store::ScalarSettings;
use riff_playback::app::state::{PlaybackSession, ReplayGainMode};
use riff_playback::app::transport::Transport;

use crate::app::MutexExt;
use crate::app::state::{
    AppearanceMode, FidelityPrefs, LibrarySession, LoadPrefs, PassPrefs, ScanPrefs,
};
use crate::app::store::{Settings, SettingsStore};
use crate::domain::RepeatMode;
use riff_load_balancer::app::load_coordinator::LoadCoordinator;
use riff_load_balancer::domain::load::LoadProfile;

/// The window's frame as the frontend reports it, riding the scalar row's
/// window columns: the normal-mode position and size in screen points, and
/// whether the window was maximized. `None` fields mean "not known yet" —
/// a fresh store's row, before the frontend has saved a placement — so
/// launch falls back to the frontend's own default size.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WindowGeometry {
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub maximized: bool,
}

impl WindowGeometry {
    /// The geometry a loaded scalar row carries.
    #[must_use]
    pub fn from_scalars(scalars: &ScalarSettings) -> Self {
        Self {
            x: scalars.window_x,
            y: scalars.window_y,
            width: scalars.window_width,
            height: scalars.window_height,
            maximized: scalars.window_maximized,
        }
    }
}

/// The stored side of the scalar Settings round-trip: hydrate once at
/// launch, diff-commit at frame end.
#[derive(Default)]
pub struct Preferences {
    last_committed: ScalarSettings,
    /// The window geometry the row carries: hydrated from the store at
    /// launch, updated by the frontend while it runs, and written back by
    /// every diff-commit — the sessions know nothing of the window, so this
    /// handle is the one place the row's geometry columns come from.
    window: WindowGeometry,
    /// The live load coordinator the Background load profile is published to
    /// after a successful scalar save. Attached by the Composition Root; a
    /// handle that was never attached simply skips publishing.
    load_coordinator: Option<LoadCoordinator>,
}

impl Preferences {
    /// Launch: hydrate both sessions from the Application Store and seed
    /// `last_committed` so the first diff-commit is a no-op.
    ///
    /// The transport receives one `SetVolume` command built from the
    /// restored (effective) volume, so the engine starts at the persisted
    /// level even before the user touches anything.
    ///
    /// The live watcher now sits behind the library session, so the Library
    /// Path half takes exactly one lock: the same library guard that holds the
    /// Watch States also drives the watch operations. The old
    /// library-then-watcher ordering hazard is gone by construction. The two
    /// session locks are taken in sequence — playback, then library — never
    /// both at once.
    pub fn hydrate(
        playback: &Arc<Mutex<PlaybackSession>>,
        library: &Arc<Mutex<LibrarySession>>,
        store: &dyn SettingsStore,
        transport: &dyn Transport,
    ) -> Self {
        let settings = match store.load_settings() {
            Ok(settings) => settings,
            Err(e) => {
                tracing::warn!("Failed to load settings from the store: {e}");
                Settings::default()
            }
        };

        // Two session locks in sequence (contract: never both at once).
        // Playback first so the volume path lands with `replaygain_enabled`
        // already set; its snapshot is cloned while the guard is held so the
        // builder below never re-locks playback. Library second holds the
        // whole Library Path restore, the UI flags, and that snapshot build
        // under ONE guard.
        let playback_snapshot = {
            let mut session = playback.lock_or_recover();
            if let Some(vol) = settings.scalars.volume {
                session.current_volume = vol;
            }
            session.replaygain_enabled = settings.scalars.replaygain_enabled;
            session.replaygain_mode =
                replaygain_mode_from_store_code(settings.scalars.replaygain_mode);
            // Restore the player-bar toggles so shuffle/repeat survive restarts.
            session.queue.shuffle = settings.scalars.shuffle;
            session.queue.repeat = repeat_mode_from_store_code(settings.scalars.repeat_mode);
            // Route through the transport so a SetVolume command goes out as
            // the runtime is composed and the engine starts at the restored
            // effective (mute-aware) volume.
            let restored = settings.scalars.volume.unwrap_or(session.current_volume);
            transport.set_volume(&mut session, restored);
            session.clone()
        };
        let window = WindowGeometry::from_scalars(&settings.scalars);
        let last_committed = {
            let mut session = library.lock_or_recover();
            // The restore edge of the Library Path fact-set: the recorded
            // Watch States are acted on through the pair the Composition Root
            // already installed, so the watchers a user enabled are running
            // with the runtime rather than after the first frame.
            session.library_paths.hydrate(&settings);

            session.ui_flags.advanced_mode = settings.scalars.advanced_mode;
            session.ui_flags.appearance =
                appearance_mode_from_store_code(settings.scalars.appearance);
            session.ui_flags.smart_lists_collapsed = settings.scalars.smart_lists_collapsed;
            session.ui_flags.close_quits_app = settings.scalars.close_quits_app;
            session.ui_flags.reduce_motion = settings.scalars.reduce_motion;
            session.ui_flags.system_notifications = settings.scalars.system_notifications;
            session
                .ui_flags
                .left_tool_order
                .clone_from(&settings.scalars.left_tool_order);
            session
                .ui_flags
                .left_tool_active
                .clone_from(&settings.scalars.left_tool_active);
            session.ui_flags.left_tool_open = settings.scalars.left_tool_open;
            session
                .ui_flags
                .right_tool_active
                .clone_from(&settings.scalars.right_tool_active);
            session.ui_flags.properties_open = settings.scalars.properties_open;
            session
                .ui_flags
                .language
                .clone_from(&settings.scalars.language);
            session.scan_prefs = ScanPrefs::from(&settings.scalars);
            session.pass_prefs = PassPrefs {
                track_values: settings.scalars.replaygain_pass_track,
                album_values: settings.scalars.replaygain_pass_album,
            };
            session.fidelity_prefs = FidelityPrefs {
                analyze_after_scan: settings.scalars.fidelity_pass_after_scan,
                deep_verify: settings.scalars.fidelity_deep_verify,
            };
            // An unknown stored code reads as Balanced, the default — a
            // hand-edited store can never put background work in a profile
            // the policy has no ceiling for.
            session.load_prefs = LoadPrefs {
                profile: LoadProfile::from_store_code(settings.scalars.load_profile),
            };
            // Seed the snapshot from the freshly hydrated sessions so the
            // first frame-end commit is a no-op.
            scalar_settings(&playback_snapshot, &session, window)
        };
        Self {
            last_committed,
            window,
            load_coordinator: None,
        }
    }

    /// The window geometry the row currently carries: what the frontend
    /// restores at launch (this is the hydrated row's), or its last-known
    /// frame while running.
    #[must_use]
    pub fn window_geometry(&self) -> WindowGeometry {
        self.window
    }

    /// The frontend's last-known window frame. Not saved directly: the next
    /// frame-end diff-commit sees the row's geometry columns differ and
    /// lands it, exactly like a session mutation.
    pub fn set_window_geometry(&mut self, geometry: WindowGeometry) {
        self.window = geometry;
    }

    /// Attach the live load coordinator the Background load profile is
    /// published to.
    ///
    /// The Composition Root seeds the shared budget and coordinator from the
    /// persisted profile before workers start, then attaches the coordinator
    /// once hydration has landed the same profile in the session. From then
    /// on [`Self::commit_if_changed`] publishes a changed profile to it only
    /// after the scalar row saves.
    pub fn attach_load_coordinator(&mut self, coordinator: LoadCoordinator) {
        self.load_coordinator = Some(coordinator);
    }

    /// Frame end: build the scalar row from the two sessions via the one
    /// canonical builder and save it only when it differs from the
    /// last-committed snapshot. A failed save warns and leaves the snapshot
    /// untouched, so the change stays pending and retries on a later frame.
    ///
    /// After a successful save, a changed Background load profile is
    /// published to the attached load coordinator so the live budget follows
    /// the persisted row immediately. A failed save publishes nothing: the
    /// previous live profile stands until a later frame commits the change.
    pub fn commit_if_changed(
        &mut self,
        playback: &PlaybackSession,
        library: &LibrarySession,
        store: &mut dyn SettingsStore,
    ) {
        let scalars = scalar_settings(playback, library, self.window);
        if scalars == self.last_committed {
            return;
        }
        if let Err(e) = store.save_scalars(&scalars) {
            tracing::warn!("Failed to save settings: {e}");
            return;
        }
        if scalars.load_profile != self.last_committed.load_profile
            && let Some(coordinator) = &self.load_coordinator
        {
            coordinator.set_profile(LoadProfile::from_store_code(scalars.load_profile));
        }
        self.last_committed = scalars;
    }
}

/// The one canonical builder: the current sessions projected onto the
/// persisted scalar row. Both the hydrate snapshot and every diff-commit go
/// through it, so the two directions of the round-trip can never drift. The
/// window geometry is not a session fact — it rides the row through the
/// handle's own [`Preferences::window`] slot, updated by the frontend.
fn scalar_settings(
    playback: &PlaybackSession,
    library: &LibrarySession,
    window: WindowGeometry,
) -> ScalarSettings {
    ScalarSettings {
        volume: Some(playback.current_volume),
        advanced_mode: library.ui_flags.advanced_mode,
        appearance: appearance_mode_to_store_code(library.ui_flags.appearance),
        smart_lists_collapsed: library.ui_flags.smart_lists_collapsed,
        replaygain_enabled: playback.replaygain_enabled,
        replaygain_mode: replaygain_mode_to_store_code(playback.replaygain_mode),
        shuffle: playback.queue.shuffle,
        repeat_mode: repeat_mode_to_store_code(playback.queue.repeat),
        // The Library Scan columns read back off the session prefs: the
        // reverse of the hydrate mapping above. They stay spelled here
        // because this is the ONE canonical write for the whole row — a
        // `From` that filled the other eleven columns with their defaults
        // would let a future column be added to the row and saved unset,
        // which is the drift this builder exists to make impossible.
        skip_hidden_files: library.scan_prefs.skip_hidden_files,
        scan_formats: library.scan_prefs.scan_formats.clone(),
        read_embedded_artwork: library.scan_prefs.read_embedded_artwork,
        close_quits_app: library.ui_flags.close_quits_app,
        reduce_motion: library.ui_flags.reduce_motion,
        system_notifications: library.ui_flags.system_notifications,
        left_tool_order: library.ui_flags.left_tool_order.clone(),
        left_tool_active: library.ui_flags.left_tool_active.clone(),
        left_tool_open: library.ui_flags.left_tool_open,
        properties_open: library.ui_flags.properties_open,
        right_tool_active: library.ui_flags.right_tool_active.clone(),
        replaygain_pass_track: library.pass_prefs.track_values,
        replaygain_pass_album: library.pass_prefs.album_values,
        fidelity_pass_after_scan: library.fidelity_prefs.analyze_after_scan,
        fidelity_deep_verify: library.fidelity_prefs.deep_verify,
        load_profile: library.load_prefs.profile.store_code(),
        window_x: window.x,
        window_y: window.y,
        window_width: window.width,
        window_height: window.height,
        window_maximized: window.maximized,
        language: library.ui_flags.language.clone(),
    }
}

/// `AppearanceMode` → persisted scalar code: 0 = Dark, 1 = Light,
/// 2 = System, 3 = Dark High Contrast, 4 = Light High Contrast.
fn appearance_mode_to_store_code(mode: AppearanceMode) -> i64 {
    match mode {
        AppearanceMode::Dark => 0,
        AppearanceMode::Light => 1,
        AppearanceMode::System => 2,
        AppearanceMode::DarkHighContrast => 3,
        AppearanceMode::LightHighContrast => 4,
    }
}

/// Persisted scalar code → `AppearanceMode`; an unknown value falls back to
/// the Dark default, so a hand-edited store can never put the UI in an
/// appearance the frontend has no palette for.
fn appearance_mode_from_store_code(code: i64) -> AppearanceMode {
    match code {
        1 => AppearanceMode::Light,
        2 => AppearanceMode::System,
        3 => AppearanceMode::DarkHighContrast,
        4 => AppearanceMode::LightHighContrast,
        _ => AppearanceMode::Dark,
    }
}

/// `RepeatMode` → persisted scalar code: 0 = off, 1 = all, 2 = one.
fn repeat_mode_to_store_code(repeat: RepeatMode) -> i64 {
    match repeat {
        RepeatMode::None => 0,
        RepeatMode::All => 1,
        RepeatMode::One => 2,
    }
}

/// Persisted scalar code → `RepeatMode`; unknown values fall back to off so
/// a hand-edited store can never break the session.
fn repeat_mode_from_store_code(code: i64) -> RepeatMode {
    match code {
        1 => RepeatMode::All,
        2 => RepeatMode::One,
        _ => RepeatMode::None,
    }
}

/// `ReplayGainMode` → persisted scalar code: 0 = Track, 1 = Album.
fn replaygain_mode_to_store_code(mode: ReplayGainMode) -> i64 {
    match mode {
        ReplayGainMode::Track => 0,
        ReplayGainMode::Album => 1,
    }
}

/// Persisted scalar code → `ReplayGainMode`; anything but the Album code reads
/// as Track, the default the feature ships with, so a hand-edited store can
/// never put playback in a state the Mode has no name for.
fn replaygain_mode_from_store_code(code: i64) -> ReplayGainMode {
    match code {
        1 => ReplayGainMode::Album,
        _ => ReplayGainMode::Track,
    }
}
