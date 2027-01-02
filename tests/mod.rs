//! riff Music Player - Test Suite
//!
//! This is the single integration-test crate root (declared in `Cargo.toml`
//! via `[[test]] path = "tests/mod.rs"` with `autotests = false`). It wires the
//! individual test modules together and re-exports the library so the test
//! bodies can refer to types by their short names (via `use super::*`).
//!
//! # Test Organization
//!
//! - `domain_tests.rs`: Tests for domain objects like Track, `TrackId`, `PlaybackState`, etc.
//! - `app_tests.rs`: Tests for application logic like `PlaybackSession` /
//!   `LibrarySession`, the Session Projections, and scan-side Track construction.
//! - `integration_tests.rs`: End-to-end integration tests that test multiple components together.
//!
//! # Running Tests
//!
//! ```bash
//! cargo test                # Run all tests
//! cargo test domain_tests   # Run specific test module
//! cargo test -- --nocapture  # Run tests with output
//! ```

pub mod app_tests;
pub mod availability_tests;
pub mod cli_tests;
pub mod domain_tests;
pub mod duplicates_tests;
pub mod fidelity_store_tests;
pub mod fingerprint_clear_tests;
pub mod i18n_locale_tests;
pub mod integration_tests;
pub mod nsh_bridge_tests;
pub mod nsh_cover_tile_tests;
pub mod nsh_duplicate_tests;
pub mod nsh_fidelity_entry_points_tests;
pub mod nsh_fidelity_pane_tests;
pub mod nsh_fidelity_properties_tests;
pub mod nsh_flagged_tests;
pub mod nsh_flow_tests;
pub mod nsh_layout_tests;
pub mod nsh_perf_fixture;
pub mod nsh_ring_tests;
pub mod nsh_shell_tests;
pub mod nsh_sort_header_tests;
pub mod nsh_track_row_tests;
pub mod relocation_confirmation_tests;
pub mod repo_invariant_tests;
pub mod scan_gating_tests;
pub mod settings_library_path_tests;
pub mod shared_budget_tests;

// --- Library re-exports ---------------------------------------------------
//
// Bring the library modules into the test crate root so qualified paths such as
// `crate::domain::TrackMetadata`, `crate::app::state::PlaybackSession` and
// `crate::app::scan_service::ScanService` resolve from inside the test modules.
pub use riff_backend::app;
pub use riff_backend::domain;
pub use riff_infra;

// Prelude of bare names used inside the test bodies through `use super::*`.
// Kept explicit (rather than glob re-exports) to avoid name collisions.
pub use riff_backend::app::MutexExt;
pub use riff_backend::app::gapless::{
    GaplessConditions, duration_from_frames, elapsed_from_samples, frames_from_duration,
    is_gapless_eligible, pre_buffer_cap, samples_from_duration,
};
pub use riff_backend::app::state::{
    LibrarySession, LibraryStatus, PlaybackQueue, PlaybackSession, ReplayGainMode, WatchState,
    replaygain_factor,
};
pub use riff_backend::app::store::SortDirection;
pub use riff_backend::app::transport::clamp_seek;
pub use riff_backend::domain::{
    Album, Artist, PlaybackCommand, PlaybackPosition, PlaybackState, PlaybackUpdate, Playlist,
    PlaylistId, RepeatMode, SmartPlaylistKind, Track, TrackId, TrackMetadata,
};
pub use riff_infra::audio::{CpalAudioOutput, SymphoniaDecoder};
pub use riff_infra::filesystem::{AudioFileScanner, FilesystemWatcher};
pub use riff_infra::media::metadata_reader::parse_replaygain_gain;
pub use riff_infra::media::{ImageCoverLoader, LoftyMetadataReader, LoftyMetadataWriter};
pub use riff_persistence::store::{
    CustomSmartPlaylist, RuleTree, ScanOptions, SmartPlaylistTree, UnreadableRule,
};

// Names the shared probe helpers in this root use.
use nsh_base::button;
use nsh_core::prelude::*;
use nsh_core::{MountItem, NodeId};
use nsh_testing::Headless;
use riff_backend::app::store::TrackFidelity;
use riff_gui_bridge::state::UiState;
use riff_gui_theme::Palette;
use std::collections::HashMap;

// Standard-library names referenced unqualified in some suites.
pub use std::path::PathBuf;
pub use std::sync::atomic::AtomicBool;
pub use std::sync::{Arc, Mutex};

/// Subscribe a fresh [`BackendEvents`](riff_backend::app::events::BackendEvents)
/// inbox to the store-change and playback-notice channels in one lock
/// acquisition, returning both senders.
///
/// The runtime built afterwards drains what the senders push onto these two
/// channels. Callers bind the senders to the names they use and underscore the
/// unused ones, keeping the subscription ahead of the runtime's construction.
#[must_use]
pub fn subscribe_backend_events(
    backend_events: &Arc<Mutex<riff_backend::app::events::BackendEvents>>,
) -> (
    crossbeam_channel::Sender<riff_backend::app::store::StoreChanged>,
    crossbeam_channel::Sender<riff_backend::domain::messages::DetailMessage>,
) {
    let (change_tx, change_rx) = crossbeam_channel::unbounded();
    let (notice_tx, notice_rx) = crossbeam_channel::unbounded();
    let mut events = backend_events.lock_or_recover();
    events.subscribe_to_backend_changes(change_rx);
    events.subscribe_playback_notices(notice_rx);
    (change_tx, notice_tx)
}

/// An `Arc<AtomicBool>` stop flag no test ever sets.
///
/// The service workers take their stop flag as a constructor argument, and
/// every test that builds a worker by hand ends it the way the code did
/// before the runtime gained a lifecycle: by dropping the front-end handle.
/// Those tests therefore need a flag that stays false for the whole test.
/// Tests that do exercise shutdown take their flags from the
/// `RuntimeLifecycle` the Composition Root returns instead of from here.
#[must_use]
pub fn inert_stop_flag() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

/// A probe app's windowed root with the app's compiled translations attached,
/// so `t!` renders the dictionary's text rather than `<locale>.<key>`. Every
/// test root that mounts translated views goes through here.
pub fn windowed_root<C: Component>() -> nsh_core::element::Root
where
    C::Props: Default,
{
    nsh_testing::windowed_root::<C>().translations(riff_gui_model::i18n::translations())
}

/// A probe button that shows its `test_id` as its label and runs `on_press`.
pub fn probe_button(id: &'static str, on_press: impl Fn() + 'static) -> impl IntoElement {
    button().test_id(id).on_press(on_press).child(text(id))
}

/// A probe button that seeds `build(&id)` into `store` and bumps the revision.
pub fn seed_button(
    state: UiState,
    store: riff_persistence::test_support::StubFidelityStore,
    test_id: &'static str,
    id: TrackId,
    build: impl Fn(&str) -> TrackFidelity + 'static,
) -> impl IntoElement {
    probe_button(test_id, move || {
        store.store(build(&id.0));
        state.fidelity_revision.set(store.revision());
    })
}

/// Open the Properties pane through its right-rail tab when it is folded.
pub fn open_properties(app: &mut Headless) {
    if !app.screen().matches("id:inspector").unwrap_or(false) {
        app.press("id:rail-tab-properties").unwrap();
        app.wait_for("id:inspector").unwrap();
    }
}

/// Wait for the text view `selector` names to hold `expected`. Selectors do
/// not match a view against itself after `>>`, so a text view's own copy is
/// read from its laid-out node rather than searched inside itself.
pub fn wait_text(app: &mut Headless, selector: &str, expected: &str) {
    let selector_owned = selector.to_owned();
    let expected_owned = expected.to_owned();
    let what = format!("{selector} to read {expected:?}");
    app.wait_until(&what, std::time::Duration::from_secs(5), move |screen| {
        id_text(screen, &selector_owned).as_deref() == Some(expected_owned.as_str())
    })
    .unwrap_or_else(|error| panic!("{error}"));
}

/// Wait for any on-screen text view to contain `expected`.
pub fn wait_screen_text(app: &mut Headless, expected: &str) {
    let wanted = expected.to_owned();
    let what = format!("screen text contains {wanted:?}");
    app.wait_until(&what, std::time::Duration::from_secs(5), move |screen| {
        screen.texts().iter().any(|text| text.contains(&wanted))
    })
    .unwrap_or_else(|error| panic!("{error}"));
}

/// The text of the view a selector names, read from its laid-out node.
pub fn id_text(screen: &nsh_testing::Screen, selector: &str) -> Option<String> {
    let id = screen.id(selector).ok()?;
    screen
        .layout_nodes()
        .into_iter()
        .find(|node| node.id == id)
        .and_then(|node| node.text)
        .map(|text| text.text.text.clone())
}

/// The text of the view a selector names, or an empty string when absent.
pub fn text_of(app: &Headless, selector: &str) -> String {
    id_text(app.screen(), selector).unwrap_or_default()
}

pub fn read_log(app: &mut Headless, button_id: &str, expected: &str) {
    if app
        .screen()
        .matches(&format!("text:{expected}"))
        .unwrap_or(false)
    {
        return;
    }
    app.press(button_id).unwrap();
    if app.wait_for(&format!("text:{expected}")).is_err() {
        panic!(
            "expected probe log {expected:?}, actual {:?}",
            text_of(app, "id:probe-log")
        );
    }
}

/// The mount's borders, by node: the four colours as `0xRRGGBBAA` and the
/// four widths in points.
#[derive(Clone, Copy, Default)]
pub struct ObservedBorders {
    colors: [u32; 4],
    widths: [f32; 4],
}

pub type BorderMap = Arc<Mutex<HashMap<NodeId, ObservedBorders>>>;

/// The palette's focus ring, packed exactly as the mount reports borders.
pub fn ring_color(palette: Palette) -> u32 {
    nsh_core::Color::from(palette.focus_ring).0
}

pub fn top_border(borders: &BorderMap, id: NodeId) -> u32 {
    borders
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&id)
        .map_or(0, |borders| borders.colors[0])
}

pub fn top_border_width(borders: &BorderMap, id: NodeId) -> f32 {
    borders
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&id)
        .map_or(0.0, |borders| borders.widths[0])
}

/// A fresh probe app with the mount-batch border observer attached.
pub fn border_observer(app: &mut Headless) -> BorderMap {
    let borders = BorderMap::default();
    let sink = Arc::clone(&borders);
    app.observe(move |_step, batch| {
        let mut map = sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for item in &batch.items {
            if let MountItem::ViewStyle { id, style } = item {
                map.insert(
                    *id,
                    ObservedBorders {
                        colors: style.borders.colors.map(|color| color.0),
                        widths: style.borders.widths.to_array().map(|width| width.0),
                    },
                );
            }
        }
    });
    borders
}

/// The laid-out box of a node as `(left, top, right, bottom)`.
pub fn bounds_of(app: &Headless, id: NodeId) -> (f32, f32, f32, f32) {
    let node = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.id == id)
        .expect("the target lays out");
    let origin = node.bounds.origin;
    (
        origin.x.0,
        origin.y.0,
        origin.x.0 + node.bounds.size.width.0,
        origin.y.0 + node.bounds.size.height.0,
    )
}

/// The two halves every [`riff_library::app::traits::CoverLoader`] fake shares.
///
/// They delegate to `riff-infra`'s real decode and encode rather than inventing
/// their own, because the whole point of the split is that the cached route and
/// the source route run one implementation: a fake that stubbed `decode_thumbnail`
/// would let the suite pass while the two routes drifted apart in production. The
/// root suite depends on `riff-infra`, so it can hold the real thing.
#[allow(clippy::missing_errors_doc)]
pub fn fake_decode_thumbnail(
    bytes: &[u8],
    size: riff_library::app::traits::RequestedSize,
) -> Result<riff_library::app::traits::DecodedCover, riff_library::app::errors::LibraryError> {
    riff_infra::media::cover_loader::decode_thumbnail(bytes, size)
}

/// The encode half, for a fake's write path. See [`fake_decode_thumbnail`].
#[allow(clippy::missing_errors_doc)]
pub fn fake_encode_thumbnail(
    cover: &riff_library::app::traits::DecodedCover,
) -> Result<riff_persistence::thumbnail::EncodedThumbnail, riff_library::app::errors::LibraryError>
{
    riff_infra::media::cover_loader::encode_thumbnail(cover)
}

// --- Library-Path fixture builders ----------------------------------------

use riff_backend::app::library_paths::LibraryPaths;
use riff_backend::app::scan_service::ScanService;
use riff_backend::app::store::Settings;
use riff_backend::app::traits::{
    LibraryPathKind, ObservedVolume, VolumeIdentity, VolumeIdentitySource, VolumeKind,
    VolumeObserver, VolumeSnapshot,
};
use riff_library::test_support::FakeVolumeObserver;
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::store::LibraryPathRecord;

/// A Library Path record with the given id, label, kind, mount, and identity.
pub(crate) fn base_record(
    id: &str,
    label: &str,
    kind: LibraryPathKind,
    mount_path: &std::path::Path,
    identity_source: VolumeIdentitySource,
    identity_value: Option<&str>,
) -> LibraryPathRecord {
    LibraryPathRecord {
        id: id.to_string(),
        label: label.to_string(),
        last_mount_path: mount_path.to_path_buf(),
        path_in_volume: String::new(),
        kind,
        identity_source,
        identity_value: identity_value.map(str::to_owned),
        path_policy: PathIdentityPolicy::DEFAULT,
        last_seen: None,
        forgotten: false,
        marker_opt_in: false,
        label_confirmed: false,
    }
}

/// A Local Library Path record.
pub(crate) fn local_record(
    id: &str,
    label: &str,
    mount_path: &std::path::Path,
) -> LibraryPathRecord {
    base_record(
        id,
        label,
        LibraryPathKind::Local,
        mount_path,
        VolumeIdentitySource::LocalPath,
        None,
    )
}

/// A Removable Library Path record identified by a stable volume id.
pub(crate) fn removable_record(
    id: &str,
    label: &str,
    mount_path: &std::path::Path,
    identity: &str,
) -> LibraryPathRecord {
    base_record(
        id,
        label,
        LibraryPathKind::Removable,
        mount_path,
        VolumeIdentitySource::StableVolumeId,
        Some(identity),
    )
}

/// A Network Library Path record.
pub(crate) fn network_record(
    id: &str,
    label: &str,
    mount_path: &std::path::Path,
    identity: Option<&str>,
) -> LibraryPathRecord {
    base_record(
        id,
        label,
        LibraryPathKind::Network,
        mount_path,
        VolumeIdentitySource::NetworkIdentity,
        identity,
    )
}

/// An observed volume with an optional label.
pub(crate) fn volume(
    mount_path: &std::path::Path,
    kind: VolumeKind,
    identity_source: VolumeIdentitySource,
    identity: &str,
    label: Option<&str>,
) -> ObservedVolume {
    let observed = ObservedVolume::new(
        mount_path.to_path_buf(),
        kind,
        VolumeIdentity::new(identity_source, identity),
        PathIdentityPolicy::DEFAULT,
    );
    match label {
        Some(label) => observed.with_label(label),
        None => observed,
    }
}

/// An observed Local volume at `mount_path`.
pub(crate) fn local_volume(mount_path: &std::path::Path) -> ObservedVolume {
    let identity = mount_path.to_string_lossy().into_owned();
    volume(
        mount_path,
        VolumeKind::Local,
        VolumeIdentitySource::LocalPath,
        &identity,
        None,
    )
}

/// An observed Removable volume.
pub(crate) fn removable_volume(
    mount_path: &std::path::Path,
    identity: &str,
    label: &str,
) -> ObservedVolume {
    volume(
        mount_path,
        VolumeKind::Removable,
        VolumeIdentitySource::StableVolumeId,
        identity,
        Some(label),
    )
}

/// An observed Network volume.
pub(crate) fn network_volume(mount_path: &std::path::Path, identity: &str) -> ObservedVolume {
    volume(
        mount_path,
        VolumeKind::Network,
        VolumeIdentitySource::NetworkIdentity,
        identity,
        None,
    )
}

/// A volume snapshot over `volumes`.
pub(crate) fn snapshot(volumes: Vec<ObservedVolume>) -> VolumeSnapshot {
    VolumeSnapshot { volumes }
}

/// A canonical mount path under `/mnt`.
pub(crate) fn mount(name: &str) -> PathBuf {
    std::path::Path::new("/mnt").join(name)
}

/// Settings hydrating `records` and `watches`.
pub(crate) fn settings(
    records: Vec<LibraryPathRecord>,
    watches: &[(&std::path::Path, WatchState)],
) -> Settings {
    Settings {
        library_path_records: records,
        library_paths: Vec::new(),
        watch_states: watches
            .iter()
            .map(|(path, state)| (path.to_path_buf(), state.clone()))
            .collect(),
        ..Default::default()
    }
}

/// A [`LibraryPaths`] wired to the recording watch adapter and a scan front
/// end whose active set is observable without spawning a worker thread.
pub(crate) fn watcher_paths() -> (LibraryPaths, mocks::MockFilesystemWatch, ScanService) {
    let (scans, worker) = ScanService::new(
        Box::new(mocks::MockMetadataReader::default()),
        Box::new(mocks::MockLibraryQueryStore::default()),
        Box::new(mocks::MockLibraryMutationStore::new()),
        Arc::new(riff_library::test_support::AlwaysAvailable),
        riff_load_balancer::app::cancel_token::CancelToken::new(),
        riff_load_balancer::app::work_budget::WorkBudget::default(),
        inert_stop_flag(),
        move |_path, _cancel, _budget| Vec::new(),
    );
    // Keep the worker's request receiver alive without running the worker: the
    // front end clears its per-root reservation when the request channel
    // closes, and these tests only observe that a watcher event reserved the
    // root. A test that needs the scan to settle drives a real worker instead.
    std::mem::forget(worker);
    let watch = mocks::MockFilesystemWatch::default();
    let mut paths = LibraryPaths::default();
    paths.install_watcher(Some(Box::new(watch.clone())), scans.clone());
    (paths, watch, scans)
}

/// Apply the observer's snapshot to `paths` against a throwaway settings mock.
pub(crate) fn apply_observer(paths: &mut LibraryPaths, observer: &FakeVolumeObserver) {
    let mut settings = mocks::MockSettingsStore::default();
    paths.apply_volume_snapshot(&observer.snapshot(), &mut settings);
}

/// A scanned Track fixture with fixed metadata, duration, format, and stamp.
pub(crate) fn track(path: &str, title: &str) -> Track {
    Track::fresh_scan(
        TrackId(path.to_string()),
        PathBuf::from(path),
        TrackMetadata {
            title: Some(title.to_string()),
            artist: Some("Fixture Artist".to_string()),
            album: Some("Fixture Album".to_string()),
            album_artist: Some("Fixture Artist".to_string()),
            ..TrackMetadata::default()
        },
        Some(std::time::Duration::from_secs(180)),
        Some(44_100),
        Some(2),
        Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000)),
    )
}

// Test utilities that can be used across test modules
pub mod test_utils {
    use crate::domain::{TrackId, TrackMetadata};
    use std::path::PathBuf;

    /// Approximate equality for `f32` values. Tests compare audio parameters
    /// (volume, sample values) with this instead of exact `==` so assertions
    /// stay robust to float representation (`clippy::float_cmp`).
    #[must_use]
    pub fn float_close(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-6
    }

    /// Create a test track with the given ID and file path
    pub fn create_test_track(id: &str, file_path: &str) -> crate::domain::Track {
        crate::domain::Track::fresh_scan(
            TrackId(id.to_string()),
            PathBuf::from(file_path),
            TrackMetadata::default(),
            None,
            None,
            None,
            None,
        )
    }

    /// Create a test track with custom metadata
    pub fn create_test_track_with_metadata(
        id: &str,
        file_path: &str,
        artist: &str,
        title: &str,
        album: &str,
    ) -> crate::domain::Track {
        crate::domain::Track::fresh_scan(
            TrackId(id.to_string()),
            PathBuf::from(file_path),
            TrackMetadata {
                artist: Some(artist.to_string()),
                title: Some(title.to_string()),
                album: Some(album.to_string()),
                ..Default::default()
            },
            None,
            None,
            None,
            None,
        )
    }
}

/// Shared fakes for exercising the port boundaries without real audio
/// hardware or files on disk. Each fake implements the ONE port trait the
/// production code consumes — the playback capability's audio ports and the
/// library capability's media ports — so a test's substitute and the real
/// adapter answer to the same interface.
///
/// The audio fakes record through an `Arc<Mutex<..>>` they hand out clones
/// of: the engine takes ownership of one clone and the test keeps another, so
/// the counters stay readable while and after it runs.
pub mod mocks {
    use riff_backend::app::cover_service::{ClearCacheOutcome, Covers};
    use riff_backend::app::library_paths::{
        RelocationDraft, RelocationError, relocation_preview_job,
    };
    use riff_backend::app::relocation_service::{
        RelocationOutcome, RelocationPreviewRequest, Relocations,
    };
    use riff_backend::app::state::{LibrarySession, PlaybackSession};
    use riff_backend::app::store::{
        CustomSmartPlaylist, LibraryMutationStore, LibraryQueryStore, PlaylistStore,
        RelocationPlan, RelocationPreview, RelocationPreviewStore, RelocationRequest,
        RelocationResult, Settings, SettingsStore, SmartPlaylistTree, SortDirection,
        StoreGeneration, TagEditCommit,
    };
    use riff_backend::app::tag_edit_service::{TagEditOutcome, TagEditRequest, TagEdits};
    use riff_backend::app::traits::{
        CoverLoader, DecodedCover, MetadataReader, MetadataWriter, ReplayGainTags, RequestedSize,
        TagEdit,
    };
    use riff_backend::app::transport::clamp_seek;
    use riff_backend::domain::{
        Album, Artist, CoverSource, GenreCount, Playlist, PlaylistId, RepeatMode,
        SmartPlaylistKind, Track, TrackId, TrackMetadata,
    };
    use riff_library::app::errors::LibraryError;
    use riff_persistence::errors::StoreError;
    use riff_playback::app::errors::PlaybackError;
    use riff_playback::infra::ports::{AudioDecoder, AudioFormatInfo, AudioOutput};
    use std::collections::{HashSet, VecDeque};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// Scripted [`AudioDecoder`]: `init` returns the configured format,
    /// `next_frames` drains a queue of sample batches and then reports EOF,
    /// and every `seek` is recorded and resets the stream to the start of the
    /// script. Cloning hands out another handle to the same recording state.
    #[derive(Clone)]
    pub struct MockAudioDecoder {
        /// The path this decoder instance last opened, as the engine sees it.
        source: PathBuf,
        state: Arc<Mutex<DecoderState>>,
    }

    struct DecoderState {
        format: AudioFormatInfo,
        duration: Option<Duration>,
        /// Full sample script; `queue` is refilled from this on `init` and
        /// reset on `seek`.
        scripted: Vec<Vec<f32>>,
        queue: Vec<Vec<f32>>,
        seeks: Vec<Duration>,
        opened: Vec<PathBuf>,
    }

    impl MockAudioDecoder {
        pub fn new(format: AudioFormatInfo) -> Self {
            Self {
                source: PathBuf::new(),
                state: Arc::new(Mutex::new(DecoderState {
                    format,
                    duration: None,
                    scripted: Vec::new(),
                    queue: Vec::new(),
                    seeks: Vec::new(),
                    opened: Vec::new(),
                })),
            }
        }

        /// Script the sample batches that `next_frames` will yield, in order.
        #[must_use]
        pub fn with_batches(self, batches: Vec<Vec<f32>>) -> Self {
            self.state.lock().unwrap().scripted = batches;
            self
        }

        /// Set what the port's `duration` answers with.
        #[must_use]
        pub fn with_duration(self, duration: Option<Duration>) -> Self {
            self.state.lock().unwrap().duration = duration;
            self
        }

        /// Every path this decoder has opened, in order.
        #[must_use]
        pub fn opened(&self) -> Vec<PathBuf> {
            self.state.lock().unwrap().opened.clone()
        }

        /// Every position this decoder has been seeked to, in order.
        #[must_use]
        pub fn seeks(&self) -> Vec<Duration> {
            self.state.lock().unwrap().seeks.clone()
        }
    }

    impl AudioDecoder for MockAudioDecoder {
        fn source_path(&self) -> &Path {
            &self.source
        }

        fn init(&mut self, path: &Path) -> Result<AudioFormatInfo, PlaybackError> {
            self.source = path.to_path_buf();
            let mut state = self.state.lock().unwrap();
            state.opened.push(path.to_path_buf());
            state.queue = state.scripted.clone();
            Ok(state.format.clone())
        }

        fn next_frames(&mut self, buf: &mut [f32]) -> Option<usize> {
            let mut state = self.state.lock().unwrap();
            // `None` here is the scripted EOF.
            let batch = state.queue.first_mut()?;
            // Fill as much of `buf` as the current scripted batch holds; a
            // batch larger than `buf` keeps its remainder queued for the next
            // call, mirroring how the real decoder spills oversized packets
            // into `pending_samples` (nothing is ever dropped).
            let n = buf.len().min(batch.len());
            buf[..n].copy_from_slice(&batch[..n]);
            batch.drain(..n);
            if batch.is_empty() {
                state.queue.remove(0);
            }
            Some(n)
        }

        fn seek(&mut self, position: Duration) -> Duration {
            let mut state = self.state.lock().unwrap();
            state.seeks.push(position);
            state.queue = state.scripted.clone();
            position
        }

        fn duration(&self) -> Option<Duration> {
            self.state.lock().unwrap().duration
        }
    }

    /// Recording [`AudioOutput`]: tracks every invocation the engine makes on
    /// the port. Cloning hands out another handle to the same recording state.
    #[derive(Clone)]
    pub struct MockAudioOutput {
        state: Arc<Mutex<OutputState>>,
    }

    struct OutputState {
        /// The `(sample rate, channels)` of each stream the engine started.
        started: Vec<(u32, u16)>,
        /// The `(sample rate, channels)` of each `start` call that failed and
        /// therefore never opened a stream.
        failed_starts: Vec<(u32, u16)>,
        stop_count: usize,
        written: Vec<Vec<f32>>,
        volumes: Vec<f32>,
        /// When set, every `start` fails instead of opening a stream — the
        /// engine's failure path, driven on demand.
        fail_starts: bool,
    }

    impl MockAudioOutput {
        pub fn new() -> Self {
            Self {
                state: Arc::new(Mutex::new(OutputState {
                    started: Vec::new(),
                    failed_starts: Vec::new(),
                    stop_count: 0,
                    written: Vec::new(),
                    volumes: Vec::new(),
                    fail_starts: false,
                })),
            }
        }

        /// Make every later `start` fail (or succeed again) — the one switch
        /// that drives the engine's failed-stream-start path.
        pub fn set_fail_starts(&self, fail: bool) {
            self.state.lock().unwrap().fail_starts = fail;
        }

        /// The format each started stream was built with, in order.
        #[must_use]
        pub fn started(&self) -> Vec<(u32, u16)> {
            self.state.lock().unwrap().started.clone()
        }

        /// The format each failed `start` asked for, in order — attempts that
        /// never opened a stream, so they are absent from
        /// [`MockAudioOutput::started`].
        #[must_use]
        pub fn failed_starts(&self) -> Vec<(u32, u16)> {
            self.state.lock().unwrap().failed_starts.clone()
        }

        /// How many streams were started in total.
        #[must_use]
        pub fn start_count(&self) -> usize {
            self.state.lock().unwrap().started.len()
        }

        #[must_use]
        pub fn stop_count(&self) -> usize {
            self.state.lock().unwrap().stop_count
        }

        /// Every sample batch written, in order.
        #[must_use]
        pub fn written(&self) -> Vec<Vec<f32>> {
            self.state.lock().unwrap().written.clone()
        }

        /// Every volume set, in order.
        #[must_use]
        pub fn volumes(&self) -> Vec<f32> {
            self.state.lock().unwrap().volumes.clone()
        }
    }

    impl Default for MockAudioOutput {
        fn default() -> Self {
            Self::new()
        }
    }

    impl AudioOutput for MockAudioOutput {
        fn start(&mut self, format: AudioFormatInfo) -> Result<(), PlaybackError> {
            let mut state = self.state.lock().unwrap();
            if state.fail_starts {
                state
                    .failed_starts
                    .push((format.sample_rate, format.channels));
                return Err(PlaybackError::AudioOutput(
                    "mock refuses to open a stream".to_string(),
                ));
            }
            state.started.push((format.sample_rate, format.channels));
            Ok(())
        }

        fn write(&mut self, samples: &[f32]) {
            let mut state = self.state.lock().unwrap();
            state.written.push(samples.to_vec());
        }

        fn stop(&mut self) {
            self.state.lock().unwrap().stop_count += 1;
        }

        fn set_volume(&mut self, volume: f32) {
            self.state.lock().unwrap().volumes.push(volume);
        }
    }

    /// Canned [`MetadataReader`] over the library capability's reader port:
    /// returns configured values, or an injected `LibraryError::MetadataRead`
    /// when `fail` is set.
    pub struct MockMetadataReader {
        pub fail: bool,
        pub metadata: TrackMetadata,
        pub duration: Option<Duration>,
        pub cover_source: CoverSource,
        pub audio_format: riff_library::app::traits::AudioFormatInfo,
    }

    impl Default for MockMetadataReader {
        fn default() -> Self {
            Self {
                fail: false,
                metadata: TrackMetadata::default(),
                duration: Some(Duration::from_secs(90)),
                cover_source: CoverSource::None,
                audio_format: riff_library::app::traits::AudioFormatInfo {
                    sample_rate: 44_100,
                    channels: 2,
                },
            }
        }
    }

    impl MetadataReader for MockMetadataReader {
        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            if self.fail {
                return Err(LibraryError::MetadataRead("mock failure".to_string()));
            }
            Ok(self.cover_source.clone())
        }

        fn read_all(
            &self,
            _path: &Path,
        ) -> Result<
            (
                TrackMetadata,
                Duration,
                CoverSource,
                riff_library::app::traits::AudioFormatInfo,
            ),
            LibraryError,
        > {
            if self.fail {
                return Err(LibraryError::MetadataRead("mock failure".to_string()));
            }
            Ok((
                self.metadata.clone(),
                self.duration.unwrap_or_default(),
                self.cover_source.clone(),
                self.audio_format.clone(),
            ))
        }
    }

    /// Recording [`FilesystemWatch`](riff_backend::app::traits::FilesystemWatch)
    /// — the second adapter at the watch seam that ADR 0006 anticipates. It
    /// answers which roots the watcher was asked to follow and which it was
    /// asked to drop, so a test can prove a retired Library Path stops being
    /// watched without touching a platform event stream.
    #[derive(Clone, Default)]
    pub struct MockFilesystemWatch {
        calls: Arc<Mutex<Vec<(WatchAction, PathBuf)>>>,
    }

    /// What the watch port was asked to do with a path.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WatchAction {
        Watch,
        Unwatch,
    }

    impl MockFilesystemWatch {
        /// The roots asked to be followed, in order.
        #[must_use]
        pub fn watched(&self) -> Vec<PathBuf> {
            self.paths_for(WatchAction::Watch)
        }

        /// The roots asked to be dropped, in order.
        #[must_use]
        pub fn unwatched(&self) -> Vec<PathBuf> {
            self.paths_for(WatchAction::Unwatch)
        }

        fn paths_for(&self, action: WatchAction) -> Vec<PathBuf> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|(recorded, _)| *recorded == action)
                .map(|(_, path)| path.clone())
                .collect()
        }

        fn record(&self, action: WatchAction, path: &Path) {
            self.calls
                .lock()
                .unwrap()
                .push((action, path.to_path_buf()));
        }
    }

    impl riff_backend::app::traits::FilesystemWatch for MockFilesystemWatch {
        fn watch(&mut self, path: &Path) -> Result<(), LibraryError> {
            self.record(WatchAction::Watch, path);
            Ok(())
        }

        fn unwatch(&mut self, path: &Path) -> Result<(), LibraryError> {
            self.record(WatchAction::Unwatch, path);
            Ok(())
        }
    }

    /// Canned [`CoverLoader`]: returns a configured decoded cover, `None`, or
    /// an injected `LibraryError::CoverLoad`. The port belongs to the library
    /// slice, so it answers in that slice's error type.
    ///
    /// It records too: every `load_cover` bumps [`Self::calls`] first, then
    /// pushes the [`CoverSource`] onto [`Self::seen`], then returns
    /// [`Self::result`] — so a test can pin which source reached the loader
    /// and how often it was asked, through handles it keeps itself.
    pub struct MockCoverLoader {
        pub result: Result<Option<DecodedCover>, String>,
        /// Every source `load_cover` was handed, in call order.
        pub seen: Arc<Mutex<Vec<CoverSource>>>,
        /// How many times `load_cover` was entered.
        pub calls: Arc<AtomicUsize>,
    }

    impl CoverLoader for MockCoverLoader {
        fn load_cover(
            &self,
            source: &CoverSource,
            _size: RequestedSize,
        ) -> Result<Option<DecodedCover>, LibraryError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.seen.lock().unwrap().push(source.clone());
            self.result.clone().map_err(LibraryError::CoverLoad)
        }

        fn decode_thumbnail(
            &self,
            bytes: &[u8],
            size: RequestedSize,
        ) -> Result<DecodedCover, LibraryError> {
            crate::fake_decode_thumbnail(bytes, size)
        }

        fn encode_thumbnail(
            &self,
            cover: &DecodedCover,
        ) -> Result<riff_persistence::thumbnail::EncodedThumbnail, LibraryError> {
            crate::fake_encode_thumbnail(cover)
        }
    }

    /// Recording [`MetadataWriter`]: successful writes are kept (path + edit)
    /// for assertions; when `fail` is set every write returns an
    /// `LibraryError::MetadataWrite`, simulating an unwritable file (permission
    /// denied, disk full, etc.).
    pub struct MockMetadataWriter {
        pub fail: bool,
        /// When set, the first `n` writes succeed and every later write
        /// fails — lets one test script per-call fates deterministically
        /// (the worker processes requests sequentially).
        pub fail_after_writes: Option<usize>,
        pub writes: Mutex<Vec<(PathBuf, TagEdit)>>,
    }

    impl Default for MockMetadataWriter {
        fn default() -> Self {
            Self::recording()
        }
    }

    impl MockMetadataWriter {
        /// A writer that records every write and never fails.
        #[must_use]
        pub fn recording() -> Self {
            Self {
                fail: false,
                fail_after_writes: None,
                writes: Mutex::new(Vec::new()),
            }
        }

        /// A writer that fails every write with a `MetadataWrite` error.
        #[must_use]
        pub fn failing() -> Self {
            Self {
                fail: true,
                fail_after_writes: None,
                writes: Mutex::new(Vec::new()),
            }
        }

        /// A writer whose first `n` writes succeed (and are recorded) and
        /// every subsequent write fails.
        #[must_use]
        pub fn failing_after(n: usize) -> Self {
            Self {
                fail: false,
                fail_after_writes: Some(n),
                writes: Mutex::new(Vec::new()),
            }
        }

        /// Snapshot of every successfully written (path, edit) pair.
        #[must_use]
        pub fn recorded(&self) -> Vec<(PathBuf, TagEdit)> {
            self.writes.lock().unwrap().clone()
        }
    }

    impl MetadataWriter for MockMetadataWriter {
        fn write_tags(&self, path: &Path, edit: &TagEdit) -> Result<(), LibraryError> {
            let spent = self.writes.lock().unwrap().len();
            if self.fail || self.fail_after_writes.is_some_and(|n| spent >= n) {
                return Err(LibraryError::MetadataWrite(format!(
                    "permission denied: {}",
                    path.display()
                )));
            }
            self.writes
                .lock()
                .unwrap()
                .push((path.to_path_buf(), edit.clone()));
            Ok(())
        }
    }

    /// Which [`SettingsStore`] mutation a mock recorded.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum SettingsCall {
        Scalars,
        LibraryPaths,
        WatchStates,
    }

    /// Recording [`SettingsStore`]: starts from defaults, applies every save
    /// to in-memory state (so hydration round-trips), records the call
    /// sequence, and can be switched to fail every mutation.
    ///
    /// The `calls` log is owned, which is what the suites that call
    /// `Preferences` themselves want. A test that hands the mock to something
    /// which owns it — the app shell — cannot read `calls` back afterwards, so
    /// it builds the mock with [`Self::with_shared_calls`] and reads the log
    /// through the handle it keeps.
    pub struct MockSettingsStore {
        pub state: Settings,
        pub calls: Vec<SettingsCall>,
        pub fail: bool,
        /// A second copy of every recorded call, for the owned-elsewhere case.
        /// `None` in the owned-and-inspected style.
        pub shared_calls: Option<Arc<Mutex<Vec<SettingsCall>>>>,
        /// A second copy of the state, updated on every save, for the case an
        /// owner elsewhere must READ what landed (the shell tests read the
        /// persisted scalar row back after the pump's diff-commit). `None` in
        /// the owned-and-inspected style.
        pub shared_state: Option<Arc<Mutex<Settings>>>,
    }

    impl Default for MockSettingsStore {
        fn default() -> Self {
            Self {
                state: Settings {
                    scalars: riff_backend::app::state::ScalarSettings::default(),
                    library_path_records: Vec::new(),
                    library_paths: Vec::new(),
                    watch_states: std::collections::HashMap::new(),
                },
                calls: Vec::new(),
                fail: false,
                shared_calls: None,
                shared_state: None,
            }
        }
    }

    impl MockSettingsStore {
        /// A mock that also records into `shared`, which the caller keeps and
        /// reads after the owner holding the mock has dropped.
        pub fn with_shared_calls(shared: Arc<Mutex<Vec<SettingsCall>>>) -> Self {
            Self {
                shared_calls: Some(shared),
                ..Self::default()
            }
        }

        /// A mock whose state is also mirrored into `shared`, which the
        /// caller keeps and reads after the owner holding the mock has
        /// taken it.
        pub fn with_shared_state(shared: Arc<Mutex<Settings>>) -> Self {
            Self {
                shared_state: Some(shared),
                ..Self::default()
            }
        }

        /// Record one mutation, into the owned log and the shared one alike.
        fn record(&mut self, call: SettingsCall) {
            if let Some(shared) = &self.shared_calls {
                shared
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(call.clone());
            }
            if let Some(shared) = &self.shared_state {
                *shared
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = self.state.clone();
            }
            self.calls.push(call);
        }
    }

    impl SettingsStore for MockSettingsStore {
        fn load_settings(&self) -> Result<Settings, StoreError> {
            Ok(self.state.clone())
        }

        fn save_scalars(
            &mut self,
            scalars: &riff_backend::app::state::ScalarSettings,
        ) -> Result<(), StoreError> {
            if self.fail {
                return Err(StoreError::InvalidOperation("mock settings failure".into()));
            }
            self.state.scalars = scalars.clone();
            self.record(SettingsCall::Scalars);
            Ok(())
        }

        fn save_library_paths(&mut self, paths: &[std::path::PathBuf]) -> Result<(), StoreError> {
            if self.fail {
                return Err(StoreError::InvalidOperation("mock settings failure".into()));
            }
            self.state.library_paths = paths.to_vec();
            self.record(SettingsCall::LibraryPaths);
            Ok(())
        }

        fn save_library_path_records(
            &mut self,
            records: &[riff_backend::app::store::LibraryPathRecord],
        ) -> Result<(), StoreError> {
            if self.fail {
                return Err(StoreError::InvalidOperation("mock settings failure".into()));
            }
            self.state.library_path_records = records.to_vec();
            self.state.library_paths = records
                .iter()
                .filter(|record| !record.forgotten)
                .map(|record| record.last_mount_path.clone())
                .collect();
            self.record(SettingsCall::LibraryPaths);
            Ok(())
        }

        fn save_watch_states(
            &mut self,
            states: &std::collections::HashMap<
                std::path::PathBuf,
                riff_backend::app::state::WatchState,
            >,
        ) -> Result<(), StoreError> {
            if self.fail {
                return Err(StoreError::InvalidOperation("mock settings failure".into()));
            }
            self.state.watch_states.clone_from(states);
            self.record(SettingsCall::WatchStates);
            Ok(())
        }
    }

    /// Recording [`LibraryMutationStore`] fake: `apply_tag_edit` records every
    /// `(id, edit, replaygain)` it was handed and answers
    /// [`TagEditCommit::Applied`] (or a scripted failure / unknown track /
    /// countdown). `record_track_played` snapshots every `(id, played_at)`
    /// pair (so playback-continuation tests can pin the committed plays),
    /// `apply_scan_batch` records every Track it was handed, flat, in call
    /// order, and `apply_replaygain_batch` records every measured Track (so a
    /// pass-flow test reads one mock's vocabulary); the remaining mutations
    /// are no-ops returning benign defaults.
    ///
    /// `Clone` hands out another handle on the SAME recordings and failure
    /// script: the mock is the shared recording handle, so a component that
    /// takes ownership of the port and the test that reads the recordings
    /// each hold one clone and neither wraps the other.
    /// The shared ignored-pair mirror the mutation and query mocks read.
    type SharedIgnoredPairs = Arc<Mutex<Vec<(TrackId, TrackId)>>>;
    /// Called with every Track-id batch passed to `remove_tracks`, before
    /// the Library generation bumps.
    pub type RemoveTracksHook = Arc<dyn Fn(&[TrackId]) + Send + Sync>;

    /// How the mock answers `apply_tag_edit`.
    #[derive(Clone)]
    enum TagEditMode {
        Record,
        FailAlways,
        FailAfter(Arc<Mutex<usize>>),
        TrackUnknown,
    }

    #[derive(Clone)]
    pub struct MockLibraryMutationStore {
        tag_edit_mode: TagEditMode,
        /// Every `(id, edit, replaygain)` passed to `apply_tag_edit`, in call
        /// order. Failed and unknown-track calls record nothing.
        tag_edits: Arc<Mutex<Vec<(TrackId, TagEdit, ReplayGainTags)>>>,
        /// Every Track handed to `apply_scan_batch`, flat, in call order.
        batches: Arc<Mutex<Vec<Track>>>,
        /// Every Track handed to `apply_replaygain_batch`, flat, in call
        /// order.
        measured: Arc<Mutex<Vec<Track>>>,
        played: Arc<Mutex<Vec<(TrackId, std::time::SystemTime)>>>,
        favorites: Arc<Mutex<Vec<(TrackId, bool)>>>,
        /// Every root passed to `remove_library_path`, in call order.
        removed: Arc<Mutex<Vec<PathBuf>>>,
        /// How many `clear_library` calls landed.
        clears: Arc<Mutex<usize>>,
        /// The id `save_smart_playlist` answers with — empty by default, which
        /// is the "nothing changed" answer the other smart-list writes give.
        smart_playlist_id: PlaylistId,
        /// Every smart-list save this mock took, as `(name, tree)`, in call
        /// order. Shared so a suite can read the write back after the store
        /// has been boxed into the runtime.
        smart_saves: Arc<Mutex<Vec<(String, SmartPlaylistTree)>>>,
        /// Every ignored duplicate pair passed to `ignore_duplicate_pairs`.
        ignored_pairs: Arc<Mutex<Vec<(TrackId, TrackId)>>>,
        /// Every pair passed to `restore_duplicate_pairs`.
        restored_pairs: Arc<Mutex<Vec<(TrackId, TrackId)>>>,
        /// Every Track id passed to `remove_tracks`.
        removed_tracks: Arc<Mutex<Vec<TrackId>>>,
        /// When set, called with every id batch passed to `remove_tracks`
        /// before the Library generation bumps.
        on_remove_tracks: Option<RemoveTracksHook>,
        /// When set, the mutation mirror the duplicate query store reads.
        duplicate_ignores_shared: Option<SharedIgnoredPairs>,
        /// When set, the Library generation bumped after a duplicate
        /// resolution write or Track removal, the way the real adapter does.
        library_generation: Option<StoreGeneration>,
    }

    impl Default for MockLibraryMutationStore {
        fn default() -> Self {
            Self::new()
        }
    }

    impl MockLibraryMutationStore {
        /// A mutation store that records every tag refresh and never fails.
        #[must_use]
        pub fn new() -> Self {
            Self {
                tag_edit_mode: TagEditMode::Record,
                tag_edits: Arc::new(Mutex::new(Vec::new())),
                batches: Arc::new(Mutex::new(Vec::new())),
                measured: Arc::new(Mutex::new(Vec::new())),
                played: Arc::new(Mutex::new(Vec::new())),
                favorites: Arc::new(Mutex::new(Vec::new())),
                removed: Arc::new(Mutex::new(Vec::new())),
                clears: Arc::new(Mutex::new(0)),
                smart_playlist_id: PlaylistId(String::new()),
                smart_saves: Arc::new(Mutex::new(Vec::new())),
                ignored_pairs: Arc::new(Mutex::new(Vec::new())),
                restored_pairs: Arc::new(Mutex::new(Vec::new())),
                removed_tracks: Arc::new(Mutex::new(Vec::new())),
                on_remove_tracks: None,
                duplicate_ignores_shared: None,
                library_generation: None,
            }
        }

        /// A mutation store whose every tag edit fails with an
        /// `InvalidOperation` error and records nothing, simulating a failed
        /// store commit.
        #[must_use]
        pub fn failing_tag_edit() -> Self {
            Self {
                tag_edit_mode: TagEditMode::FailAlways,
                ..Self::new()
            }
        }

        /// A mutation store whose first `applied` tag edits succeed and every
        /// later one fails with the same `InvalidOperation` error.
        #[must_use]
        pub fn failing_after(applied: usize) -> Self {
            Self {
                tag_edit_mode: TagEditMode::FailAfter(Arc::new(Mutex::new(applied))),
                ..Self::new()
            }
        }

        /// A mutation store whose every tag edit answers `TrackUnknown` and
        /// records nothing, simulating a Track removed mid-edit.
        #[must_use]
        pub fn track_unknown_tag_edit() -> Self {
            Self {
                tag_edit_mode: TagEditMode::TrackUnknown,
                ..Self::new()
            }
        }

        /// A mutation store whose `save_smart_playlist` answers with `id` — the
        /// row a suite seeds in its query store, so the editor's Save lands on
        /// the list the stage then reads back.
        #[must_use]
        pub fn with_smart_playlist(id: PlaylistId) -> Self {
            Self {
                smart_playlist_id: id,
                ..Self::new()
            }
        }

        /// A handle on every smart-list save this mock takes.
        #[must_use]
        pub fn smart_saves(&self) -> Arc<Mutex<Vec<(String, SmartPlaylistTree)>>> {
            Arc::clone(&self.smart_saves)
        }

        /// Every Track handed to `apply_scan_batch`, flat, in call order.
        #[must_use]
        pub fn batched(&self) -> Vec<Track> {
            self.batches.lock().unwrap().clone()
        }

        /// Snapshot of every `(id, edit, replaygain)` passed to
        /// `apply_tag_edit`, in call order. Failed and unknown-track calls
        /// record nothing.
        #[must_use]
        pub fn tag_edits(&self) -> Vec<(TrackId, TagEdit, ReplayGainTags)> {
            self.tag_edits.lock().unwrap().clone()
        }

        /// Snapshot of every Track passed to `apply_replaygain_batch`, flat,
        /// in call order.
        #[must_use]
        pub fn measured(&self) -> Vec<Track> {
            self.measured.lock().unwrap().clone()
        }

        /// Snapshot of every root passed to `remove_library_path`, in call
        /// order.
        #[must_use]
        pub fn removals(&self) -> Vec<PathBuf> {
            self.removed.lock().unwrap().clone()
        }

        /// How many `clear_library` calls landed.
        #[must_use]
        pub fn clear_count(&self) -> usize {
            *self.clears.lock().unwrap()
        }

        /// Snapshot of every `(id, played_at)` passed to
        /// `record_track_played`, in call order.
        #[must_use]
        pub fn played(&self) -> Vec<(TrackId, std::time::SystemTime)> {
            self.played.lock().unwrap().clone()
        }

        /// Snapshot of every `(id, favorite)` passed to
        /// `set_track_favorite`, in call order.
        #[must_use]
        pub fn favorites(&self) -> Vec<(TrackId, bool)> {
            self.favorites.lock().unwrap().clone()
        }

        /// Share the ignore mirror this mutation store writes with a query
        /// store's `duplicate_ignores`.
        #[must_use]
        pub fn sharing_duplicate_ignores(mut self, shared: SharedIgnoredPairs) -> Self {
            self.duplicate_ignores_shared = Some(shared);
            self
        }

        /// Share the Library generation bumped after resolution writes.
        #[must_use]
        pub fn sharing_generation(mut self, generation: StoreGeneration) -> Self {
            self.library_generation = Some(generation);
            self
        }

        /// Every ignored pair recorded, in call order.
        #[must_use]
        pub fn ignored_pairs(&self) -> Vec<(TrackId, TrackId)> {
            self.ignored_pairs.lock().unwrap().clone()
        }

        /// Every restored pair recorded, in call order.
        #[must_use]
        pub fn restored_pairs(&self) -> Vec<(TrackId, TrackId)> {
            self.restored_pairs.lock().unwrap().clone()
        }

        /// Every Track id passed to `remove_tracks`, in call order.
        #[must_use]
        pub fn removed_tracks(&self) -> Vec<TrackId> {
            self.removed_tracks.lock().unwrap().clone()
        }

        /// Run `hook` with every id batch passed to `remove_tracks`, before
        /// the Library generation bumps.
        #[must_use]
        pub fn on_remove_tracks(mut self, hook: RemoveTracksHook) -> Self {
            self.on_remove_tracks = Some(hook);
            self
        }
    }

    impl LibraryMutationStore for MockLibraryMutationStore {
        fn apply_scan_batch(&mut self, tracks: &[Track]) -> Result<usize, StoreError> {
            self.batches.lock().unwrap().extend(tracks.iter().cloned());
            Ok(0)
        }

        fn stamp_metadata_version(&mut self, _version: u32) -> Result<(), StoreError> {
            Ok(())
        }

        fn record_track_played(
            &mut self,
            id: &TrackId,
            played_at: std::time::SystemTime,
        ) -> Result<bool, StoreError> {
            self.played.lock().unwrap().push((id.clone(), played_at));
            Ok(true)
        }

        fn set_track_favorite(&mut self, id: &TrackId, favorite: bool) -> Result<bool, StoreError> {
            self.favorites.lock().unwrap().push((id.clone(), favorite));
            Ok(true)
        }

        fn apply_tag_edit(
            &mut self,
            id: &TrackId,
            edit: &TagEdit,
            replaygain: &ReplayGainTags,
        ) -> Result<TagEditCommit, StoreError> {
            match &self.tag_edit_mode {
                TagEditMode::Record => {}
                TagEditMode::FailAlways => {
                    return Err(StoreError::InvalidOperation(
                        "mock tag edit failure".to_string(),
                    ));
                }
                TagEditMode::FailAfter(remaining) => {
                    let mut remaining = remaining.lock().unwrap();
                    if *remaining == 0 {
                        return Err(StoreError::InvalidOperation(
                            "mock tag edit failure".to_string(),
                        ));
                    }
                    *remaining -= 1;
                }
                TagEditMode::TrackUnknown => return Ok(TagEditCommit::TrackUnknown),
            }
            self.tag_edits
                .lock()
                .unwrap()
                .push((id.clone(), edit.clone(), *replaygain));
            Ok(TagEditCommit::Applied)
        }

        fn apply_replaygain_batch(&mut self, tracks: &[Track]) -> Result<usize, StoreError> {
            self.measured.lock().unwrap().extend(tracks.iter().cloned());
            Ok(tracks.len())
        }

        fn recompute_track_path_keys(
            &mut self,
            _policy: riff_persistence::path_identity::PathIdentityPolicy,
        ) -> Result<usize, StoreError> {
            Ok(0)
        }

        fn rebuild_track_path_keys(&mut self) -> Result<usize, StoreError> {
            Ok(0)
        }

        fn remove_library_path(&mut self, root: &Path) -> Result<usize, StoreError> {
            self.removed.lock().unwrap().push(root.to_path_buf());
            Ok(0)
        }

        fn clear_library(&mut self) -> Result<usize, StoreError> {
            *self.clears.lock().unwrap() += 1;
            Ok(0)
        }

        fn remove_tracks(&mut self, ids: &[TrackId]) -> Result<usize, StoreError> {
            self.removed_tracks
                .lock()
                .unwrap()
                .extend(ids.iter().cloned());
            if let Some(hook) = &self.on_remove_tracks {
                hook(ids);
            }
            if !ids.is_empty()
                && let Some(generation) = &self.library_generation
            {
                generation.bump();
            }
            Ok(ids.len())
        }

        fn ignore_duplicate_pairs(
            &mut self,
            pairs: &[(TrackId, TrackId)],
        ) -> Result<usize, StoreError> {
            self.ignored_pairs
                .lock()
                .unwrap()
                .extend(pairs.iter().cloned());
            if let Some(shared) = &self.duplicate_ignores_shared {
                shared.lock().unwrap().extend(pairs.iter().cloned());
            }
            if !pairs.is_empty()
                && let Some(generation) = &self.library_generation
            {
                generation.bump();
            }
            Ok(pairs.len())
        }

        fn restore_duplicate_pairs(
            &mut self,
            pairs: &[(TrackId, TrackId)],
        ) -> Result<usize, StoreError> {
            self.restored_pairs
                .lock()
                .unwrap()
                .extend(pairs.iter().cloned());
            if let Some(shared) = &self.duplicate_ignores_shared {
                shared.lock().unwrap().retain(|pair| !pairs.contains(pair));
            }
            if !pairs.is_empty()
                && let Some(generation) = &self.library_generation
            {
                generation.bump();
            }
            Ok(pairs.len())
        }

        fn record_full_scan_completed(
            &mut self,
            _summary: riff_backend::app::store::FullScanSummary,
        ) -> Result<(), StoreError> {
            Ok(())
        }

        // The four Custom Smart Playlist writes follow this mock's standing rule:
        // a mutation answers "nothing changed" and records nothing. A suite that
        // has to observe a save, a rename, a delete or a Duplicate uses a real
        // `SqliteStore` — the semantics are transactional and the fake has no
        // transaction to give them. A save is the one exception: its `(name,
        // tree)` is recorded and its id is the one `with_smart_playlist` chose,
        // which is what lets a headless flow land on a seeded row.
        fn save_smart_playlist(
            &mut self,
            _id: Option<&PlaylistId>,
            name: &str,
            tree: &SmartPlaylistTree,
        ) -> Result<PlaylistId, StoreError> {
            self.smart_saves
                .lock()
                .unwrap()
                .push((name.to_owned(), tree.clone()));
            Ok(self.smart_playlist_id.clone())
        }

        fn rename_smart_playlist(
            &mut self,
            _id: &PlaylistId,
            _new_name: &str,
        ) -> Result<bool, StoreError> {
            Ok(false)
        }

        fn delete_smart_playlist(&mut self, _id: &PlaylistId) -> Result<bool, StoreError> {
            Ok(false)
        }

        fn duplicate_smart_playlist(
            &mut self,
            _id: &PlaylistId,
        ) -> Result<Option<PlaylistId>, StoreError> {
            Ok(None)
        }
    }

    /// [`PlaylistStore`] fake standing in for the Playlists section of the
    /// Application Store. Reads serve whatever `playlists` / `entries` were
    /// seeded with (empty by default, which is the state most seam tests want)
    /// and every mutation reports "nothing changed" — unless it is refusing
    /// (see `refuse_next_write`). The playlist projection's own behavior is
    /// pinned against real `SQLite` scratch stores in the app tests, not
    /// against this stub.
    ///
    /// The seeded rows, the load-failure flag and the load counter are
    /// clone-shared cells: a suite that hands a clone to the seam under test
    /// seeds and flips the mock through its own handle, the house rule the
    /// other shared mocks follow.
    #[derive(Clone, Default)]
    pub struct MockPlaylistStore {
        /// When set, every read fails with an `InvalidOperation` error.
        /// Cloned handles share the cell, so a suite flips it through its own
        /// handle after wiring.
        pub fail_loads: Arc<Mutex<bool>>,
        /// Rows `load_playlists` serves, in the order given. Cloned handles
        /// share the cell.
        pub playlists: Arc<Mutex<Vec<Playlist>>>,
        /// Rows `load_playlist_entries` serves, keyed by playlist id. Cloned
        /// handles share the cell.
        pub entries: Arc<
            Mutex<
                std::collections::HashMap<PlaylistId, Vec<riff_backend::app::store::PlaylistEntry>>,
            >,
        >,
        /// The next create or rename fails with
        /// `StoreError::InvalidOperation(reason)` and commits nothing; every
        /// write after it succeeds. The Application Store raises that ONE
        /// variant for every fault it can meet — `op_error` wraps a constraint
        /// violation, a transaction failure and an IO failure into it alike —
        /// so a test sets the reason it wants reported and crosses the same
        /// single production arm.
        pub refuse_next_write: Option<String>,
        /// Every name a create or rename COMMITTED with, in call order. Cloned
        /// handles share it, so a test can read what its gesture wrote.
        pub committed: Arc<Mutex<Vec<String>>>,
        /// The session playlist generation the port answers: a fresh counter
        /// this double keeps, which nothing bumps unless the owning suite
        /// bumps the handle it read through the port. Cloned handles share
        /// it.
        pub generation: StoreGeneration,
        /// How many `load_playlists` calls landed, failed loads included.
        /// Cloned handles share the cell.
        pub load_calls: Arc<Mutex<usize>>,
    }

    impl MockPlaylistStore {
        /// A store seeded with `playlists`, each carrying `tracks` as its
        /// entry list. The sidebar's playlist rows and the playlist stage both
        /// read through this one store, so seeding it is what makes a playlist
        /// visible in the real composition.
        #[must_use]
        pub fn with_playlists(playlists: Vec<(PlaylistId, String, Vec<TrackId>)>) -> Self {
            let mut entries = std::collections::HashMap::new();
            let mut rows = Vec::new();
            for (id, name, tracks) in playlists {
                rows.push(Playlist {
                    id: id.clone(),
                    name,
                    tracks: tracks.clone(),
                    created: None,
                });
                entries.insert(
                    id,
                    tracks
                        .into_iter()
                        .map(|id| riff_backend::app::store::PlaylistEntry {
                            id,
                            track: None,
                            valid: true,
                        })
                        .collect(),
                );
            }
            Self {
                playlists: Arc::new(Mutex::new(rows)),
                entries: Arc::new(Mutex::new(entries)),
                ..Self::default()
            }
        }

        /// How many `load_playlists` calls landed — failed loads included, so
        /// a staleness suite pins its refetch cadence through the same handle
        /// it seeded.
        #[must_use]
        pub fn load_calls(&self) -> usize {
            *self.load_calls.lock().unwrap()
        }
    }

    impl PlaylistStore for MockPlaylistStore {
        /// The mock's own session playlist generation — fresh, and bumped by
        /// nothing unless the owning suite bumps the handle it read through
        /// the port.
        fn playlist_generation(&self) -> StoreGeneration {
            self.generation.clone()
        }

        fn load_playlists(&self) -> Result<Vec<Playlist>, StoreError> {
            *self.load_calls.lock().unwrap() += 1;
            if *self.fail_loads.lock().unwrap() {
                return Err(StoreError::InvalidOperation("playlists boom".to_string()));
            }
            Ok(self.playlists.lock().unwrap().clone())
        }

        fn load_playlist_entries(
            &self,
            id: &PlaylistId,
        ) -> Result<Vec<riff_backend::app::store::PlaylistEntry>, StoreError> {
            if *self.fail_loads.lock().unwrap() {
                return Err(StoreError::InvalidOperation("entries boom".to_string()));
            }
            Ok(self
                .entries
                .lock()
                .unwrap()
                .get(id)
                .cloned()
                .unwrap_or_default())
        }

        fn create_playlist(
            &mut self,
            name: &str,
            _initial_tracks: &[TrackId],
        ) -> Result<PlaylistId, StoreError> {
            if let Some(reason) = self.refuse_next_write.take() {
                return Err(StoreError::InvalidOperation(reason));
            }
            self.committed.lock().unwrap().push(name.to_string());
            Ok(PlaylistId::new("mock"))
        }

        fn rename_playlist(
            &mut self,
            _id: &PlaylistId,
            new_name: &str,
        ) -> Result<bool, StoreError> {
            if let Some(reason) = self.refuse_next_write.take() {
                return Err(StoreError::InvalidOperation(reason));
            }
            self.committed.lock().unwrap().push(new_name.to_string());
            Ok(true)
        }

        fn delete_playlist(&mut self, _id: &PlaylistId) -> Result<bool, StoreError> {
            Ok(false)
        }

        fn add_playlist_entry(
            &mut self,
            _id: &PlaylistId,
            _track: &TrackId,
        ) -> Result<bool, StoreError> {
            Ok(false)
        }

        fn remove_playlist_entries(
            &mut self,
            _id: &PlaylistId,
            _track: &TrackId,
        ) -> Result<bool, StoreError> {
            Ok(false)
        }

        fn reorder_playlist_entries(
            &mut self,
            _id: &PlaylistId,
            _ordered: &[TrackId],
        ) -> Result<bool, StoreError> {
            Ok(false)
        }
    }

    /// One recorded [`Transport`](riff_backend::app::transport::Transport) intent,
    /// in issue order. Seek/volume intents carry the ADAPTED values (clamped
    /// target, effective volume), mirroring what
    /// [`ChannelTransport`](riff_backend::app::transport::ChannelTransport) would
    /// put on the wire.
    #[derive(Debug, Clone, PartialEq)]
    pub enum TransportIntent {
        Play(TrackId),
        /// A fresh random session start: the button had no selection behind
        /// it, so the engine picks.
        PlayRandom,
        PlayMany(TrackId, Vec<TrackId>),
        PlayNext(TrackId),
        AddToQueue(TrackId),
        /// Drop every track after the current one; the current keeps playing.
        ClearUpcoming,
        /// Remove the `position`-th upcoming track (0 = the next to play).
        RemoveUpcoming(usize),
        /// Move the `position`-th upcoming track to play next, no duplicate.
        PromoteUpcoming(usize),
        /// A whole collection enqueued as one batch. Distinct from N
        /// `AddToQueue` sends on purpose: the port's promise is that the queue
        /// mutates once, and a fake that fanned it out could not tell a real
        /// batch from a per-Track loop.
        AddMany(Vec<TrackId>),
        Pause,
        Resume,
        Next,
        Previous,
        Stop,
        /// The clamped seek target.
        Seek(Duration),
        /// The volume command sent to the engine — the effective volume
        /// (zero while muted), per the port's `set_volume` contract.
        ApplyVolume(f32),
        PlayPause,
        ToggleShuffle(bool),
        ToggleRepeat(RepeatMode),
    }

    /// Recording [`Transport`](riff_backend::app::transport::Transport) fake: keeps
    /// every issued intent behind an internal mutex so UI-layer tests can
    /// assert on playback intents instead of raw channel bytes. The
    /// state-coupled methods reuse the production clamp/volume math, exactly
    /// like the real adapter. `Clone` shares the recording cell, so a wired
    /// clone and the test's own handle see the same intents.
    #[derive(Clone)]
    pub struct MockTransport {
        intents: Arc<Mutex<Vec<TransportIntent>>>,
    }

    impl MockTransport {
        pub fn new() -> Self {
            Self {
                intents: Arc::new(Mutex::new(Vec::new())),
            }
        }

        /// Snapshot of every recorded intent, in issue order.
        #[must_use]
        pub fn recorded(&self) -> Vec<TransportIntent> {
            self.intents.lock().unwrap().clone()
        }

        fn record(&self, intent: TransportIntent) {
            self.intents.lock().unwrap().push(intent);
        }
    }

    impl Default for MockTransport {
        fn default() -> Self {
            Self::new()
        }
    }

    impl riff_backend::app::transport::Transport for MockTransport {
        fn play(&self, track: TrackId) {
            self.record(TransportIntent::Play(track));
        }

        fn play_random(&self) {
            self.record(TransportIntent::PlayRandom);
        }

        fn play_many(&self, first: TrackId, rest: Vec<TrackId>) {
            self.record(TransportIntent::PlayMany(first, rest));
        }

        fn play_next(&self, track: TrackId) {
            self.record(TransportIntent::PlayNext(track));
        }

        fn add_to_queue(&self, track: TrackId) {
            self.record(TransportIntent::AddToQueue(track));
        }

        fn clear_upcoming(&self) {
            self.record(TransportIntent::ClearUpcoming);
        }

        fn remove_upcoming(&self, position: usize) {
            self.record(TransportIntent::RemoveUpcoming(position));
        }

        fn promote_upcoming(&self, position: usize) {
            self.record(TransportIntent::PromoteUpcoming(position));
        }

        fn add_many(&self, tracks: Vec<TrackId>) {
            self.record(TransportIntent::AddMany(tracks));
        }

        fn pause(&self) {
            self.record(TransportIntent::Pause);
        }

        fn resume(&self) {
            self.record(TransportIntent::Resume);
        }

        fn next(&self) {
            self.record(TransportIntent::Next);
        }

        fn previous(&self) {
            self.record(TransportIntent::Previous);
        }

        fn stop(&self) {
            self.record(TransportIntent::Stop);
        }

        fn seek(&self, session: &PlaybackSession, secs: f32) {
            self.record(TransportIntent::Seek(clamp_seek(
                secs,
                session.current_position.total,
            )));
        }

        fn set_volume(&self, session: &mut PlaybackSession, vol: f32) {
            session.current_volume = vol.clamp(0.0, 1.0);
            self.record(TransportIntent::ApplyVolume(session.effective_volume()));
        }

        fn toggle_mute(&self, session: &mut PlaybackSession) {
            session.muted = !session.muted;
            self.record(TransportIntent::ApplyVolume(session.effective_volume()));
        }

        fn toggle_shuffle(&self, session: &mut PlaybackSession) {
            session.queue.set_shuffle(!session.queue.shuffle);
            self.record(TransportIntent::ToggleShuffle(session.queue.shuffle));
        }

        fn toggle_repeat(&self, session: &mut PlaybackSession) {
            session.queue.toggle_repeat();
            self.record(TransportIntent::ToggleRepeat(session.queue.repeat));
        }

        fn play_pause(&self, _session: &PlaybackSession) {
            self.record(TransportIntent::PlayPause);
        }
    }

    /// Which [`LibraryQueryStore`] query a [`MockLibraryQueryStore`]
    /// recorded. Arguments are kept so assertions can pin both call counts
    /// and the exact query shapes the Session Views seam issues. A paged
    /// listing is recorded **twice** when a surface asks for both halves: a
    /// count read and a row read reach the same `*_page` port method, told
    /// apart by the `limit` each carried (0 for a count, a whole window for
    /// rows).
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum LibraryQueryCall {
        GetTrack(TrackId),
        TracksAnchorPage(
            riff_persistence::store::TrackListOrder,
            riff_persistence::store::ListingWindow,
            usize,
        ),
        TracksKeysPage(
            riff_persistence::store::TrackListOrder,
            riff_persistence::store::ListingWindow,
            usize,
        ),
        AllTrackIds,
        SearchAnchorPage(
            String,
            riff_persistence::store::TrackListOrder,
            riff_persistence::store::ListingWindow,
            usize,
        ),
        SearchKeysPage(
            String,
            riff_persistence::store::TrackListOrder,
            riff_persistence::store::ListingWindow,
            usize,
        ),
        AllArtists,
        ArtistAlbums(String),
        AlbumTracks(String, String),
        FolderHasAudio(PathBuf),
        FolderHasSearchMatch(PathBuf, String),
        TrackIdsInFolderTree(PathBuf),
        TracksInFolder(PathBuf),
        SubdirsWithAudio(PathBuf),
        SmartPlaylist(SmartPlaylistKind, usize),
        LibraryCounts,
        SmartListCounts,
        FolderTrackCount(PathBuf),
        LastFullScan,
        GenreCounts,
        ArtistsInGenre(String),
        ArtistAlbumsInGenre(String, String),
        AlbumTracksInGenre(String, String, String),
        HitAlbumsAnchorPage(String, riff_persistence::store::ListingWindow, usize),
        HitAlbumsKeysPage(String, riff_persistence::store::ListingWindow, usize),
        HitArtistsAnchorPage(String, riff_persistence::store::ListingWindow, usize),
        HitArtistsKeysPage(String, riff_persistence::store::ListingWindow, usize),
        AlbumHitTracks(String, String),
        AlbumIsNameHit(String, String),
        ArtistIsNameHit(String),
        HitAlbumsInGenre(String, String),
        HitArtistsInGenre(String, String),
        AlbumHitTracksInGenre(String, String, String),
        HitGenreCounts,
        ArtistsAnchorPage(SortDirection, riff_persistence::store::ListingWindow, usize),
        ArtistsKeysPage(SortDirection, riff_persistence::store::ListingWindow, usize),
        AlbumsAnchorPage(SortDirection, riff_persistence::store::ListingWindow, usize),
        AlbumsKeysPage(SortDirection, riff_persistence::store::ListingWindow, usize),
        GenresAnchorPage(SortDirection, riff_persistence::store::ListingWindow, usize),
        GenresKeysPage(SortDirection, riff_persistence::store::ListingWindow, usize),
        ArtistsInGenreAnchorPage(
            String,
            SortDirection,
            riff_persistence::store::ListingWindow,
            usize,
        ),
        ArtistsInGenreKeysPage(
            String,
            SortDirection,
            riff_persistence::store::ListingWindow,
            usize,
        ),
        ArtistAlbumsInGenreAnchorPage(
            String,
            String,
            SortDirection,
            riff_persistence::store::ListingWindow,
            usize,
        ),
        ArtistAlbumsInGenreKeysPage(
            String,
            String,
            SortDirection,
            riff_persistence::store::ListingWindow,
            usize,
        ),
        PickerTexts(String, usize),
        PickerNumbers(String, usize),
        CustomSmartPlaylistAnchorPage(
            riff_persistence::store::RuleTree,
            riff_persistence::store::TrackListOrder,
            Option<String>,
            riff_persistence::store::ListingWindow,
            usize,
        ),
        CustomSmartPlaylistKeysPage(
            riff_persistence::store::RuleTree,
            riff_persistence::store::TrackListOrder,
            Option<String>,
            riff_persistence::store::ListingWindow,
            usize,
        ),
        SmartPlaylistTree(PlaylistId),
        CustomSmartPlaylists,
    }

    /// Which [`LibraryQueryStore`] query fails while listed in
    /// [`MockLibraryQueryStore::failing`].
    ///
    /// A paged listing is read as **two** store reads, not one: the seam
    /// asks for a listing's total on its own (`*_count`, which reaches the
    /// port asking for zero rows) and for one row at a time on its own
    /// (`*_window`, which asks for a whole window). Each pair of variants
    /// gates one of them, told apart by the limit the read carried, so a
    /// test can fail a listing's count while its rows still serve, or the
    /// reverse.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum FailingQuery {
        GetTrack,
        PickerTexts,
        PickerNumbers,
        SmartPlaylistTree,
        CustomSmartPlaylists,
        TracksWindow,
        TracksCount,
        SearchWindow,
        SearchCount,
        AllArtists,
        ArtistAlbums,
        SmartPlaylist,
        TrackIdsInFolderTree,
        GenreCounts,
        LibraryCounts,
        HitAlbums,
        HitAlbumsCount,
        HitArtists,
        HitArtistsCount,
        AlbumHitTracks,
        AlbumIsNameHit,
        ArtistIsNameHit,
        HitAlbumsInGenre,
        HitAlbumsInGenreCount,
        HitArtistsInGenre,
        HitArtistsInGenreCount,
        AlbumHitTracksInGenre,
        HitGenreCounts,
        ArtistsWindow,
        ArtistsCount,
        AlbumsWindow,
        AlbumsCount,
        GenresWindow,
        GenresCount,
        ArtistsInGenreWindow,
        ArtistsInGenreCount,
        ArtistAlbumsInGenreWindow,
        ArtistAlbumsInGenreCount,
        CustomSmartPlaylistWindow,
        CustomSmartPlaylistCount,
    }

    /// Canned [`LibraryQueryStore`] fake standing in for the Application
    /// Store's Library collection in `SessionViews` seam tests: every
    /// query serves its configured field, records one
    /// [`LibraryQueryCall`], and fails on demand while listed in
    /// `failing`.
    ///
    /// Configuration happens before wiring; recordings accumulate behind an
    /// internal mutex because the port takes `&self`. Tests that must hand
    /// ownership to the seam share the cell: `Arc::clone` the `Arc` and box
    /// it — the shared-ownership forwarding implementation in
    /// [`riff_persistence::test_support`] carries the port across — or lock
    /// through the `Arc`.
    pub struct MockLibraryQueryStore {
        // --- canned answers -------------------------------------------------
        /// `get_track` answers keyed by id.
        pub library: std::collections::HashMap<TrackId, Track>,
        /// Rows served by `tracks_page`, in canonical order.
        pub flat: Vec<Track>,
        /// Rows served by `search_page`, in canonical order.
        pub search: Vec<Track>,
        /// Queries that `search_page` treats as matching.
        /// An empty list matches every query (permissive default); once
        /// populated, only listed queries return the canned rows/count.
        pub matching_searches: Vec<String>,
        /// Artists served by `all_artists` and by `artists_page`.
        pub artists: Vec<Artist>,
        /// Albums served by `artist_albums`.
        pub albums: Vec<Album>,
        /// Tracks served by `album_tracks`.
        pub album_tracks: Vec<Track>,
        /// `artist_albums` answers keyed by artist. Consulted first; a miss
        /// falls through to the flat `albums` answer.
        pub albums_by_artist: std::collections::HashMap<String, Vec<Album>>,
        /// `album_tracks` answers keyed by `(album artist, album title)`.
        /// Consulted first; a miss falls through to the flat `album_tracks`
        /// answer.
        pub tracks_by_album: std::collections::HashMap<(String, String), Vec<Track>>,
        /// Tracks served by `smart_playlist`.
        pub smart: Vec<Track>,
        /// Answer served by `library_counts`.
        pub library_counts: riff_backend::app::store::LibraryCounts,
        /// Answer served by `smart_list_counts`.
        pub smart_list_counts: Vec<(SmartPlaylistKind, usize)>,
        /// Answers served by `folder_track_count`, keyed by folder.
        pub folder_track_counts: std::collections::HashMap<PathBuf, usize>,
        /// Shared ignored duplicate pairs served by `duplicate_ignores`.
        pub duplicate_ignores: SharedIgnoredPairs,
        /// Answer served by `last_full_scan`.
        pub last_full_scan: Option<std::time::SystemTime>,
        /// A shared override for `last_full_scan`: a probe can move the
        /// stamp after construction and bump the Library generation, the way
        /// a completed scan records its summary.
        pub last_full_scan_shared: Option<Arc<Mutex<Option<std::time::SystemTime>>>>,
        /// Rows served by `genre_counts`.
        pub genre_counts: Vec<GenreCount>,
        /// Artists served by `artists_in_genre` and `artists_in_genre_page`
        /// for any genre.
        pub genre_artists: Vec<Artist>,
        /// Albums served by `artist_albums_in_genre` and
        /// `artist_albums_in_genre_page` for any artist/genre.
        pub genre_albums: Vec<Album>,
        /// Tracks served by `album_tracks_in_genre` for any album/genre.
        pub genre_album_tracks: Vec<Track>,
        /// Albums served by `hit_albums_page`, in canonical order.
        pub hit_albums: Vec<Album>,
        /// Artists served by `hit_artists_page`, name-ascending.
        pub hit_artists: Vec<Artist>,
        /// Tracks served by `album_hit_tracks` for any album.
        pub album_hit_tracks: Vec<Track>,
        /// Albums whose `album_is_name_hit` answers `true` (keys "artist - title").
        pub album_name_hits: Vec<String>,
        /// Artists whose `artist_is_name_hit` answers `true`.
        pub artist_name_hits: Vec<String>,
        /// Albums served by `hit_albums_in_genre`, in canonical order.
        pub hit_albums_in_genre: Vec<Album>,
        /// Artists served by `hit_artists_in_genre`, name-ascending.
        pub hit_artists_in_genre: Vec<Artist>,
        /// Tracks served by `album_hit_tracks_in_genre` for any album/genre.
        pub album_hit_tracks_in_genre: Vec<Track>,
        /// Rows served by `hit_genre_counts`.
        pub hit_genre_counts: Vec<GenreCount>,
        /// Albums served by `albums_page` (flat browsing order); the page
        /// slices this with the direction applied.
        pub paged_albums: Vec<Album>,
        /// Rows served by `genres_page`; the page slices this with the
        /// direction applied.
        pub paged_genres: Vec<GenreCount>,
        /// Answer served by `folder_has_audio`.
        pub folder_has_audio: bool,
        /// Answer served by `folder_has_search_match`.
        pub folder_search_match: bool,
        /// Ids served by `track_ids_in_folder_tree`.
        pub folder_tree_ids: Vec<TrackId>,
        /// Ids served by `track_ids_in_folder_tree`, keyed by the folder
        /// asked about. Consulted first, with `folder_tree_ids` as the
        /// fallback, so a fixture with several registered roots can scope
        /// each one's subtree separately.
        pub folder_tree_ids_by_root: std::collections::HashMap<PathBuf, Vec<TrackId>>,
        /// Tracks served by `tracks_in_folder`.
        pub folder_direct_tracks: Vec<Track>,
        /// Children served by `subdirs_with_audio` for any folder. A flat
        /// list answers the same children to every node, which is fine for a
        /// one-level tree and INFINITE for a deeper one — the app recurses
        /// into whatever `subdirs_with_audio` returns, so seed
        /// `folder_children_by_dir` for a tree with depth.
        pub folder_children: Vec<PathBuf>,
        /// Children served by `subdirs_with_audio`, keyed by the folder asked
        /// about. Consulted first, with `folder_children` as the fallback, so a
        /// fixture that needs a finite multi-level tree says which directories
        /// sit under which.
        pub folder_children_by_dir: std::collections::HashMap<PathBuf, Vec<PathBuf>>,
        /// Direct track rows served by `tracks_in_folder`, keyed by folder, for
        /// the same reason: one shared list repeats the same rows at every
        /// level of a tree.
        pub tracks_by_dir: std::collections::HashMap<PathBuf, Vec<Track>>,

        // --- value-picker reads ------------------------------------------------
        /// Answer served by `picker_texts` for any field id.
        pub picker_texts: Vec<String>,
        /// Answer served by `picker_numbers` for any field id.
        pub picker_numbers: Vec<i64>,
        /// Trees served by `smart_playlist_tree`, keyed by list id. An id that
        /// is not listed answers `None` — no row — which is the state most
        /// suites want.
        pub smart_playlist_trees: std::collections::HashMap<PlaylistId, SmartPlaylistTree>,
        /// Answer served by `custom_smart_playlists`, in the order the mock
        /// was loaded — the mock hands back creation order exactly as a test
        /// staged it.
        pub custom_smart_playlists: Vec<CustomSmartPlaylist>,
        /// A shared override for `custom_smart_playlists`: a probe can rename
        /// or delete a list after construction and bump the playlist
        /// generation, the way a change committed elsewhere reaches the
        /// editor's draft.
        pub custom_smart_playlists_shared: Option<Arc<Mutex<Vec<CustomSmartPlaylist>>>>,
        /// Rows served by `custom_smart_playlist_page`, sliced per window in
        /// list order (the total is the list's length). An empty list answers
        /// the empty Listing Page, which is all a suite that never opens a
        /// custom listing needs — the slice serves page mechanics only:
        /// which Tracks a tree actually matches is the store seam's proof,
        /// never this double's.
        pub custom_page: Vec<Track>,

        // --- failure injection -------------------------------------------------
        /// Queries that fail while listed here.
        pub failing: Vec<FailingQuery>,

        // --- recordings ---------------------------------------------------------
        /// Recorded queries, in call order. Internal: read through the
        /// accessors (`calls`, `window_calls`, `get_track_calls`,
        /// `count_of`) instead of touching this directly; it is `pub` only
        /// so test constructors can use `..Default::default()`.
        pub calls: Mutex<Vec<LibraryQueryCall>>,

        /// The session Library generation the port answers: a fresh counter
        /// this double keeps, which nothing bumps unless the owning suite
        /// bumps the handle it read through the port. Deliberately NOT a
        /// recorded query — the wiring read is not part of a listing's read
        /// log, and a test's `calls()` assertions stay exactly as they are.
        pub generation: StoreGeneration,
    }

    impl Default for MockLibraryQueryStore {
        fn default() -> Self {
            Self {
                library: std::collections::HashMap::new(),
                flat: Vec::new(),
                search: Vec::new(),
                matching_searches: Vec::new(),
                artists: Vec::new(),
                albums: Vec::new(),
                album_tracks: Vec::new(),
                albums_by_artist: std::collections::HashMap::new(),
                tracks_by_album: std::collections::HashMap::new(),
                smart: Vec::new(),
                library_counts: riff_backend::app::store::LibraryCounts::default(),
                smart_list_counts: Vec::new(),
                folder_track_counts: std::collections::HashMap::new(),
                duplicate_ignores: Arc::new(Mutex::new(Vec::new())),
                custom_smart_playlists_shared: None,
                last_full_scan: None,
                last_full_scan_shared: None,
                genre_counts: Vec::new(),
                genre_artists: Vec::new(),
                genre_albums: Vec::new(),
                genre_album_tracks: Vec::new(),
                hit_albums: Vec::new(),
                hit_artists: Vec::new(),
                album_hit_tracks: Vec::new(),
                album_name_hits: Vec::new(),
                artist_name_hits: Vec::new(),
                hit_albums_in_genre: Vec::new(),
                hit_artists_in_genre: Vec::new(),
                album_hit_tracks_in_genre: Vec::new(),
                hit_genre_counts: Vec::new(),
                paged_albums: Vec::new(),
                paged_genres: Vec::new(),
                folder_has_audio: true,
                folder_search_match: true,
                folder_tree_ids: Vec::new(),
                folder_tree_ids_by_root: std::collections::HashMap::new(),
                folder_direct_tracks: Vec::new(),
                folder_children: Vec::new(),
                folder_children_by_dir: std::collections::HashMap::new(),
                tracks_by_dir: std::collections::HashMap::new(),
                picker_texts: Vec::new(),
                picker_numbers: Vec::new(),
                smart_playlist_trees: std::collections::HashMap::new(),
                custom_smart_playlists: Vec::new(),
                custom_page: Vec::new(),
                failing: Vec::new(),
                calls: Mutex::new(Vec::new()),
                generation: StoreGeneration::new(),
            }
        }
    }

    impl MockLibraryQueryStore {
        /// Snapshot of every recorded query, in call order.
        #[must_use]
        pub fn calls(&self) -> Vec<LibraryQueryCall> {
            self.calls.lock().unwrap().clone()
        }

        /// Every bounded-window **row** read as its `(offset, limit)` pair —
        /// flat, search, and paged-browse listings alike — in call order.
        /// One entry per store read, and a listing's count read is *not* one:
        /// it asks for zero rows, so it is reported by [`Self::count_calls`]
        /// instead.
        #[must_use]
        pub fn window_calls(&self) -> Vec<(usize, usize)> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter_map(|call| match call {
                    // A keyset window resolves its anchor to the row offset in
                    // the listing, so a window read reports the same
                    // `(offset, limit)` pair a positional read would.
                    LibraryQueryCall::TracksAnchorPage(_, window, limit) if *limit > 0 => {
                        Some((self.flat_anchor_offset(window, *limit), *limit))
                    }
                    LibraryQueryCall::SearchAnchorPage(_, _, window, limit) if *limit > 0 => {
                        Some((anchor_offset(&self.search, window, *limit), *limit))
                    }
                    LibraryQueryCall::CustomSmartPlaylistAnchorPage(_, _, _, window, limit)
                        if *limit > 0 =>
                    {
                        Some((anchor_offset(&self.custom_page, window, *limit), *limit))
                    }
                    // The browse and hit anchor windows resolve their anchor to
                    // the row offset in the listing order (direction applied),
                    // so they report the same `(offset, limit)` pair the offset
                    // read would; key pages are walks, not window reads.
                    LibraryQueryCall::HitAlbumsAnchorPage(_, window, limit) if *limit > 0 => {
                        Some((
                            anchor_offset_by(&self.hit_albums, window, *limit, album_identity),
                            *limit,
                        ))
                    }
                    LibraryQueryCall::HitArtistsAnchorPage(_, window, limit) if *limit > 0 => {
                        Some((
                            anchor_offset_by(&self.hit_artists, window, *limit, artist_identity),
                            *limit,
                        ))
                    }
                    LibraryQueryCall::ArtistsAnchorPage(direction, window, limit) if *limit > 0 => {
                        Some((
                            anchor_offset_by(
                                &self.listing_rows(&self.artists, *direction),
                                window,
                                *limit,
                                artist_identity,
                            ),
                            *limit,
                        ))
                    }
                    LibraryQueryCall::AlbumsAnchorPage(direction, window, limit) if *limit > 0 => {
                        Some((
                            anchor_offset_by(
                                &self.listing_rows(&self.paged_albums, *direction),
                                window,
                                *limit,
                                album_identity,
                            ),
                            *limit,
                        ))
                    }
                    LibraryQueryCall::ArtistAlbumsInGenreAnchorPage(
                        _,
                        _,
                        direction,
                        window,
                        limit,
                    ) if *limit > 0 => Some((
                        anchor_offset_by(
                            &self.listing_rows(&self.genre_albums, *direction),
                            window,
                            *limit,
                            album_identity,
                        ),
                        *limit,
                    )),
                    LibraryQueryCall::GenresAnchorPage(direction, window, limit) if *limit > 0 => {
                        Some((
                            anchor_offset_by(
                                &self.listing_rows(&self.paged_genres, *direction),
                                window,
                                *limit,
                                genre_identity,
                            ),
                            *limit,
                        ))
                    }
                    LibraryQueryCall::ArtistsInGenreAnchorPage(_, direction, window, limit)
                        if *limit > 0 =>
                    {
                        Some((
                            anchor_offset_by(
                                &self.listing_rows(&self.genre_artists, *direction),
                                window,
                                *limit,
                                artist_identity,
                            ),
                            *limit,
                        ))
                    }
                    // Key pages are identity-only walks, not window reads.
                    _ => None,
                })
                .collect()
        }

        /// Every listing **count** read, in call order. A count read reaches
        /// the same page-read port call as a row read but asks for zero
        /// rows, which is what tells the two apart here and what
        /// `FailingQuery::*Count` gates.
        #[must_use]
        pub fn count_calls(&self) -> Vec<(usize, usize)> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter_map(|call| match call {
                    LibraryQueryCall::TracksAnchorPage(_, window, limit) if *limit == 0 => {
                        Some((self.flat_anchor_offset(window, *limit), *limit))
                    }
                    LibraryQueryCall::SearchAnchorPage(_, _, window, limit) if *limit == 0 => {
                        Some((anchor_offset(&self.search, window, *limit), *limit))
                    }
                    LibraryQueryCall::CustomSmartPlaylistAnchorPage(_, _, _, window, limit)
                        if *limit == 0 =>
                    {
                        Some((anchor_offset(&self.custom_page, window, *limit), *limit))
                    }
                    LibraryQueryCall::HitAlbumsAnchorPage(_, window, limit) if *limit == 0 => {
                        Some((
                            anchor_offset_by(&self.hit_albums, window, *limit, album_identity),
                            *limit,
                        ))
                    }
                    LibraryQueryCall::HitArtistsAnchorPage(_, window, limit) if *limit == 0 => {
                        Some((
                            anchor_offset_by(&self.hit_artists, window, *limit, artist_identity),
                            *limit,
                        ))
                    }
                    LibraryQueryCall::ArtistsAnchorPage(direction, window, limit)
                        if *limit == 0 =>
                    {
                        Some((
                            anchor_offset_by(
                                &self.listing_rows(&self.artists, *direction),
                                window,
                                *limit,
                                artist_identity,
                            ),
                            *limit,
                        ))
                    }
                    LibraryQueryCall::AlbumsAnchorPage(direction, window, limit) if *limit == 0 => {
                        Some((
                            anchor_offset_by(
                                &self.listing_rows(&self.paged_albums, *direction),
                                window,
                                *limit,
                                album_identity,
                            ),
                            *limit,
                        ))
                    }
                    LibraryQueryCall::ArtistAlbumsInGenreAnchorPage(
                        _,
                        _,
                        direction,
                        window,
                        limit,
                    ) if *limit == 0 => Some((
                        anchor_offset_by(
                            &self.listing_rows(&self.genre_albums, *direction),
                            window,
                            *limit,
                            album_identity,
                        ),
                        *limit,
                    )),
                    LibraryQueryCall::GenresAnchorPage(direction, window, limit) if *limit == 0 => {
                        Some((
                            anchor_offset_by(
                                &self.listing_rows(&self.paged_genres, *direction),
                                window,
                                *limit,
                                genre_identity,
                            ),
                            *limit,
                        ))
                    }
                    LibraryQueryCall::ArtistsInGenreAnchorPage(_, direction, window, limit)
                        if *limit == 0 =>
                    {
                        Some((
                            anchor_offset_by(
                                &self.listing_rows(&self.genre_artists, *direction),
                                window,
                                *limit,
                                artist_identity,
                            ),
                            *limit,
                        ))
                    }
                    _ => None,
                })
                .collect()
        }

        /// Every `get_track` id, in call order.
        #[must_use]
        pub fn get_track_calls(&self) -> Vec<TrackId> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter_map(|call| match call {
                    LibraryQueryCall::GetTrack(id) => Some(id.clone()),
                    _ => None,
                })
                .collect()
        }

        /// Every Custom Smart Playlist Listing Page read as
        /// `(order, needle, offset, limit)` — the compiled tree the read was
        /// asked for is on the recorded call itself for shape assertions.
        #[must_use]
        pub fn custom_page_calls(
            &self,
        ) -> Vec<(
            riff_persistence::store::TrackListOrder,
            Option<String>,
            usize,
            usize,
        )> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter_map(|call| match call {
                    // The Custom window resolves its anchor to the row offset
                    // in `custom_page`; key pages are identity-only walks, not
                    // windows.
                    LibraryQueryCall::CustomSmartPlaylistAnchorPage(
                        _,
                        order,
                        needle,
                        window,
                        limit,
                    ) => Some((
                        *order,
                        needle.clone(),
                        anchor_offset(&self.custom_page, window, *limit),
                        *limit,
                    )),
                    _ => None,
                })
                .collect()
        }

        /// Every Custom Smart Playlist tree read, as the list id it was
        /// asked about, in call order.
        #[must_use]
        pub fn smart_playlist_tree_calls(&self) -> Vec<PlaylistId> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter_map(|call| match call {
                    LibraryQueryCall::SmartPlaylistTree(id) => Some(id.clone()),
                    _ => None,
                })
                .collect()
        }

        /// How often each single-call query kind fired (counts only).
        #[must_use]
        pub fn count_of(&self, call: &LibraryQueryCall) -> usize {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|recorded| recorded == &call)
                .count()
        }

        fn record(&self, call: LibraryQueryCall) {
            self.calls.lock().unwrap().push(call);
        }

        /// Whether a paged-listing read of `limit` rows should fail.
        ///
        /// The seam reads a listing as two store reads, told apart by the
        /// limit each carried: a count read asks for zero rows, a row read
        /// for a whole window. So `window` gates the row read, `count` gates
        /// the count read, and a test can fail one while the other serves.
        fn page_fails(&self, window: FailingQuery, count: FailingQuery, limit: usize) -> bool {
            if limit == 0 {
                self.failing.contains(&count)
            } else {
                self.failing.contains(&window)
            }
        }

        /// Whether `query` counts as a match against the canned search rows.
        fn search_matches(&self, query: &str) -> bool {
            self.matching_searches.is_empty() || self.matching_searches.iter().any(|q| q == query)
        }

        /// Slice `rows` into one bounded window with the direction applied —
        /// the shared backing of the paged browse listing reads
        /// (artists, albums, genres, and the genre drill-downs all serve
        /// their canned list).
        /// The row offset a keyset window's anchor names in `flat` (the
        /// mock's listing order), so `window_calls` reports the same
        /// `(offset, limit)` pair the offset read would: `Start` is 0, an
        /// `after` anchor is one past its row, a `before` anchor is `limit`
        /// rows before it.
        fn flat_anchor_offset(
            &self,
            window: &riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> usize {
            anchor_offset(&self.flat, window, limit)
        }

        /// One keyset window of the canned `flat` rows, treated as already in
        /// the listing order: the rows after an anchor path, the rows before
        /// one returned in listing order, or the listing start, capped by
        /// `limit`. Mirrors the adapter's keyset predicate in Rust form.
        fn flat_anchor_window(
            &self,
            window: &riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Vec<Track> {
            anchor_slice(&self.flat, window, limit)
        }

        /// `rows` in the listing order for `direction`: the canned list is
        /// ascending, so a descending read is its exact reversal.
        fn listing_rows<T: Clone>(&self, rows: &[T], direction: SortDirection) -> Vec<T> {
            let mut rows = rows.to_vec();
            if direction == SortDirection::Descending {
                rows.reverse();
            }
            rows
        }
    }

    /// One keyset window of `rows` treated as already in listing order: the
    /// rows after an anchor path, the rows before one returned in listing
    /// order, or the listing start, capped by `limit`. The mock's Rust form of
    /// the adapter's keyset predicate, shared by the flat, search and Custom
    /// Smart Playlist anchor reads.
    fn anchor_slice(
        rows: &[Track],
        window: &riff_persistence::store::ListingWindow,
        limit: usize,
    ) -> Vec<Track> {
        use riff_persistence::store::ListingWindow;
        let (start, end) = match window {
            ListingWindow::Start => (0, limit.min(rows.len())),
            ListingWindow::After(anchor) => {
                let start = anchor_position(rows, &anchor.id);
                (start, start.saturating_add(limit).min(rows.len()))
            }
            ListingWindow::Before(anchor) => {
                let end = rows
                    .iter()
                    .position(|track| track.id.0 == anchor.id)
                    .unwrap_or(rows.len());
                (end.saturating_sub(limit), end)
            }
        };
        rows[start..end].to_vec()
    }

    /// The row offset an anchor names in `rows` (treated as listing order):
    /// `Start` is 0, an `after` anchor is one past its row, a `before` anchor
    /// is `limit` rows before it.
    fn anchor_offset(
        rows: &[Track],
        window: &riff_persistence::store::ListingWindow,
        limit: usize,
    ) -> usize {
        use riff_persistence::store::ListingWindow;
        match window {
            ListingWindow::Start => 0,
            ListingWindow::After(anchor) => anchor_position(rows, &anchor.id),
            ListingWindow::Before(anchor) => {
                let end = rows
                    .iter()
                    .position(|track| track.id.0 == anchor.id)
                    .unwrap_or(rows.len());
                end.saturating_sub(limit)
            }
        }
    }

    /// The index one past the row the anchor names, or the listing end when
    /// the anchor is absent.
    fn anchor_position(rows: &[Track], anchor: &str) -> usize {
        rows.iter()
            .position(|track| track.id.0 == anchor)
            .map_or(rows.len(), |position| position + 1)
    }

    /// One keyset window of `rows` (treated as already in listing order) by a
    /// caller-supplied identity function: the rows after an anchor, the rows
    /// before one returned in listing order, or the listing start, capped by
    /// `limit`. Shared by the browse and hit anchor reads.
    fn anchor_slice_by<T: Clone>(
        rows: &[T],
        window: &riff_persistence::store::ListingWindow,
        limit: usize,
        identity: impl Fn(&T) -> String,
    ) -> Vec<T> {
        use riff_persistence::store::ListingWindow;
        let (start, end) = match window {
            ListingWindow::Start => (0, limit.min(rows.len())),
            ListingWindow::After(anchor) => {
                let start = rows
                    .iter()
                    .position(|row| identity(row) == anchor.id)
                    .map_or(rows.len(), |position| position + 1);
                (start, start.saturating_add(limit).min(rows.len()))
            }
            ListingWindow::Before(anchor) => {
                let end = rows
                    .iter()
                    .position(|row| identity(row) == anchor.id)
                    .unwrap_or(rows.len());
                (end.saturating_sub(limit), end)
            }
        };
        rows[start..end].to_vec()
    }

    /// The row offset an anchor names in `rows` by a caller-supplied identity
    /// function: `Start` is 0, an `after` anchor is one past its row, a
    /// `before` anchor is `limit` rows before it.
    fn anchor_offset_by<T>(
        rows: &[T],
        window: &riff_persistence::store::ListingWindow,
        limit: usize,
        identity: impl Fn(&T) -> String,
    ) -> usize {
        use riff_persistence::store::ListingWindow;
        match window {
            ListingWindow::Start => 0,
            ListingWindow::After(anchor) => rows
                .iter()
                .position(|row| identity(row) == anchor.id)
                .map_or(rows.len(), |position| position + 1),
            ListingWindow::Before(anchor) => {
                let end = rows
                    .iter()
                    .position(|row| identity(row) == anchor.id)
                    .unwrap_or(rows.len());
                end.saturating_sub(limit)
            }
        }
    }

    /// The album identity the browse and hit album anchor reads name rows by.
    fn album_identity(album: &Album) -> String {
        riff_persistence::store::album_anchor_id(&album.artist, &album.title)
    }

    /// The artist identity the browse and hit artist anchor reads name rows by.
    fn artist_identity(artist: &Artist) -> String {
        artist.name.clone()
    }

    /// The genre identity the Genres root anchor reads name rows by.
    fn genre_identity(entry: &GenreCount) -> String {
        entry.genre.clone()
    }

    impl LibraryQueryStore for MockLibraryQueryStore {
        /// The mock's own session Library generation — fresh, and bumped by
        /// nothing unless the owning suite bumps the handle it read through
        /// the port. Deliberately not recorded in `calls`: the wiring read is
        /// not a listing read, and the recorded-query assertions stay as they
        /// are.
        fn library_generation(&self) -> StoreGeneration {
            self.generation.clone()
        }

        fn get_track(&self, id: &TrackId) -> Result<Option<Track>, StoreError> {
            self.record(LibraryQueryCall::GetTrack(id.clone()));
            if self.failing.contains(&FailingQuery::GetTrack) {
                return Err(StoreError::InvalidOperation("store boom".to_string()));
            }
            Ok(self.library.get(id).cloned())
        }

        fn metadata_version(&self) -> Result<u32, StoreError> {
            Ok(riff_persistence::track::METADATA_VERSION)
        }

        fn tracks_anchor_page(
            &self,
            order: riff_persistence::store::TrackListOrder,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<riff_persistence::store::Page<Track>, StoreError> {
            self.record(LibraryQueryCall::TracksAnchorPage(
                order,
                window.clone(),
                limit,
            ));
            if self.page_fails(FailingQuery::TracksWindow, FailingQuery::TracksCount, limit) {
                return Err(StoreError::InvalidOperation("loader boom".to_string()));
            }
            let total = self.flat.len();
            let rows = self.flat_anchor_window(&window, limit);
            Ok(riff_persistence::store::Page::new(total, rows))
        }

        fn tracks_keys_page(
            &self,
            order: riff_persistence::store::TrackListOrder,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<Vec<TrackId>, StoreError> {
            self.record(LibraryQueryCall::TracksKeysPage(
                order,
                window.clone(),
                limit,
            ));
            if self.page_fails(FailingQuery::TracksWindow, FailingQuery::TracksCount, limit) {
                return Err(StoreError::InvalidOperation("loader boom".to_string()));
            }
            Ok(self
                .flat_anchor_window(&window, limit)
                .into_iter()
                .map(|track| track.id)
                .collect())
        }

        fn library_counts(&self) -> Result<riff_backend::app::store::LibraryCounts, StoreError> {
            self.record(LibraryQueryCall::LibraryCounts);
            if self.failing.contains(&FailingQuery::LibraryCounts) {
                return Err(StoreError::InvalidOperation("counts boom".to_string()));
            }
            Ok(self.library_counts)
        }

        fn all_track_ids(&self) -> Result<Vec<TrackId>, StoreError> {
            self.record(LibraryQueryCall::AllTrackIds);
            Ok(self.flat.iter().map(|t| t.id.clone()).collect())
        }

        fn duplicate_ignores(&self) -> Result<Vec<(TrackId, TrackId)>, StoreError> {
            Ok(self.duplicate_ignores.lock().unwrap().clone())
        }

        fn search_anchor_page(
            &self,
            query: &str,
            order: riff_persistence::store::TrackListOrder,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<riff_persistence::store::Page<Track>, StoreError> {
            self.record(LibraryQueryCall::SearchAnchorPage(
                query.to_string(),
                order,
                window.clone(),
                limit,
            ));
            if self.page_fails(FailingQuery::SearchWindow, FailingQuery::SearchCount, limit) {
                return Err(StoreError::InvalidOperation("search boom".to_string()));
            }
            if !self.search_matches(query) {
                return Ok(riff_persistence::store::Page::new(0, Vec::new()));
            }
            let total = self.search.len();
            let rows = anchor_slice(&self.search, &window, limit);
            Ok(riff_persistence::store::Page::new(total, rows))
        }

        fn search_keys_page(
            &self,
            query: &str,
            order: riff_persistence::store::TrackListOrder,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<Vec<TrackId>, StoreError> {
            self.record(LibraryQueryCall::SearchKeysPage(
                query.to_string(),
                order,
                window.clone(),
                limit,
            ));
            if self.page_fails(FailingQuery::SearchWindow, FailingQuery::SearchCount, limit) {
                return Err(StoreError::InvalidOperation("search boom".to_string()));
            }
            if !self.search_matches(query) {
                return Ok(Vec::new());
            }
            Ok(anchor_slice(&self.search, &window, limit)
                .into_iter()
                .map(|track| track.id)
                .collect())
        }

        fn custom_smart_playlist_anchor_page(
            &self,
            tree: &riff_persistence::store::RuleTree,
            order: riff_persistence::store::TrackListOrder,
            needle: Option<&str>,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<riff_persistence::store::Page<Track>, StoreError> {
            self.record(LibraryQueryCall::CustomSmartPlaylistAnchorPage(
                tree.clone(),
                order,
                needle.map(str::to_string),
                window.clone(),
                limit,
            ));
            if self.page_fails(
                FailingQuery::CustomSmartPlaylistWindow,
                FailingQuery::CustomSmartPlaylistCount,
                limit,
            ) {
                return Err(StoreError::InvalidOperation(
                    "custom smart playlist boom".to_string(),
                ));
            }
            let total = self.custom_page.len();
            let rows = anchor_slice(&self.custom_page, &window, limit);
            Ok(riff_persistence::store::Page::new(total, rows))
        }

        fn custom_smart_playlist_keys_page(
            &self,
            tree: &riff_persistence::store::RuleTree,
            order: riff_persistence::store::TrackListOrder,
            needle: Option<&str>,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<Vec<TrackId>, StoreError> {
            self.record(LibraryQueryCall::CustomSmartPlaylistKeysPage(
                tree.clone(),
                order,
                needle.map(str::to_string),
                window.clone(),
                limit,
            ));
            if self.page_fails(
                FailingQuery::CustomSmartPlaylistWindow,
                FailingQuery::CustomSmartPlaylistCount,
                limit,
            ) {
                return Err(StoreError::InvalidOperation(
                    "custom smart playlist boom".to_string(),
                ));
            }
            Ok(anchor_slice(&self.custom_page, &window, limit)
                .into_iter()
                .map(|track| track.id)
                .collect())
        }

        fn all_artists(&self) -> Result<Vec<Artist>, StoreError> {
            self.record(LibraryQueryCall::AllArtists);
            if self.failing.contains(&FailingQuery::AllArtists) {
                return Err(StoreError::InvalidOperation("artists boom".to_string()));
            }
            Ok(self.artists.clone())
        }

        fn artist_albums(&self, artist: &str) -> Result<Vec<Album>, StoreError> {
            self.record(LibraryQueryCall::ArtistAlbums(artist.to_string()));
            if self.failing.contains(&FailingQuery::ArtistAlbums) {
                return Err(StoreError::InvalidOperation("albums boom".to_string()));
            }
            if let Some(albums) = self.albums_by_artist.get(artist) {
                return Ok(albums.clone());
            }
            Ok(self.albums.clone())
        }

        fn album_tracks(
            &self,
            album_artist: &str,
            album_title: &str,
        ) -> Result<Vec<Track>, StoreError> {
            self.record(LibraryQueryCall::AlbumTracks(
                album_artist.to_string(),
                album_title.to_string(),
            ));
            if let Some(tracks) = self
                .tracks_by_album
                .get(&(album_artist.to_string(), album_title.to_string()))
            {
                return Ok(tracks.clone());
            }
            Ok(self.album_tracks.clone())
        }

        fn folder_has_audio(&self, folder: &Path) -> Result<bool, StoreError> {
            self.record(LibraryQueryCall::FolderHasAudio(folder.to_path_buf()));
            Ok(self.folder_has_audio)
        }

        fn folder_has_search_match(&self, folder: &Path, query: &str) -> Result<bool, StoreError> {
            self.record(LibraryQueryCall::FolderHasSearchMatch(
                folder.to_path_buf(),
                query.to_string(),
            ));
            Ok(self.folder_search_match)
        }

        fn track_ids_in_folder_tree(&self, folder: &Path) -> Result<Vec<TrackId>, StoreError> {
            self.record(LibraryQueryCall::TrackIdsInFolderTree(folder.to_path_buf()));
            if self.failing.contains(&FailingQuery::TrackIdsInFolderTree) {
                return Err(StoreError::InvalidOperation("folder tree boom".to_string()));
            }
            Ok(self
                .folder_tree_ids_by_root
                .get(folder)
                .cloned()
                .unwrap_or_else(|| self.folder_tree_ids.clone()))
        }

        fn tracks_in_folder(&self, folder: &Path) -> Result<Vec<Track>, StoreError> {
            self.record(LibraryQueryCall::TracksInFolder(folder.to_path_buf()));
            Ok(self
                .tracks_by_dir
                .get(folder)
                .cloned()
                .unwrap_or_else(|| self.folder_direct_tracks.clone()))
        }

        fn folder_track_count(&self, folder: &Path) -> Result<usize, StoreError> {
            self.record(LibraryQueryCall::FolderTrackCount(folder.to_path_buf()));
            Ok(self.folder_track_counts.get(folder).copied().unwrap_or(0))
        }

        fn last_full_scan(
            &self,
        ) -> Result<Option<riff_backend::app::store::FullScanSummary>, StoreError> {
            self.record(LibraryQueryCall::LastFullScan);
            let stamp = self
                .last_full_scan_shared
                .as_ref()
                .map_or(self.last_full_scan, |cell| *lock_cell(cell));
            Ok(stamp.map(|at| riff_backend::app::store::FullScanSummary {
                at,
                files: 0,
                errors: 0,
            }))
        }

        fn subdirs_with_audio(&self, folder: &Path) -> Result<Vec<PathBuf>, StoreError> {
            self.record(LibraryQueryCall::SubdirsWithAudio(folder.to_path_buf()));
            Ok(self
                .folder_children_by_dir
                .get(folder)
                .cloned()
                .unwrap_or_else(|| self.folder_children.clone()))
        }

        fn smart_playlist(
            &self,
            kind: SmartPlaylistKind,
            limit: usize,
        ) -> Result<Vec<Track>, StoreError> {
            self.record(LibraryQueryCall::SmartPlaylist(kind, limit));
            if self.failing.contains(&FailingQuery::SmartPlaylist) {
                return Err(StoreError::InvalidOperation(
                    "smart playlist boom".to_string(),
                ));
            }
            Ok(self.smart.clone())
        }

        fn smart_list_counts(&self) -> Result<Vec<(SmartPlaylistKind, usize)>, StoreError> {
            self.record(LibraryQueryCall::SmartListCounts);
            Ok(self.smart_list_counts.clone())
        }

        fn genre_counts(&self) -> Result<Vec<GenreCount>, StoreError> {
            self.record(LibraryQueryCall::GenreCounts);
            if self.failing.contains(&FailingQuery::GenreCounts) {
                return Err(StoreError::InvalidOperation(
                    "genre counts boom".to_string(),
                ));
            }
            Ok(self.genre_counts.clone())
        }

        fn artists_in_genre(&self, genre: &str) -> Result<Vec<Artist>, StoreError> {
            self.record(LibraryQueryCall::ArtistsInGenre(genre.to_string()));
            Ok(self.genre_artists.clone())
        }

        fn artist_albums_in_genre(
            &self,
            artist: &str,
            genre: &str,
        ) -> Result<Vec<Album>, StoreError> {
            self.record(LibraryQueryCall::ArtistAlbumsInGenre(
                artist.to_string(),
                genre.to_string(),
            ));
            Ok(self.genre_albums.clone())
        }

        fn album_tracks_in_genre(
            &self,
            album_artist: &str,
            album_title: &str,
            genre: &str,
        ) -> Result<Vec<Track>, StoreError> {
            self.record(LibraryQueryCall::AlbumTracksInGenre(
                album_artist.to_string(),
                album_title.to_string(),
                genre.to_string(),
            ));
            Ok(self.genre_album_tracks.clone())
        }

        fn hit_albums_anchor_page(
            &self,
            query: &str,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<riff_persistence::store::Page<Album>, StoreError> {
            self.record(LibraryQueryCall::HitAlbumsAnchorPage(
                query.to_string(),
                window.clone(),
                limit,
            ));
            if self.page_fails(FailingQuery::HitAlbums, FailingQuery::HitAlbumsCount, limit) {
                return Err(StoreError::InvalidOperation("hit albums boom".to_string()));
            }
            if !self.search_matches(query) {
                return Ok(riff_persistence::store::Page::new(0, Vec::new()));
            }
            let total = self.hit_albums.len();
            let rows = anchor_slice_by(&self.hit_albums, &window, limit, album_identity);
            Ok(riff_persistence::store::Page::new(total, rows))
        }

        fn hit_albums_keys_page(
            &self,
            query: &str,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<Vec<String>, StoreError> {
            self.record(LibraryQueryCall::HitAlbumsKeysPage(
                query.to_string(),
                window.clone(),
                limit,
            ));
            if self.page_fails(FailingQuery::HitAlbums, FailingQuery::HitAlbumsCount, limit) {
                return Err(StoreError::InvalidOperation("hit albums boom".to_string()));
            }
            if !self.search_matches(query) {
                return Ok(Vec::new());
            }
            Ok(
                anchor_slice_by(&self.hit_albums, &window, limit, album_identity)
                    .into_iter()
                    .map(|album| album_identity(&album))
                    .collect(),
            )
        }

        fn hit_artists_anchor_page(
            &self,
            query: &str,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<riff_persistence::store::Page<Artist>, StoreError> {
            self.record(LibraryQueryCall::HitArtistsAnchorPage(
                query.to_string(),
                window.clone(),
                limit,
            ));
            if self.page_fails(
                FailingQuery::HitArtists,
                FailingQuery::HitArtistsCount,
                limit,
            ) {
                return Err(StoreError::InvalidOperation("hit artists boom".to_string()));
            }
            if !self.search_matches(query) {
                return Ok(riff_persistence::store::Page::new(0, Vec::new()));
            }
            let total = self.hit_artists.len();
            let rows = anchor_slice_by(&self.hit_artists, &window, limit, artist_identity);
            Ok(riff_persistence::store::Page::new(total, rows))
        }

        fn hit_artists_keys_page(
            &self,
            query: &str,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<Vec<String>, StoreError> {
            self.record(LibraryQueryCall::HitArtistsKeysPage(
                query.to_string(),
                window.clone(),
                limit,
            ));
            if self.page_fails(
                FailingQuery::HitArtists,
                FailingQuery::HitArtistsCount,
                limit,
            ) {
                return Err(StoreError::InvalidOperation("hit artists boom".to_string()));
            }
            if !self.search_matches(query) {
                return Ok(Vec::new());
            }
            Ok(
                anchor_slice_by(&self.hit_artists, &window, limit, artist_identity)
                    .into_iter()
                    .map(|artist| artist_identity(&artist))
                    .collect(),
            )
        }

        fn album_hit_tracks(
            &self,
            album_artist: &str,
            album_title: &str,
            query: &str,
        ) -> Result<Vec<Track>, StoreError> {
            self.record(LibraryQueryCall::AlbumHitTracks(
                album_artist.to_string(),
                album_title.to_string(),
            ));
            if self.failing.contains(&FailingQuery::AlbumHitTracks) {
                return Err(StoreError::InvalidOperation(
                    "album hit tracks boom".to_string(),
                ));
            }
            if !self.search_matches(query) {
                return Ok(Vec::new());
            }
            Ok(self.album_hit_tracks.clone())
        }

        fn album_is_name_hit(
            &self,
            album_artist: &str,
            album_title: &str,
            query: &str,
        ) -> Result<bool, StoreError> {
            self.record(LibraryQueryCall::AlbumIsNameHit(
                album_artist.to_string(),
                album_title.to_string(),
            ));
            if self.failing.contains(&FailingQuery::AlbumIsNameHit) {
                return Err(StoreError::InvalidOperation(
                    "album name hit boom".to_string(),
                ));
            }
            if !self.search_matches(query) {
                return Ok(false);
            }
            Ok(self
                .album_name_hits
                .contains(&format!("{album_artist} - {album_title}")))
        }

        fn artist_is_name_hit(&self, artist: &str, query: &str) -> Result<bool, StoreError> {
            self.record(LibraryQueryCall::ArtistIsNameHit(artist.to_string()));
            if self.failing.contains(&FailingQuery::ArtistIsNameHit) {
                return Err(StoreError::InvalidOperation(
                    "artist name hit boom".to_string(),
                ));
            }
            if !self.search_matches(query) {
                return Ok(false);
            }
            Ok(self.artist_name_hits.contains(&artist.to_string()))
        }

        fn hit_albums_in_genre(&self, genre: &str, query: &str) -> Result<Vec<Album>, StoreError> {
            self.record(LibraryQueryCall::HitAlbumsInGenre(
                genre.to_string(),
                query.to_string(),
            ));
            if self.failing.contains(&FailingQuery::HitAlbumsInGenre) {
                return Err(StoreError::InvalidOperation(
                    "hit albums in genre boom".to_string(),
                ));
            }
            if !self.search_matches(query) {
                return Ok(Vec::new());
            }
            Ok(self.hit_albums_in_genre.clone())
        }

        fn hit_artists_in_genre(
            &self,
            genre: &str,
            query: &str,
        ) -> Result<Vec<Artist>, StoreError> {
            self.record(LibraryQueryCall::HitArtistsInGenre(
                genre.to_string(),
                query.to_string(),
            ));
            if self.failing.contains(&FailingQuery::HitArtistsInGenre) {
                return Err(StoreError::InvalidOperation(
                    "hit artists in genre boom".to_string(),
                ));
            }
            if !self.search_matches(query) {
                return Ok(Vec::new());
            }
            Ok(self.hit_artists_in_genre.clone())
        }

        fn album_hit_tracks_in_genre(
            &self,
            album_artist: &str,
            album_title: &str,
            genre: &str,
            query: &str,
        ) -> Result<Vec<Track>, StoreError> {
            self.record(LibraryQueryCall::AlbumHitTracksInGenre(
                album_artist.to_string(),
                album_title.to_string(),
                genre.to_string(),
            ));
            if self.failing.contains(&FailingQuery::AlbumHitTracksInGenre) {
                return Err(StoreError::InvalidOperation(
                    "album hit tracks in genre boom".to_string(),
                ));
            }
            if !self.search_matches(query) {
                return Ok(Vec::new());
            }
            Ok(self.album_hit_tracks_in_genre.clone())
        }

        fn hit_genre_counts(&self, query: &str) -> Result<Vec<GenreCount>, StoreError> {
            self.record(LibraryQueryCall::HitGenreCounts);
            if self.failing.contains(&FailingQuery::HitGenreCounts) {
                return Err(StoreError::InvalidOperation(
                    "hit genre counts boom".to_string(),
                ));
            }
            if !self.search_matches(query) {
                return Ok(Vec::new());
            }
            Ok(self.hit_genre_counts.clone())
        }

        fn artists_anchor_page(
            &self,
            direction: SortDirection,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<riff_persistence::store::Page<Artist>, StoreError> {
            self.record(LibraryQueryCall::ArtistsAnchorPage(
                direction,
                window.clone(),
                limit,
            ));
            if self.page_fails(
                FailingQuery::ArtistsWindow,
                FailingQuery::ArtistsCount,
                limit,
            ) {
                return Err(StoreError::InvalidOperation(
                    "artists listing boom".to_string(),
                ));
            }
            let total = self.artists.len();
            let rows = anchor_slice_by(
                &self.listing_rows(&self.artists, direction),
                &window,
                limit,
                artist_identity,
            );
            Ok(riff_persistence::store::Page::new(total, rows))
        }

        fn artists_keys_page(
            &self,
            direction: SortDirection,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<Vec<String>, StoreError> {
            self.record(LibraryQueryCall::ArtistsKeysPage(
                direction,
                window.clone(),
                limit,
            ));
            if self.page_fails(
                FailingQuery::ArtistsWindow,
                FailingQuery::ArtistsCount,
                limit,
            ) {
                return Err(StoreError::InvalidOperation(
                    "artists listing boom".to_string(),
                ));
            }
            Ok(anchor_slice_by(
                &self.listing_rows(&self.artists, direction),
                &window,
                limit,
                artist_identity,
            )
            .into_iter()
            .map(|artist| artist_identity(&artist))
            .collect())
        }

        fn albums_anchor_page(
            &self,
            direction: SortDirection,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<riff_persistence::store::Page<Album>, StoreError> {
            self.record(LibraryQueryCall::AlbumsAnchorPage(
                direction,
                window.clone(),
                limit,
            ));
            if self.page_fails(FailingQuery::AlbumsWindow, FailingQuery::AlbumsCount, limit) {
                return Err(StoreError::InvalidOperation(
                    "albums listing boom".to_string(),
                ));
            }
            let total = self.paged_albums.len();
            let rows = anchor_slice_by(
                &self.listing_rows(&self.paged_albums, direction),
                &window,
                limit,
                album_identity,
            );
            Ok(riff_persistence::store::Page::new(total, rows))
        }

        fn albums_keys_page(
            &self,
            direction: SortDirection,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<Vec<String>, StoreError> {
            self.record(LibraryQueryCall::AlbumsKeysPage(
                direction,
                window.clone(),
                limit,
            ));
            if self.page_fails(FailingQuery::AlbumsWindow, FailingQuery::AlbumsCount, limit) {
                return Err(StoreError::InvalidOperation(
                    "albums listing boom".to_string(),
                ));
            }
            Ok(anchor_slice_by(
                &self.listing_rows(&self.paged_albums, direction),
                &window,
                limit,
                album_identity,
            )
            .into_iter()
            .map(|album| album_identity(&album))
            .collect())
        }

        fn genres_anchor_page(
            &self,
            direction: SortDirection,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<riff_persistence::store::Page<GenreCount>, StoreError> {
            self.record(LibraryQueryCall::GenresAnchorPage(
                direction,
                window.clone(),
                limit,
            ));
            if self.page_fails(FailingQuery::GenresWindow, FailingQuery::GenresCount, limit) {
                return Err(StoreError::InvalidOperation(
                    "genres listing boom".to_string(),
                ));
            }
            let total = self.paged_genres.len();
            let rows = anchor_slice_by(
                &self.listing_rows(&self.paged_genres, direction),
                &window,
                limit,
                genre_identity,
            );
            Ok(riff_persistence::store::Page::new(total, rows))
        }

        fn genres_keys_page(
            &self,
            direction: SortDirection,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<Vec<String>, StoreError> {
            self.record(LibraryQueryCall::GenresKeysPage(
                direction,
                window.clone(),
                limit,
            ));
            if self.page_fails(FailingQuery::GenresWindow, FailingQuery::GenresCount, limit) {
                return Err(StoreError::InvalidOperation(
                    "genres listing boom".to_string(),
                ));
            }
            Ok(anchor_slice_by(
                &self.listing_rows(&self.paged_genres, direction),
                &window,
                limit,
                genre_identity,
            )
            .into_iter()
            .map(|entry| genre_identity(&entry))
            .collect())
        }

        fn artists_in_genre_anchor_page(
            &self,
            genre: &str,
            direction: SortDirection,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<riff_persistence::store::Page<Artist>, StoreError> {
            self.record(LibraryQueryCall::ArtistsInGenreAnchorPage(
                genre.to_string(),
                direction,
                window.clone(),
                limit,
            ));
            if self.page_fails(
                FailingQuery::ArtistsInGenreWindow,
                FailingQuery::ArtistsInGenreCount,
                limit,
            ) {
                return Err(StoreError::InvalidOperation(
                    "genre artists listing boom".to_string(),
                ));
            }
            let total = self.genre_artists.len();
            let rows = anchor_slice_by(
                &self.listing_rows(&self.genre_artists, direction),
                &window,
                limit,
                artist_identity,
            );
            Ok(riff_persistence::store::Page::new(total, rows))
        }

        fn artists_in_genre_keys_page(
            &self,
            genre: &str,
            direction: SortDirection,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<Vec<String>, StoreError> {
            self.record(LibraryQueryCall::ArtistsInGenreKeysPage(
                genre.to_string(),
                direction,
                window.clone(),
                limit,
            ));
            if self.page_fails(
                FailingQuery::ArtistsInGenreWindow,
                FailingQuery::ArtistsInGenreCount,
                limit,
            ) {
                return Err(StoreError::InvalidOperation(
                    "genre artists listing boom".to_string(),
                ));
            }
            Ok(anchor_slice_by(
                &self.listing_rows(&self.genre_artists, direction),
                &window,
                limit,
                artist_identity,
            )
            .into_iter()
            .map(|artist| artist_identity(&artist))
            .collect())
        }

        fn artist_albums_in_genre_anchor_page(
            &self,
            artist: &str,
            genre: &str,
            direction: SortDirection,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<riff_persistence::store::Page<Album>, StoreError> {
            self.record(LibraryQueryCall::ArtistAlbumsInGenreAnchorPage(
                artist.to_string(),
                genre.to_string(),
                direction,
                window.clone(),
                limit,
            ));
            if self.page_fails(
                FailingQuery::ArtistAlbumsInGenreWindow,
                FailingQuery::ArtistAlbumsInGenreCount,
                limit,
            ) {
                return Err(StoreError::InvalidOperation(
                    "genre album listing boom".to_string(),
                ));
            }
            let total = self.genre_albums.len();
            let rows = anchor_slice_by(
                &self.listing_rows(&self.genre_albums, direction),
                &window,
                limit,
                album_identity,
            );
            Ok(riff_persistence::store::Page::new(total, rows))
        }

        fn artist_albums_in_genre_keys_page(
            &self,
            artist: &str,
            genre: &str,
            direction: SortDirection,
            window: riff_persistence::store::ListingWindow,
            limit: usize,
        ) -> Result<Vec<String>, StoreError> {
            self.record(LibraryQueryCall::ArtistAlbumsInGenreKeysPage(
                artist.to_string(),
                genre.to_string(),
                direction,
                window.clone(),
                limit,
            ));
            if self.page_fails(
                FailingQuery::ArtistAlbumsInGenreWindow,
                FailingQuery::ArtistAlbumsInGenreCount,
                limit,
            ) {
                return Err(StoreError::InvalidOperation(
                    "genre album listing boom".to_string(),
                ));
            }
            Ok(anchor_slice_by(
                &self.listing_rows(&self.genre_albums, direction),
                &window,
                limit,
                album_identity,
            )
            .into_iter()
            .map(|album| album_identity(&album))
            .collect())
        }

        /// Records the field id and the bound it was asked for, so a suite can
        /// pin the read's cadence (one per picker open, never per frame). The
        /// canned answer is shape-independent: `MockLibraryQueryStore` serves
        /// the same list whatever the id, because which ids a real store
        /// catalogues is the adapter's own test's question.
        fn picker_texts(&self, field_id: &str, limit: usize) -> Result<Vec<String>, StoreError> {
            self.record(LibraryQueryCall::PickerTexts(field_id.to_string(), limit));
            if self.failing.contains(&FailingQuery::PickerTexts) {
                return Err(StoreError::InvalidOperation(
                    "picker texts boom".to_string(),
                ));
            }
            Ok(self.picker_texts.iter().take(limit).cloned().collect())
        }

        fn picker_numbers(&self, field_id: &str, limit: usize) -> Result<Vec<i64>, StoreError> {
            self.record(LibraryQueryCall::PickerNumbers(field_id.to_string(), limit));
            if self.failing.contains(&FailingQuery::PickerNumbers) {
                return Err(StoreError::InvalidOperation(
                    "picker numbers boom".to_string(),
                ));
            }
            Ok(self.picker_numbers.iter().take(limit).copied().collect())
        }

        /// Records the list id it was asked about and serves the seeded tree, or
        /// `None` for a list the suite did not seed. Which ids a real store has
        /// is the adapter's own test's question, not this double's.
        fn smart_playlist_tree(
            &self,
            id: &PlaylistId,
        ) -> Result<Option<SmartPlaylistTree>, StoreError> {
            self.record(LibraryQueryCall::SmartPlaylistTree(id.clone()));
            if self.failing.contains(&FailingQuery::SmartPlaylistTree) {
                return Err(StoreError::InvalidOperation(
                    "rule tree read boom".to_string(),
                ));
            }
            Ok(self.smart_playlist_trees.get(id).cloned())
        }

        fn custom_smart_playlists(&self) -> Result<Vec<CustomSmartPlaylist>, StoreError> {
            self.record(LibraryQueryCall::CustomSmartPlaylists);
            if self.failing.contains(&FailingQuery::CustomSmartPlaylists) {
                return Err(StoreError::InvalidOperation(
                    "custom list enumeration read boom".to_string(),
                ));
            }
            Ok(self.custom_smart_playlists_shared.as_ref().map_or_else(
                || self.custom_smart_playlists.clone(),
                |cell| lock_cell(cell).clone(),
            ))
        }
    }

    /// Scripted [`Scans`] front end for UI tests that drive `RiffApp`: the
    /// test queues the outcomes the app will poll, and the mock records the
    /// paths the app asked for, asked to cancel, and the cancel-all count.
    /// `request`/`cancel` stay fire-and-forget; `poll` hands back the queue
    /// and empties it.
    ///
    /// `Clone` shares the queue, active set, and recordings, so a test keeps
    /// a handle after boxing another clone into the app. `is_scanning` reads
    /// the shared set: `set_scanning` models an in-flight picker or watcher
    /// scan without a real worker. `cancel`/`cancel_root` clear the modelled
    /// in-flight set and publish no outcome, mirroring the scan service's
    /// cancellation contract.
    #[derive(Clone, Default)]
    pub struct MockScans {
        /// Outcomes the next `poll` returns, oldest first.
        pub queued: Arc<Mutex<Vec<riff_library::app::scan_service::ScanOutcome>>>,
        /// Every path `request` or `request_manual` was called with, in call
        /// order.
        pub requested: Arc<Mutex<Vec<PathBuf>>>,
        /// The paths the service reports as in flight.
        pub scanning: Arc<Mutex<HashSet<PathBuf>>>,
        /// How many times `cancel` (every root) was called.
        pub cancel_all_calls: Arc<Mutex<usize>>,
        /// Every path `cancel_root` was called with, in call order.
        pub cancelled_roots: Arc<Mutex<Vec<PathBuf>>>,
    }

    impl MockScans {
        /// Queue one outcome for the app's next `poll`.
        pub fn queue(&self, outcome: riff_library::app::scan_service::ScanOutcome) {
            lock_cell(&self.queued).push(outcome);
        }

        /// The paths `request` was called with so far.
        pub fn requested_paths(&self) -> Vec<PathBuf> {
            lock_cell(&self.requested).clone()
        }

        /// Mark a path in flight (or settled) for `is_scanning`.
        pub fn set_scanning(&self, path: impl Into<PathBuf>, scanning: bool) {
            let path = path.into();
            let mut active = lock_cell(&self.scanning);
            if scanning {
                active.insert(path);
            } else {
                active.remove(&path);
            }
        }

        /// The paths the service reports as in flight, sorted for deterministic
        /// readouts.
        #[must_use]
        pub fn scanning_paths(&self) -> Vec<PathBuf> {
            let mut paths: Vec<PathBuf> = lock_cell(&self.scanning).iter().cloned().collect();
            paths.sort();
            paths
        }

        /// How many times `cancel` (every running root) was called.
        #[must_use]
        pub fn cancel_all_count(&self) -> usize {
            *lock_cell(&self.cancel_all_calls)
        }

        /// The paths `cancel_root` was called with so far, in call order.
        #[must_use]
        pub fn cancelled_root_paths(&self) -> Vec<PathBuf> {
            lock_cell(&self.cancelled_roots).clone()
        }
    }

    /// Scripted [`RelocationPreviewStore`] for UI and runtime tests: records
    /// every preview request and commit plan, serves queued preview and
    /// commit results, and synthesizes a confirmable empty preview and a
    /// no-op commit when nothing is queued. `Clone` shares the same queues
    /// and recordings.
    #[derive(Clone, Default)]
    pub struct MockRelocations {
        previews: Arc<Mutex<VecDeque<Result<RelocationPreview, StoreError>>>>,
        commits: Arc<Mutex<VecDeque<Result<RelocationResult, StoreError>>>>,
        preview_requests: Arc<Mutex<Vec<RelocationRequest>>>,
        commit_plans: Arc<Mutex<Vec<RelocationPlan>>>,
        outcomes: Arc<Mutex<VecDeque<RelocationOutcome>>>,
        library: Option<Arc<Mutex<LibrarySession>>>,
    }

    impl MockRelocations {
        /// A mock service wired to `library` so a submitted preview job is
        /// built from the live Library Session and answered synchronously
        /// from the mock's scripted store previews (the pump drains the
        /// queued outcome on its next tick).
        #[must_use]
        pub fn for_library(library: Arc<Mutex<LibrarySession>>) -> Self {
            Self {
                library: Some(library),
                ..Self::default()
            }
        }
        /// Queue one preview result for the next `preview_relocation`.
        pub fn serve_preview(&self, result: Result<RelocationPreview, StoreError>) {
            lock_cell(&self.previews).push_back(result);
        }

        /// Queue one commit result for the next `commit_relocation`.
        pub fn serve_commit(&self, result: Result<RelocationResult, StoreError>) {
            lock_cell(&self.commits).push_back(result);
        }

        /// Every preview request this mock received, in call order.
        #[must_use]
        pub fn preview_requests(&self) -> Vec<RelocationRequest> {
            lock_cell(&self.preview_requests).clone()
        }

        /// Every commit plan this mock received, in call order.
        #[must_use]
        pub fn commit_plans(&self) -> Vec<RelocationPlan> {
            lock_cell(&self.commit_plans).clone()
        }
    }

    impl Relocations for MockRelocations {
        fn request_preview(&self, request: RelocationPreviewRequest) {
            let Some(library) = &self.library else {
                lock_cell(&self.outcomes).push_back(RelocationOutcome::PreviewFailed {
                    library_path_id: request.library_path_id,
                    error: RelocationError::Stale("mock has no Library Session".to_owned()),
                });
                return;
            };
            let job = {
                let session = lock_cell(library);
                relocation_preview_job(
                    &session.library_paths,
                    &request.library_path_id,
                    &request.candidate,
                )
            };
            match job {
                Ok(job) => {
                    match <Self as RelocationPreviewStore>::preview_relocation(self, &job.request) {
                        Ok(preview) => {
                            lock_cell(&self.outcomes).push_back(RelocationOutcome::PreviewReady {
                                draft: RelocationDraft {
                                    library_path_id: job.library_path_id,
                                    label: job.label,
                                    request: job.request,
                                    preview,
                                    candidate_identity: job.candidate_identity,
                                },
                            })
                        }
                        Err(error) => {
                            lock_cell(&self.outcomes).push_back(RelocationOutcome::PreviewFailed {
                                library_path_id: request.library_path_id,
                                error: RelocationError::PreviewFailed {
                                    label: job.label,
                                    error,
                                },
                            })
                        }
                    }
                }
                Err(error) => {
                    lock_cell(&self.outcomes).push_back(RelocationOutcome::PreviewFailed {
                        library_path_id: request.library_path_id,
                        error,
                    })
                }
            }
        }

        fn request_confirm(&self, draft: RelocationDraft) {
            lock_cell(&self.outcomes).push_back(RelocationOutcome::ConfirmFailed {
                draft,
                error: RelocationError::Stale("mock confirm is not supported".to_owned()),
            });
        }

        fn poll(&self) -> Option<RelocationOutcome> {
            lock_cell(&self.outcomes).pop_front()
        }

        fn block_reason(&self, _draft: &RelocationDraft) -> Option<String> {
            None
        }
    }

    impl RelocationPreviewStore for MockRelocations {
        fn preview_relocation(
            &self,
            request: &RelocationRequest,
        ) -> Result<RelocationPreview, StoreError> {
            lock_cell(&self.preview_requests).push(request.clone());
            if let Some(result) = lock_cell(&self.previews).pop_front() {
                return result;
            }
            Ok(RelocationPreview {
                library_path_id: request.library_path_id.clone(),
                old_root: request.old_root.clone(),
                new_root: request.new_root.clone(),
                volume_identity: request.expected_identity.clone(),
                policy: request.new_policy,
                rewrites: Vec::new(),
                track_count: 0,
                playlist_entry_count: 0,
                fingerprint_count: 0,
                fidelity_count: 0,
                duplicate_edge_count: 0,
                missing_files: 0,
                collisions: Vec::new(),
            })
        }

        fn commit_relocation(
            &mut self,
            plan: &RelocationPlan,
        ) -> Result<RelocationResult, StoreError> {
            lock_cell(&self.commit_plans).push(plan.clone());
            if let Some(result) = lock_cell(&self.commits).pop_front() {
                return result;
            }
            Ok(RelocationResult::default())
        }
    }

    /// Lock a mock's shared cell, tolerating poisoning: one failing test must
    /// not cascade into every later test through a poisoned mock.
    pub(crate) fn lock_cell<T>(cell: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        cell.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Recording [`TagEdits`] fake: captures every submitted request and
    /// yields scripted outcomes from `poll` in order. `Clone` is a second
    /// inspection handle over the same shared state, so the controller can
    /// own one while the test inspects the other.
    #[derive(Clone)]
    pub struct FakeTagEdits {
        submitted: Arc<Mutex<Vec<TagEditRequest>>>,
        outcomes: Arc<Mutex<std::collections::VecDeque<TagEditOutcome>>>,
    }

    impl FakeTagEdits {
        pub fn new() -> Self {
            Self {
                submitted: Arc::new(Mutex::new(Vec::new())),
                outcomes: Arc::new(Mutex::new(std::collections::VecDeque::new())),
            }
        }

        /// A fake that yields `outcomes` from `poll` in order.
        pub fn with_outcomes(outcomes: Vec<TagEditOutcome>) -> Self {
            let fake = Self::new();
            *lock_cell(&fake.outcomes) = outcomes.into();
            fake
        }

        /// Queue one outcome after construction: the pump settles a batch
        /// only when the test serves the outcomes, so a probe button can
        /// land them after the inspector has closed.
        pub fn serve_outcome(&self, outcome: TagEditOutcome) {
            lock_cell(&self.outcomes).push_back(outcome);
        }

        pub fn requests(&self) -> Vec<TagEditRequest> {
            lock_cell(&self.submitted).clone()
        }
    }

    impl Default for FakeTagEdits {
        fn default() -> Self {
            Self::new()
        }
    }

    impl TagEdits for FakeTagEdits {
        fn submit(&self, request: TagEditRequest) {
            lock_cell(&self.submitted).push(request);
        }

        fn poll(&self) -> Option<TagEditOutcome> {
            lock_cell(&self.outcomes).pop_front()
        }
    }

    /// A [`Passes`](riff_backend::app::pass_service::Passes) that records every
    /// submission, so a menu test can assert exactly which pass command its
    /// item chose. Cloned handles share the recording and the scripted
    /// outcomes, so a probe can serve a report from a press target.
    #[derive(Default, Clone)]
    pub struct RecordingPasses {
        pub submitted: Arc<Mutex<Vec<riff_backend::app::replaygain_pass::PassCommand>>>,
        outcomes: Arc<Mutex<VecDeque<riff_backend::app::replaygain_pass::PassReport>>>,
        progress: Arc<Mutex<(usize, usize)>>,
        running: Arc<AtomicBool>,
    }

    impl RecordingPasses {
        /// Model a pass in flight: `is_running` answers `running` until set
        /// back to `false`.
        pub fn set_running(&self, running: bool) {
            self.running.store(running, Ordering::SeqCst);
        }
        /// Serve one settled report from the next `poll`.
        pub fn serve_report(&self, report: riff_backend::app::replaygain_pass::PassReport) {
            lock_cell(&self.outcomes).push_back(report);
        }

        /// A recorder that already has one settled report queued.
        pub fn with_report(report: riff_backend::app::replaygain_pass::PassReport) -> Self {
            let passes = Self::default();
            passes.serve_report(report);
            passes
        }

        /// Set the `(done, total)` the next `poll_progress` answers.
        pub fn serve_progress(&self, done: usize, total: usize) {
            *lock_cell(&self.progress) = (done, total);
        }
    }

    impl riff_backend::app::pass_service::Passes for crate::mocks::RecordingPasses {
        fn submit(&self, command: riff_backend::app::replaygain_pass::PassCommand) {
            lock_cell(&self.submitted).push(command);
        }
        fn cancel(&self) {}
        fn is_running(&self) -> bool {
            self.running.load(Ordering::SeqCst)
        }
        fn poll(&self) -> Option<riff_backend::app::replaygain_pass::PassReport> {
            lock_cell(&self.outcomes).pop_front()
        }
        fn poll_progress(&self) -> (usize, usize) {
            *lock_cell(&self.progress)
        }
    }

    /// A minimal Fidelity inspect front end for headless runtimes: it accepts
    /// requests and settles nothing. Tests that drive the real inspect worker
    /// wire [`FidelityInspectHandle`] directly.
    pub struct NoopFidelityInspect;

    /// A scripted Fidelity inspect front end: records every request and
    /// serves queued results from `poll`, so a headless probe can hold a
    /// request loading, settle a success or failure, or hand back a result
    /// for a Track the pane no longer shows.
    #[derive(Default, Clone)]
    pub struct ScriptedFidelityInspect {
        requested: Arc<Mutex<Vec<TrackId>>>,
        results: Arc<
            Mutex<VecDeque<riff_backend::app::fidelity_inspect_service::FidelityInspectResult>>,
        >,
    }

    impl ScriptedFidelityInspect {
        /// Queue one settled result for the next `poll`.
        pub fn serve(
            &self,
            result: riff_backend::app::fidelity_inspect_service::FidelityInspectResult,
        ) {
            lock_cell(&self.results).push_back(result);
        }

        /// Every Track id `inspect` was asked for, in call order.
        pub fn requests(&self) -> Vec<TrackId> {
            lock_cell(&self.requested).clone()
        }
    }

    impl riff_backend::app::fidelity_inspect_service::FidelityInspectService
        for crate::mocks::ScriptedFidelityInspect
    {
        fn inspect(&self, track_id: TrackId) {
            lock_cell(&self.requested).push(track_id);
        }

        fn poll(
            &self,
        ) -> Option<riff_backend::app::fidelity_inspect_service::FidelityInspectResult> {
            lock_cell(&self.results).pop_front()
        }
    }

    impl riff_backend::app::fidelity_inspect_service::FidelityInspectService for NoopFidelityInspect {
        fn inspect(&self, _track_id: TrackId) {}

        fn poll(
            &self,
        ) -> Option<riff_backend::app::fidelity_inspect_service::FidelityInspectResult> {
            None
        }
    }

    /// A [`Fingerprints`](riff_backend::app::fingerprint_service::Fingerprints)
    /// that records every submission and serves scripted outcomes, so a probe
    /// can drive the Fingerprint Pass seam without a worker thread.
    #[derive(Default, Clone)]
    pub struct RecordingFingerprints {
        pub submitted: Arc<Mutex<Vec<riff_backend::app::fingerprint_service::FingerprintCommand>>>,
        outcomes: Arc<Mutex<VecDeque<riff_backend::app::fingerprint_pass::FingerprintPassReport>>>,
        clears: Arc<Mutex<VecDeque<riff_backend::app::fingerprint_service::ClearReport>>>,
        progress: Arc<Mutex<(usize, usize)>>,
        running: Arc<AtomicBool>,
        cancelled: Arc<AtomicUsize>,
    }

    impl RecordingFingerprints {
        /// Serve one settled report from the next `poll`.
        pub fn serve_report(
            &self,
            report: riff_backend::app::fingerprint_pass::FingerprintPassReport,
        ) {
            lock_cell(&self.outcomes).push_back(report);
        }

        /// Serve one settled clear report from the next `poll_clear`.
        pub fn serve_clear(&self, report: riff_backend::app::fingerprint_service::ClearReport) {
            lock_cell(&self.clears).push_back(report);
        }

        /// Set the `(done, total)` the next `poll_progress` answers.
        pub fn serve_progress(&self, done: usize, total: usize) {
            *lock_cell(&self.progress) = (done, total);
        }

        /// Model a pass in flight: `is_running` answers `running` until set
        /// back to `false`.
        pub fn set_running(&self, running: bool) {
            self.running.store(running, Ordering::SeqCst);
        }

        /// How many `cancel` calls landed.
        pub fn cancel_calls(&self) -> usize {
            self.cancelled.load(Ordering::SeqCst)
        }
    }

    impl riff_backend::app::fingerprint_service::Fingerprints for crate::mocks::RecordingFingerprints {
        fn submit(&self, command: riff_backend::app::fingerprint_service::FingerprintCommand) {
            lock_cell(&self.submitted).push(command);
        }
        fn cancel(&self) {
            self.cancelled.fetch_add(1, Ordering::SeqCst);
        }
        fn is_running(&self) -> bool {
            self.running.load(Ordering::SeqCst)
        }
        fn poll(&self) -> Option<riff_backend::app::fingerprint_pass::FingerprintPassReport> {
            lock_cell(&self.outcomes).pop_front()
        }
        fn poll_clear(&self) -> Option<riff_backend::app::fingerprint_service::ClearReport> {
            lock_cell(&self.clears).pop_front()
        }
        fn poll_progress(&self) -> (usize, usize) {
            *lock_cell(&self.progress)
        }
        fn poll_phase(&self) -> riff_backend::app::fingerprint_pass::FingerprintPhase {
            riff_backend::app::fingerprint_pass::FingerprintPhase::default()
        }
    }

    /// A [`FidelityService`](riff_backend::app::fidelity_service::FidelityService)
    /// that records every submission and serves scripted reports, so a probe
    /// can drive the Fidelity seam without a worker thread.
    #[derive(Default, Clone)]
    pub struct RecordingFidelity {
        pub submitted: Arc<Mutex<Vec<riff_backend::app::fidelity_pass::FidelityCommand>>>,
        outcomes: Arc<Mutex<VecDeque<riff_backend::app::fidelity_pass::FidelityReport>>>,
        running: Arc<AtomicBool>,
        progress: Arc<Mutex<(usize, usize)>>,
        cancelled: Arc<AtomicUsize>,
    }

    impl RecordingFidelity {
        /// Serve one settled targeted report from the next `poll`.
        pub fn serve_report(&self, mut report: riff_backend::app::fidelity_pass::FidelityReport) {
            report.library_wide = false;
            lock_cell(&self.outcomes).push_back(report);
        }

        /// Serve one settled library-wide report from the next `poll`.
        pub fn serve_library_report(
            &self,
            mut report: riff_backend::app::fidelity_pass::FidelityReport,
        ) {
            report.library_wide = true;
            lock_cell(&self.outcomes).push_back(report);
        }

        /// Model a command in flight: `is_running` answers `running`.
        pub fn set_running(&self, running: bool) {
            self.running.store(running, Ordering::SeqCst);
        }

        /// Set the `(done, total)` the next `poll_progress` answers.
        pub fn serve_progress(&self, done: usize, total: usize) {
            *lock_cell(&self.progress) = (done, total);
        }

        /// How many `cancel` calls landed.
        pub fn cancel_calls(&self) -> usize {
            self.cancelled.load(Ordering::SeqCst)
        }
    }

    impl riff_backend::app::fidelity_service::FidelityService for crate::mocks::RecordingFidelity {
        fn submit(&self, command: riff_backend::app::fidelity_pass::FidelityCommand) {
            lock_cell(&self.submitted).push(command);
        }
        fn cancel(&self) {
            self.cancelled.fetch_add(1, Ordering::SeqCst);
        }
        fn is_running(&self) -> bool {
            self.running.load(Ordering::SeqCst)
        }
        fn poll(&self) -> Option<riff_backend::app::fidelity_pass::FidelityReport> {
            lock_cell(&self.outcomes).pop_front()
        }
        fn poll_progress(&self) -> (usize, usize) {
            *lock_cell(&self.progress)
        }
    }

    /// One queued cover answer: the request identity and its settled pixels.
    type CoverAnswer = (TrackId, RequestedSize, Option<DecodedCover>);

    /// Recording [`Covers`] fake: captures request intent, and answers with
    /// whatever settled outcomes were queued for it (the N6 list needs a
    /// mock that can hand back decoded cover bytes, so a headless row can
    /// show a real arrival through the RGBA path). Records cache-clear
    /// requests too, and can be handed a scripted clear outcome, so the
    /// in-progress → settled transition is driven without a thread. Cloned
    /// handles share the recording and the queue.
    #[derive(Clone)]
    pub struct RecordingCovers {
        requested: Arc<Mutex<Vec<(TrackId, PathBuf, RequestedSize)>>>,
        answers: Arc<Mutex<VecDeque<CoverAnswer>>>,
        auto_answer: Option<Option<DecodedCover>>,
        clears: Arc<AtomicUsize>,
        clear_outcomes: Arc<Mutex<VecDeque<ClearCacheOutcome>>>,
    }

    impl RecordingCovers {
        pub fn new() -> Self {
            Self {
                requested: Arc::new(Mutex::new(Vec::new())),
                answers: Arc::new(Mutex::new(VecDeque::new())),
                auto_answer: None,
                clears: Arc::new(AtomicUsize::new(0)),
                clear_outcomes: Arc::new(Mutex::new(VecDeque::new())),
            }
        }

        /// Answer every request at once with `cover`, so a probe can show real
        /// cover pixels without a handle the test has to find and serve later.
        pub fn answer_every_request(&mut self, cover: Option<DecodedCover>) {
            self.auto_answer = Some(cover);
        }

        pub fn requested(&self) -> Vec<(TrackId, PathBuf, RequestedSize)> {
            lock_cell(&self.requested).clone()
        }

        pub fn clear_calls(&self) -> usize {
            self.clears.load(Ordering::SeqCst)
        }

        /// Queue one settled outcome for the next `poll_cache_clear`.
        pub fn serve_clear(&self, outcome: ClearCacheOutcome) {
            lock_cell(&self.clear_outcomes).push_back(outcome);
        }

        /// Queue one settled cover answer for the next `poll`: pixels for a
        /// hit, `None` for the artless verdict.
        pub fn serve_cover(
            &self,
            track_id: TrackId,
            size: RequestedSize,
            cover: Option<DecodedCover>,
        ) {
            lock_cell(&self.answers).push_back((track_id, size, cover));
        }
    }

    impl Default for RecordingCovers {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Covers for RecordingCovers {
        fn request(&self, track_id: TrackId, path: PathBuf, size: RequestedSize) {
            lock_cell(&self.requested).push((track_id.clone(), path, size));
            if let Some(cover) = self.auto_answer.clone() {
                lock_cell(&self.answers).push_back((track_id, size, cover));
            }
        }

        /// A folder request lands in the same recording: its identity is its
        /// directory path, so the entries are told apart by what a caller puts
        /// in the slot, not by which method arrived.
        fn request_folder(&self, folder: &std::path::Path, size: RequestedSize) {
            let folder = folder.to_path_buf();
            let id = TrackId::from_path(&folder);
            lock_cell(&self.requested).push((id, folder, size));
        }

        fn poll(&self) -> Vec<(TrackId, RequestedSize, Option<DecodedCover>)> {
            let mut answers = lock_cell(&self.answers);
            answers.drain(..).collect()
        }

        fn clear_cache(&self) {
            self.clears.fetch_add(1, Ordering::SeqCst);
        }

        fn poll_cache_clear(&self) -> Option<ClearCacheOutcome> {
            lock_cell(&self.clear_outcomes).pop_front()
        }
    }

    /// [`Covers`] fake that answers every request with deterministic RGBA
    /// pixels, so a shell test can drive a real cover through the real
    /// arrival path (`CoverCache::settle` → the pump's arrival drain → the
    /// next frame's cover views).
    ///
    /// Determinism contract: the pixels are a pure function of the requested
    /// box and the identity's own bytes, so the same request renders the same
    /// art on every machine and every run. Two flat bands plus a diagonal ramp
    /// rather than a smooth gradient — enough distinct pixels that a dropped
    /// or mis-sized texture cannot pass for a correct one, and cheap enough to
    /// generate for a whole library's worth of rows.
    #[derive(Default)]
    pub struct StubCovers {
        /// One queued answer per request, oldest first.
        pub pending: Mutex<Vec<(TrackId, RequestedSize)>>,
    }

    impl StubCovers {
        /// The pixel answer for one identity at one box. Public so a test can
        /// assert against the same function the fake serves.
        #[must_use]
        pub fn cover_for(identity: &str, size: RequestedSize) -> DecodedCover {
            let (w, h) = (size.width as usize, size.height as usize);
            let seed = identity
                .bytes()
                .fold(0x9e37_79b9_u32, |acc, b| acc.rotate_left(5) ^ u32::from(b));
            let top = [seed & 0xff, (seed >> 8) & 0xff, (seed >> 16) & 0xff];
            let bottom = [255 - top[0] / 2, 255 - top[1] / 2, 255 - top[2] / 2];
            let mut rgba = Vec::with_capacity(w * h * 4);
            for y in 0..h {
                let t = if h > 1 {
                    y as f32 / (h - 1) as f32
                } else {
                    0.0
                };
                let band = [
                    (top[0] as f32 * (1.0 - t) + bottom[0] as f32 * t) as u8,
                    (top[1] as f32 * (1.0 - t) + bottom[1] as f32 * t) as u8,
                    (top[2] as f32 * (1.0 - t) + bottom[2] as f32 * t) as u8,
                ];
                for x in 0..w {
                    // A single bright diagonal keeps the image from being two
                    // flat bands, which a solid-fill bug could reproduce.
                    let on_diagonal = (x + y) % 7 < 2;
                    let px = if on_diagonal {
                        [255 - band[0], 255 - band[1], 255 - band[2]]
                    } else {
                        band
                    };
                    rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
            DecodedCover {
                rgba,
                width: size.width,
                height: size.height,
            }
        }
    }
}

use riff_backend::app::transport::ChannelTransport;
use riff_backend::composition::AppRuntime;

/// A default-plus-overrides description of an `AppRuntime` over the test
/// crate's mock ports. Every field mirrors [`AppRuntime`], with defaults
/// wired to the same mock ports the runtime tests otherwise spell out by
/// hand. Pass only the fields a test genuinely varies to
/// [`mock_runtime`]; the rest come from here.
///
/// The defaults deliberately stay inert: a default runtime does nothing on
/// its own. A test that needs scripted behaviour takes the mock handle it
/// wants — e.g. `let scans = MockScans::default()` — and passes it in.
pub struct MockRuntime {
    pub playback: Arc<Mutex<PlaybackSession>>,
    pub library: Arc<Mutex<LibrarySession>>,
    pub backend_events: Arc<Mutex<riff_backend::app::events::BackendEvents>>,
    pub ui_transport: Box<dyn riff_backend::app::transport::Transport>,
    pub tray_transport: riff_backend::app::transport::ChannelTransport,
    pub preferences: riff_backend::app::preferences::Preferences,
    pub work_budget: riff_load_balancer::app::work_budget::WorkBudget,
    pub scans: Box<dyn riff_library::app::scan_service::Scans>,
    pub volume_observer: Arc<dyn riff_backend::app::traits::VolumeObserver>,
    pub quit_flag: Arc<std::sync::atomic::AtomicBool>,
    pub settings: Box<dyn riff_backend::app::store::SettingsStore>,
    pub playlists: Box<dyn riff_backend::app::store::PlaylistStore>,
    pub library_mutations: Box<dyn riff_backend::app::store::LibraryMutationStore>,
    pub relocations: Box<dyn riff_backend::app::relocation_service::Relocations>,
    pub session_views: riff_backend::app::views::SessionViews,
    pub tag_edits: Box<dyn riff_backend::app::tag_edit_service::TagEdits>,
    pub passes: Box<dyn riff_backend::app::pass_service::Passes>,
    pub fingerprints: Box<dyn riff_backend::app::fingerprint_service::Fingerprints>,
    pub fidelity: Arc<dyn riff_backend::app::fidelity_service::FidelityService>,
    pub fidelity_inspect:
        Arc<dyn riff_backend::app::fidelity_inspect_service::FidelityInspectService>,
    pub covers: Box<dyn riff_library::app::cover_service::Covers>,
    pub thumbnail_cache: Arc<dyn riff_persistence::thumbnail::ThumbnailCache>,
}

impl Default for MockRuntime {
    fn default() -> Self {
        let query = crate::mocks::MockLibraryQueryStore::default();
        let playlists = crate::mocks::MockPlaylistStore::default();
        Self {
            playback: Arc::new(Mutex::new(PlaybackSession::default())),
            library: Arc::new(Mutex::new(LibrarySession::default())),
            backend_events: Arc::new(Mutex::new(
                riff_backend::app::events::BackendEvents::default(),
            )),
            ui_transport: Box::new(ChannelTransport::new(crossbeam_channel::unbounded().0)),
            tray_transport: riff_backend::app::transport::ChannelTransport::new(
                crossbeam_channel::unbounded().0,
            ),
            preferences: riff_backend::app::preferences::Preferences::default(),
            work_budget: riff_load_balancer::app::work_budget::WorkBudget::default(),
            scans: Box::new(crate::mocks::MockScans::default()),
            volume_observer: Arc::new(riff_library::test_support::FakeVolumeObserver::default()),
            quit_flag: Arc::new(AtomicBool::new(false)),
            settings: Box::new(crate::mocks::MockSettingsStore::default()),
            playlists: Box::new(playlists),
            library_mutations: Box::new(crate::mocks::MockLibraryMutationStore::new()),
            relocations: Box::new(crate::mocks::MockRelocations::default()),
            session_views: riff_backend::app::views::SessionViews::new(
                Box::new(query),
                Box::new(crate::mocks::MockPlaylistStore::default()),
                Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
                Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
            ),
            tag_edits: Box::new(crate::mocks::FakeTagEdits::default()),
            passes: Box::new(crate::mocks::RecordingPasses::default()),
            fingerprints: Box::new(crate::mocks::RecordingFingerprints::default()),
            fidelity: Arc::new(crate::mocks::RecordingFidelity::default()),
            fidelity_inspect: Arc::new(crate::mocks::NoopFidelityInspect),
            covers: Box::new(crate::mocks::RecordingCovers::new()),
            thumbnail_cache: Arc::new(riff_backend::app::StubThumbnailCache),
        }
    }
}

/// Assemble an [`AppRuntime`] from a default-plus-overrides [`MockRuntime`].
///
/// This is the one place the test crate names `AppRuntime`'s full field set;
/// every test site names only the ports it varies:
///
/// ```ignore
/// let runtime = mock_runtime(MockRuntime {
///     playback,
///     library,
///     backend_events,
///     ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
///     settings: Box::new(settings_store),
///     session_views: views,
///     ..Default::default()
/// });
/// ```
#[must_use]
pub fn mock_runtime(overrides: MockRuntime) -> AppRuntime {
    let MockRuntime {
        playback,
        library,
        backend_events,
        ui_transport,
        tray_transport,
        preferences,
        work_budget,
        scans,
        volume_observer,
        quit_flag,
        settings,
        playlists,
        library_mutations,
        relocations,
        session_views,
        tag_edits,
        passes,
        fingerprints,
        fidelity,
        fidelity_inspect,
        covers,
        thumbnail_cache,
    } = overrides;
    AppRuntime {
        playback,
        library,
        backend_events,
        ui_transport,
        tray_transport,
        preferences,
        work_budget,
        scans,
        volume_observer,
        quit_flag,
        settings,
        playlists,
        library_mutations,
        relocations,
        session_views,
        tag_edits,
        passes,
        fingerprints,
        fidelity,
        fidelity_inspect,
        covers,
        thumbnail_cache,
    }
}

// --- Minimal trait impls for the no-op UI test mocks -----------------------

impl riff_library::app::scan_service::Scans for crate::mocks::MockScans {
    fn request(&self, path: std::path::PathBuf) {
        crate::mocks::lock_cell(&self.requested).push(path);
    }

    fn request_manual(&self, path: std::path::PathBuf) {
        crate::mocks::lock_cell(&self.requested).push(path);
    }

    fn cancel(&self) {
        *crate::mocks::lock_cell(&self.cancel_all_calls) += 1;
        crate::mocks::lock_cell(&self.scanning).clear();
    }

    fn cancel_root(&self, path: &std::path::Path) {
        crate::mocks::lock_cell(&self.cancelled_roots).push(path.to_path_buf());
        crate::mocks::lock_cell(&self.scanning).remove(path);
    }

    fn poll(&self) -> Vec<riff_library::app::scan_service::ScanOutcome> {
        std::mem::take(&mut *crate::mocks::lock_cell(&self.queued))
    }

    fn is_scanning(&self, path: &std::path::Path) -> bool {
        crate::mocks::lock_cell(&self.scanning).contains(path)
    }
}

impl riff_library::app::cover_service::Covers for crate::mocks::StubCovers {
    fn request(
        &self,
        track_id: riff_backend::domain::TrackId,
        _path: std::path::PathBuf,
        size: riff_library::app::traits::RequestedSize,
    ) {
        crate::mocks::lock_cell(&self.pending).push((track_id, size));
    }

    fn request_folder(
        &self,
        folder: &std::path::Path,
        size: riff_library::app::traits::RequestedSize,
    ) {
        crate::mocks::lock_cell(&self.pending)
            .push((riff_backend::domain::TrackId::from_path(folder), size));
    }

    fn poll(
        &self,
    ) -> Vec<(
        riff_backend::domain::TrackId,
        riff_library::app::traits::RequestedSize,
        Option<riff_backend::app::traits::DecodedCover>,
    )> {
        std::mem::take(&mut *crate::mocks::lock_cell(&self.pending))
            .into_iter()
            .map(|(track_id, size)| {
                let cover = crate::mocks::StubCovers::cover_for(&track_id.0, size);
                (track_id, size, Some(cover))
            })
            .collect()
    }

    fn clear_cache(&self) {}

    fn poll_cache_clear(&self) -> Option<riff_backend::app::cover_service::ClearCacheOutcome> {
        None
    }
}

// --- Shared scan and SessionViews harness helpers -------------------------

use crate::mocks::MockLibraryQueryStore;
use riff_backend::app::scan_service::{ScanOutcome, Scans};
use riff_backend::app::store::{LibraryQueryStore, StoreGeneration};
use riff_backend::app::traits::MetadataReader;
use riff_backend::app::views::SessionViews;
use riff_library::app::errors::LibraryError;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// A scan reader that records any call: a freshness hit must skip the file
/// entirely, so a post-relocation scan with current metadata version never
/// reaches it.
pub struct NeverRead(pub Arc<AtomicUsize>);

impl MetadataReader for NeverRead {
    fn read_all(
        &self,
        path: &Path,
    ) -> Result<
        (
            TrackMetadata,
            Duration,
            riff_library::domain::CoverSource,
            riff_library::app::traits::AudioFormatInfo,
        ),
        LibraryError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(LibraryError::MetadataRead(format!(
            "freshness should have skipped {}",
            path.display()
        )))
    }

    fn read_cover_source(
        &self,
        _path: &Path,
    ) -> Result<riff_library::domain::CoverSource, LibraryError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(LibraryError::MetadataRead(
            "freshness should have skipped cover read".to_string(),
        ))
    }
}

/// Poll `scans` until `pred` accepts the collected outcomes or `budget` runs
/// out, sleeping briefly between polls.
pub fn poll_until(
    scans: &ScanService,
    budget: Duration,
    pred: impl Fn(&[ScanOutcome]) -> bool,
) -> Vec<ScanOutcome> {
    let start = Instant::now();
    let mut outcomes = Vec::new();
    while start.elapsed() < budget {
        outcomes.extend(scans.poll());
        if pred(&outcomes) {
            return outcomes;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("scan outcomes did not settle within {budget:?}: {outcomes:?}");
}

/// Wire a seam to `mock`; returns the seam, the shared mock cell for
/// assertions and configuration (lock it to reach the mock's accessors),
/// and the generation handle read through the widened port from the
/// double the seam was wired to — the very counter the projections
/// observe, which stands in for the mutation adapter's bumps.
pub fn wire(
    mock: MockLibraryQueryStore,
) -> (
    SessionViews,
    Arc<Mutex<MockLibraryQueryStore>>,
    StoreGeneration,
) {
    let mock = Arc::new(Mutex::new(mock));
    // The playlist ports are wired but unused by these Library-view
    // tests; an empty stub stands in for the Playlists section.
    let views = SessionViews::new(
        Box::new(Arc::clone(&mock)),
        Box::new(crate::mocks::MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );
    let generation = mock.library_generation();
    (views, mock, generation)
}

// Integration test helper functions
pub mod integration_helpers {
    use crate::app::state::{LibrarySession, PlaybackSession};
    use std::sync::{Arc, Mutex};

    /// Create paired test sessions: a `PlaybackSession` and a `LibrarySession`,
    /// each in their own `Arc<Mutex<>>`. Callers unpack with
    /// `let (playback, library) = create_test_sessions();`.
    #[allow(clippy::type_complexity)]
    pub fn create_test_sessions() -> (Arc<Mutex<PlaybackSession>>, Arc<Mutex<LibrarySession>>) {
        (
            Arc::new(Mutex::new(PlaybackSession::default())),
            Arc::new(Mutex::new(LibrarySession::default())),
        )
    }
}
