//! Ticket 08 acceptance at the real Application Store and Library Path
//! confirmation seam, the post-relocation scan worker, the audio-engine
//! failure seam, and the Settings relocation preview UI.
//!
//! Covers:
//! - preview counts and confirmability, confirmation rewriting every
//!   path-keyed row, preserving history/favorites/analysis facts, updating the
//!   session record and readiness, and rebinding the watcher;
//! - watcher failure after relocation becoming a `Warning`, not unavailable;
//! - stale previews, post-preview collisions, and changed selected volumes
//!   refusing without writing and leaving the session at the old root;
//! - confirmation blocked while a scan, analysis pass, or affected playback
//!   queue is active;
//! - a post-relocation scan finding the moved Track through freshness without
//!   creating a duplicate row;
//! - an unavailable Track failing playback cleanly without losing play
//!   history or Favorite state;
//! - the Settings preview band showing roots, identity, policy, counts,
//!   missing files, collisions, disabled reasons, commit errors, cancel, and
//!   successful confirmation.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::{MockRuntime, NeverRead, mock_runtime, poll_until, wait_screen_text};
use crossbeam_channel::unbounded;
use nsh_base::button;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_backend::app::MutexExt;
use riff_backend::app::events::{BackendEvent, NoticeSeverity, NoticeSource};
use riff_backend::app::library_paths::{
    Availability, LibraryRootAvailability, LocateOutcome, RelocationDraft, RelocationWork,
    build_relocation_preview, confirm_block_reason,
};
use riff_backend::app::preferences::Preferences;
use riff_backend::app::relocation_service::{
    RelocationOutcome, RelocationPreviewRequest, RelocationService, RelocationWorkerInputs,
    Relocations, confirm_relocation,
};
use riff_backend::app::scan_service::{ScanOutcome, ScanService, Scans};
use riff_backend::app::state::{
    LibrarySession, LibraryStatus, PlaybackQueue, PlaybackSession, WatchState,
};
use riff_backend::app::store::{
    FidelityStore, FingerprintMutationStore, FingerprintQueryStore, LibraryMutationStore,
    LibraryPathRecord, LibraryQueryStore, PlaylistStore, RelocationCollision, RelocationPreview,
    RelocationPreviewStore, RelocationResult, Settings, SettingsStore, StoreChanged,
    TrackListOrder,
};
use riff_backend::app::traits::{
    FilesystemWatch, LibraryPathKind, ObservedVolume, RootAvailability, VolumeIdentity,
    VolumeIdentitySource, VolumeKind, VolumeObserver, VolumeSnapshot,
};
use riff_backend::app::transport::ChannelTransport;
use riff_backend::app::views::{DuplicateScope, SessionViews};
use riff_backend::composition::{AppRuntime, RuntimeLifecycle};
use riff_backend::domain::PlaybackCommand;
use riff_gui_bridge::{UiModel, install};
use riff_gui_theme::type_roles::TypeRole;
use riff_infra::store::SqliteStore;
use riff_library::app::errors::LibraryError;
use riff_library::test_support::{AlwaysAvailable, FakeVolumeObserver};
use riff_persistence::errors::StoreError;
use riff_persistence::fidelity::{FidelityStatus, TrackFidelity};
use riff_persistence::fingerprint::{DuplicateEdge, FingerprintStatus, FingerprintWrite};
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::track::{METADATA_VERSION, Track, TrackId};

use crate::mocks::{
    MockFilesystemWatch, MockLibraryMutationStore, MockLibraryQueryStore, MockMetadataReader,
    MockPlaylistStore, MockRelocations, MockScans, MockSettingsStore, RecordingFidelity,
    RecordingFingerprints, RecordingPasses,
};
use crate::track;

// --- Real Store relocation flow --------------------------------------------

const OLD_ROOT: &str = r"M:\music";
const NEW_ROOT: &str = r"N:\music";
const OLD_A: &str = r"M:\music\Artist\A.flac";
const OLD_B: &str = r"M:\music\Artist\B.flac";
const NEW_A: &str = r"N:\music\Artist\A.flac";
const NEW_B: &str = r"N:\music\Artist\B.flac";
const IDENTITY: &str = "vol-a";

fn open_store() -> (
    tempfile::TempDir,
    SqliteStore,
    crossbeam_channel::Receiver<StoreChanged>,
) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("riff.sqlite3");
    let (changes_tx, changes_rx) = unbounded::<StoreChanged>();
    let store = SqliteStore::open_and_migrate(&db_path, changes_tx).unwrap();
    (dir, store, changes_rx)
}

fn removable_record(id: &str, label: &str, root: &str, identity: &str) -> LibraryPathRecord {
    LibraryPathRecord {
        id: id.to_string(),
        label: label.to_string(),
        last_mount_path: PathBuf::from(root),
        path_in_volume: String::new(),
        kind: LibraryPathKind::Removable,
        identity_source: VolumeIdentitySource::StableVolumeId,
        identity_value: Some(identity.to_string()),
        path_policy: PathIdentityPolicy::DEFAULT,
        last_seen: None,
        forgotten: false,
        marker_opt_in: false,
        label_confirmed: false,
    }
}

fn local_record(id: &str, label: &str, root: &str) -> LibraryPathRecord {
    let mut record = LibraryPathRecord::local(PathBuf::from(root));
    record.id = id.to_owned();
    record.label = label.to_owned();
    record
}

fn network_record(id: &str, label: &str, root: &str, identity: &str) -> LibraryPathRecord {
    LibraryPathRecord {
        id: id.to_owned(),
        label: label.to_owned(),
        last_mount_path: PathBuf::from(root),
        path_in_volume: String::new(),
        kind: LibraryPathKind::Network,
        identity_source: VolumeIdentitySource::NetworkIdentity,
        identity_value: Some(identity.to_owned()),
        path_policy: PathIdentityPolicy::DEFAULT,
        last_seen: None,
        forgotten: false,
        marker_opt_in: false,
        label_confirmed: false,
    }
}

fn label_record(id: &str, label: &str, root: &str, volume_label: &str) -> LibraryPathRecord {
    LibraryPathRecord {
        id: id.to_owned(),
        label: label.to_owned(),
        last_mount_path: PathBuf::from(root),
        path_in_volume: String::new(),
        kind: LibraryPathKind::Removable,
        identity_source: VolumeIdentitySource::RemovableLabel,
        identity_value: Some(volume_label.to_owned()),
        path_policy: PathIdentityPolicy::DEFAULT,
        last_seen: None,
        forgotten: false,
        marker_opt_in: false,
        label_confirmed: false,
    }
}

fn local_volume(root: &str) -> ObservedVolume {
    ObservedVolume::new(
        PathBuf::from(root),
        VolumeKind::Local,
        VolumeIdentity::new(VolumeIdentitySource::LocalPath, root.to_owned()),
        PathIdentityPolicy::DEFAULT,
    )
}

fn network_volume(root: &str, identity: &str) -> ObservedVolume {
    ObservedVolume::new(
        PathBuf::from(root),
        VolumeKind::Network,
        VolumeIdentity::new(VolumeIdentitySource::NetworkIdentity, identity.to_owned()),
        PathIdentityPolicy::DEFAULT,
    )
}

fn label_volume(root: &str, label: &str) -> ObservedVolume {
    ObservedVolume::new(
        PathBuf::from(root),
        VolumeKind::Removable,
        VolumeIdentity::new(VolumeIdentitySource::RemovableLabel, label.to_owned()),
        PathIdentityPolicy::DEFAULT,
    )
    .with_label(label)
}

fn removable_volume(root: &str, identity: &str, label: &str) -> ObservedVolume {
    ObservedVolume::new(
        PathBuf::from(root),
        VolumeKind::Removable,
        VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, identity.to_string()),
        PathIdentityPolicy::DEFAULT,
    )
    .with_label(label)
}

fn ready_fingerprint(path: &str) -> FingerprintWrite {
    FingerprintWrite {
        path: TrackId(path.to_string()),
        algorithm_version: 1,
        duration_nanos: Some(15_000_000_000),
        source_len: 1,
        source_mtime_nanos: Some(1),
        status: FingerprintStatus::Ready,
        fingerprint: Some(vec![7; 64]),
        error: None,
    }
}

#[derive(Clone)]
struct RecordingWatch {
    calls: Arc<Mutex<Vec<(&'static str, PathBuf)>>>,
    fail_watch_on: Arc<Mutex<Option<PathBuf>>>,
}

impl Default for RecordingWatch {
    fn default() -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            fail_watch_on: Arc::new(Mutex::new(None)),
        }
    }
}

impl RecordingWatch {
    fn fail_watch_on(&self, path: &Path) {
        *self.fail_watch_on.lock().unwrap() = Some(path.to_path_buf());
    }

    fn watched(&self) -> Vec<PathBuf> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(action, _)| *action == "watch")
            .map(|(_, path)| path.clone())
            .collect()
    }

    fn unwatched(&self) -> Vec<PathBuf> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(action, _)| *action == "unwatch")
            .map(|(_, path)| path.clone())
            .collect()
    }
}

impl FilesystemWatch for RecordingWatch {
    fn watch(&mut self, path: &Path) -> Result<(), LibraryError> {
        self.calls
            .lock()
            .unwrap()
            .push(("watch", path.to_path_buf()));
        if self.fail_watch_on.lock().unwrap().as_deref() == Some(path) {
            return Err(LibraryError::Io("simulated watch failure".to_string()));
        }
        Ok(())
    }

    fn unwatch(&mut self, path: &Path) -> Result<(), LibraryError> {
        self.calls
            .lock()
            .unwrap()
            .push(("unwatch", path.to_path_buf()));
        Ok(())
    }
}

fn inert_scans(store: &SqliteStore) -> ScanService {
    let (scans, _worker) = ScanService::new(
        Box::new(MockMetadataReader::default()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Arc::new(AlwaysAvailable),
        riff_load_balancer::app::cancel_token::CancelToken::new(),
        riff_load_balancer::app::work_budget::WorkBudget::default(),
        crate::inert_stop_flag(),
        |_, _, _| Vec::new(),
    );
    scans
}

/// A real Store seeded with a removable Library Path and the given Tracks,
/// hydrated into a Library Session with a recording watcher and moved to a
/// new mount (so the root is `RelocationPending` with the watcher stopped).
struct Pending {
    _temp: tempfile::TempDir,
    store: SqliteStore,
    settings: SqliteStore,
    changes: crossbeam_channel::Receiver<StoreChanged>,
    library: Arc<Mutex<LibrarySession>>,
    observer: FakeVolumeObserver,
    watch: RecordingWatch,
}

fn pending_with_tracks(tracks: &[(&str, &str)]) -> Pending {
    let (temp, mut store, changes) = open_store();
    let mut snapshot_settings = store.clone();
    let record = removable_record("lp-vac", "Vacation Drive", OLD_ROOT, IDENTITY);
    store
        .save_library_path_records(std::slice::from_ref(&record))
        .unwrap();
    let seeded: Vec<Track> = tracks
        .iter()
        .map(|(path, title)| track(path, title))
        .collect();
    if !seeded.is_empty() {
        store.apply_scan_batch(&seeded).unwrap();
    }
    let settings = store.clone();
    let observer = FakeVolumeObserver::default();
    observer.mount(removable_volume(OLD_ROOT, IDENTITY, "Vacation Drive"));
    let watch = RecordingWatch::default();
    let live_scans = inert_scans(&store);
    let library = Arc::new(Mutex::new(LibrarySession::default()));
    {
        let mut session = library.lock_or_recover();
        session
            .library_paths
            .install_watcher(Some(Box::new(watch.clone())), live_scans);
        let loaded = Settings {
            library_path_records: vec![record],
            library_paths: Vec::new(),
            watch_states: HashMap::from([(PathBuf::from(OLD_ROOT), WatchState::Enabled)]),
            ..Default::default()
        };
        session.library_paths.hydrate(&loaded);
        let old_snapshot = observer.snapshot();
        session
            .library_paths
            .apply_volume_snapshot(&old_snapshot, &mut snapshot_settings);
        assert_eq!(
            session.library_paths.availability(Path::new(OLD_ROOT)),
            Some(Availability::Available {
                mount_path: PathBuf::from(OLD_ROOT)
            })
        );
        assert_eq!(watch.watched(), vec![PathBuf::from(OLD_ROOT)]);
    }
    observer.unmount(Path::new(OLD_ROOT)).unwrap();
    observer.mount(removable_volume(NEW_ROOT, IDENTITY, "Vacation Drive"));
    {
        let mut session = library.lock_or_recover();
        let moved_snapshot = observer.snapshot();
        session
            .library_paths
            .apply_volume_snapshot(&moved_snapshot, &mut snapshot_settings);
        assert_eq!(
            session.library_paths.availability(Path::new(OLD_ROOT)),
            Some(Availability::RelocationPending {
                candidate_path: PathBuf::from(NEW_ROOT),
                identity: IDENTITY.to_string(),
            })
        );
        assert_eq!(
            session.library_paths.readiness(Path::new(OLD_ROOT)),
            LibraryStatus::PendingRelocation {
                candidate: PathBuf::from(NEW_ROOT)
            }
        );
    }
    assert_eq!(watch.unwatched(), vec![PathBuf::from(OLD_ROOT)]);
    Pending {
        _temp: temp,
        store,
        settings,
        changes,
        library,
        observer,
        watch,
    }
}

fn build_draft(pending: &Pending) -> RelocationDraft {
    let library = pending.library.lock_or_recover();
    build_relocation_preview(
        &library.library_paths,
        &pending.store,
        "lp-vac",
        Path::new(NEW_ROOT),
    )
    .unwrap()
}

#[derive(Default)]
struct Guards {
    scans: MockScans,
    passes: RecordingPasses,
    fingerprints: RecordingFingerprints,
    fidelity: RecordingFidelity,
    playback: PlaybackSession,
}

impl Guards {
    fn block_reason(&self, draft: &RelocationDraft) -> Option<String> {
        let work = RelocationWork {
            scans: &self.scans,
            passes: &self.passes,
            fingerprints: &self.fingerprints,
            fidelity: &self.fidelity,
            playback: &self.playback,
        };
        confirm_block_reason(draft, &work)
    }

    fn confirm(
        &mut self,
        pending: &mut Pending,
        draft: &RelocationDraft,
    ) -> Result<RelocationResult, String> {
        let snapshot = pending.observer.snapshot();
        let work = RelocationWork {
            scans: &self.scans,
            passes: &self.passes,
            fingerprints: &self.fingerprints,
            fidelity: &self.fidelity,
            playback: &self.playback,
        };
        confirm_relocation(
            &pending.library,
            &mut pending.store,
            &mut pending.settings,
            draft,
            &work,
            &snapshot,
        )
        .map_err(|error| error.to_string())
    }
}

fn drain_changes(changes: &crossbeam_channel::Receiver<StoreChanged>) -> Vec<StoreChanged> {
    std::iter::from_fn(|| changes.try_recv().ok()).collect()
}

#[test]
#[allow(clippy::too_many_lines)]
fn confirming_relocation_rewrites_all_paths_updates_session_and_rebinds_watcher() {
    let mut pending = pending_with_tracks(&[(OLD_A, "Alpha"), (OLD_B, "Beta")]);
    let old_a = TrackId(OLD_A.to_string());
    let old_b = TrackId(OLD_B.to_string());
    let new_a = TrackId(NEW_A.to_string());
    let new_b = TrackId(NEW_B.to_string());
    let played_at = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    pending
        .store
        .record_track_played(&old_a, played_at)
        .unwrap();
    pending.store.set_track_favorite(&old_a, true).unwrap();
    let date_added = pending
        .store
        .get_track(&old_a)
        .unwrap()
        .unwrap()
        .date_added
        .expect("scanned Track has a date added");
    let playlist_id = pending
        .store
        .create_playlist("Road Trip", &[old_a.clone(), old_b.clone()])
        .unwrap();
    pending
        .store
        .apply_fingerprint_batch(&[ready_fingerprint(OLD_A), ready_fingerprint(OLD_B)])
        .unwrap();
    pending
        .store
        .apply_match_batch(
            &[DuplicateEdge {
                track_a: old_a.clone(),
                track_b: old_b.clone(),
                confidence: 0.9,
                overlap_ratio: 0.8,
            }],
            &[old_a.clone(), old_b.clone()],
        )
        .unwrap();
    pending
        .store
        .ignore_duplicate_pairs(&[(old_a.clone(), old_b.clone())])
        .unwrap();
    let fidelity_row = TrackFidelity {
        path: old_a.clone(),
        analysis_version: 1,
        source_len: 10,
        source_mtime_nanos: 10,
        status: FidelityStatus::Failed,
        error: Some("fixture analysis failure".to_string()),
        facts: None,
        computed_at_nanos: 42,
        finding_mask: 0,
        deep_outcome: None,
        deep_version: None,
        deep_scanned_at_nanos: None,
    };
    pending
        .store
        .upsert_fidelity_batch(std::slice::from_ref(&fidelity_row))
        .unwrap();

    let draft = build_draft(&pending);
    assert_eq!(draft.library_path_id, "lp-vac");
    assert_eq!(draft.label, "Vacation Drive");
    assert_eq!(draft.request.old_root, PathBuf::from(OLD_ROOT));
    assert_eq!(draft.request.new_root, PathBuf::from(NEW_ROOT));
    assert_eq!(draft.request.old_policy, PathIdentityPolicy::DEFAULT);
    assert_eq!(draft.request.new_policy, PathIdentityPolicy::DEFAULT);
    assert_eq!(draft.request.expected_identity.as_deref(), Some(IDENTITY));
    assert_eq!(draft.candidate_identity, IDENTITY);
    assert_eq!(draft.preview.track_count, 2);
    assert_eq!(draft.preview.playlist_entry_count, 2);
    assert_eq!(draft.preview.fingerprint_count, 2);
    assert_eq!(draft.preview.fidelity_count, 1);
    assert_eq!(draft.preview.duplicate_edge_count, 1);
    assert_eq!(
        draft.preview.missing_files, 2,
        "neither mapped destination exists on disk"
    );
    assert!(
        draft.preview.is_confirmable(),
        "{:?}",
        draft.preview.collisions
    );

    drain_changes(&pending.changes);
    let generations_before = (
        pending.store.library_generation().current(),
        pending.store.playlist_generation().current(),
        pending.store.fingerprint_generation().current(),
        pending.store.fidelity_generation().current(),
    );
    let mut guards = Guards::default();
    let result = guards.confirm(&mut pending, &draft).unwrap();
    assert_eq!(result.tracks, 2);
    assert_eq!(result.playlist_entries, 2);
    assert_eq!(result.fingerprints, 2);
    assert_eq!(result.fidelity, 1);
    assert_eq!(result.duplicate_edges, 1);
    assert_eq!(
        (
            pending.store.library_generation().current(),
            pending.store.playlist_generation().current(),
            pending.store.fingerprint_generation().current(),
            pending.store.fidelity_generation().current(),
        ),
        (
            generations_before.0 + 1,
            generations_before.1 + 1,
            generations_before.2 + 1,
            generations_before.3 + 1,
        ),
        "each session generation bumps once"
    );
    let changes = drain_changes(&pending.changes);
    assert_eq!(
        changes
            .iter()
            .filter(|change| matches!(change, StoreChanged::Library(_)))
            .count(),
        1,
        "one Library change notice: {changes:?}"
    );
    assert_eq!(
        changes
            .iter()
            .filter(|change| matches!(change, StoreChanged::Fidelity(_)))
            .count(),
        1,
        "one Fidelity change notice: {changes:?}"
    );

    // Every path-keyed row moved, preserving every non-path fact.
    assert!(pending.store.get_track(&old_a).unwrap().is_none());
    assert!(pending.store.get_track(&old_b).unwrap().is_none());
    let relocated_a = pending
        .store
        .get_track(&new_a)
        .unwrap()
        .expect("Alpha is at the new path");
    let relocated_b = pending
        .store
        .get_track(&new_b)
        .unwrap()
        .expect("Beta is at the new path");
    assert_eq!(relocated_a.metadata.title.as_deref(), Some("Alpha"));
    assert_eq!(relocated_a.play_count, 1);
    assert_eq!(relocated_a.last_played, Some(played_at));
    assert!(relocated_a.favorite);
    assert_eq!(relocated_a.date_added, Some(date_added));
    assert_eq!(relocated_b.metadata.title.as_deref(), Some("Beta"));
    assert_eq!(
        pending
            .store
            .tracks_page(TrackListOrder::PathAsc, 0, 10)
            .unwrap()
            .total(),
        2,
        "two Track rows exist once each"
    );
    assert_eq!(
        pending
            .store
            .folder_track_count(Path::new(OLD_ROOT))
            .unwrap(),
        0
    );
    assert_eq!(
        pending
            .store
            .folder_track_count(Path::new(NEW_ROOT))
            .unwrap(),
        2
    );

    let entries = pending.store.load_playlist_entries(&playlist_id).unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.id.clone())
            .collect::<Vec<_>>(),
        vec![new_a.clone(), new_b.clone()],
        "playlist order is preserved at the new paths"
    );
    assert!(
        entries
            .iter()
            .all(|entry| entry.valid && entry.track.is_some())
    );

    assert_eq!(
        pending.store.duplicate_edges().unwrap(),
        vec![DuplicateEdge {
            track_a: new_a.clone(),
            track_b: new_b.clone(),
            confidence: 0.9,
            overlap_ratio: 0.8,
        }]
    );
    assert_eq!(
        pending.store.duplicate_ignores().unwrap(),
        vec![(new_a.clone(), new_b.clone())],
        "the ignored-pair decision follows the relocated paths"
    );
    let mut views = SessionViews::new(
        Box::new(pending.store.clone()),
        Box::new(pending.store.clone()),
        Box::new(pending.store.clone()),
        Box::new(pending.store.clone()),
    );
    let groups = views.duplicate_groups(&DuplicateScope::Root(PathBuf::from(NEW_ROOT)));
    assert_eq!(groups.len(), 1, "the duplicate group follows the new root");
    assert_eq!(groups[0].track_count(), 2);
    assert_eq!(
        groups[0]
            .copies
            .iter()
            .map(|relocated| relocated.track.file_path.clone())
            .collect::<Vec<_>>(),
        vec![PathBuf::from(NEW_A), PathBuf::from(NEW_B)]
    );

    assert!(pending.store.fingerprint_record(&old_a).unwrap().is_none());
    assert!(pending.store.fingerprint_record(&new_a).unwrap().is_some());
    assert!(pending.store.fingerprint_record(&new_b).unwrap().is_some());
    assert!(pending.store.track_fidelity(&old_a).unwrap().is_none());
    let relocated_fidelity = pending
        .store
        .track_fidelity(&new_a)
        .unwrap()
        .expect("Fidelity row followed the Track");
    assert_eq!(relocated_fidelity.path, new_a);
    assert_eq!(relocated_fidelity.status, FidelityStatus::Failed);
    assert_eq!(
        relocated_fidelity.error.as_deref(),
        Some("fixture analysis failure")
    );

    // Durable root record, legacy path list, and Watch State moved.
    let loaded = pending.store.load_settings().unwrap();
    assert_eq!(loaded.library_path_records.len(), 1);
    assert_eq!(
        loaded.library_path_records[0].last_mount_path,
        PathBuf::from(NEW_ROOT)
    );
    assert_eq!(
        loaded.library_path_records[0].path_policy,
        PathIdentityPolicy::DEFAULT
    );
    assert_eq!(
        loaded.library_path_records[0].identity_value.as_deref(),
        Some(IDENTITY)
    );
    assert_eq!(loaded.library_paths, vec![PathBuf::from(NEW_ROOT)]);
    assert_eq!(
        loaded.watch_states.get(Path::new(NEW_ROOT)),
        Some(&WatchState::Enabled)
    );
    assert!(!loaded.watch_states.contains_key(Path::new(OLD_ROOT)));

    // Session record, readiness, availability, and watcher moved.
    let library = pending.library.lock_or_recover();
    let record = &library.library_paths.records()[0];
    assert_eq!(record.last_mount_path, PathBuf::from(NEW_ROOT));
    assert_eq!(record.path_policy, PathIdentityPolicy::DEFAULT);
    assert_eq!(record.identity_value.as_deref(), Some(IDENTITY));
    assert!(record.last_seen.is_some());
    assert_eq!(
        library.library_paths.paths(),
        &[PathBuf::from(NEW_ROOT)],
        "the folder state follows the new mount path"
    );
    assert_eq!(
        library.library_paths.availability(Path::new(NEW_ROOT)),
        Some(Availability::Available {
            mount_path: PathBuf::from(NEW_ROOT)
        })
    );
    assert_eq!(
        library.library_paths.availability(Path::new(OLD_ROOT)),
        None
    );
    assert_eq!(
        library.library_paths.readiness(Path::new(NEW_ROOT)),
        LibraryStatus::Idle
    );
    assert_eq!(
        library.library_paths.watch_state(Path::new(NEW_ROOT)),
        WatchState::Enabled
    );
    assert_eq!(
        library.library_paths.watch_state(Path::new(OLD_ROOT)),
        WatchState::Disabled
    );
    assert!(library.library_paths.is_path_available(Path::new(NEW_A)));
    assert!(library.library_paths.is_path_available(Path::new(NEW_ROOT)));
    drop(library);
    assert_eq!(
        pending.watch.watched(),
        vec![PathBuf::from(OLD_ROOT), PathBuf::from(NEW_ROOT)],
        "the watcher rebound from the old mount to the new one"
    );
    assert_eq!(
        pending.watch.unwatched(),
        vec![PathBuf::from(OLD_ROOT)],
        "the old mount stopped being watched"
    );
}

/// A Store seeded with `record` and the two Tracks, hydrated into a Library
/// Session with a recording watcher, moved from `old_volume` to
/// `new_volume`; for a Local root the candidate is explicitly pinned with
/// Locate (the path-only kind has no automatic relocation candidate).
fn pending_full_for(
    record: LibraryPathRecord,
    old_volume: ObservedVolume,
    new_volume: ObservedVolume,
    pin_candidate: bool,
) -> Pending {
    let (temp, mut store, changes) = open_store();
    let record_id = record.id.clone();
    store
        .save_library_path_records(std::slice::from_ref(&record))
        .unwrap();
    store
        .apply_scan_batch(&[track(OLD_A, "Alpha"), track(OLD_B, "Beta")])
        .unwrap();
    let settings = store.clone();
    let mut snapshot_settings = store.clone();
    let observer = FakeVolumeObserver::default();
    observer.mount(old_volume);
    let watch = RecordingWatch::default();
    let live_scans = inert_scans(&store);
    let library = Arc::new(Mutex::new(LibrarySession::default()));
    {
        let mut session = library.lock_or_recover();
        session
            .library_paths
            .install_watcher(Some(Box::new(watch.clone())), live_scans);
        let loaded = Settings {
            library_path_records: vec![record.clone()],
            library_paths: Vec::new(),
            watch_states: HashMap::from([(PathBuf::from(OLD_ROOT), WatchState::Enabled)]),
            ..Default::default()
        };
        session.library_paths.hydrate(&loaded);
        let old_snapshot = observer.snapshot();
        session
            .library_paths
            .apply_volume_snapshot(&old_snapshot, &mut snapshot_settings);
    }
    observer.unmount(Path::new(OLD_ROOT)).unwrap();
    observer.mount(new_volume);
    {
        let mut session = library.lock_or_recover();
        let moved_snapshot = observer.snapshot();
        session
            .library_paths
            .apply_volume_snapshot(&moved_snapshot, &mut snapshot_settings);
        if pin_candidate {
            let mut locate_settings = store.clone();
            let outcome = session.library_paths.locate_candidate(
                &record_id,
                Path::new(NEW_ROOT),
                &mut locate_settings,
            );
            assert_eq!(
                outcome,
                LocateOutcome::RelocationPending {
                    candidate: PathBuf::from(NEW_ROOT)
                }
            );
        }
    }
    Pending {
        _temp: temp,
        store,
        settings,
        changes,
        library,
        observer,
        watch,
    }
}

/// Seed the full path-keyed fact set on `pending`: play history, favorite,
/// playlist entries, fingerprints + a duplicate edge, and a Fidelity row.
fn seed_full_relocation_facts(pending: &mut Pending) {
    let old_a = TrackId(OLD_A.to_string());
    let old_b = TrackId(OLD_B.to_string());
    let played_at = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    pending
        .store
        .record_track_played(&old_a, played_at)
        .unwrap();
    pending.store.set_track_favorite(&old_a, true).unwrap();
    pending
        .store
        .create_playlist("Road Trip", &[old_a.clone(), old_b.clone()])
        .unwrap();
    pending
        .store
        .apply_fingerprint_batch(&[ready_fingerprint(OLD_A), ready_fingerprint(OLD_B)])
        .unwrap();
    pending
        .store
        .apply_match_batch(
            &[DuplicateEdge {
                track_a: old_a.clone(),
                track_b: old_b.clone(),
                confidence: 0.9,
                overlap_ratio: 0.8,
            }],
            &[old_a.clone(), old_b.clone()],
        )
        .unwrap();
    let fidelity_row = TrackFidelity {
        path: old_a,
        analysis_version: 1,
        source_len: 10,
        source_mtime_nanos: 10,
        status: FidelityStatus::Failed,
        error: Some("fixture analysis failure".to_string()),
        facts: None,
        computed_at_nanos: 42,
        finding_mask: 0,
        deep_outcome: None,
        deep_version: None,
        deep_scanned_at_nanos: None,
    };
    pending
        .store
        .upsert_fidelity_batch(std::slice::from_ref(&fidelity_row))
        .unwrap();
}

/// Assert every path-keyed row moved from `OLD_*` to `NEW_*`, preserving the
/// non-path facts, and the root record/session moved and stayed available.
fn assert_full_rewrite_committed(
    pending: &mut Pending,
    result: RelocationResult,
    record_id: &str,
    expected_identity: Option<&str>,
) {
    let old_a = TrackId(OLD_A.to_string());
    let old_b = TrackId(OLD_B.to_string());
    let new_a = TrackId(NEW_A.to_string());
    let new_b = TrackId(NEW_B.to_string());
    assert_eq!(result.tracks, 2);
    assert_eq!(result.playlist_entries, 2);
    assert_eq!(result.fingerprints, 2);
    assert_eq!(result.fidelity, 1);
    assert_eq!(result.duplicate_edges, 1);

    assert!(pending.store.get_track(&old_a).unwrap().is_none());
    assert!(pending.store.get_track(&old_b).unwrap().is_none());
    let relocated_a = pending
        .store
        .get_track(&new_a)
        .unwrap()
        .expect("Alpha is at the new path");
    let relocated_b = pending
        .store
        .get_track(&new_b)
        .unwrap()
        .expect("Beta is at the new path");
    assert_eq!(relocated_a.metadata.title.as_deref(), Some("Alpha"));
    assert_eq!(relocated_a.play_count, 1);
    assert!(relocated_a.favorite);
    assert_eq!(relocated_b.metadata.title.as_deref(), Some("Beta"));
    assert_eq!(
        pending
            .store
            .tracks_page(TrackListOrder::PathAsc, 0, 10)
            .unwrap()
            .total(),
        2
    );
    assert_eq!(
        pending
            .store
            .folder_track_count(Path::new(OLD_ROOT))
            .unwrap(),
        0
    );
    assert_eq!(
        pending
            .store
            .folder_track_count(Path::new(NEW_ROOT))
            .unwrap(),
        2
    );
    let playlist_id = pending.store.load_playlists().unwrap()[0].id.clone();
    let entries = pending.store.load_playlist_entries(&playlist_id).unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.id.clone())
            .collect::<Vec<_>>(),
        vec![new_a.clone(), new_b.clone()],
        "playlist entries follow the moved tracks"
    );
    assert_eq!(
        pending.store.duplicate_edges().unwrap(),
        vec![DuplicateEdge {
            track_a: new_a.clone(),
            track_b: new_b.clone(),
            confidence: 0.9,
            overlap_ratio: 0.8,
        }]
    );
    assert!(pending.store.fingerprint_record(&old_a).unwrap().is_none());
    assert!(pending.store.fingerprint_record(&new_a).unwrap().is_some());
    assert!(pending.store.track_fidelity(&old_a).unwrap().is_none());
    assert!(pending.store.track_fidelity(&new_a).unwrap().is_some());

    let loaded = pending.store.load_settings().unwrap();
    assert_eq!(loaded.library_path_records.len(), 1);
    assert_eq!(
        loaded.library_path_records[0].last_mount_path,
        PathBuf::from(NEW_ROOT)
    );
    assert_eq!(
        loaded.library_path_records[0].identity_value.as_deref(),
        expected_identity
    );
    assert_eq!(loaded.library_paths, vec![PathBuf::from(NEW_ROOT)]);

    let library = pending.library.lock_or_recover();
    let record = library
        .library_paths
        .records()
        .iter()
        .find(|record| record.id == record_id)
        .expect("record remains");
    assert_eq!(record.last_mount_path, PathBuf::from(NEW_ROOT));
    assert_eq!(
        record.identity_value.as_deref(),
        expected_identity,
        "the session record follows the committed identity"
    );
    assert_eq!(
        library.library_paths.availability(Path::new(NEW_ROOT)),
        Some(Availability::Available {
            mount_path: PathBuf::from(NEW_ROOT)
        })
    );
    assert_eq!(
        library.library_paths.readiness(Path::new(NEW_ROOT)),
        LibraryStatus::Idle
    );
}

fn confirm_full_rewrite(
    record: LibraryPathRecord,
    old_volume: ObservedVolume,
    new_volume: ObservedVolume,
    pin_candidate: bool,
    expected_identity: Option<&str>,
) {
    let record_id = record.id.clone();
    let mut pending = pending_full_for(record, old_volume, new_volume, pin_candidate);
    seed_full_relocation_facts(&mut pending);
    let draft = build_draft_for(&pending, &record_id);
    assert_eq!(draft.request.old_policy, PathIdentityPolicy::DEFAULT);
    assert_eq!(draft.request.new_policy, PathIdentityPolicy::DEFAULT);
    assert_eq!(draft.preview.track_count, 2);
    assert_eq!(draft.preview.playlist_entry_count, 2);
    assert_eq!(draft.preview.fingerprint_count, 2);
    assert_eq!(draft.preview.fidelity_count, 1);
    assert_eq!(draft.preview.duplicate_edge_count, 1);
    assert!(
        draft.preview.is_confirmable(),
        "{:?}",
        draft.preview.collisions
    );
    let mut guards = Guards::default();
    let result = guards.confirm(&mut pending, &draft).unwrap();
    drop(guards);
    assert_full_rewrite_committed(&mut pending, result, &record_id, expected_identity);
}

fn build_draft_for(pending: &Pending, id: &str) -> RelocationDraft {
    let library = pending.library.lock_or_recover();
    build_relocation_preview(
        &library.library_paths,
        &pending.store,
        id,
        Path::new(NEW_ROOT),
    )
    .unwrap()
}

#[test]
fn confirming_local_relocation_rewrites_all_path_keyed_rows() {
    let record = local_record("lp-local", "Local Music", OLD_ROOT);
    confirm_full_rewrite(
        record,
        local_volume(OLD_ROOT),
        local_volume(NEW_ROOT),
        true,
        None,
    );
}

#[test]
fn confirming_network_relocation_rewrites_all_path_keyed_rows() {
    let record = network_record("lp-net", "Studio NAS", OLD_ROOT, "//server/music");
    confirm_full_rewrite(
        record,
        network_volume(OLD_ROOT, "//server/music"),
        network_volume(NEW_ROOT, "//server/music"),
        false,
        Some("//server/music"),
    );
}

#[test]
fn confirming_label_only_candidate_at_same_mount_confirms_identity_without_rewriting() {
    let (_temp, mut store, _changes) = open_store();
    let record = label_record("lp-label", "Backup", OLD_ROOT, "Backup");
    store
        .save_library_path_records(std::slice::from_ref(&record))
        .unwrap();
    store.apply_scan_batch(&[track(OLD_A, "Alpha")]).unwrap();
    let observer = FakeVolumeObserver::default();
    observer.mount(label_volume(OLD_ROOT, "Backup"));
    let snapshot = observer.snapshot();
    let library = Arc::new(Mutex::new(LibrarySession::default()));
    let mut snapshot_settings = store.clone();
    {
        let mut session = library.lock_or_recover();
        let loaded = Settings {
            library_path_records: vec![record.clone()],
            ..Default::default()
        };
        session.library_paths.hydrate(&loaded);
        session
            .library_paths
            .apply_volume_snapshot(&snapshot, &mut snapshot_settings);
        assert_eq!(
            session.library_paths.availability(Path::new(OLD_ROOT)),
            Some(Availability::RelocationPending {
                candidate_path: PathBuf::from(OLD_ROOT),
                identity: "Backup".to_owned()
            }),
            "a label-only match is a candidate even at the same mount"
        );
        let mut locate_settings = store.clone();
        assert_eq!(
            session.library_paths.locate_candidate(
                "lp-label",
                Path::new(OLD_ROOT),
                &mut locate_settings
            ),
            LocateOutcome::RelocationPending {
                candidate: PathBuf::from(OLD_ROOT)
            }
        );
    }
    let draft = {
        let library = library.lock_or_recover();
        build_relocation_preview(
            &library.library_paths,
            &store,
            "lp-label",
            Path::new(OLD_ROOT),
        )
        .unwrap()
    };
    assert_eq!(
        draft.preview.track_count, 0,
        "confirming a label at the same mount rewrites no Track rows"
    );
    assert_eq!(draft.preview.playlist_entry_count, 0);
    let scans = MockScans::default();
    let passes = RecordingPasses::default();
    let fingerprints = RecordingFingerprints::default();
    let fidelity = RecordingFidelity::default();
    let playback = PlaybackSession::default();
    let work = RelocationWork {
        scans: &scans,
        passes: &passes,
        fingerprints: &fingerprints,
        fidelity: &fidelity,
        playback: &playback,
    };
    let mut confirm_settings = store.clone();
    let result = confirm_relocation(
        &library,
        &mut store,
        &mut confirm_settings,
        &draft,
        &work,
        &snapshot,
    )
    .unwrap();
    assert_eq!(result.tracks, 0);
    let loaded = store.load_settings().unwrap();
    assert!(loaded.library_path_records[0].label_confirmed);
    assert_eq!(
        loaded.library_path_records[0].identity_value.as_deref(),
        Some("Backup")
    );
    let library = library.lock_or_recover();
    assert_eq!(
        library.library_paths.availability(Path::new(OLD_ROOT)),
        Some(Availability::Available {
            mount_path: PathBuf::from(OLD_ROOT)
        }),
        "explicit confirmation makes the sole label volume available"
    );
    assert!(library.library_paths.records()[0].label_confirmed);
    assert_eq!(
        library.library_paths.readiness(Path::new(OLD_ROOT)),
        LibraryStatus::Idle
    );
    drop(library);
    let stored = store
        .get_track(&TrackId(OLD_A.to_string()))
        .unwrap()
        .expect("the Track kept its path");
    assert_eq!(stored.id, TrackId(OLD_A.to_string()));
}

#[test]
fn confirming_marker_candidate_after_uuid_change_adopts_the_new_stable_id() {
    let (_temp, mut store, _changes) = open_store();
    let mut record = removable_record("lp-marker", "Backup", OLD_ROOT, "vol-old");
    record.marker_opt_in = true;
    record.identity_source = VolumeIdentitySource::CollectionMarker;
    store
        .save_library_path_records(std::slice::from_ref(&record))
        .unwrap();
    store.apply_scan_batch(&[track(OLD_A, "Alpha")]).unwrap();
    let observer = FakeVolumeObserver::default();
    observer.mount(
        removable_volume(NEW_ROOT, "vol-new", "Backup")
            .with_marker_id(Some("lp-marker".to_owned())),
    );
    let snapshot = observer.snapshot();
    let library = Arc::new(Mutex::new(LibrarySession::default()));
    let mut snapshot_settings = store.clone();
    {
        let mut session = library.lock_or_recover();
        let loaded = Settings {
            library_path_records: vec![record.clone()],
            ..Default::default()
        };
        session.library_paths.hydrate(&loaded);
        session
            .library_paths
            .apply_volume_snapshot(&snapshot, &mut snapshot_settings);
        assert_eq!(
            session.library_paths.availability(Path::new(OLD_ROOT)),
            Some(Availability::RelocationPending {
                candidate_path: PathBuf::from(NEW_ROOT),
                identity: "vol-new".to_owned()
            }),
            "a marker match after a UUID change is a user-reviewable candidate"
        );
    }
    let draft = {
        let library = library.lock_or_recover();
        build_relocation_preview(
            &library.library_paths,
            &store,
            "lp-marker",
            Path::new(NEW_ROOT),
        )
        .unwrap()
    };
    assert_eq!(draft.request.expected_identity.as_deref(), Some("vol-new"));
    assert_eq!(draft.preview.track_count, 1);
    let scans = MockScans::default();
    let passes = RecordingPasses::default();
    let fingerprints = RecordingFingerprints::default();
    let fidelity = RecordingFidelity::default();
    let playback = PlaybackSession::default();
    let work = RelocationWork {
        scans: &scans,
        passes: &passes,
        fingerprints: &fingerprints,
        fidelity: &fidelity,
        playback: &playback,
    };
    let mut confirm_settings = store.clone();
    let result = confirm_relocation(
        &library,
        &mut store,
        &mut confirm_settings,
        &draft,
        &work,
        &snapshot,
    )
    .unwrap();
    assert_eq!(result.tracks, 1);
    let loaded = store.load_settings().unwrap();
    let record = &loaded.library_path_records[0];
    assert!(record.marker_opt_in);
    assert_eq!(
        record.identity_source,
        VolumeIdentitySource::CollectionMarker
    );
    assert_eq!(record.identity_value.as_deref(), Some("vol-new"));
    let library = library.lock_or_recover();
    assert_eq!(
        library.library_paths.availability(Path::new(NEW_ROOT)),
        Some(Availability::Available {
            mount_path: PathBuf::from(NEW_ROOT)
        }),
        "after confirmation the marker pairs with the adopted stable id"
    );
    assert!(library.library_paths.records()[0].marker_opt_in);
    assert_eq!(
        library.library_paths.records()[0].identity_value.as_deref(),
        Some("vol-new")
    );
}

/// A real Store wrapper whose preview blocks on a gate channel, proving the
/// relocation worker performs Store reads off the caller's thread.
struct GatedRelocations {
    inner: SqliteStore,
    started: crossbeam_channel::Sender<()>,
    release: crossbeam_channel::Receiver<()>,
}

impl RelocationPreviewStore for GatedRelocations {
    fn preview_relocation(
        &self,
        request: &riff_backend::app::store::RelocationRequest,
    ) -> Result<RelocationPreview, StoreError> {
        let _ = self.started.send(());
        let _ = self.release.recv();
        self.inner.preview_relocation(request)
    }

    fn commit_relocation(
        &mut self,
        plan: &riff_backend::app::store::RelocationPlan,
    ) -> Result<RelocationResult, StoreError> {
        self.inner.commit_relocation(plan)
    }
}

/// A real Store wrapper whose commit transaction blocks on a gate channel,
/// proving the relocation gate is not held across the Store commit.
struct CommitGatedRelocations {
    inner: SqliteStore,
    started: crossbeam_channel::Sender<()>,
    release: crossbeam_channel::Receiver<()>,
}

impl RelocationPreviewStore for CommitGatedRelocations {
    fn preview_relocation(
        &self,
        request: &riff_backend::app::store::RelocationRequest,
    ) -> Result<RelocationPreview, StoreError> {
        self.inner.preview_relocation(request)
    }

    fn commit_relocation(
        &mut self,
        plan: &riff_backend::app::store::RelocationPlan,
    ) -> Result<RelocationResult, StoreError> {
        let _ = self.started.send(());
        let _ = self.release.recv();
        self.inner.commit_relocation(plan)
    }
}

#[test]
fn relocation_service_submits_without_blocking_and_polls_the_worker_outcome() {
    let pending = pending_with_tracks(&[(OLD_A, "Alpha")]);
    let (started_tx, started_rx) = crossbeam_channel::unbounded::<()>();
    let (release_tx, release_rx) = crossbeam_channel::unbounded::<()>();
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let scans = MockScans::default();
    let passes = RecordingPasses::default();
    let fingerprints = RecordingFingerprints::default();
    let fidelity = RecordingFidelity::default();
    let (service, worker) = RelocationService::spawn(
        RelocationWorkerInputs {
            library: Arc::clone(&pending.library),
            playback: Arc::clone(&playback),
            previews: Box::new(GatedRelocations {
                inner: pending.store.clone(),
                started: started_tx,
                release: release_rx,
            }),
            settings: Box::new(pending.settings.clone()),
            scans: Box::new(scans),
            passes: Box::new(passes),
            fingerprints: Box::new(fingerprints),
            fidelity: Arc::new(fidelity),
        },
        Arc::new(AtomicBool::new(false)),
    );
    std::thread::spawn(move || worker.run());

    // Submitting returns immediately even though the Store preview blocks.
    let submit = Instant::now();
    service.request_preview(RelocationPreviewRequest {
        library_path_id: "lp-vac".to_owned(),
        candidate: PathBuf::from(NEW_ROOT),
    });
    assert!(
        submit.elapsed() < Duration::from_millis(100),
        "submitting a relocation preview must not block the caller"
    );
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the worker reached the Store preview");
    assert!(
        service.poll().is_none(),
        "no outcome is published while the worker is still reading the Store"
    );
    release_tx.send(()).unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let outcome = loop {
        if let Some(outcome) = service.poll() {
            break outcome;
        }
        assert!(Instant::now() < deadline, "the worker never settled");
        std::thread::sleep(Duration::from_millis(2));
    };
    match outcome {
        RelocationOutcome::PreviewReady { draft } => {
            assert_eq!(draft.preview.track_count, 1);
            assert_eq!(draft.request.new_root, PathBuf::from(NEW_ROOT));
        }
        other => panic!("expected PreviewReady, got {other:?}"),
    }
}

#[test]
fn relocation_service_block_reason_matches_the_confirm_gate_for_each_active_work_state() {
    let pending = pending_with_tracks(&[(OLD_A, "Alpha")]);
    let draft = build_draft(&pending);
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let scans = MockScans::default();
    let passes = RecordingPasses::default();
    let fingerprints = RecordingFingerprints::default();
    let fidelity = RecordingFidelity::default();
    let (service, worker) = RelocationService::spawn(
        RelocationWorkerInputs {
            library: Arc::clone(&pending.library),
            playback: Arc::clone(&playback),
            previews: Box::new(pending.store.clone()),
            settings: Box::new(pending.settings.clone()),
            scans: Box::new(scans.clone()),
            passes: Box::new(passes.clone()),
            fingerprints: Box::new(fingerprints.clone()),
            fidelity: Arc::new(fidelity.clone()),
        },
        Arc::new(AtomicBool::new(false)),
    );
    std::thread::spawn(move || worker.run());

    // The same work states are answered identically by the trait entry point
    // and by `confirm_block_reason` over the same live front ends.
    fn guards_work<'a>(
        scans: &'a MockScans,
        passes: &'a RecordingPasses,
        fingerprints: &'a RecordingFingerprints,
        fidelity: &'a RecordingFidelity,
        playback: &'a PlaybackSession,
    ) -> RelocationWork<'a> {
        RelocationWork {
            scans,
            passes,
            fingerprints,
            fidelity,
            playback,
        }
    }
    assert_eq!(
        Relocations::block_reason(&service, &draft),
        confirm_block_reason(
            &draft,
            &guards_work(
                &scans,
                &passes,
                &fingerprints,
                &fidelity,
                &PlaybackSession::default()
            ),
        ),
        "idle state"
    );

    scans.set_scanning(PathBuf::from(OLD_ROOT), true);
    assert_eq!(
        Relocations::block_reason(&service, &draft).as_deref(),
        Some("A scan is running")
    );
    assert_eq!(
        Relocations::block_reason(&service, &draft),
        confirm_block_reason(
            &draft,
            &guards_work(
                &scans,
                &passes,
                &fingerprints,
                &fidelity,
                &PlaybackSession::default()
            ),
        )
    );
    scans.set_scanning(PathBuf::from(OLD_ROOT), false);

    passes.set_running(true);
    assert_eq!(
        Relocations::block_reason(&service, &draft).as_deref(),
        Some("An analysis pass is running")
    );
    assert_eq!(
        Relocations::block_reason(&service, &draft),
        confirm_block_reason(
            &draft,
            &guards_work(
                &scans,
                &passes,
                &fingerprints,
                &fidelity,
                &PlaybackSession::default()
            ),
        )
    );
    passes.set_running(false);

    {
        let mut session = playback.lock_or_recover();
        session.queue.tracks.push(TrackId(OLD_A.to_string()));
    }
    assert_eq!(
        Relocations::block_reason(&service, &draft).as_deref(),
        Some("The playback queue contains a track under this Library Path")
    );
    let live = playback.lock_or_recover().clone();
    assert_eq!(
        Relocations::block_reason(&service, &draft),
        confirm_block_reason(
            &draft,
            &guards_work(&scans, &passes, &fingerprints, &fidelity, &live),
        )
    );
    playback.lock_or_recover().queue.tracks.clear();
    assert_eq!(Relocations::block_reason(&service, &draft), None);
}

#[test]
fn relocation_service_block_reason_does_not_wait_for_the_commit_transaction() {
    let pending = pending_with_tracks(&[(OLD_A, "Alpha")]);
    let draft = build_draft(&pending);
    let (started_tx, started_rx) = crossbeam_channel::unbounded::<()>();
    let (release_tx, release_rx) = crossbeam_channel::unbounded::<()>();
    let (service, worker) = RelocationService::spawn(
        RelocationWorkerInputs {
            library: Arc::clone(&pending.library),
            playback: Arc::new(Mutex::new(PlaybackSession::default())),
            previews: Box::new(CommitGatedRelocations {
                inner: pending.store.clone(),
                started: started_tx,
                release: release_rx,
            }),
            settings: Box::new(pending.settings.clone()),
            scans: Box::new(MockScans::default()),
            passes: Box::new(RecordingPasses::default()),
            fingerprints: Box::new(RecordingFingerprints::default()),
            fidelity: Arc::new(RecordingFidelity::default()),
        },
        Arc::new(AtomicBool::new(false)),
    );
    std::thread::spawn(move || worker.run());

    service.request_confirm(draft.clone());
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the worker reached the Store commit");

    // While the commit transaction is in flight, a UI frame's block_reason
    // call must return immediately rather than waiting on the worker.
    let start = Instant::now();
    assert_eq!(Relocations::block_reason(&service, &draft), None);
    assert!(
        start.elapsed() < Duration::from_millis(100),
        "block_reason must not block on the in-flight relocation commit"
    );

    release_tx.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let outcome = loop {
        if let Some(outcome) = service.poll() {
            break outcome;
        }
        assert!(Instant::now() < deadline, "the worker never settled");
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(
        matches!(outcome, RelocationOutcome::Confirmed { .. }),
        "expected Confirmed, got {outcome:?}"
    );
}

#[test]
fn watcher_failure_after_relocation_becomes_a_warning_not_unavailable() {
    let mut pending = pending_with_tracks(&[(OLD_A, "Alpha")]);
    pending.watch.fail_watch_on(Path::new(NEW_ROOT));
    let draft = build_draft(&pending);
    let mut guards = Guards::default();
    let result = guards.confirm(&mut pending, &draft).unwrap();
    assert_eq!(result.tracks, 1);
    let library = pending.library.lock_or_recover();
    assert_eq!(
        library.library_paths.availability(Path::new(NEW_ROOT)),
        Some(Availability::Available {
            mount_path: PathBuf::from(NEW_ROOT)
        }),
        "a watcher start failure never makes the relocated root unavailable"
    );
    assert_eq!(
        library.library_paths.readiness(Path::new(NEW_ROOT)),
        LibraryStatus::Idle
    );
    match library.library_paths.watch_state(Path::new(NEW_ROOT)) {
        WatchState::Warning(reason) => {
            assert!(
                reason.contains("simulated watch failure"),
                "the Warning carries the watcher diagnostic: {reason}"
            );
        }
        other => panic!("expected a Warning watch state, got {other:?}"),
    }
    assert_eq!(
        library.library_paths.availability(Path::new(OLD_ROOT)),
        None
    );
    drop(library);
    let loaded = pending.store.load_settings().unwrap();
    assert!(
        matches!(
            loaded.watch_states.get(Path::new(NEW_ROOT)),
            Some(WatchState::Warning(_))
        ),
        "the Warning is persisted for the new mount: {:?}",
        loaded.watch_states
    );
    assert_eq!(
        pending.watch.watched().last().map(PathBuf::as_path),
        Some(Path::new(NEW_ROOT)),
        "the watcher attempted the new mount"
    );
}

#[test]
fn confirm_refuses_post_preview_collision_and_leaves_old_state_intact() {
    let mut pending = pending_with_tracks(&[(OLD_A, "Alpha")]);
    let playlist_id = pending
        .store
        .create_playlist("Road Trip", &[TrackId(OLD_A.to_string())])
        .unwrap();
    let draft = build_draft(&pending);
    // A Track outside the relocation set now occupies the destination.
    pending
        .store
        .apply_scan_batch(&[track(NEW_A, "Interloper")])
        .unwrap();
    let generation_before = pending.store.library_generation().current();
    let mut guards = Guards::default();
    let error = guards.confirm(&mut pending, &draft).unwrap_err();
    assert!(
        error.contains("collision") || error.contains("already exists"),
        "the refusal names the collision: {error}"
    );
    assert!(
        error.contains(NEW_A),
        "the refusal names the destination spelling: {error}"
    );
    assert_eq!(
        pending.store.library_generation().current(),
        generation_before,
        "a refused commit bumps no generation"
    );
    let original = pending
        .store
        .get_track(&TrackId(OLD_A.to_string()))
        .unwrap()
        .expect("the original Track stays at the old path");
    assert_eq!(original.metadata.title.as_deref(), Some("Alpha"));
    let interloper = pending
        .store
        .get_track(&TrackId(NEW_A.to_string()))
        .unwrap()
        .expect("the destination Track is untouched");
    assert_eq!(interloper.metadata.title.as_deref(), Some("Interloper"));
    let entries = pending.store.load_playlist_entries(&playlist_id).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, TrackId(OLD_A.to_string()));
    assert!(entries[0].valid);
    let library = pending.library.lock_or_recover();
    assert_eq!(
        library.library_paths.records()[0].last_mount_path,
        PathBuf::from(OLD_ROOT),
        "the session record still names the old root"
    );
    assert_eq!(
        library.library_paths.readiness(Path::new(OLD_ROOT)),
        LibraryStatus::PendingRelocation {
            candidate: PathBuf::from(NEW_ROOT)
        },
        "the root stays relocation-pending after a failed commit"
    );
    assert_eq!(
        library.library_paths.paths(),
        &[PathBuf::from(OLD_ROOT)],
        "folder state stays at the old root"
    );
}

#[test]
fn confirm_refuses_a_preview_stale_against_the_store_catalog() {
    let mut pending = pending_with_tracks(&[(OLD_A, "Alpha")]);
    let draft = build_draft(&pending);
    let generation_before = pending.store.library_generation().current();
    // A new Track under the old root appears after the preview was built.
    let late_path = r"M:\music\Artist\Late.flac";
    pending
        .store
        .apply_scan_batch(&[track(late_path, "Late")])
        .unwrap();
    let after_late = pending.store.library_generation().current();
    let mut guards = Guards::default();
    let error = guards.confirm(&mut pending, &draft).unwrap_err();
    assert!(
        error.contains("stale") || error.contains("no longer includes"),
        "the refusal explains the stale preview: {error}"
    );
    assert_eq!(
        pending.store.library_generation().current(),
        after_late,
        "the stale refusal itself writes nothing"
    );
    assert!(after_late > generation_before);
    assert!(
        pending
            .store
            .get_track(&TrackId(OLD_A.to_string()))
            .unwrap()
            .is_some()
    );
    assert!(
        pending
            .store
            .get_track(&TrackId(late_path.to_string()))
            .unwrap()
            .is_some()
    );
    assert!(
        pending
            .store
            .get_track(&TrackId(NEW_A.to_string()))
            .unwrap()
            .is_none()
    );
}

#[test]
fn confirm_refuses_when_the_selected_volume_changes_between_preview_and_confirm() {
    let mut pending = pending_with_tracks(&[(OLD_A, "Alpha")]);
    let draft = build_draft(&pending);
    let generation_before = pending.store.library_generation().current();
    let mut guards = Guards::default();

    // A different volume now occupies the candidate mount.
    pending
        .observer
        .replace(removable_volume(NEW_ROOT, "vol-b", "Other Drive"));
    let error = guards.confirm(&mut pending, &draft).unwrap_err();
    assert!(
        error.contains("selected volume") && error.contains("changed"),
        "the refusal names the changed selected volume: {error}"
    );
    assert_eq!(
        pending.store.library_generation().current(),
        generation_before
    );
    assert!(
        pending
            .store
            .get_track(&TrackId(OLD_A.to_string()))
            .unwrap()
            .is_some()
    );

    // The candidate volume disappears entirely.
    pending.observer.unmount(Path::new(NEW_ROOT));
    let error = guards.confirm(&mut pending, &draft).unwrap_err();
    assert!(
        error.contains("stale") || error.contains("no longer mounted"),
        "the refusal names the missing selected volume: {error}"
    );
    assert_eq!(
        pending.store.library_generation().current(),
        generation_before
    );

    // Restoring the same volume and policy lets the same preview commit.
    pending
        .observer
        .mount(removable_volume(NEW_ROOT, IDENTITY, "Vacation Drive"));
    let result = guards.confirm(&mut pending, &draft).unwrap();
    assert_eq!(result.tracks, 1);
    assert!(
        pending
            .store
            .get_track(&TrackId(NEW_A.to_string()))
            .unwrap()
            .is_some()
    );
}

#[test]
fn confirm_is_blocked_while_scan_analysis_or_affected_playback_is_active() {
    let mut pending = pending_with_tracks(&[(OLD_A, "Alpha")]);
    let draft = build_draft(&pending);
    let mut guards = Guards::default();
    let generation_before = pending.store.library_generation().current();

    guards.scans.set_scanning(OLD_ROOT, true);
    assert_eq!(
        guards.block_reason(&draft).as_deref(),
        Some("A scan is running")
    );
    assert_eq!(
        guards.confirm(&mut pending, &draft).unwrap_err(),
        "A scan is running"
    );
    guards.scans.set_scanning(OLD_ROOT, false);
    guards.scans.set_scanning(NEW_ROOT, true);
    assert_eq!(
        guards.block_reason(&draft).as_deref(),
        Some("A scan is running")
    );
    assert_eq!(
        guards.confirm(&mut pending, &draft).unwrap_err(),
        "A scan is running"
    );
    guards.scans.set_scanning(NEW_ROOT, false);

    guards.passes.set_running(true);
    assert_eq!(
        guards.block_reason(&draft).as_deref(),
        Some("An analysis pass is running")
    );
    assert_eq!(
        guards.confirm(&mut pending, &draft).unwrap_err(),
        "An analysis pass is running"
    );
    guards.passes.set_running(false);

    guards.fingerprints.set_running(true);
    assert_eq!(
        guards.block_reason(&draft).as_deref(),
        Some("An analysis pass is running")
    );
    assert_eq!(
        guards.confirm(&mut pending, &draft).unwrap_err(),
        "An analysis pass is running"
    );
    guards.fingerprints.set_running(false);

    guards.fidelity.set_running(true);
    assert_eq!(
        guards.block_reason(&draft).as_deref(),
        Some("An analysis pass is running")
    );
    assert_eq!(
        guards.confirm(&mut pending, &draft).unwrap_err(),
        "An analysis pass is running"
    );
    guards.fidelity.set_running(false);

    guards.playback.queue = PlaybackQueue::new(vec![
        TrackId(r"C:\elsewhere\Unrelated.flac".to_string()),
        TrackId(OLD_A.to_string()),
    ]);
    assert_eq!(
        guards.block_reason(&draft).as_deref(),
        Some("The playback queue contains a track under this Library Path")
    );
    assert_eq!(
        guards.confirm(&mut pending, &draft).unwrap_err(),
        "The playback queue contains a track under this Library Path"
    );
    assert_eq!(
        pending.store.library_generation().current(),
        generation_before,
        "every blocked attempt writes nothing"
    );
    assert!(
        pending
            .store
            .get_track(&TrackId(OLD_A.to_string()))
            .unwrap()
            .is_some()
    );
    let library = pending.library.lock_or_recover();
    assert_eq!(
        library.library_paths.records()[0].last_mount_path,
        PathBuf::from(OLD_ROOT)
    );
    assert_eq!(
        library.library_paths.availability(Path::new(OLD_ROOT)),
        Some(Availability::RelocationPending {
            candidate_path: PathBuf::from(NEW_ROOT),
            identity: IDENTITY.to_string(),
        })
    );
    drop(library);

    // A queue holding only unrelated Tracks no longer blocks the commit.
    guards.playback.queue =
        PlaybackQueue::new(vec![TrackId(r"C:\elsewhere\Unrelated.flac".to_string())]);
    assert_eq!(guards.block_reason(&draft), None);
    let result = guards.confirm(&mut pending, &draft).unwrap();
    assert_eq!(result.tracks, 1);
}

#[test]
fn scan_after_confirmed_relocation_finds_the_moved_track_without_duplicates() {
    let mut pending = pending_with_tracks(&[(OLD_A, "Alpha")]);
    let old_a = TrackId(OLD_A.to_string());
    let new_a = TrackId(NEW_A.to_string());
    pending
        .store
        .record_track_played(&old_a, UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();
    pending.store.set_track_favorite(&old_a, true).unwrap();
    let draft = build_draft(&pending);
    let mut guards = Guards::default();
    let result = guards.confirm(&mut pending, &draft).unwrap();
    assert_eq!(result.tracks, 1);
    pending
        .store
        .stamp_metadata_version(METADATA_VERSION)
        .unwrap();

    let reads = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let new_path = PathBuf::from(NEW_A);
    let availability: Arc<dyn RootAvailability> =
        Arc::new(LibraryRootAvailability::new(Arc::clone(&pending.library)));
    let (scans, worker) = ScanService::new(
        Box::new(NeverRead(Arc::clone(&reads))),
        Box::new(pending.store.clone()),
        Box::new(pending.store.clone()),
        availability,
        riff_load_balancer::app::cancel_token::CancelToken::new(),
        riff_load_balancer::app::work_budget::WorkBudget::default(),
        Arc::clone(&stop),
        move |_path, _cancel, _budget| vec![new_path.clone()],
    );
    let scan_thread = std::thread::spawn(move || worker.run());
    scans.request_manual(PathBuf::from(NEW_ROOT));
    let outcomes = poll_until(&scans, Duration::from_secs(5), |outcomes| {
        outcomes
            .iter()
            .any(|outcome| matches!(outcome, ScanOutcome::Complete { .. }))
    });
    assert_eq!(
        reads.load(Ordering::SeqCst),
        0,
        "freshness skipped reading the relocated Track"
    );
    assert!(
        outcomes.iter().any(|outcome| matches!(
            outcome,
            ScanOutcome::Complete {
                path,
                total_files: 1,
                ..
            } if path == &PathBuf::from(NEW_ROOT)
        )),
        "{outcomes:?}"
    );
    assert_eq!(
        pending
            .store
            .tracks_page(TrackListOrder::PathAsc, 0, 10)
            .unwrap()
            .total(),
        1,
        "the relocated Track exists once; no duplicate row is created"
    );
    let relocated = pending
        .store
        .get_track(&new_a)
        .unwrap()
        .expect("the relocated Track is present");
    assert_eq!(relocated.play_count, 1);
    assert!(relocated.favorite);
    assert!(pending.store.get_track(&old_a).unwrap().is_none());
    stop.store(true, Ordering::Relaxed);
    scan_thread.join().expect("scan worker joins");
}

// --- Unavailable track playback failure ------------------------------------

struct LifecycleGuard(Option<RuntimeLifecycle>);

impl Drop for LifecycleGuard {
    fn drop(&mut self) {
        if let Some(mut lifecycle) = self.0.take() {
            lifecycle.shutdown();
        }
    }
}

#[test]
fn unavailable_track_playback_fails_cleanly_without_losing_history_or_favorite() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("riff.sqlite3");
    let (mut runtime, lifecycle) = AppRuntime::spawn(&db_path).expect("runtime spawns");
    let _lifecycle = LifecycleGuard(Some(lifecycle));

    let root = dir.path().join("music");
    let track_path = root.join("Artist").join("Offline Song.flac");
    let track_path_text = track_path.to_string_lossy().into_owned();
    let record = removable_record(
        "lp-offline",
        "Vacation Drive",
        &root.to_string_lossy(),
        "vol-a",
    );
    runtime
        .settings
        .save_library_path_records(std::slice::from_ref(&record))
        .unwrap();
    {
        let mut library = runtime.library.lock_or_recover();
        let loaded = runtime.settings.load_settings().unwrap();
        library.library_paths.hydrate(&loaded);
        library
            .library_paths
            .apply_volume_snapshot(&VolumeSnapshot::default(), runtime.settings.as_mut());
    }
    let id = TrackId(track_path_text.clone());
    runtime
        .library_mutations
        .apply_scan_batch(&[track(&track_path_text, "Offline Song")])
        .unwrap();
    let played_at = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    runtime
        .library_mutations
        .record_track_played(&id, played_at)
        .unwrap();
    runtime
        .library_mutations
        .set_track_favorite(&id, true)
        .unwrap();
    {
        let library = runtime.library.lock_or_recover();
        assert_eq!(
            library.library_paths.availability(Path::new(&root)),
            Some(Availability::Unavailable)
        );
        assert!(
            !library.library_paths.is_path_available(&track_path),
            "the Track sits under an unavailable Library Path"
        );
        assert_eq!(
            library.library_paths.readiness(Path::new(&root)),
            LibraryStatus::Offline
        );
    }

    runtime.ui_transport.play(id.clone());
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut notice = None;
    while Instant::now() < deadline {
        notice = runtime
            .backend_events
            .lock_or_recover()
            .events()
            .into_iter()
            .find_map(|event| match event {
                BackendEvent::TypedNotice(payload)
                    if payload.source() == NoticeSource::Playback =>
                {
                    Some(payload)
                }
                _ => None,
            });
        if notice.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let notice = notice.expect("an unavailable Track reports a typed playback error notice");
    assert_eq!(notice.severity(), NoticeSeverity::Error);
    match &notice {
        riff_backend::app::events::NoticePayload::PlaybackError { message, .. } => {
            assert_eq!(
                message.key,
                riff_backend::domain::messages::CommonKey::DecodeError.into(),
                "the notice carries the decoder's own key, not a preformatted sentence"
            );
            assert!(
                !message.detail.is_empty(),
                "the notice carries the decoder's opaque detail"
            );
        }
        other => panic!("expected a playback error notice, got {other:?}"),
    }

    let track = runtime
        .session_views
        .selected_track(&id)
        .expect("the unavailable Track stays cataloged");
    assert_eq!(track.play_count, 1, "play history is preserved");
    assert_eq!(
        track.last_played,
        Some(played_at),
        "last played is preserved"
    );
    assert!(track.favorite, "Favorite state is preserved");
    assert_eq!(
        track.id, id,
        "no Playlist/Track id was rewritten by the failed play"
    );
}

// --- Settings relocation preview UI ----------------------------------------

const PROBE_OLD: &str = "/mnt/archive-drive";
const PROBE_NEW: &str = "/mnt/archive-drive-2";
const PROBE_TRACK: &str = "/mnt/archive-drive/Artist/Song.flac";
const PROBE_MOVED_TRACK: &str = "/mnt/archive-drive-2/Artist/Song.flac";
const PROBE_ID: &str = "lp-probe";
const PROBE_LABEL: &str = "Vacation Drive";
const PROBE_LOCAL_OLD: &str = "/mnt/local-archive";
const PROBE_LOCAL_NEW: &str = "/mnt/local-archive-new";
const PROBE_LOCAL_ID: &str = "lp-local";

fn probe_preview(collisions: Vec<RelocationCollision>) -> RelocationPreview {
    RelocationPreview {
        library_path_id: PROBE_ID.to_string(),
        old_root: PathBuf::from(PROBE_OLD),
        new_root: PathBuf::from(PROBE_NEW),
        volume_identity: Some("vol-vac".to_string()),
        policy: PathIdentityPolicy::DEFAULT,
        rewrites: Vec::new(),
        track_count: 2,
        playlist_entry_count: 1,
        fingerprint_count: 1,
        fidelity_count: 1,
        duplicate_edge_count: 1,
        missing_files: 1,
        collisions,
    }
}

fn probe_collision() -> RelocationCollision {
    RelocationCollision::DestinationExists {
        source: PathBuf::from(PROBE_TRACK),
        destination: PathBuf::from(PROBE_MOVED_TRACK),
    }
}

fn probe_record() -> LibraryPathRecord {
    removable_record(PROBE_ID, PROBE_LABEL, PROBE_OLD, "vol-vac")
}

fn probe_volume() -> ObservedVolume {
    removable_volume(PROBE_NEW, "vol-vac", PROBE_LABEL)
}

fn probe_local_record() -> LibraryPathRecord {
    let mut record = LibraryPathRecord::local(PathBuf::from(PROBE_LOCAL_OLD));
    record.id = PROBE_LOCAL_ID.to_string();
    record.label = "Local Archive".to_string();
    record
}

fn probe_local_volume() -> ObservedVolume {
    ObservedVolume::new(
        PathBuf::from(PROBE_LOCAL_NEW),
        VolumeKind::Local,
        VolumeIdentity::new(VolumeIdentitySource::LocalPath, PROBE_LOCAL_NEW.to_string()),
        PathIdentityPolicy::DEFAULT,
    )
}

#[component]
pub(crate) fn RelocationProbeApp() -> impl IntoElement {
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    crate::nsh_bridge_tests::spawn_command_applier(cmd_rx, Arc::clone(&playback), Vec::new());

    let backend_events = Arc::new(Mutex::new(
        riff_backend::app::events::BackendEvents::default(),
    ));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let library = Arc::new(Mutex::new(LibrarySession::default()));
    let settings_store = MockSettingsStore::default();
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );

    let observer = Arc::new(FakeVolumeObserver::default());
    observer.mount(probe_volume());
    observer.mount(probe_local_volume());
    let watch = MockFilesystemWatch::default();
    let (live_scans, _worker) = ScanService::new(
        Box::new(MockMetadataReader::default()),
        Box::new(MockLibraryQueryStore::default()),
        Box::new(MockLibraryMutationStore::new()),
        Arc::new(AlwaysAvailable),
        riff_load_balancer::app::cancel_token::CancelToken::new(),
        riff_load_balancer::app::work_budget::WorkBudget::default(),
        crate::inert_stop_flag(),
        |_, _, _| Vec::new(),
    );
    let seeded = Settings {
        library_path_records: vec![probe_record(), probe_local_record()],
        watch_states: HashMap::from([(PathBuf::from(PROBE_OLD), WatchState::Enabled)]),
        ..Default::default()
    };
    {
        let mut lib = library.lock_or_recover();
        lib.library_paths
            .install_watcher(Some(Box::new(watch.clone())), live_scans);
        lib.library_paths.hydrate(&seeded);
        let snapshot = observer.snapshot();
        let mut snapshot_settings = MockSettingsStore::default();
        lib.library_paths
            .apply_volume_snapshot(&snapshot, &mut snapshot_settings);
    }

    let relocations = MockRelocations::default();
    let scans = MockScans::default();
    let passes = RecordingPasses::default();
    let fingerprints = RecordingFingerprints::default();
    let fidelity = RecordingFidelity::default();
    let (relocation_service, relocation_worker) =
        riff_backend::app::relocation_service::RelocationService::spawn(
            riff_backend::app::relocation_service::RelocationWorkerInputs {
                library: Arc::clone(&library),
                playback: Arc::clone(&playback),
                previews: Box::new(relocations.clone()),
                settings: Box::new(MockSettingsStore::default()),
                scans: Box::new(scans.clone()),
                passes: Box::new(passes.clone()),
                fingerprints: Box::new(fingerprints.clone()),
                fidelity: Arc::new(fidelity.clone()),
            },
            Arc::new(AtomicBool::new(false)),
        );
    std::thread::spawn(move || relocation_worker.run());
    let views = SessionViews::new(
        Box::new(MockLibraryQueryStore::default()),
        Box::new(MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );
    let runtime = mock_runtime(MockRuntime {
        playback: Arc::clone(&playback),
        library: Arc::clone(&library),
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        scans: Box::new(scans.clone()),
        settings: Box::new(settings_store),
        relocations: Box::new(relocation_service),
        session_views: views,
        passes: Box::new(passes.clone()),
        fingerprints: Box::new(fingerprints),
        fidelity: Arc::new(fidelity.clone()),
        volume_observer: observer.clone(),
        ..Default::default()
    });
    let model = stored(UiModel::new(runtime, None));
    install(model);

    let line = signal(String::new());
    let line_out = line;
    let preview_relocations = relocations.clone();
    let collision_relocations = relocations.clone();
    let fail_relocations = relocations.clone();
    let scan_scans = scans.clone();
    let pass_passes = passes.clone();
    let playback_session = Arc::clone(&playback);
    let read_library = Arc::clone(&library);
    let read_watch = watch.clone();
    let read_relocations = relocations;

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(model, riff_gui::composition::surfaces()))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(px(8.0))
                .child(
                    button()
                        .test_id("relocation-probe-preview")
                        .on_press(move || {
                            preview_relocations
                                .serve_preview(Ok(probe_preview(Vec::new())));
                        })
                        .child(text("preview")),
                )
                .child(
                    button()
                        .test_id("relocation-probe-collision")
                        .on_press(move || {
                            collision_relocations
                                .serve_preview(Ok(probe_preview(vec![probe_collision()])));
                        })
                        .child(text("collision")),
                )
                .child(
                    button()
                        .test_id("relocation-probe-commit-fail")
                        .on_press(move || {
                            fail_relocations.serve_commit(Err(StoreError::InvalidOperation(
                                "relocation preview is stale: destination appeared after preview"
                                    .to_string(),
                            )));
                        })
                        .child(text("fail")),
                )
                .child(
                    button()
                        .test_id("relocation-probe-scan-on")
                        .on_press({
                            let scans = scan_scans.clone();
                            move || scans.set_scanning(PROBE_OLD, true)
                        })
                        .child(text("scan on")),
                )
                .child(
                    button()
                        .test_id("relocation-probe-scan-off")
                        .on_press(move || scan_scans.set_scanning(PROBE_OLD, false))
                        .child(text("scan off")),
                )
                .child(
                    button()
                        .test_id("relocation-probe-pass-on")
                        .on_press({
                            let passes = pass_passes.clone();
                            move || passes.set_running(true)
                        })
                        .child(text("pass on")),
                )
                .child(
                    button()
                        .test_id("relocation-probe-pass-off")
                        .on_press(move || pass_passes.set_running(false))
                        .child(text("pass off")),
                )
                .child(
                    button()
                        .test_id("relocation-probe-playback-on")
                        .on_press({
                            let playback = Arc::clone(&playback_session);
                            move || {
                                playback.lock_or_recover().queue =
                                    PlaybackQueue::new(vec![TrackId(PROBE_TRACK.to_string())]);
                            }
                        })
                        .child(text("playback on")),
                )
                .child(
                    button()
                        .test_id("relocation-probe-playback-off")
                        .on_press(move || {
                            playback_session.lock_or_recover().queue.clear();
                        })
                        .child(text("playback off")),
                )
                .child(
                    button()
                        .test_id("relocation-probe-read")
                        .on_press(move || {
                            let library = read_library.lock_or_recover();
                            let records = library
                                .library_paths
                                .records()
                                .iter()
                                .map(|record| {
                                    format!(
                                        "{}:{}:{}",
                                        record.id,
                                        record.last_mount_path.display(),
                                        record.identity_value.as_deref().unwrap_or("none")
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(";");
                            let availability = library.library_paths.availability_by_id(PROBE_ID);
                            let old_watch =
                                library.library_paths.watch_state(Path::new(PROBE_OLD));
                            let new_watch =
                                library.library_paths.watch_state(Path::new(PROBE_NEW));
                            let watched = read_watch.watched();
                            let unwatched = read_watch.unwatched();
                            line_out.set(format!(
                                "records {records} availability {availability:?} old_watch {old_watch:?} new_watch {new_watch:?} watched {watched:?} unwatched {unwatched:?} previews {} commits {}",
                                read_relocations.preview_requests().len(),
                                read_relocations.commit_plans().len(),
                            ));
                        })
                        .child(text("read")),
                ),
        )
        .child(
            text(move || line.get())
                .test_id("relocation-probe-line")
                .role_label(),
        )
        .into_element()
}

fn probe_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<RelocationProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(900.0));
    config.clock = nsh_core::time::Clock::manual(SystemTime::now());
    config
}

fn start_probe() -> Headless {
    let mut app = Headless::start(probe_desktop()).unwrap();
    app.wait_for("id:rail-tab-settings").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app
}

fn probe_text(screen: &nsh_testing::Screen) -> String {
    screen
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("relocation-probe-line"))
        .and_then(|node| node.text)
        .map_or_else(String::new, |text| text.text.text.clone())
}

fn read_probe(app: &mut Headless) -> String {
    app.press("id:relocation-probe-read").unwrap();
    app.run_for(Duration::from_millis(40)).unwrap();
    probe_text(app.screen())
}

fn open_preview(app: &mut Headless) {
    app.press("id:library-locate >> nth=0").unwrap();
    app.wait_for("id:library-relocation-preview").unwrap();
}

/// Wait for the latest system folder dialog request and assert it is the
/// single-folder picker titled for Library Path `label`.
fn wait_for_locate_dialog(app: &mut Headless, label: &str) {
    let title = format!("Locate {label}");
    let wanted = title.clone();
    app.wait_until(
        &format!("a folder dialog titled {title:?}"),
        Duration::from_secs(5),
        move |screen| {
            matches!(
                screen.file_requests().last(),
                Some(nsh_core::file_dialog::FileRequest::OpenDialog(dialog))
                    if dialog.kind == nsh_core::file_dialog::OpenDialogKind::Folders
                        && !dialog.multiple
                        && dialog.title.as_deref() == Some(wanted.as_str())
            )
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn settings_relocation_preview_shows_counts_collisions_and_cancel_is_inert() {
    let mut app = start_probe();
    wait_screen_text(
        &mut app,
        "Vacation Drive \u{b7} connected at a different path",
    );
    wait_screen_text(&mut app, "Local Archive \u{b7} not connected");
    assert_eq!(app.screen().count("id:library-path").unwrap(), 2);

    // A confirmable preview displays every preview fact and leaves Confirm
    // enabled; Cancel closes the band with the store untouched.
    app.press("id:relocation-probe-preview").unwrap();
    open_preview(&mut app);
    wait_screen_text(&mut app, "Old root: /mnt/archive-drive");
    wait_screen_text(&mut app, "New root: /mnt/archive-drive-2");
    wait_screen_text(&mut app, "Volume identity: vol-vac");
    wait_screen_text(&mut app, "Path policy: case-sensitive, byte-exact unicode");
    wait_screen_text(&mut app, "Tracks: 2");
    wait_screen_text(&mut app, "Playlist entries: 1");
    wait_screen_text(&mut app, "Fingerprints: 1");
    wait_screen_text(&mut app, "Fidelity: 1");
    wait_screen_text(&mut app, "Duplicate edges: 1");
    wait_screen_text(
        &mut app,
        "Missing files: 1 destination path not found on disk",
    );
    assert_eq!(
        app.screen()
            .count("id:library-relocation-collisions")
            .unwrap(),
        0
    );
    assert!(
        app.screen()
            .enabled("id:library-relocation-confirm")
            .unwrap(),
        "a confirmable preview offers an enabled Confirm"
    );
    app.press("id:library-relocation-cancel").unwrap();
    app.wait_for_gone("id:library-relocation-preview", Duration::from_secs(2))
        .unwrap();
    let line = read_probe(&mut app);
    assert!(
        line.contains("records lp-probe:/mnt/archive-drive:vol-vac"),
        "cancel leaves the stored record unchanged: {line}"
    );
    assert!(line.contains("commits 0"), "cancel commits nothing: {line}");
    assert!(line.contains("previews 1"), "the preview was read: {line}");
    assert!(
        line.contains("old_watch Enabled"),
        "cancel keeps the standing watch choice: {line}"
    );

    // A collision blocks confirmation and names both spellings.
    app.press("id:relocation-probe-collision").unwrap();
    open_preview(&mut app);
    app.wait_for("id:library-relocation-collisions").unwrap();
    wait_screen_text(
        &mut app,
        "Destination already exists: /mnt/archive-drive/Artist/Song.flac would move to /mnt/archive-drive-2/Artist/Song.flac",
    );
    wait_screen_text(
        &mut app,
        "Confirm disabled: Resolve the collisions before confirming",
    );
    assert!(
        !app.screen()
            .enabled("id:library-relocation-confirm")
            .unwrap(),
        "collisions disable Confirm"
    );
    app.press("id:library-relocation-cancel").unwrap();
    app.wait_for_gone("id:library-relocation-preview", Duration::from_secs(2))
        .unwrap();
    let line = read_probe(&mut app);
    assert!(line.contains("commits 0"));
    assert!(
        line.contains("lp-probe:/mnt/archive-drive"),
        "the collision preview changed nothing: {line}"
    );

    // A folder chosen in the system folder picker for an unavailable row that
    // pins RelocationPending opens the relocation preview for that folder.
    app.on_open_dialog(vec![PathBuf::from(PROBE_LOCAL_NEW)])
        .unwrap();
    app.press("id:library-locate >> nth=1").unwrap();
    wait_for_locate_dialog(&mut app, "Local Archive");
    app.wait_for("id:library-relocation-preview").unwrap();
    wait_screen_text(&mut app, "Old root: /mnt/local-archive");
    wait_screen_text(&mut app, "New root: /mnt/local-archive-new");
    wait_screen_text(&mut app, "Volume identity: /mnt/local-archive-new");
    app.press("id:library-relocation-cancel").unwrap();
    app.wait_for_gone("id:library-relocation-preview", Duration::from_secs(2))
        .unwrap();
    wait_screen_text(&mut app, "Local Archive \u{b7} not connected");
    let line = read_probe(&mut app);
    assert!(
        line.contains("lp-local:/mnt/local-archive:none"),
        "cancel leaves the local record at its configured root: {line}"
    );
    assert!(line.contains("commits 0"));
}

#[test]
fn settings_relocation_confirm_updates_the_row_and_failed_commit_stays_open() {
    let mut app = start_probe();
    wait_screen_text(
        &mut app,
        "Vacation Drive \u{b7} connected at a different path",
    );

    // A failed commit is reported inside the still-open preview and leaves
    // the record at the old root.
    open_preview(&mut app);
    app.press("id:relocation-probe-commit-fail").unwrap();
    app.press("id:library-relocation-confirm").unwrap();
    app.wait_for("id:library-relocation-error").unwrap();
    wait_screen_text(
        &mut app,
        "Relocation failed: Invalid operation: relocation preview is stale: destination appeared after preview",
    );
    assert_eq!(
        app.screen().count("id:library-relocation-preview").unwrap(),
        1
    );
    app.press("id:relocation-probe-read").unwrap();
    app.run_for(Duration::from_millis(40)).unwrap();
    let line = probe_text(app.screen());
    assert!(
        line.contains("records lp-probe:/mnt/archive-drive:vol-vac"),
        "a failed commit leaves the old root state: {line}"
    );
    assert!(
        line.contains("commits 1"),
        "the commit was attempted: {line}"
    );
    app.press("id:library-relocation-cancel").unwrap();
    app.wait_for_gone("id:library-relocation-preview", Duration::from_secs(2))
        .unwrap();

    // A successful confirmation closes the band, reports the new mount, and
    // moves the session record, availability, and watcher.
    app.press("id:relocation-probe-preview").unwrap();
    open_preview(&mut app);
    app.press("id:library-relocation-confirm").unwrap();
    app.wait_for_gone("id:library-relocation-preview", Duration::from_secs(2))
        .unwrap();
    wait_screen_text(&mut app, "Relocated Vacation Drive to /mnt/archive-drive-2");
    let line = read_probe(&mut app);
    assert!(
        line.contains("records lp-probe:/mnt/archive-drive-2:vol-vac"),
        "the record follows the new mount: {line}"
    );
    assert!(
        line.contains("availability Some(Available { mount_path: \"/mnt/archive-drive-2\" })"),
        "the relocated root is available at the new mount: {line}"
    );
    assert!(
        line.contains("new_watch Enabled"),
        "the standing watch choice rebinds to the new mount: {line}"
    );
    assert!(
        line.contains("watched [\"/mnt/archive-drive-2\"]"),
        "the watcher bound the new mount: {line}"
    );
    wait_screen_text(&mut app, "Vacation Drive \u{b7} registered");
    assert!(
        line.contains("commits 2"),
        "both confirms were attempted: {line}"
    );
}

#[test]
fn settings_relocation_confirm_is_disabled_while_work_is_active() {
    let mut app = start_probe();
    wait_screen_text(
        &mut app,
        "Vacation Drive \u{b7} connected at a different path",
    );

    app.press("id:relocation-probe-scan-on").unwrap();
    open_preview(&mut app);
    wait_screen_text(&mut app, "Confirm disabled: A scan is running");
    assert!(
        !app.screen()
            .enabled("id:library-relocation-confirm")
            .unwrap()
    );
    app.press("id:library-relocation-cancel").unwrap();
    app.wait_for_gone("id:library-relocation-preview", Duration::from_secs(2))
        .unwrap();
    app.press("id:relocation-probe-scan-off").unwrap();

    app.press("id:relocation-probe-pass-on").unwrap();
    open_preview(&mut app);
    wait_screen_text(&mut app, "Confirm disabled: An analysis pass is running");
    assert!(
        !app.screen()
            .enabled("id:library-relocation-confirm")
            .unwrap()
    );
    app.press("id:library-relocation-cancel").unwrap();
    app.wait_for_gone("id:library-relocation-preview", Duration::from_secs(2))
        .unwrap();
    app.press("id:relocation-probe-pass-off").unwrap();

    app.press("id:relocation-probe-playback-on").unwrap();
    open_preview(&mut app);
    wait_screen_text(
        &mut app,
        "Confirm disabled: The playback queue contains a track under this Library Path",
    );
    assert!(
        !app.screen()
            .enabled("id:library-relocation-confirm")
            .unwrap()
    );
    app.press("id:library-relocation-cancel").unwrap();
    app.wait_for_gone("id:library-relocation-preview", Duration::from_secs(2))
        .unwrap();
    app.press("id:relocation-probe-playback-off").unwrap();

    open_preview(&mut app);
    assert!(
        app.screen()
            .enabled("id:library-relocation-confirm")
            .unwrap(),
        "with no active work the confirmable preview enables Confirm"
    );
    assert_eq!(
        app.screen().count("id:library-relocation-error").unwrap(),
        0
    );
    assert_eq!(
        app.screen().count("id:library-relocation-blocked").unwrap(),
        0
    );
    assert!(read_probe(&mut app).contains("commits 0"));
}
