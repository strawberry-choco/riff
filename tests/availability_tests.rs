//! Ticket 04 acceptance at the Library Path availability seam.
//!
//! The pure [`availability_for`] / [`evaluate_availability`] pair decides
//! Available, Unavailable, RelocationPending, or Conflict from registered
//! Library Path records and one volume snapshot. `LibraryPaths::hydrate` and
//! `LibraryPaths::apply_volume_snapshot` feed that decision into readiness,
//! watchers, and `last_seen` without touching the Store or starting a scan.
//! These tests drive the fake volume observer through launch, plug, unplug,
//! replacement, same-mount return, different-mount return, and network roots.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use riff_backend::app::library_paths::{
    Availability, LibraryPaths, availability_for, evaluate_availability,
};
use riff_backend::app::scan_service::{ScanService, Scans};
use riff_backend::app::state::{LibraryStatus, WatchState};
use riff_backend::app::store::Settings;
use riff_backend::app::traits::{
    LibraryPathKind, ObservedVolume, VolumeChangeEvent, VolumeIdentity, VolumeIdentitySource,
    VolumeKind, VolumeObserver, VolumeSnapshot,
};
use riff_library::test_support::FakeVolumeObserver;
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::store::LibraryPathRecord;

use crate::mocks::{
    MockFilesystemWatch, MockLibraryMutationStore, MockLibraryQueryStore, MockMetadataReader,
    MockSettingsStore, SettingsCall,
};

fn base_record(
    id: &str,
    kind: LibraryPathKind,
    mount_path: &Path,
    identity_source: VolumeIdentitySource,
    identity_value: Option<&str>,
) -> LibraryPathRecord {
    LibraryPathRecord {
        id: id.to_string(),
        label: format!("Library {id}"),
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

fn local_record(id: &str, mount_path: &Path) -> LibraryPathRecord {
    base_record(
        id,
        LibraryPathKind::Local,
        mount_path,
        VolumeIdentitySource::LocalPath,
        None,
    )
}

fn removable_record(id: &str, mount_path: &Path, identity: &str) -> LibraryPathRecord {
    base_record(
        id,
        LibraryPathKind::Removable,
        mount_path,
        VolumeIdentitySource::StableVolumeId,
        Some(identity),
    )
}

fn network_record(id: &str, mount_path: &Path, identity: Option<&str>) -> LibraryPathRecord {
    base_record(
        id,
        LibraryPathKind::Network,
        mount_path,
        VolumeIdentitySource::NetworkIdentity,
        identity,
    )
}

fn volume(
    mount_path: &Path,
    kind: VolumeKind,
    source: VolumeIdentitySource,
    identity: &str,
    label: Option<&str>,
) -> ObservedVolume {
    let observed = ObservedVolume::new(
        mount_path.to_path_buf(),
        kind,
        VolumeIdentity::new(source, identity),
        PathIdentityPolicy::DEFAULT,
    );
    match label {
        Some(label) => observed.with_label(label),
        None => observed,
    }
}

fn local_volume(mount_path: &Path) -> ObservedVolume {
    let identity = mount_path.to_string_lossy().into_owned();
    volume(
        mount_path,
        VolumeKind::Local,
        VolumeIdentitySource::LocalPath,
        &identity,
        None,
    )
}

fn removable_volume(mount_path: &Path, identity: &str, label: &str) -> ObservedVolume {
    volume(
        mount_path,
        VolumeKind::Removable,
        VolumeIdentitySource::StableVolumeId,
        identity,
        Some(label),
    )
}

fn network_volume(mount_path: &Path, identity: &str) -> ObservedVolume {
    volume(
        mount_path,
        VolumeKind::Network,
        VolumeIdentitySource::NetworkIdentity,
        identity,
        None,
    )
}

fn snapshot(volumes: Vec<ObservedVolume>) -> VolumeSnapshot {
    VolumeSnapshot { volumes }
}

fn mount(name: &str) -> PathBuf {
    Path::new("/mnt").join(name)
}

fn settings(records: Vec<LibraryPathRecord>, watches: &[(&Path, WatchState)]) -> Settings {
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
fn watcher_paths() -> (LibraryPaths, MockFilesystemWatch, ScanService) {
    let (scans, _worker) = ScanService::new(
        Box::new(MockMetadataReader::default()),
        Box::new(MockLibraryQueryStore::default()),
        Box::new(MockLibraryMutationStore::new()),
        Arc::new(riff_library::test_support::AlwaysAvailable),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::inert_stop_flag(),
        move |_path| Vec::new(),
    );
    let watch = MockFilesystemWatch::default();
    let mut paths = LibraryPaths::default();
    paths.install_watcher(Some(Box::new(watch.clone())), scans.clone());
    (paths, watch, scans)
}

fn apply_observer(paths: &mut LibraryPaths, observer: &FakeVolumeObserver) {
    let mut settings = MockSettingsStore::default();
    paths.apply_volume_snapshot(&observer.snapshot(), &mut settings);
}

// --- Pure availability decision -------------------------------------------

#[test]
fn local_availability_uses_snapshot_mount_or_disk_existence() {
    let dir = tempfile::tempdir().unwrap();
    let present = std::fs::canonicalize(dir.path()).unwrap();
    let missing = dir.path().join("missing");
    let record = local_record("lp-local", &missing);

    assert_eq!(
        availability_for(&record, &snapshot(Vec::new())),
        Availability::Unavailable
    );

    let observed = local_volume(&missing);
    assert_eq!(
        availability_for(&record, &snapshot(vec![observed])),
        Availability::Available {
            mount_path: missing.clone()
        },
        "an observed volume at the mount establishes a Local root even without a disk path"
    );

    let present_record = local_record("lp-exists", &present);
    assert_eq!(
        availability_for(&present_record, &snapshot(Vec::new())),
        Availability::Available {
            mount_path: present.clone()
        },
        "a Local root whose path exists on disk is available without a matching observed volume"
    );

    let observed_spelling = PathBuf::from(format!("{}/", present.display()));
    assert_eq!(
        availability_for(
            &present_record,
            &snapshot(vec![local_volume(&observed_spelling)])
        ),
        Availability::Available {
            mount_path: observed_spelling
        },
        "the observed mount spelling is authoritative when the snapshot lists the volume"
    );
}

#[test]
fn removable_availability_requires_volume_identity_not_a_path() {
    let old = mount("vacation");
    let mut record = removable_record("lp-vac", &old, "vol-a");
    record.label = "Vacation Drive".to_owned();

    assert_eq!(
        availability_for(&record, &snapshot(Vec::new())),
        Availability::Unavailable
    );

    // A different volume at the same mount path is a conflict, never Available.
    let other = removable_volume(&old, "vol-b", "Other Drive");
    match availability_for(&record, &snapshot(vec![other])) {
        Availability::Conflict { detail } => {
            assert!(detail.contains("different volume at"), "{detail}");
            assert!(detail.contains(&old.display().to_string()), "{detail}");
            assert!(detail.contains("Other Drive"), "{detail}");
        }
        other => panic!("expected Conflict, got {other:?}"),
    }

    // Same label text with a different stable identity is still a different volume.
    let same_label = removable_volume(&old, "vol-b", "Vacation Drive");
    assert!(
        matches!(
            availability_for(&record, &snapshot(vec![same_label])),
            Availability::Conflict { .. }
        ),
        "a second drive with the same label but another identity must not match"
    );

    // A label-only volume never matches a stable-id record, even if strings agree.
    let label_only = volume(
        &old,
        VolumeKind::Removable,
        VolumeIdentitySource::RemovableLabel,
        "vol-a",
        Some("Vacation Drive"),
    );
    assert!(matches!(
        availability_for(&record, &snapshot(vec![label_only])),
        Availability::Conflict { .. }
    ));

    // A record with no known identity can never become Available or RelocationPending.
    let unknown = base_record(
        "lp-unknown",
        LibraryPathKind::Removable,
        &old,
        VolumeIdentitySource::StableVolumeId,
        None,
    );
    let observed = removable_volume(&old, "vol-a", "Vacation Drive");
    assert_eq!(
        availability_for(&unknown, &snapshot(vec![observed])),
        Availability::Unavailable
    );
}

#[test]
fn removable_identity_at_same_mount_is_available_and_elsewhere_is_pending_relocation() {
    let old = mount("vacation");
    let moved = mount("vacation-2");
    let record = removable_record("lp-vac", &old, "vol-a");

    let same = removable_volume(&old, "vol-a", "Vacation Drive");
    assert_eq!(
        availability_for(&record, &snapshot(vec![same])),
        Availability::Available {
            mount_path: old.clone()
        }
    );

    let elsewhere = removable_volume(&moved, "vol-a", "Vacation Drive");
    assert_eq!(
        availability_for(&record, &snapshot(vec![elsewhere])),
        Availability::RelocationPending {
            candidate_path: moved,
            identity: "vol-a".to_owned()
        }
    );
}

#[test]
fn removable_label_is_a_fallback_identity_source_only() {
    let old = mount("backup");
    let mut record = base_record(
        "lp-label",
        LibraryPathKind::Removable,
        &old,
        VolumeIdentitySource::RemovableLabel,
        Some("Backup"),
    );
    let label_volume = volume(
        &old,
        VolumeKind::Removable,
        VolumeIdentitySource::RemovableLabel,
        "Backup",
        Some("Backup"),
    );
    assert_eq!(
        availability_for(&record, &snapshot(vec![label_volume.clone()])),
        Availability::RelocationPending {
            candidate_path: old.clone(),
            identity: "Backup".to_owned()
        },
        "a label-only match is never automatically Available; it is offered for confirmation"
    );

    // A second drive with the same label is another candidate, never
    // auto-matched even after the label was confirmed.
    let other_mount = mount("backup-2");
    let other_label = volume(
        &other_mount,
        VolumeKind::Removable,
        VolumeIdentitySource::RemovableLabel,
        "Backup",
        Some("Backup"),
    );
    record.label_confirmed = true;
    assert_eq!(
        availability_for(&record, &snapshot(vec![label_volume.clone()])),
        Availability::Available {
            mount_path: old.clone()
        },
        "an explicitly confirmed sole label volume is available at its confirmed mount"
    );
    assert_eq!(
        availability_for(&record, &snapshot(vec![label_volume, other_label])),
        Availability::RelocationPending {
            candidate_path: old.clone(),
            identity: "Backup".to_owned()
        },
        "two drives sharing the label are ambiguous and stay a candidate"
    );

    // A volume that reports a stable id was not identified by its label, so it
    // is a different volume at the old mount rather than a match.
    let stable = removable_volume(&old, "Backup", "Backup");
    assert!(matches!(
        availability_for(&record, &snapshot(vec![stable])),
        Availability::Conflict { .. }
    ));
}

#[test]
fn collection_marker_requires_a_marker_and_a_stable_removable_volume_check() {
    let old = mount("backup");
    let moved = mount("backup-moved");
    let mut record = removable_record("lp-marker", &old, "vol-old");
    record.marker_opt_in = true;
    record.identity_source = VolumeIdentitySource::CollectionMarker;
    record.identity_value = Some("vol-old".to_owned());

    let marked = |mount_path: &Path, stable_id: &str| {
        removable_volume(mount_path, stable_id, "Backup").with_marker_id(Some("lp-marker".into()))
    };

    assert_eq!(
        availability_for(&record, &snapshot(vec![marked(&old, "vol-old")])),
        Availability::Available {
            mount_path: old.clone()
        },
        "same mount + same stable id + matching marker is available"
    );

    let unmarked = removable_volume(&old, "vol-old", "Backup");
    assert!(matches!(
        availability_for(&record, &snapshot(vec![unmarked])),
        Availability::Conflict { .. }
    ));

    // Copied marker on a different drive (different stable id) is only a
    // candidate, even at the old mount.
    assert_eq!(
        availability_for(&record, &snapshot(vec![marked(&old, "vol-other")])),
        Availability::RelocationPending {
            candidate_path: old.clone(),
            identity: "vol-other".to_owned()
        },
        "a copied marker on another stable-id drive is never silently available"
    );

    // A UUID change (partition rebuild) is a candidate for explicit review.
    assert_eq!(
        availability_for(&record, &snapshot(vec![marked(&moved, "vol-new")])),
        Availability::RelocationPending {
            candidate_path: moved.clone(),
            identity: "vol-new".to_owned()
        },
        "a marker match after a UUID change requires confirmation"
    );

    // A marker on a non-removable or path-only volume is never accepted.
    let local_marked = local_volume(&old).with_marker_id(Some("lp-marker".into()));
    assert!(!matches!(
        availability_for(&record, &snapshot(vec![local_marked])),
        Availability::Available { .. } | Availability::RelocationPending { .. }
    ));
    let bare = ObservedVolume::new(
        old.clone(),
        VolumeKind::Removable,
        VolumeIdentity::new(
            VolumeIdentitySource::LocalPath,
            old.to_string_lossy().into_owned(),
        ),
        PathIdentityPolicy::DEFAULT,
    )
    .with_marker_id(Some("lp-marker".into()));
    assert!(!matches!(
        availability_for(&record, &snapshot(vec![bare])),
        Availability::Available { .. } | Availability::RelocationPending { .. }
    ));
}

#[test]
fn removable_path_existing_on_disk_does_not_establish_availability() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    std::fs::create_dir_all(&root).unwrap();
    let record = removable_record("lp-vac", &root, "vol-a");

    assert!(root.exists());
    assert_eq!(
        availability_for(&record, &snapshot(Vec::new())),
        Availability::Unavailable,
        "a path that exists on disk without its volume identity stays offline"
    );

    let unrelated = removable_volume(&mount("elsewhere"), "vol-z", "Other");
    assert_eq!(
        availability_for(&record, &snapshot(vec![unrelated])),
        Availability::Unavailable
    );
}

#[test]
fn mount_matching_uses_the_records_path_identity_policy() {
    let record_path = PathBuf::from("/Volumes/MyDrive");
    let observed_path = PathBuf::from("/volumes/mydrive");
    let mut record = removable_record("lp-case", &record_path, "vol-a");
    record.path_policy = PathIdentityPolicy {
        case_insensitive: true,
        unicode_normalizing: false,
    };
    let observed = removable_volume(&observed_path, "vol-a", "MyDrive");
    assert_eq!(
        availability_for(&record, &snapshot(vec![observed])),
        Availability::Available {
            mount_path: observed_path.clone()
        },
        "mount paths compare by the record's policy key, not raw bytes"
    );

    record.path_policy = PathIdentityPolicy::DEFAULT;
    let observed = removable_volume(&observed_path, "vol-a", "MyDrive");
    assert_eq!(
        availability_for(&record, &snapshot(vec![observed])),
        Availability::RelocationPending {
            candidate_path: observed_path,
            identity: "vol-a".to_owned()
        },
        "under a case-sensitive policy the differently-cased spelling is a different mount"
    );
}

#[test]
fn network_availability_uses_configured_identity_or_network_path_only() {
    let configured_mount = mount("nas");
    let moved_mount = mount("nas-moved");
    let record = network_record("lp-nas", &configured_mount, Some("//server/music"));

    assert_eq!(
        availability_for(&record, &snapshot(Vec::new())),
        Availability::Unavailable
    );

    let same = network_volume(&configured_mount, "//server/music");
    assert_eq!(
        availability_for(&record, &snapshot(vec![same])),
        Availability::Available {
            mount_path: configured_mount.clone()
        }
    );

    let moved = network_volume(&moved_mount, "//server/music");
    assert_eq!(
        availability_for(&record, &snapshot(vec![moved])),
        Availability::RelocationPending {
            candidate_path: moved_mount.clone(),
            identity: "//server/music".to_owned()
        }
    );

    let other_identity = network_volume(&configured_mount, "//other/music");
    match availability_for(&record, &snapshot(vec![other_identity])) {
        Availability::Conflict { detail } => {
            assert!(detail.contains("different volume at"), "{detail}");
            assert!(detail.contains("//other/music"), "{detail}");
        }
        other => panic!("expected Conflict for a different network identity, got {other:?}"),
    }

    let local = local_volume(&configured_mount);
    assert!(matches!(
        availability_for(&record, &snapshot(vec![local])),
        Availability::Conflict { .. }
    ));

    // Without a configured identity, a network volume at the configured path
    // is enough (path-only behavior), but a different kind there is a conflict.
    let path_only = network_record("lp-nas-path", &configured_mount, None);
    let any_network = network_volume(&configured_mount, "//other/music");
    assert_eq!(
        availability_for(&path_only, &snapshot(vec![any_network])),
        Availability::Available {
            mount_path: configured_mount.clone()
        }
    );
    let local = local_volume(&configured_mount);
    assert!(matches!(
        availability_for(&path_only, &snapshot(vec![local])),
        Availability::Conflict { .. }
    ));
}

#[test]
fn evaluate_availability_excludes_forgotten_records_in_registration_order() {
    let old = mount("vacation");
    let local_root = mount("local");
    let active_local = local_record("lp-a", &local_root);
    let mut forgotten = removable_record("lp-f", &old, "vol-a");
    forgotten.forgotten = true;
    let active_removable = removable_record("lp-r", &old, "vol-a");
    let observed = snapshot(vec![
        local_volume(&local_root),
        removable_volume(&old, "vol-a", "Vacation Drive"),
    ]);

    let results = evaluate_availability(
        &[active_local, forgotten.clone(), active_removable],
        &observed,
    );
    assert_eq!(
        results,
        vec![
            (
                "lp-a".to_owned(),
                Availability::Available {
                    mount_path: local_root
                }
            ),
            (
                "lp-r".to_owned(),
                Availability::Available { mount_path: old }
            ),
        ],
        "forgotten records are excluded and active records keep registration order"
    );
    assert_eq!(
        availability_for(&forgotten, &observed),
        Availability::Unavailable,
        "a forgotten record never matches even when its volume is attached"
    );
}

// --- LibraryPaths session seam --------------------------------------------

#[test]
fn launch_hydrates_an_absent_removable_root_as_offline_and_keeps_its_enabled_choice() {
    let old = mount("vacation");
    let record = removable_record("lp-vac", &old, "vol-a");
    let loaded = settings(vec![record], &[(&old, WatchState::Enabled)]);
    let (mut paths, watch, scans) = watcher_paths();

    paths.hydrate(&loaded);

    assert_eq!(paths.paths(), vec![old.clone()]);
    assert_eq!(
        paths.readiness(&old),
        LibraryStatus::Offline,
        "a removable root with no observed volume is Offline at launch"
    );
    assert_eq!(paths.availability(&old), Some(Availability::Unavailable));
    assert_eq!(
        paths.watch_state(&old),
        WatchState::Enabled,
        "the standing Enabled choice survives an absent volume instead of becoming a Warning"
    );
    assert!(
        watch.watched().is_empty(),
        "an unavailable root's watcher is never started"
    );
    assert!(watch.unwatched().is_empty(), "nothing was running to stop");
    assert!(!scans.is_scanning(&old), "hydration starts no scan");
}

#[test]
fn volume_transitions_drive_readiness_watchers_and_availability() {
    let old = mount("vacation");
    let moved = mount("vacation-moved");
    let record = removable_record("lp-vac", &old, "vol-a");
    let loaded = settings(vec![record], &[(&old, WatchState::Enabled)]);
    let (mut paths, watch, scans) = watcher_paths();
    paths.hydrate(&loaded);
    let observer = FakeVolumeObserver::default();

    // Plug back in at the same mount: Available, watcher starts, last_seen stamped.
    observer.mount(removable_volume(&old, "vol-a", "Vacation Drive"));
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.availability(&old),
        Some(Availability::Available {
            mount_path: old.clone()
        })
    );
    assert_eq!(paths.readiness(&old), LibraryStatus::Idle);
    assert_eq!(paths.watch_state(&old), WatchState::Enabled);
    assert_eq!(
        watch.watched(),
        vec![old.clone()],
        "the standing Enabled choice starts following when the volume returns"
    );
    assert!(
        paths.records()[0].last_seen.is_some(),
        "an available snapshot stamps last_seen"
    );
    assert!(
        !scans.is_scanning(&old),
        "probe-driven readiness updates without starting a scan"
    );
    assert_eq!(
        observer.poll_changes(),
        vec![VolumeChangeEvent::Mounted {
            mount_path: old.clone()
        }]
    );

    // Unplug: Offline, watcher stops, choice and record stay.
    observer.unmount(&old).expect("volume was mounted");
    let last_seen = paths.records()[0].last_seen;
    apply_observer(&mut paths, &observer);
    assert_eq!(paths.availability(&old), Some(Availability::Unavailable));
    assert_eq!(paths.readiness(&old), LibraryStatus::Offline);
    assert_eq!(paths.watch_state(&old), WatchState::Enabled);
    assert_eq!(watch.unwatched(), vec![old.clone()]);
    assert_eq!(
        watch.watched(),
        vec![old.clone()],
        "no new watch starts while the volume is absent"
    );
    assert_eq!(
        paths.paths(),
        vec![old.clone()],
        "the Library Path remains registered while unplugged"
    );
    assert_eq!(
        paths.records()[0].last_seen,
        last_seen,
        "unplug does not erase the last-seen stamp"
    );

    // Same volume at a different mount: RelocationPending, watcher stays stopped.
    observer.mount(removable_volume(&moved, "vol-a", "Vacation Drive"));
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.availability(&old),
        Some(Availability::RelocationPending {
            candidate_path: moved.clone(),
            identity: "vol-a".to_owned()
        })
    );
    assert_eq!(
        paths.readiness(&old),
        LibraryStatus::PendingRelocation {
            candidate: moved.clone()
        }
    );
    assert_eq!(paths.watch_state(&old), WatchState::Enabled);
    assert_eq!(
        watch.watched(),
        vec![old.clone()],
        "a relocated volume is not watched at the old root"
    );
    assert_eq!(watch.unwatched(), vec![old.clone()]);
    assert!(!scans.is_scanning(&old));

    // Different volume at the old mount: Conflict naming the conflicting volume.
    observer
        .unmount(&moved)
        .expect("volume was mounted at the moved path");
    observer.mount(removable_volume(&old, "vol-b", "Other Drive"));
    apply_observer(&mut paths, &observer);
    match paths.readiness(&old) {
        LibraryStatus::Conflict { detail } => {
            assert!(detail.contains("different volume at"), "{detail}");
            assert!(detail.contains(&old.display().to_string()), "{detail}");
            assert!(detail.contains("Other Drive"), "{detail}");
        }
        other => panic!("expected Conflict readiness, got {other:?}"),
    }
    assert!(matches!(
        paths.availability(&old),
        Some(Availability::Conflict { .. })
    ));
    assert_eq!(paths.watch_state(&old), WatchState::Enabled);
    assert_eq!(
        watch.watched(),
        vec![old.clone()],
        "a conflicting volume never starts a watcher"
    );
    assert_eq!(watch.unwatched(), vec![old.clone()]);

    // The identified volume returns to the old mount: available and watched again.
    observer.unmount(&old);
    observer.mount(removable_volume(&old, "vol-a", "Vacation Drive"));
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.availability(&old),
        Some(Availability::Available {
            mount_path: old.clone()
        })
    );
    assert_eq!(paths.readiness(&old), LibraryStatus::Idle);
    assert_eq!(
        watch.watched(),
        vec![old.clone(), old.clone()],
        "returning the volume to the same mount starts the watcher again"
    );
}

#[test]
fn available_probe_preserves_a_live_scan_status_and_replug_resets_to_idle() {
    let old = mount("vacation");
    let record = removable_record("lp-vac", &old, "vol-a");
    let loaded = settings(vec![record], &[(&old, WatchState::Enabled)]);
    let (mut paths, watch, _scans) = watcher_paths();
    paths.hydrate(&loaded);
    let observer = FakeVolumeObserver::default();
    observer.mount(removable_volume(&old, "vol-a", "Vacation Drive"));
    apply_observer(&mut paths, &observer);
    assert_eq!(paths.readiness(&old), LibraryStatus::Idle);

    paths.report_readiness(&old, LibraryStatus::Scanned(42));
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.readiness(&old),
        LibraryStatus::Scanned(42),
        "a repeating available snapshot must not erase a completed scan's count"
    );

    paths.report_readiness(&old, LibraryStatus::Scanning { files_found: 5 });
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.readiness(&old),
        LibraryStatus::Scanning { files_found: 5 }
    );

    observer.unmount(&old);
    apply_observer(&mut paths, &observer);
    assert_eq!(paths.readiness(&old), LibraryStatus::Offline);
    assert_eq!(watch.unwatched(), vec![old.clone()]);

    observer.mount(removable_volume(&old, "vol-a", "Vacation Drive"));
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.readiness(&old),
        LibraryStatus::Idle,
        "returning to the same mount starts over from Idle, not the pre-unplug count"
    );
}

#[test]
fn local_root_probe_and_watcher_follow_snapshot_and_disk_existence() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let record = local_record("lp-local", &root);
    let loaded = settings(vec![record], &[(&root, WatchState::Enabled)]);
    let (mut paths, watch, _scans) = watcher_paths();
    paths.hydrate(&loaded);

    assert_eq!(
        paths.readiness(&root),
        LibraryStatus::Offline,
        "a missing Local root starts offline"
    );
    assert!(watch.watched().is_empty());

    let observer = FakeVolumeObserver::default();
    observer.mount(local_volume(&root));
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.readiness(&root),
        LibraryStatus::Idle,
        "an observed local volume establishes availability"
    );
    assert_eq!(
        watch.watched(),
        vec![root.clone()],
        "the available local root is watched"
    );

    observer.unmount(&root);
    apply_observer(&mut paths, &observer);
    assert_eq!(paths.readiness(&root), LibraryStatus::Offline);
    assert_eq!(watch.unwatched(), vec![root.clone()]);

    std::fs::create_dir_all(&root).unwrap();
    paths.apply_volume_snapshot(&snapshot(Vec::new()), &mut MockSettingsStore::default());
    assert_eq!(
        paths.availability(&root),
        Some(Availability::Available {
            mount_path: root.clone()
        }),
        "path existence establishes Local availability without an observed volume"
    );
    assert_eq!(watch.watched(), vec![root.clone(), root.clone()]);
}

#[test]
fn network_root_transitions_follow_identity_and_path_presence() {
    let root = mount("nas");
    let moved = mount("nas-moved");
    let record = network_record("lp-nas", &root, Some("//server/music"));
    let loaded = settings(vec![record], &[(&root, WatchState::Enabled)]);
    let (mut paths, watch, _scans) = watcher_paths();
    paths.hydrate(&loaded);
    assert_eq!(paths.readiness(&root), LibraryStatus::Offline);
    assert!(watch.watched().is_empty());

    let observer = FakeVolumeObserver::default();
    observer.mount(network_volume(&root, "//server/music"));
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.availability(&root),
        Some(Availability::Available {
            mount_path: root.clone()
        })
    );
    assert_eq!(paths.readiness(&root), LibraryStatus::Idle);
    assert_eq!(watch.watched(), vec![root.clone()]);

    observer.unmount(&root);
    observer.mount(network_volume(&root, "//other/music"));
    apply_observer(&mut paths, &observer);
    assert!(matches!(
        paths.availability(&root),
        Some(Availability::Conflict { .. })
    ));
    assert!(matches!(
        paths.readiness(&root),
        LibraryStatus::Conflict { .. }
    ));
    assert_eq!(watch.unwatched(), vec![root.clone()]);
    assert_eq!(paths.watch_state(&root), WatchState::Enabled);

    observer.unmount(&root);
    observer.mount(network_volume(&moved, "//server/music"));
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.availability(&root),
        Some(Availability::RelocationPending {
            candidate_path: moved.clone(),
            identity: "//server/music".to_owned()
        })
    );
    assert_eq!(
        paths.readiness(&root),
        LibraryStatus::PendingRelocation { candidate: moved }
    );
    assert_eq!(watch.watched(), vec![root.clone()]);
}

#[test]
fn filesystem_events_skip_unavailable_roots_and_scan_once_available() {
    let root = mount("vacation");
    let record = removable_record("lp-vac", &root, "vol-a");
    let loaded = settings(vec![record], &[(&root, WatchState::Enabled)]);
    let (mut paths, watch, scans) = watcher_paths();
    paths.hydrate(&loaded);
    let observer = FakeVolumeObserver::default();

    paths.on_fs_events(&[root.join("stale.mp3")]);
    assert!(
        !scans.is_scanning(&root),
        "a changed event during an unavailable state must not start a scan or watcher"
    );
    assert!(watch.watched().is_empty());

    observer.mount(removable_volume(&root, "vol-a", "Vacation Drive"));
    apply_observer(&mut paths, &observer);
    assert_eq!(watch.watched(), vec![root.clone()]);
    paths.on_fs_events(&[root.join("fresh.mp3")]);
    assert!(
        scans.is_scanning(&root),
        "an available root's changed event requests a scan"
    );
}

#[test]
fn forgotten_records_are_excluded_from_probe_transitions_and_watchers() {
    let active_root = mount("active");
    let forgotten_root = mount("forgotten");
    let active = removable_record("lp-active", &active_root, "vol-a");
    let mut forgotten = removable_record("lp-forgotten", &forgotten_root, "vol-b");
    forgotten.forgotten = true;
    let loaded = settings(
        vec![active, forgotten],
        &[
            (&active_root, WatchState::Enabled),
            (&forgotten_root, WatchState::Enabled),
        ],
    );
    let (mut paths, watch, _scans) = watcher_paths();
    paths.hydrate(&loaded);
    assert_eq!(
        paths.paths(),
        vec![active_root.clone()],
        "forgotten records stay stored but off the active path list"
    );
    assert_eq!(paths.records().len(), 2);

    let observer = FakeVolumeObserver::default();
    observer.mount(removable_volume(&active_root, "vol-a", "Active Drive"));
    observer.mount(removable_volume(
        &forgotten_root,
        "vol-b",
        "Forgotten Drive",
    ));
    apply_observer(&mut paths, &observer);

    assert_eq!(
        paths.availability(&active_root),
        Some(Availability::Available {
            mount_path: active_root.clone()
        })
    );
    assert_eq!(
        paths.availability(&forgotten_root),
        None,
        "a forgotten record is excluded from matching"
    );
    assert_eq!(paths.availability_by_id("lp-forgotten"), None);
    assert_eq!(
        watch.watched(),
        vec![active_root.clone()],
        "a forgotten record is never watched"
    );
    assert!(
        paths
            .records()
            .iter()
            .any(|record| record.id == "lp-forgotten" && record.forgotten)
    );
}

#[test]
fn toggling_watch_on_an_unavailable_root_records_enabled_without_a_warning() {
    let root = mount("vacation");
    let record = removable_record("lp-vac", &root, "vol-a");
    let loaded = settings(vec![record], &[]);
    let (mut paths, watch, _scans) = watcher_paths();
    paths.hydrate(&loaded);
    let mut settings = MockSettingsStore::default();

    paths.set_watch(&root, true, &mut settings);
    assert_eq!(
        paths.watch_state(&root),
        WatchState::Enabled,
        "the user's choice is recorded, not a stale warning about a missing volume"
    );
    assert!(
        watch.watched().is_empty(),
        "the watcher is not asked to follow an unavailable root"
    );
    assert_eq!(settings.calls, vec![SettingsCall::WatchStates]);

    let observer = FakeVolumeObserver::default();
    observer.mount(removable_volume(&root, "vol-a", "Vacation Drive"));
    apply_observer(&mut paths, &observer);
    assert_eq!(
        watch.watched(),
        vec![root.clone()],
        "plugging the volume in starts the saved watch choice"
    );

    paths.set_watch(&root, false, &mut settings);
    assert_eq!(paths.watch_state(&root), WatchState::Disabled);
    assert_eq!(watch.unwatched(), vec![root.clone()]);
}
