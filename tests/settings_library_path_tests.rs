//! Ticket 05 acceptance at the Settings Library Path seams:
//!
//! - the Path Type override (`LibraryPaths::set_kind`) persists the user's
//!   choice, adopts a removable identity when one is observed, keeps Network
//!   path-only until an identity is configured, and leaves the automatic
//!   suggestion advisory;
//! - Forget hides a Library Path from registration/matching/watchers without
//!   deleting its record or catalog rows, while Remove keeps the existing
//!   deletion contract;
//! - Locate resolves a candidate root: the same mount re-applies the
//!   snapshot, a different mount is pinned as RelocationPending for ticket
//!   08's preview/confirm flow, and a forgotten record is re-enabled;
//! - the pure `suggest_kind` decision and the Settings row wording helpers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use crate::{
    MockRuntime, apply_observer, base_record, local_record, local_volume, mock_runtime, mount,
    network_record, network_volume, removable_record, removable_volume, settings, text_of,
    wait_screen_text, watcher_paths,
};
use crossbeam_channel::unbounded;
use nsh_base::button;
use nsh_core::Checked;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_backend::app::MutexExt;
use riff_backend::app::events::BackendEvents;
use riff_backend::app::library_paths::{Availability, LibraryPaths, LocateOutcome, suggest_kind};
use riff_backend::app::preferences::Preferences;
use riff_backend::app::state::{LibrarySession, LibraryStatus, PlaybackSession, WatchState};
use riff_backend::app::store::{
    LibraryCounts, LibraryMutationStore, Settings, SettingsStore, StoreChanged,
};
use riff_backend::app::traits::{
    LibraryPathKind, ObservedVolume, VolumeIdentity, VolumeIdentitySource, VolumeKind,
    VolumeObserver, VolumeSnapshot,
};
use riff_backend::app::transport::ChannelTransport;
use riff_backend::app::views::SessionViews;
use riff_backend::domain::PlaybackCommand;
use riff_backend::domain::{Track, TrackId, TrackMetadata};
use riff_gui_bridge::{UiModel, install};
use riff_gui_theme::type_roles::TypeRole;
use riff_infra::store::SqliteStore;
use riff_library::app::scan_service::ScanOutcome;
use riff_library::test_support::FakeVolumeObserver;
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::store::LibraryPathRecord;
use riff_persistence::store::LibraryQueryStore;

use crate::mocks::{
    MockLibraryMutationStore, MockLibraryQueryStore, MockPlaylistStore, MockScans,
    MockSettingsStore,
};
use crate::nsh_bridge_tests::spawn_command_applier;

// --- Path Type override and automatic suggestion ---------------------------

#[test]
fn set_kind_persists_the_choice_and_recomputes_identity_and_availability() {
    let root = mount("studio");
    let record = local_record("lp-studio", "Studio Drive", &root);
    let mut paths = LibraryPaths::default();
    paths.hydrate(&settings(vec![record], &[]));
    let observer = FakeVolumeObserver::default();
    observer.mount(removable_volume(&root, "vol-studio", "Studio Drive"));
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.availability(&root),
        Some(Availability::Available {
            mount_path: root.clone()
        })
    );
    assert_eq!(
        paths.suggested_kind(&root),
        LibraryPathKind::Removable,
        "the observed removable volume suggests Removable"
    );

    let mut saved = MockSettingsStore::default();
    paths.set_kind(&root, LibraryPathKind::Removable, &mut saved);

    let record = &paths.records()[0];
    assert_eq!(record.kind, LibraryPathKind::Removable);
    assert_eq!(record.identity_source, VolumeIdentitySource::StableVolumeId);
    assert_eq!(record.identity_value.as_deref(), Some("vol-studio"));
    assert_eq!(
        saved.state.library_path_records[0].kind,
        LibraryPathKind::Removable,
        "the chosen Path Type is persisted in the record"
    );
    assert_eq!(
        saved.state.library_path_records[0]
            .identity_value
            .as_deref(),
        Some("vol-studio")
    );
    assert_eq!(
        paths.availability(&root),
        Some(Availability::Available {
            mount_path: root.clone()
        }),
        "a Removable root is available through the adopted stable volume identity"
    );

    // A different volume at the same path is a conflict now that identity is
    // required, not a path-only match.
    observer.set_volumes(vec![removable_volume(&root, "vol-other", "Other Drive")]);
    apply_observer(&mut paths, &observer);
    assert!(matches!(
        paths.availability(&root),
        Some(Availability::Conflict { .. })
    ));
}

#[test]
fn the_suggestion_is_advisory_and_a_local_choice_stays_local() {
    let root = mount("studio");
    let record = local_record("lp-studio", "Studio Drive", &root);
    let mut paths = LibraryPaths::default();
    paths.hydrate(&settings(vec![record], &[]));
    let observer = FakeVolumeObserver::default();
    observer.mount(removable_volume(&root, "vol-studio", "Studio Drive"));
    apply_observer(&mut paths, &observer);

    let mut saved = MockSettingsStore::default();
    paths.set_kind(&root, LibraryPathKind::Local, &mut saved);

    assert_eq!(paths.records()[0].kind, LibraryPathKind::Local);
    assert_eq!(
        paths.records()[0].identity_source,
        VolumeIdentitySource::LocalPath
    );
    assert_eq!(
        paths.suggested_kind(&root),
        LibraryPathKind::Removable,
        "the automatic suggestion keeps reading the observation, not the user's choice"
    );
    assert_eq!(
        saved.state.library_path_records[0].kind,
        LibraryPathKind::Local
    );
}

#[test]
fn network_kind_keeps_path_only_matching_until_an_identity_is_configured() {
    let root = mount("nas");
    let moved = mount("nas-moved");
    let record = local_record("lp-nas", "Music NAS", &root);
    let mut paths = LibraryPaths::default();
    paths.hydrate(&settings(vec![record], &[]));
    let observer = FakeVolumeObserver::default();
    observer.mount(network_volume(&root, "//server/music"));
    apply_observer(&mut paths, &observer);
    assert_eq!(paths.suggested_kind(&root), LibraryPathKind::Network);

    let mut saved = MockSettingsStore::default();
    paths.set_kind(&root, LibraryPathKind::Network, &mut saved);
    let record = &paths.records()[0];
    assert_eq!(record.kind, LibraryPathKind::Network);
    assert_eq!(
        record.identity_source,
        VolumeIdentitySource::NetworkIdentity
    );
    assert_eq!(
        record.identity_value, None,
        "no network identity is invented by choosing the type"
    );
    assert_eq!(
        paths.availability(&root),
        Some(Availability::Available {
            mount_path: root.clone()
        }),
        "Network without a configured identity keeps path-only availability"
    );

    observe_network_moved(&mut paths, &observer, &moved);
    assert_eq!(
        paths.availability(&root),
        Some(Availability::Unavailable),
        "a path-only network root is not guessed from another mount's identity"
    );

    // A configured network identity does find the moved share.
    let configured = network_record("lp-nas-id", "Music NAS", &root, Some("//server/music"));
    let listed = Settings {
        library_path_records: vec![configured],
        ..Default::default()
    };
    let mut with_identity = LibraryPaths::default();
    with_identity.hydrate(&listed);
    with_identity.apply_volume_snapshot(&observer.snapshot(), &mut MockSettingsStore::default());
    assert_eq!(
        with_identity.availability(&root),
        Some(Availability::RelocationPending {
            candidate_path: moved,
            identity: "//server/music".to_owned()
        })
    );
}

fn observe_network_moved(paths: &mut LibraryPaths, observer: &FakeVolumeObserver, moved: &Path) {
    observer.set_volumes(vec![network_volume(moved, "//server/music")]);
    paths.apply_volume_snapshot(&observer.snapshot(), &mut MockSettingsStore::default());
}

#[test]
fn suggest_kind_reads_the_observed_volume_then_the_path_shape() {
    let removable = removable_volume(Path::new("/mnt/x"), "vol-x", "X");
    let network = network_volume(Path::new("/mnt/nas"), "//server/music");
    let local = local_volume(Path::new("/Volumes/X"));
    assert_eq!(
        suggest_kind(Some(&removable), Path::new("/plain/music")),
        LibraryPathKind::Removable
    );
    assert_eq!(
        suggest_kind(Some(&network), Path::new("/plain/music")),
        LibraryPathKind::Network
    );
    assert_eq!(
        suggest_kind(Some(&local), Path::new("/Volumes/X")),
        LibraryPathKind::Local,
        "an observed Local volume wins over the path shape"
    );

    assert_eq!(
        suggest_kind(None, Path::new("/Volumes/MyDrive")),
        LibraryPathKind::Removable
    );
    assert_eq!(
        suggest_kind(None, Path::new("/media/user/USB")),
        LibraryPathKind::Removable
    );
    assert_eq!(
        suggest_kind(None, Path::new("/run/media/user/USB")),
        LibraryPathKind::Removable
    );
    assert_eq!(
        suggest_kind(None, Path::new("/home/user/Music")),
        LibraryPathKind::Local
    );
    assert_eq!(
        suggest_kind(None, Path::new(r"E:\Music")),
        LibraryPathKind::Removable
    );
    assert_eq!(
        suggest_kind(None, Path::new(r"C:\Music")),
        LibraryPathKind::Local
    );
}

// --- Forget vs Remove -------------------------------------------------------

#[test]
fn forget_hides_the_path_without_deleting_its_record_and_stops_its_watcher() {
    let root = mount("vacation");
    let record = removable_record("lp-vac", "Vacation Drive", &root, "vol-a");
    let loaded = settings(vec![record], &[(&root, WatchState::Enabled)]);
    let (mut paths, watch, _scans) = watcher_paths();
    paths.hydrate(&loaded);
    let observer = FakeVolumeObserver::default();
    observer.mount(removable_volume(&root, "vol-a", "Vacation Drive"));
    apply_observer(&mut paths, &observer);
    assert_eq!(watch.watched(), vec![root.clone()]);
    paths.report_readiness(&root, LibraryStatus::Scanned(12));

    let mut saved = MockSettingsStore::default();
    assert!(paths.forget(&root, &mut saved));

    assert!(
        paths.paths().is_empty(),
        "a forgotten path leaves the active registration list"
    );
    assert_eq!(paths.records().len(), 1);
    assert!(paths.records()[0].forgotten);
    assert_eq!(
        saved.state.library_path_records.len(),
        1,
        "the record stays persisted, only marked forgotten"
    );
    assert!(saved.state.library_path_records[0].forgotten);
    assert!(
        saved.state.library_paths.is_empty(),
        "the active path list excludes forgotten records"
    );
    assert_eq!(paths.availability(&root), None);
    assert_eq!(paths.availability_by_id("lp-vac"), None);
    assert_eq!(watch.unwatched(), vec![root.clone()]);
    assert_eq!(watch.watched(), vec![root.clone()]);

    // Applying snapshots never re-activates a forgotten record.
    apply_observer(&mut paths, &observer);
    assert!(paths.paths().is_empty());
    assert_eq!(paths.availability_by_id("lp-vac"), None);
    assert_eq!(watch.watched(), vec![root.clone()]);
}

#[test]
fn remove_after_forget_still_deletes_the_record_and_asks_the_store_to_drop_rows() {
    let root = mount("vacation");
    let record = removable_record("lp-vac", "Vacation Drive", &root, "vol-a");
    let mut paths = LibraryPaths::default();
    paths.hydrate(&settings(vec![record], &[]));
    let mut settings = MockSettingsStore::default();
    assert!(paths.forget(&root, &mut settings));

    let mut mutations = MockLibraryMutationStore::new();
    let mut removal_settings = MockSettingsStore::default();
    paths.retire(&root, &mut removal_settings, &mut mutations);

    assert_eq!(mutations.removals(), vec![root]);
    assert!(paths.records().is_empty());
    assert!(removal_settings.state.library_path_records.is_empty());
    assert!(removal_settings.state.library_paths.is_empty());
}

// --- Locate -----------------------------------------------------------------

#[test]
fn locate_candidate_reapplies_the_same_mount_and_pins_a_moved_volume_pending() {
    let root = mount("vacation");
    let moved = mount("vacation-2");
    let record = removable_record("lp-vac", "Vacation Drive", &root, "vol-a");
    let mut paths = LibraryPaths::default();
    paths.hydrate(&settings(vec![record], &[]));
    let observer = FakeVolumeObserver::default();
    let mut settings = MockSettingsStore::default();

    // No volume: offline; locating the old mount cannot invent availability.
    assert_eq!(
        paths.locate_candidate("lp-vac", &root, &mut settings),
        LocateOutcome::NoMatch
    );
    assert_eq!(paths.readiness(&root), LibraryStatus::Offline);

    // Same volume at the same mount: Locate re-applies and the root is available.
    observer.mount(removable_volume(&root, "vol-a", "Vacation Drive"));
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.locate_candidate("lp-vac", &root, &mut settings),
        LocateOutcome::Reapplied
    );
    assert_eq!(
        paths.availability(&root),
        Some(Availability::Available {
            mount_path: root.clone()
        })
    );

    // Same volume at a different mount: Locate pins the candidate pending.
    observer.set_volumes(vec![removable_volume(&moved, "vol-a", "Vacation Drive")]);
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.locate_candidate("lp-vac", &moved, &mut settings),
        LocateOutcome::RelocationPending {
            candidate: moved.clone()
        }
    );
    assert_eq!(
        paths.readiness(&root),
        LibraryStatus::PendingRelocation {
            candidate: moved.clone()
        }
    );
    assert_eq!(
        paths.records()[0].last_mount_path,
        root,
        "Locate never silently rewrites the stored path"
    );

    // The pin follows the observation: once the candidate volume leaves, the
    // pending state clears back to Offline.
    observer.set_volumes(Vec::new());
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.readiness(&root),
        LibraryStatus::Offline,
        "a pinned candidate does not outlive the observed volume"
    );
}

#[test]
fn locate_candidate_refuses_a_volume_with_a_different_identity() {
    let root = mount("vacation");
    let record = removable_record("lp-vac", "Vacation Drive", &root, "vol-a");
    let mut paths = LibraryPaths::default();
    paths.hydrate(&settings(vec![record], &[]));
    let observer = FakeVolumeObserver::default();
    observer.mount(removable_volume(&root, "vol-b", "Other Drive"));
    apply_observer(&mut paths, &observer);
    assert!(matches!(
        paths.availability(&root),
        Some(Availability::Conflict { .. })
    ));

    let mut settings = MockSettingsStore::default();
    assert_eq!(
        paths.locate_candidate("lp-vac", &root, &mut settings),
        LocateOutcome::NoMatch
    );
    assert!(
        matches!(
            paths.availability(&root),
            Some(Availability::Conflict { .. })
        ),
        "a non-matching candidate leaves the availability decision alone"
    );
}

#[test]
fn locate_candidate_reenables_a_forgotten_record_at_the_chosen_root() {
    let old_root = mount("old-drive");
    let new_root = mount("new-drive");
    let record = removable_record("lp-old", "Old Archive", &old_root, "vol-old");
    let mut paths = LibraryPaths::default();
    paths.hydrate(&settings(vec![record], &[]));
    let mut settings = MockSettingsStore::default();
    assert!(paths.forget(&old_root, &mut settings));
    assert!(paths.paths().is_empty());

    let observer = FakeVolumeObserver::default();
    observer.mount(removable_volume(&new_root, "vol-old", "Old Archive"));
    paths.apply_volume_snapshot(&observer.snapshot(), &mut MockSettingsStore::default());
    assert!(
        paths.paths().is_empty(),
        "a forgotten record stays excluded from matching until located"
    );

    let mut settings = MockSettingsStore::default();
    assert_eq!(
        paths.locate_candidate("lp-old", &new_root, &mut settings),
        LocateOutcome::Reenabled {
            root: new_root.clone()
        }
    );
    assert_eq!(paths.paths(), vec![new_root.clone()]);
    assert!(!paths.records()[0].forgotten);
    assert_eq!(paths.records()[0].last_mount_path, new_root);
    assert!(!settings.state.library_path_records[0].forgotten);
    assert_eq!(
        paths.availability(&new_root),
        Some(Availability::Available {
            mount_path: new_root.clone()
        })
    );
    assert_eq!(paths.readiness(&new_root), LibraryStatus::Idle);
}

#[test]
fn locate_candidate_pins_a_folder_below_the_moved_volume_mount() {
    let root = mount("drive/music");
    let moved_mount = mount("drive2");
    let picked = moved_mount.join("music");
    let record = removable_record("lp-vac", "Vacation Drive", &root, "vol-a");
    let mut paths = LibraryPaths::default();
    paths.hydrate(&settings(vec![record], &[]));
    let observer = FakeVolumeObserver::default();
    observer.mount(removable_volume(&moved_mount, "vol-a", "Vacation Drive"));
    apply_observer(&mut paths, &observer);

    let mut settings = MockSettingsStore::default();
    assert_eq!(
        paths.locate_candidate("lp-vac", &picked, &mut settings),
        LocateOutcome::RelocationPending {
            candidate: picked.clone()
        }
    );
    assert_eq!(
        paths.availability(&root),
        Some(Availability::RelocationPending {
            candidate_path: picked.clone(),
            identity: "vol-a".to_owned()
        }),
        "the picked folder is pinned, not the volume mount"
    );

    let job = riff_backend::app::library_paths::relocation_preview_job(&paths, "lp-vac", &picked)
        .expect("the picked folder is covered by the matched volume");
    assert_eq!(job.request.old_root, root);
    assert_eq!(
        job.request.new_root, picked,
        "the chosen folder itself is the relocation's new root"
    );
    assert_eq!(job.candidate_identity, "vol-a");

    // The pin stands while the snapshot still shows the volume covering the
    // picked folder, and drops when the volume leaves.
    paths.apply_volume_snapshot(&observer.snapshot(), &mut MockSettingsStore::default());
    assert_eq!(
        paths.availability(&root),
        Some(Availability::RelocationPending {
            candidate_path: picked.clone(),
            identity: "vol-a".to_owned()
        })
    );
    observer.set_volumes(Vec::new());
    apply_observer(&mut paths, &observer);
    assert_eq!(paths.availability(&root), Some(Availability::Unavailable));
}

#[test]
fn set_relocation_candidate_pins_pending_and_clears_when_the_volume_leaves() {
    let root = mount("vacation");
    let moved = mount("vacation-2");
    let record = removable_record("lp-vac", "Vacation Drive", &root, "vol-a");
    let mut paths = LibraryPaths::default();
    paths.hydrate(&settings(vec![record], &[]));
    let observer = FakeVolumeObserver::default();
    observer.mount(removable_volume(&moved, "vol-a", "Vacation Drive"));
    observer.set_volumes(vec![removable_volume(&moved, "vol-a", "Vacation Drive")]);
    apply_observer(&mut paths, &observer);

    // Ticket 08's hook: pin a candidate for preview without rewriting paths.
    paths.set_relocation_candidate("lp-vac", moved.clone(), "vol-a".to_owned());
    assert_eq!(
        paths.readiness(&root),
        LibraryStatus::PendingRelocation {
            candidate: moved.clone()
        }
    );
    assert_eq!(
        paths.availability(&root),
        Some(Availability::RelocationPending {
            candidate_path: moved,
            identity: "vol-a".to_owned()
        })
    );

    paths.clear_relocation_candidate("lp-vac", &mut MockSettingsStore::default());
    assert_eq!(
        paths.readiness(&root),
        LibraryStatus::PendingRelocation {
            candidate: mount("vacation-2")
        },
        "clearing the pin re-evaluates the observed snapshot"
    );
}

#[test]
fn configured_network_identity_can_be_set_and_cleared() {
    let root = mount("nas");
    let moved = mount("nas-moved");
    let record = network_record("lp-nas", "Music NAS", &root, None);
    let mut paths = LibraryPaths::default();
    paths.hydrate(&settings(vec![record], &[]));
    let observer = FakeVolumeObserver::default();
    observer.mount(network_volume(&moved, "//server/music"));
    apply_observer(&mut paths, &observer);
    assert_eq!(paths.availability(&root), Some(Availability::Unavailable));

    let mut saved = MockSettingsStore::default();
    paths
        .set_network_identity(&root, Some("//server/music".to_owned()), &mut saved)
        .expect("network identity saves");
    assert_eq!(
        paths.records()[0].identity_value.as_deref(),
        Some("//server/music")
    );
    assert_eq!(
        saved.state.library_path_records[0]
            .identity_value
            .as_deref(),
        Some("//server/music")
    );
    assert_eq!(
        paths.availability(&root),
        Some(Availability::RelocationPending {
            candidate_path: moved.clone(),
            identity: "//server/music".to_owned()
        }),
        "the configured identity finds the mounted share at another path"
    );

    // Clearing returns to path-only matching: the moved share is not guessed,
    // a network volume at the configured root path is available regardless of
    // identity, and a configured different identity at that path is a conflict.
    paths
        .set_network_identity(&root, None, &mut saved)
        .expect("clearing saves");
    assert_eq!(paths.records()[0].identity_value, None);
    assert_eq!(
        paths.records()[0].identity_source,
        VolumeIdentitySource::NetworkIdentity
    );
    assert_eq!(paths.availability(&root), Some(Availability::Unavailable));

    observer.set_volumes(vec![network_volume(&root, "//other/music")]);
    apply_observer(&mut paths, &observer);
    assert_eq!(
        paths.availability(&root),
        Some(Availability::Available {
            mount_path: root.clone()
        }),
        "path-only Network matching remains available at the configured path"
    );

    paths
        .set_network_identity(&root, Some("//server/music".to_owned()), &mut saved)
        .expect("re-configuring saves");
    assert!(matches!(
        paths.availability(&root),
        Some(Availability::Conflict { .. })
    ));

    let local = local_record("lp-local", "Local", &mount("local"));
    let mut other = LibraryPaths::default();
    other.hydrate(&settings(vec![local], &[]));
    assert!(matches!(
        other.set_network_identity(&mount("local"), Some("//x".to_owned()), &mut saved),
        Err(riff_backend::app::library_paths::LibraryPathActionError::NotNetwork)
    ));
}

#[test]
fn collection_marker_opt_in_writes_only_when_enabled_and_pairs_with_volume_identity() {
    let dir = tempfile::tempdir().unwrap();
    let mount_root = dir.path().to_path_buf();
    let record = removable_record("lp-marker", "Backup", &mount_root, "vol-marker");
    let mut paths = LibraryPaths::default();
    paths.hydrate(&settings(vec![record], &[]));
    let observer = FakeVolumeObserver::default();
    observer.mount(removable_volume(&mount_root, "vol-marker", "Backup"));
    let mut settings_store = MockSettingsStore::default();
    paths.apply_volume_snapshot(&observer.snapshot(), &mut settings_store);

    let marker_file = mount_root.join(".riff-library");
    assert!(
        !marker_file.exists(),
        "observing a removable volume writes no marker file"
    );
    assert!(!paths.records()[0].marker_opt_in);

    paths
        .set_marker_opt_in(&mount_root, true, &observer, &mut settings_store)
        .expect("enabling the marker succeeds");
    assert_eq!(
        std::fs::read_to_string(&marker_file).unwrap().trim(),
        "lp-marker"
    );
    let record = &paths.records()[0];
    assert!(record.marker_opt_in);
    assert_eq!(
        record.identity_source,
        VolumeIdentitySource::CollectionMarker
    );
    assert_eq!(record.identity_value.as_deref(), Some("vol-marker"));
    assert!(settings_store.state.library_path_records[0].marker_opt_in);
    assert_eq!(
        paths.availability(&mount_root),
        Some(Availability::Available {
            mount_path: mount_root.clone()
        }),
        "the marker + stable volume id pair is available at the confirmed mount"
    );

    // A copied marker on another stable-id drive is only a candidate.
    let other_mount = mount("copied");
    observer.set_volumes(vec![
        removable_volume(&other_mount, "vol-copied", "Copied")
            .with_marker_id(Some("lp-marker".to_owned())),
    ]);
    paths.apply_volume_snapshot(&observer.snapshot(), &mut settings_store);
    assert_eq!(
        paths.availability(&mount_root),
        Some(Availability::RelocationPending {
            candidate_path: other_mount,
            identity: "vol-copied".to_owned()
        }),
        "a copied marker never silently steals the Library Path"
    );

    // A UUID change on the marker volume is a user-reviewable candidate.
    observer.set_volumes(vec![
        removable_volume(&mount_root, "vol-new", "Backup")
            .with_marker_id(Some("lp-marker".to_owned())),
    ]);
    paths.apply_volume_snapshot(&observer.snapshot(), &mut settings_store);
    assert_eq!(
        paths.availability(&mount_root),
        Some(Availability::RelocationPending {
            candidate_path: mount_root.clone(),
            identity: "vol-new".to_owned()
        })
    );

    // Disabling restores the stable-id identity source and leaves the file.
    paths
        .set_marker_opt_in(&mount_root, false, &observer, &mut settings_store)
        .expect("disabling succeeds");
    let record = &paths.records()[0];
    assert!(!record.marker_opt_in);
    assert_eq!(record.identity_source, VolumeIdentitySource::StableVolumeId);
    assert_eq!(record.identity_value.as_deref(), Some("vol-marker"));
    assert!(marker_file.exists());

    // Non-removable records and unmounted roots are refused without writing.
    let local_root = mount("local");
    let local = local_record("lp-local", "Local", &local_root);
    let mut bad = LibraryPaths::default();
    bad.hydrate(&settings(vec![local], &[]));
    assert!(matches!(
        bad.set_marker_opt_in(&local_root, true, &observer, &mut settings_store),
        Err(riff_backend::app::library_paths::LibraryPathActionError::NotRemovable)
    ));
    let absent_root = mount("absent");
    let absent = removable_record("lp-absent", "Absent", &absent_root, "vol-absent");
    let mut unavailable = LibraryPaths::default();
    unavailable.hydrate(&settings(vec![absent], &[]));
    assert!(matches!(
        unavailable.set_marker_opt_in(&absent_root, true, &observer, &mut settings_store),
        Err(riff_backend::app::library_paths::LibraryPathActionError::NotMounted)
    ));
}

#[test]
fn observed_policy_updates_the_record_persists_and_recomputes_track_keys() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("riff.sqlite3");
    let (changes_tx, _changes_rx) = unbounded::<StoreChanged>();
    let mut store = SqliteStore::open_and_migrate(&db_path, changes_tx).unwrap();
    let root = Path::new("/Volumes/Caf\u{00e9}/Music");
    let record = local_record("lp-policy", "Case Music", root);
    store
        .save_library_path_records(std::slice::from_ref(&record))
        .unwrap();
    let stored_path = "/volumes/cafe\u{0301}/music/Album/Track.flac";
    let track = Track::fresh_scan(
        TrackId(stored_path.to_string()),
        PathBuf::from(stored_path),
        TrackMetadata {
            title: Some("Track".to_string()),
            artist: Some("Artist".to_string()),
            album: Some("Album".to_string()),
            album_artist: Some("Artist".to_string()),
            ..TrackMetadata::default()
        },
        Some(Duration::from_secs(60)),
        Some(44_100),
        Some(2),
        None,
    );
    store.apply_scan_batch(&[track]).unwrap();
    assert!(
        !store
            .folder_has_audio(Path::new("/Volumes/Caf\u{00e9}/Music"))
            .unwrap(),
        "under the strict stored policy the case/Unicode-different stored path is not under the root"
    );

    let loaded = store.load_settings().unwrap();
    let mut paths = LibraryPaths::default();
    paths.hydrate(&loaded);
    let observed_policy = PathIdentityPolicy {
        case_insensitive: true,
        unicode_normalizing: true,
    };
    let candidate_root = Path::new("/Volumes/Caf\u{00e9}/NewMusic");
    let volume = |mount_path: &Path| {
        ObservedVolume::new(
            mount_path.to_path_buf(),
            VolumeKind::Local,
            VolumeIdentity::new(
                VolumeIdentitySource::LocalPath,
                mount_path.to_string_lossy().into_owned(),
            ),
            observed_policy,
        )
    };
    let snapshot = VolumeSnapshot {
        volumes: vec![volume(root), volume(candidate_root)],
    };
    let mut store_for_snapshot = store.clone();
    paths.apply_volume_snapshot(&snapshot, &mut store_for_snapshot);

    let record = &paths.records()[0];
    assert_eq!(
        record.path_policy, observed_policy,
        "the observed volume policy updates the record before availability"
    );
    assert_eq!(
        store.load_settings().unwrap().library_path_records[0].path_policy,
        observed_policy,
        "the updated policy is persisted through the Settings store"
    );
    assert_eq!(
        paths.readiness(root),
        LibraryStatus::Idle,
        "the updated policy settles the root available"
    );
    assert!(
        store
            .folder_has_audio(Path::new("/volumes/cafe\u{0301}/music"))
            .unwrap(),
        "saving the policy recomputed the case/Unicode-different track's path key"
    );
    assert_eq!(
        store
            .tracks_in_folder(Path::new("/volumes/cafe\u{0301}/music/album"))
            .unwrap()
            .len(),
        1,
        "a case/Unicode-different stored track is selected by the policy-key folder read"
    );

    let draft = riff_backend::app::library_paths::build_relocation_preview(
        &paths,
        &store,
        "lp-policy",
        candidate_root,
    )
    .expect("preview after the policy refresh");
    assert_eq!(
        draft.request.old_policy, observed_policy,
        "the relocation preview uses the updated observed policy as its old policy"
    );
    assert_eq!(draft.request.new_policy, observed_policy);
    assert_eq!(
        draft.preview.track_count, 1,
        "the policy-key relocation selection includes the case-different stored track"
    );
}

// --- Settings page through the real shell -----------------------------------

const STUDIO_ROOT: &str = "/mnt/studio";
const VACATION_ROOT: &str = "/mnt/vacation";
const VACATION_MOVED: &str = "/mnt/vacation-moved";
const BACKUP_ROOT: &str = "/mnt/backup";
const BACKUP_MOVED: &str = "/mnt/backup-2";
const CONFLICT_ROOT: &str = "/mnt/conflict";
const OLD_ROOT: &str = "/mnt/old-archive";

fn ui_record(
    id: &str,
    label: &str,
    root: &str,
    identity: &str,
    forgotten: bool,
    last_seen: Option<SystemTime>,
) -> LibraryPathRecord {
    let mut record = removable_record(id, label, Path::new(root), identity);
    record.forgotten = forgotten;
    record.last_seen = last_seen;
    record
}

fn ui_removable_volume(root: &str, identity: &str, label: &str) -> ObservedVolume {
    removable_volume(Path::new(root), identity, label)
}

/// The mock runtime behind the Settings Library UI tests: five seeded Library
/// Paths covering Available, Unavailable, RelocationPending, Conflict, and
/// Forgotten, with a shared Settings mock and Remove recorder the probe
/// controls read back.
#[component]
pub(crate) fn SettingsProbeApp() -> impl IntoElement {
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), Vec::new());

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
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
    observer.mount(ui_removable_volume(
        STUDIO_ROOT,
        "vol-studio",
        "Studio Drive",
    ));
    observer.mount(ui_removable_volume(
        BACKUP_MOVED,
        "vol-backup",
        "Backup Drive",
    ));
    observer.mount(ui_removable_volume(
        CONFLICT_ROOT,
        "vol-other",
        "Other Drive",
    ));
    let now = SystemTime::now();
    let records = vec![
        ui_record(
            "lp-studio",
            "Studio Drive",
            STUDIO_ROOT,
            "vol-studio",
            false,
            Some(now - Duration::from_secs(90)),
        ),
        ui_record(
            "lp-vacation",
            "Vacation Drive",
            VACATION_ROOT,
            "vol-vac",
            false,
            Some(now - Duration::from_secs(310)),
        ),
        ui_record(
            "lp-backup",
            "Backup Drive",
            BACKUP_ROOT,
            "vol-backup",
            false,
            None,
        ),
        ui_record(
            "lp-conflict",
            "Conflict Drive",
            CONFLICT_ROOT,
            "vol-conflict",
            false,
            None,
        ),
        ui_record(
            "lp-old",
            "Old Archive",
            OLD_ROOT,
            "vol-old",
            true,
            Some(now - Duration::from_secs(86_400)),
        ),
    ];
    let seeded = Settings {
        library_path_records: records,
        watch_states: HashMap::from([(PathBuf::from(VACATION_ROOT), WatchState::Enabled)]),
        ..Default::default()
    };
    {
        let mut lib = library.lock_or_recover();
        lib.library_paths.hydrate(&seeded);
        let snapshot = observer.snapshot();
        let mut snapshot_settings = MockSettingsStore::default();
        lib.library_paths
            .apply_volume_snapshot(&snapshot, &mut snapshot_settings);
    }

    let mutations = MockLibraryMutationStore::new();
    let views = SessionViews::new(
        Box::new(MockLibraryQueryStore {
            library_counts: LibraryCounts {
                tracks: 0,
                artists: 0,
                albums: 0,
                genres: 0,
            },
            ..MockLibraryQueryStore::default()
        }),
        Box::new(MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );
    let runtime = mock_runtime(MockRuntime {
        playback,
        library: Arc::clone(&library),
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        library_mutations: Box::new(mutations.clone()),
        relocations: Box::new(crate::mocks::MockRelocations::for_library(Arc::clone(
            &library,
        ))),
        session_views: views,
        volume_observer: observer.clone(),
        ..Default::default()
    });
    let model = stored(UiModel::new(runtime, None));
    install(model);

    let line = signal(String::new());
    let line_out = line;
    let read_library = Arc::clone(&library);
    let read_mutations = mutations.clone();
    let move_observer = Arc::clone(&observer);
    let move_library = Arc::clone(&library);
    let old_observer = Arc::clone(&observer);
    let old_library = Arc::clone(&library);

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(
            model,
            riff_gui::composition::surfaces(),
        ))
        .child(
            view()
                .flex_row()
                .gap(px(8.0))
                .child(
                    button()
                        .test_id("settings-probe-read")
                        .on_press(move || {
                            let library = read_library.lock_or_recover();
                            let records = library
                                .library_paths
                                .records()
                                .iter()
                                .map(|record| {
                                    format!(
                                        "{}:{}:{}:forgotten={}",
                                        record.id,
                                        record.kind.as_str(),
                                        record.last_mount_path.display(),
                                        record.forgotten
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(";");
                            let removed = read_mutations
                                .removals()
                                .iter()
                                .map(|path| path.display().to_string())
                                .collect::<Vec<_>>()
                                .join(",");
                            line_out.set(format!("kinds {records} removed {removed}"));
                        })
                        .child(text("read")),
                )
                .child(
                    button()
                        .test_id("settings-probe-move-vacation")
                        .on_press(move || {
                            move_observer.mount(ui_removable_volume(
                                VACATION_MOVED,
                                "vol-vac",
                                "Vacation Drive",
                            ));
                            let snapshot = move_observer.snapshot();
                            let mut snapshot_settings = MockSettingsStore::default();
                            move_library
                                .lock_or_recover()
                                .library_paths
                                .apply_volume_snapshot(&snapshot, &mut snapshot_settings);
                        })
                        .child(text("move vacation")),
                )
                .child(
                    button()
                        .test_id("settings-probe-mount-old")
                        .on_press(move || {
                            old_observer.mount(ui_removable_volume(
                                OLD_ROOT,
                                "vol-old",
                                "Old Archive",
                            ));
                            let snapshot = old_observer.snapshot();
                            let mut snapshot_settings = MockSettingsStore::default();
                            old_library
                                .lock_or_recover()
                                .library_paths
                                .apply_volume_snapshot(&snapshot, &mut snapshot_settings);
                        })
                        .child(text("mount old")),
                ),
        )
        .child(
            text(move || line.get())
                .test_id("settings-probe-line")
                .role_label(),
        )
}

fn settings_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<SettingsProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config.clock = nsh_core::time::Clock::manual(SystemTime::now());
    config
}

fn start_settings() -> Headless {
    let mut app = Headless::start(settings_desktop()).unwrap();
    app.wait_for("id:rail-tab-settings").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app
}

fn screen_text(app: &Headless) -> String {
    app.screen().texts().join("\n")
}

fn wait_until_count(app: &mut Headless, selector: &str, expected: usize) {
    let selector = selector.to_owned();
    let what = format!("{selector} count == {expected}");
    app.wait_until(&what, Duration::from_secs(5), move |screen| {
        screen.count(&selector).unwrap_or(0) == expected
    })
    .unwrap_or_else(|error| panic!("{error}"));
}

fn wait_until_selected(app: &mut Headless, selector: &str, expected: bool) {
    let selector = selector.to_owned();
    let what = format!("{selector} selected == {expected}");
    app.wait_until(&what, Duration::from_secs(5), move |screen| {
        screen.selected(&selector).unwrap_or(false) == expected
    })
    .unwrap_or_else(|error| panic!("{error}"));
}

fn probe_text(screen: &nsh_testing::Screen) -> String {
    screen
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("settings-probe-line"))
        .and_then(|node| node.text)
        .map_or_else(String::new, |text| text.text.text.clone())
}

fn read_probe(app: &mut Headless) -> String {
    app.press("id:settings-probe-read").unwrap();
    app.run_for(Duration::from_millis(40)).unwrap();
    probe_text(app.screen())
}

fn mount_vacation_moved(app: &mut Headless) {
    app.press("id:settings-probe-move-vacation").unwrap();
    app.run_for(Duration::from_millis(40)).unwrap();
}

fn mount_old_archive(app: &mut Headless) {
    app.press("id:settings-probe-mount-old").unwrap();
    app.run_for(Duration::from_millis(40)).unwrap();
}

/// Wait for the latest system folder dialog request and assert it is the
/// single-folder picker titled for Library Path `label`.
fn wait_locate_dialog(app: &mut Headless, label: &str) {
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
fn settings_rows_show_readiness_label_mount_last_seen_and_watch_for_each_state() {
    let mut app = start_settings();

    wait_screen_text(&mut app, "Studio Drive \u{b7} registered");
    wait_screen_text(&mut app, "Vacation Drive \u{b7} not connected");
    let moved = PathBuf::from(BACKUP_MOVED);
    wait_screen_text(
        &mut app,
        &format!(
            "Backup Drive \u{b7} connected at a different path ({})",
            moved.display()
        ),
    );
    let conflict_mount = PathBuf::from(CONFLICT_ROOT);
    wait_screen_text(
        &mut app,
        &format!(
            "Conflict Drive \u{b7} conflict: different volume at {} (Other Drive)",
            conflict_mount.display()
        ),
    );
    wait_screen_text(&mut app, "Old Archive \u{b7} Forgotten");
    wait_screen_text(&mut app, "last seen 5 minutes ago");

    let texts = screen_text(&app);
    for label in [
        "Studio Drive",
        "Vacation Drive",
        "Backup Drive",
        "Conflict Drive",
        "Old Archive",
    ] {
        assert!(texts.contains(label), "label {label:?} stays visible");
    }
    for mount_path in [
        STUDIO_ROOT,
        VACATION_ROOT,
        BACKUP_ROOT,
        CONFLICT_ROOT,
        OLD_ROOT,
    ] {
        let shown = PathBuf::from(mount_path).display().to_string();
        assert!(
            texts.contains(&shown),
            "last mount path {mount_path} stays visible"
        );
    }

    // The unavailable root keeps its standing Enabled watch choice visibly on.
    assert_eq!(
        app.screen()
            .accessibility_state("id:library-watch >> nth=1")
            .unwrap()
            .checked,
        Some(Checked::True),
        "the unavailable Vacation Drive keeps its watch switch on"
    );
    assert_eq!(
        app.screen()
            .accessibility_state("id:library-watch >> nth=0")
            .unwrap()
            .checked,
        Some(Checked::False),
        "the available Studio Drive keeps its disabled watch choice"
    );

    assert_eq!(app.screen().count("id:library-path").unwrap(), 4);
    assert_eq!(app.screen().count("id:library-forgotten-row").unwrap(), 1);
    assert_eq!(app.screen().count("id:library-kind-local").unwrap(), 4);
    assert_eq!(app.screen().count("id:library-kind-removable").unwrap(), 4);
    assert_eq!(app.screen().count("id:library-kind-network").unwrap(), 4);
    assert_eq!(app.screen().count("id:library-forget").unwrap(), 4);
    assert_eq!(app.screen().count("id:library-clear-analysis").unwrap(), 4);
    assert_eq!(app.screen().count("id:library-diagnostics").unwrap(), 5);
    assert_eq!(app.screen().count("id:library-remove").unwrap(), 5);
    assert_eq!(
        app.screen().count("id:library-locate").unwrap(),
        4,
        "Locate is offered for unavailable, conflict, relocation-pending, and forgotten rows only"
    );

    // Diagnostics on the unavailable removable row leads with the verdict,
    // then the Registered/Observed identity pair, with the path key and the
    // policy collapsed behind Technical details.
    app.press("id:library-diagnostics >> nth=1").unwrap();
    app.wait_for("id:library-diagnostics-block").unwrap();
    wait_screen_text(
        &mut app,
        "Not connected — the drive isn't mounted. Reconnect it, or use Locate if it moved.",
    );
    wait_screen_text(&mut app, "Windows volume ID · vol-vac");
    wait_screen_text(&mut app, "— no volume mounted");
    assert_eq!(
        text_of(&app, "id:library-diagnostics-registered"),
        "Windows volume ID · vol-vac"
    );
    assert_eq!(
        text_of(&app, "id:library-diagnostics-observed"),
        "— no volume mounted"
    );
    assert_eq!(
        app.screen()
            .count("id:library-diagnostics-path-key")
            .unwrap(),
        0,
        "technical details start collapsed"
    );
    assert_eq!(
        app.screen().count("id:library-diagnostics-locate").unwrap(),
        1,
        "the verdict offers Locate for an unavailable drive"
    );
    app.press("id:library-diagnostics-technical-toggle")
        .unwrap();
    wait_screen_text(&mut app, "path key: /mnt/vacation");
    wait_screen_text(&mut app, "policy: case-sensitive, byte-exact unicode");
    assert!(
        !screen_text(&app).contains("Suggested Path Type"),
        "the Diagnostics block no longer repeats the row's Path Type suggestion"
    );
    // The verdict's Locate action opens the same system folder picker as the
    // row's Locate; cancelling it leaves the row unchanged.
    app.on_open_dialog(Vec::new()).unwrap();
    app.press("id:library-diagnostics-locate").unwrap();
    wait_locate_dialog(&mut app, "Vacation Drive");
    wait_screen_text(&mut app, "Vacation Drive \u{b7} not connected");
    app.press("id:library-diagnostics-close").unwrap();
    app.wait_for_gone("id:library-diagnostics-block", Duration::from_secs(2))
        .unwrap();
}

#[test]
fn settings_path_type_override_persists_while_the_suggestion_stays_advisory() {
    let mut app = start_settings();
    wait_screen_text(&mut app, "Studio Drive \u{b7} registered");
    wait_screen_text(&mut app, "Suggested: Removable");
    assert!(
        app.screen()
            .selected("id:library-kind-removable >> nth=0")
            .unwrap(),
        "the seeded Studio row's chosen Path Type is Removable"
    );
    assert!(
        !app.screen()
            .selected("id:library-kind-local >> nth=0")
            .unwrap()
    );

    app.press("id:library-kind-local >> nth=0").unwrap();
    wait_until_selected(&mut app, "id:library-kind-local >> nth=0", true);
    wait_until_selected(&mut app, "id:library-kind-removable >> nth=0", false);
    let line = read_probe(&mut app);
    let studio_path = PathBuf::from(STUDIO_ROOT).display().to_string();
    assert!(
        line.contains(&format!("lp-studio:local:{studio_path}:forgotten=false")),
        "the chosen Path Type persists in the record: {line}"
    );
    wait_screen_text(&mut app, "Studio Drive \u{b7} registered");

    // Diagnostics reflects the Local identity source, the observed volume,
    // the verdict, and the computed path key.
    app.press("id:library-diagnostics >> nth=0").unwrap();
    app.wait_for("id:library-diagnostics-block").unwrap();
    wait_screen_text(&mut app, "Connected — identity confirmed.");
    wait_screen_text(&mut app, "Path only · none set");
    wait_screen_text(&mut app, "Windows volume ID · vol-studio");
    app.press("id:library-diagnostics-technical-toggle")
        .unwrap();
    wait_screen_text(&mut app, "path key: /mnt/studio");
    app.press("id:library-diagnostics-close").unwrap();
    app.wait_for_gone("id:library-diagnostics-block", Duration::from_secs(2))
        .unwrap();

    // Choosing Removable again persists the override while the suggestion
    // stays the same statement about the observation.
    app.press("id:library-kind-removable >> nth=0").unwrap();
    wait_until_selected(&mut app, "id:library-kind-removable >> nth=0", true);
    let line = read_probe(&mut app);
    assert!(
        line.contains(&format!(
            "lp-studio:removable:{studio_path}:forgotten=false"
        )),
        "the Removable choice persists in the record: {line}"
    );
}

#[test]
fn settings_forget_moves_the_row_to_forgotten_and_remove_still_retires_rows() {
    let mut app = start_settings();
    wait_screen_text(&mut app, "Vacation Drive \u{b7} not connected");
    assert_eq!(app.screen().count("id:library-path").unwrap(), 4);
    assert_eq!(app.screen().count("id:library-forgotten-row").unwrap(), 1);

    app.press("id:library-forget >> nth=1").unwrap();
    wait_screen_text(&mut app, "Vacation Drive \u{b7} Forgotten");
    wait_screen_text(&mut app, "Forgot Vacation Drive \u{b7} catalog rows kept");
    wait_until_count(&mut app, "id:library-forgotten-row", 2);
    wait_until_count(&mut app, "id:library-path", 3);
    let vacation_path = PathBuf::from(VACATION_ROOT).display().to_string();
    let line = read_probe(&mut app);
    assert!(
        line.contains(&format!(
            "lp-vacation:removable:{vacation_path}:forgotten=true"
        )),
        "the forgotten record stays persisted: {line}"
    );
    assert!(
        line.ends_with("removed "),
        "Forget never asks the store to remove rows: {line}"
    );

    // Remove on a forgotten row still retires the record and its store rows.
    app.press("id:library-remove >> nth=3").unwrap();
    wait_until_count(&mut app, "id:library-forgotten-row", 1);
    let line = read_probe(&mut app);
    assert!(
        !line.contains("lp-vacation"),
        "Remove deletes the forgotten record: {line}"
    );
    assert!(
        line.ends_with(&format!("removed {vacation_path}")),
        "Remove keeps the existing store deletion contract: {line}"
    );
}

/// The laid-out box of the one view `test_id` names, as `(left, top, right,
/// bottom)`; a missing or ambiguous id fails the test.
fn card_box(screen: &nsh_testing::Screen, test_id: &str) -> (f32, f32, f32, f32) {
    let id = screen.id(&format!("id:{test_id}")).unwrap();
    screen
        .layout_nodes()
        .into_iter()
        .find(|node| node.id == id)
        .map(|node| {
            let origin = node.bounds.origin;
            (
                origin.x.0,
                origin.y.0,
                origin.x.0 + node.bounds.size.width.0,
                origin.y.0 + node.bounds.size.height.0,
            )
        })
        .expect("the card lays out")
}

/// The relocation preview band sits directly under the Folders card — before
/// the Background load, Library data, and Duplicate detection cards — both on
/// first open and after a Forget adds a second row to the Forgotten
/// subsection.
#[test]
fn settings_relocation_preview_sits_right_after_the_folders_section() {
    let mut app = start_settings();
    wait_screen_text(&mut app, "Vacation Drive \u{b7} not connected");

    // The seeded Backup Drive is already relocation-pending, so Locate opens
    // its preview band under the Folders card, above every later card.
    app.press("id:library-locate >> nth=1").unwrap();
    app.wait_for("id:library-relocation-preview").unwrap();
    wait_screen_text(&mut app, "Old root: /mnt/backup");
    wait_screen_text(&mut app, "New root: /mnt/backup-2");
    let folders = card_box(app.screen(), "settings-library-folders");
    let band = card_box(app.screen(), "library-relocation-preview");
    assert!(
        band.1 >= folders.3,
        "the relocation preview band starts under the Folders card's bottom edge"
    );
    for above in [
        "settings-load-profile",
        "settings-library-data",
        "settings-library-duplicates",
    ] {
        let card = card_box(app.screen(), above);
        assert!(
            band.3 <= card.1,
            "the relocation preview band ends above the {above} card's top edge"
        );
    }

    // Forgetting the unavailable row moves it to the Forgotten subsection;
    // reopening the preview from the still-pending Backup row keeps the band
    // under the Folders card.
    app.press("id:library-relocation-cancel").unwrap();
    app.wait_for_gone("id:library-relocation-preview", Duration::from_secs(2))
        .unwrap();
    app.press("id:library-forget >> nth=1").unwrap();
    wait_screen_text(&mut app, "Vacation Drive \u{b7} Forgotten");
    wait_until_count(&mut app, "id:library-forgotten-row", 2);
    app.press("id:library-locate >> nth=0").unwrap();
    app.wait_for("id:library-relocation-preview").unwrap();
    wait_screen_text(&mut app, "Old root: /mnt/backup");
    let folders = card_box(app.screen(), "settings-library-folders");
    let band = card_box(app.screen(), "library-relocation-preview");
    assert!(
        band.1 >= folders.3,
        "after a Forget the relocation preview still starts under the Folders card"
    );
}

#[test]
fn settings_locate_pins_relocation_pending_and_reenables_a_forgotten_record() {
    let mut app = start_settings();
    wait_screen_text(&mut app, "Vacation Drive \u{b7} not connected");
    assert_eq!(app.screen().count("id:library-locate").unwrap(), 4);

    // While Vacation Drive is unavailable, Locate opens the system folder
    // picker titled for the row; cancelling it rewrites nothing.
    app.on_open_dialog(Vec::new()).unwrap();
    app.press("id:library-locate >> nth=0").unwrap();
    wait_locate_dialog(&mut app, "Vacation Drive");
    wait_screen_text(&mut app, "Vacation Drive \u{b7} not connected");
    let line = read_probe(&mut app);
    assert!(
        line.contains(&format!(
            "lp-vacation:removable:{}:forgotten=false",
            PathBuf::from(VACATION_ROOT).display()
        )),
        "cancelling Locate never rewrites the stored mount path: {line}"
    );

    // A folder on a volume with a different identity reports the mismatch and
    // leaves the row unchanged.
    app.on_open_dialog(vec![PathBuf::from(STUDIO_ROOT)])
        .unwrap();
    app.press("id:library-locate >> nth=0").unwrap();
    wait_locate_dialog(&mut app, "Vacation Drive");
    wait_screen_text(
        &mut app,
        &format!(
            "{} does not match Vacation Drive's volume identity",
            PathBuf::from(STUDIO_ROOT).display()
        ),
    );
    wait_screen_text(&mut app, "Vacation Drive \u{b7} not connected");

    // The volume appears at a different mount: the row becomes
    // RelocationPending and Locate opens the relocation preview directly.
    mount_vacation_moved(&mut app);
    let moved = PathBuf::from(VACATION_MOVED);
    wait_screen_text(
        &mut app,
        &format!(
            "Vacation Drive \u{b7} connected at a different path ({})",
            moved.display()
        ),
    );
    app.press("id:library-locate >> nth=0").unwrap();
    app.wait_for("id:library-relocation-preview").unwrap();
    wait_screen_text(
        &mut app,
        &format!("Old root: {}", PathBuf::from(VACATION_ROOT).display()),
    );
    wait_screen_text(&mut app, &format!("New root: {}", moved.display()));
    wait_screen_text(&mut app, "Volume identity: vol-vac");
    wait_screen_text(&mut app, "Tracks: 0");
    app.press("id:library-relocation-cancel").unwrap();
    app.wait_for_gone("id:library-relocation-preview", Duration::from_secs(2))
        .unwrap();
    let vacation_path = PathBuf::from(VACATION_ROOT).display().to_string();
    let line = read_probe(&mut app);
    assert!(
        line.contains(&format!(
            "lp-vacation:removable:{vacation_path}:forgotten=false"
        )),
        "Locate and cancel never rewrite the stored mount path: {line}"
    );
    wait_screen_text(
        &mut app,
        &format!(
            "Vacation Drive \u{b7} connected at a different path ({})",
            moved.display()
        ),
    );

    // Diagnostics on the relocation-pending row leads with the verdict and
    // opens the existing relocation preview directly.
    app.press("id:library-diagnostics >> nth=1").unwrap();
    app.wait_for("id:library-diagnostics-block").unwrap();
    wait_screen_text(
        &mut app,
        &format!(
            "This volume is mounted at {}. Open the relocation preview to confirm the move.",
            moved.display()
        ),
    );
    app.press("id:library-diagnostics-open-relocation").unwrap();
    app.wait_for("id:library-relocation-preview").unwrap();
    wait_screen_text(
        &mut app,
        &format!("Old root: {}", PathBuf::from(VACATION_ROOT).display()),
    );
    app.press("id:library-relocation-cancel").unwrap();
    app.wait_for_gone("id:library-relocation-preview", Duration::from_secs(2))
        .unwrap();

    // A forgotten record can be located and re-enabled at the folder the
    // system folder picker returns.
    mount_old_archive(&mut app);
    app.on_open_dialog(vec![PathBuf::from(OLD_ROOT)]).unwrap();
    app.press("id:library-locate >> nth=3").unwrap();
    wait_locate_dialog(&mut app, "Old Archive");
    let old_path = PathBuf::from(OLD_ROOT).display().to_string();
    wait_screen_text(&mut app, &format!("Re-enabled Old Archive at {old_path}"));
    wait_screen_text(&mut app, "Old Archive \u{b7} registered");
    wait_until_count(&mut app, "id:library-forgotten-row", 0);
    wait_until_count(&mut app, "id:library-path", 5);
    let line = read_probe(&mut app);
    assert!(
        line.contains(&format!("lp-old:removable:{old_path}:forgotten=false")),
        "Locate re-enables the forgotten record at the chosen root: {line}"
    );
}

// --- Network identity and collection marker controls ------------------------

fn identity_marker_mount() -> PathBuf {
    std::env::temp_dir().join("riff-marker-ui-probe")
}

#[component]
pub(crate) fn IdentityProbeApp() -> impl IntoElement {
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), Vec::new());

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let library = Arc::new(Mutex::new(LibrarySession::default()));
    let settings_store = MockSettingsStore::default();
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );

    let marker_mount = identity_marker_mount();
    let _ = std::fs::remove_dir_all(&marker_mount);
    std::fs::create_dir_all(&marker_mount).unwrap();
    let observer = Arc::new(FakeVolumeObserver::default());
    observer.mount(network_volume(Path::new("/mnt/nas"), "//server/music"));
    observer.mount(removable_volume(&marker_mount, "vol-marker", "Backup"));
    let records = vec![
        base_record(
            "lp-net",
            "Studio NAS",
            LibraryPathKind::Network,
            Path::new("/mnt/nas"),
            VolumeIdentitySource::NetworkIdentity,
            None,
        ),
        base_record(
            "lp-rem",
            "Backup",
            LibraryPathKind::Removable,
            &marker_mount,
            VolumeIdentitySource::StableVolumeId,
            Some("vol-marker"),
        ),
    ];
    let seeded = settings(records, &[]);
    {
        let mut lib = library.lock_or_recover();
        lib.library_paths.hydrate(&seeded);
        let snapshot = observer.snapshot();
        let mut snapshot_settings = MockSettingsStore::default();
        lib.library_paths
            .apply_volume_snapshot(&snapshot, &mut snapshot_settings);
    }

    let views = SessionViews::new(
        Box::new(MockLibraryQueryStore::default()),
        Box::new(MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );
    let runtime = mock_runtime(MockRuntime {
        playback,
        library: Arc::clone(&library),
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        relocations: Box::new(crate::mocks::MockRelocations::for_library(Arc::clone(
            &library,
        ))),
        session_views: views,
        volume_observer: observer,
        ..Default::default()
    });
    let model = stored(UiModel::new(runtime, None));
    install(model);

    let line = signal(String::new());
    let line_out = line;
    let read_library = Arc::clone(&library);
    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(
            model,
            riff_gui::composition::surfaces(),
        ))
        .child(
            button()
                .test_id("identity-probe-read")
                .on_press(move || {
                    let library = read_library.lock_or_recover();
                    let records = library
                        .library_paths
                        .records()
                        .iter()
                        .map(|record| {
                            format!(
                                "{}:{}:{}:{}:marker={}",
                                record.id,
                                record.kind.as_str(),
                                record.identity_source.as_str(),
                                record.identity_value.as_deref().unwrap_or("none"),
                                record.marker_opt_in
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(";");
                    line_out.set(records);
                })
                .child(text("read")),
        )
        .child(
            text(move || line.get())
                .test_id("identity-probe-line")
                .role_label(),
        )
}

fn identity_probe_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<IdentityProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config.clock = nsh_core::time::Clock::manual(SystemTime::now());
    config
}

fn read_identity_probe(app: &mut Headless) -> String {
    app.press("id:identity-probe-read").unwrap();
    app.run_for(Duration::from_millis(40)).unwrap();
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("identity-probe-line"))
        .and_then(|node| node.text)
        .map_or_else(String::new, |text| text.text.text.clone())
}

#[test]
fn settings_network_identity_can_be_saved_and_cleared_from_diagnostics() {
    let mut app = Headless::start(identity_probe_desktop()).unwrap();
    app.wait_for("id:rail-tab-settings").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for("id:library-path").unwrap();
    assert_eq!(app.screen().count("id:library-path").unwrap(), 2);

    // Network row: the Diagnostics block offers the identity input and the
    // Save/Clear actions, and no collection-marker toggle.
    app.press("id:library-diagnostics >> nth=0").unwrap();
    app.wait_for("id:library-diagnostics-block").unwrap();
    app.wait_for("id:library-network-identity-input").unwrap();
    assert_eq!(app.screen().count("id:library-marker-toggle").unwrap(), 0);
    assert_eq!(app.screen().count("id:library-marker-disabled").unwrap(), 1);
    app.type_text("id:library-network-identity-input", "//server/music")
        .unwrap();
    app.press("id:library-network-identity-save").unwrap();
    wait_screen_text(&mut app, "Saved network identity");
    let line = read_identity_probe(&mut app);
    assert!(
        line.contains("lp-net:network:network://server/music:marker=false"),
        "the configured network identity persists: {line}"
    );

    app.press("id:library-network-identity-clear").unwrap();
    wait_screen_text(&mut app, "Cleared network identity");
    let line = read_identity_probe(&mut app);
    assert!(
        line.contains("lp-net:network:network:none:marker=false"),
        "clearing returns the Network row to path-only: {line}"
    );

    // Removable row: the opt-in toggle writes the marker only when pressed.
    let marker_file = identity_marker_mount().join(".riff-library");
    assert!(
        !marker_file.exists(),
        "the marker file is absent until the user opts in"
    );
    app.press("id:library-diagnostics >> nth=1").unwrap();
    app.wait_for("id:library-marker-toggle").unwrap();
    assert!(!marker_file.exists());
    app.press("id:library-marker-toggle").unwrap();
    wait_screen_text(&mut app, "Collection marker enabled");
    let line = read_identity_probe(&mut app);
    assert!(
        line.contains("lp-rem:removable:marker:vol-marker:marker=true"),
        "the opt-in persists the marker source with the stable id check: {line}"
    );
    assert_eq!(
        std::fs::read_to_string(&marker_file).unwrap().trim(),
        "lp-rem"
    );
}

// --- Scan cancellation controls --------------------------------------------

const SCAN_A: &str = "/mnt/scan-a";
const SCAN_B: &str = "/mnt/scan-b";
const SCAN_OFF: &str = "/mnt/scan-off";

fn scan_probe_button(
    id: &'static str,
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button().test_id(id).on_press(on_press).child(text(label))
}

/// The mock runtime behind the Settings Library scan controls: two available
/// roots and one unavailable root, a recording `MockScans`, and probe
/// controls that model a scan starting, reporting progress, and reading the
/// mock's recordings back.
#[component]
pub(crate) fn ScanCancelProbeApp() -> impl IntoElement {
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), Vec::new());

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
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
    observer.mount(ui_removable_volume(SCAN_A, "vol-scan-a", "Scan Drive A"));
    observer.mount(ui_removable_volume(SCAN_B, "vol-scan-b", "Scan Drive B"));
    let now = SystemTime::now();
    let records = vec![
        ui_record(
            "lp-scan-a",
            "Scan Drive A",
            SCAN_A,
            "vol-scan-a",
            false,
            Some(now),
        ),
        ui_record(
            "lp-scan-b",
            "Scan Drive B",
            SCAN_B,
            "vol-scan-b",
            false,
            Some(now),
        ),
        ui_record(
            "lp-scan-off",
            "Scan Drive Off",
            SCAN_OFF,
            "vol-scan-off",
            false,
            Some(now),
        ),
    ];
    let seeded = Settings {
        library_path_records: records,
        ..Default::default()
    };
    {
        let mut lib = library.lock_or_recover();
        lib.library_paths.hydrate(&seeded);
        let snapshot = observer.snapshot();
        let mut snapshot_settings = MockSettingsStore::default();
        lib.library_paths
            .apply_volume_snapshot(&snapshot, &mut snapshot_settings);
    }

    let scans = MockScans::default();
    let start_a = scans.clone();
    let start_b = scans.clone();
    let progress_a = scans.clone();
    let progress_b = scans.clone();
    let read_scans = scans.clone();
    let mutations = MockLibraryMutationStore::new();
    let views = SessionViews::new(
        Box::new(MockLibraryQueryStore {
            library_counts: LibraryCounts {
                tracks: 0,
                artists: 0,
                albums: 0,
                genres: 0,
            },
            ..MockLibraryQueryStore::default()
        }),
        Box::new(MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );
    let runtime = mock_runtime(MockRuntime {
        playback,
        library: Arc::clone(&library),
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        library_mutations: Box::new(mutations),
        relocations: Box::new(crate::mocks::MockRelocations::for_library(Arc::clone(
            &library,
        ))),
        session_views: views,
        volume_observer: observer,
        scans: Box::new(scans),
        ..Default::default()
    });
    let model = stored(UiModel::new(runtime, None));
    install(model);

    let line = signal(String::new());
    let line_out = line;
    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(model, riff_gui::composition::surfaces()))
        .child(
            view()
                .flex_row()
                .gap(px(8.0))
                .child(scan_probe_button(
                    "scan-probe-start-a",
                    "start A",
                    move || {
                        start_a.set_scanning(SCAN_A, true);
                    },
                ))
                .child(scan_probe_button(
                    "scan-probe-start-b",
                    "start B",
                    move || {
                        start_b.set_scanning(SCAN_B, true);
                    },
                ))
                .child(scan_probe_button(
                    "scan-probe-progress-a",
                    "progress A",
                    move || {
                        progress_a.queue(ScanOutcome::Progress {
                            path: PathBuf::from(SCAN_A),
                            files_found: 12,
                        });
                    },
                ))
                .child(scan_probe_button(
                    "scan-probe-progress-b",
                    "progress B",
                    move || {
                        progress_b.queue(ScanOutcome::Progress {
                            path: PathBuf::from(SCAN_B),
                            files_found: 5,
                        });
                    },
                ))
                .child(scan_probe_button("scan-probe-read", "read", move || {
                    let scanning = read_scans
                        .scanning_paths()
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect::<Vec<_>>()
                        .join(",");
                    let cancelled = read_scans
                        .cancelled_root_paths()
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect::<Vec<_>>()
                        .join(",");
                    let requested = read_scans
                        .requested_paths()
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect::<Vec<_>>()
                        .join(",");
                    line_out.set(format!(
                        "cancel_all={} scanning=[{scanning}] cancelled=[{cancelled}] requested=[{requested}]",
                        read_scans.cancel_all_count()
                    ));
                })),
        )
        .child(
            text(move || line.get())
                .test_id("scan-probe-readout")
                .role_label(),
        )
}

fn scan_probe_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<ScanCancelProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config.clock = nsh_core::time::Clock::manual(SystemTime::now());
    config
}

fn start_scan_cancel_probe() -> Headless {
    let mut app = Headless::start(scan_probe_desktop()).unwrap();
    app.wait_for("id:rail-tab-settings").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for("id:library-path").unwrap();
    app
}

fn read_scan_probe(app: &mut Headless) -> String {
    app.press("id:scan-probe-read").unwrap();
    app.run_for(Duration::from_millis(40)).unwrap();
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("scan-probe-readout"))
        .and_then(|node| node.text)
        .map_or_else(String::new, |text| text.text.text.clone())
}

#[test]
fn cancel_scans_control_appears_only_while_a_root_is_scanning_and_cancels_every_root() {
    let mut app = start_scan_cancel_probe();
    assert_eq!(app.screen().count("id:library-cancel-scans").unwrap(), 0);
    assert_eq!(app.screen().count("id:library-cancel-scan").unwrap(), 0);

    app.press("id:scan-probe-start-a").unwrap();
    app.wait_for("id:library-cancel-scans").unwrap();
    wait_until_count(&mut app, "id:library-cancel-scan", 1);

    app.press("id:scan-probe-start-b").unwrap();
    wait_until_count(&mut app, "id:library-cancel-scan", 2);

    app.press("id:library-cancel-scans").unwrap();
    app.wait_for_gone("id:library-cancel-scans", Duration::from_secs(2))
        .unwrap();
    wait_until_count(&mut app, "id:library-cancel-scan", 0);

    let line = read_scan_probe(&mut app);
    assert!(line.contains("cancel_all=1"), "{line}");
    assert!(line.contains("scanning=[]"), "{line}");
    assert!(
        line.contains("cancelled=[]"),
        "cancel-all does not call per-root cancel: {line}"
    );
}

#[test]
fn each_scanning_row_shows_a_cancel_that_cancels_only_that_root() {
    let mut app = start_scan_cancel_probe();
    app.press("id:scan-probe-start-a").unwrap();
    app.press("id:scan-probe-start-b").unwrap();
    wait_until_count(&mut app, "id:library-cancel-scan", 2);

    app.press("id:library-cancel-scan >> nth=0").unwrap();
    wait_until_count(&mut app, "id:library-cancel-scan", 1);
    let line = read_scan_probe(&mut app);
    assert!(line.contains("cancel_all=0"), "{line}");
    assert!(line.contains("cancelled=[/mnt/scan-a]"), "{line}");
    assert!(line.contains("scanning=[/mnt/scan-b]"), "{line}");
    app.wait_for("id:library-cancel-scans").unwrap();

    app.press("id:library-cancel-scan >> nth=0").unwrap();
    app.wait_for_gone("id:library-cancel-scans", Duration::from_secs(2))
        .unwrap();
    wait_until_count(&mut app, "id:library-cancel-scan", 0);
    let line = read_scan_probe(&mut app);
    assert!(
        line.contains("cancelled=[/mnt/scan-a,/mnt/scan-b]"),
        "{line}"
    );
    assert!(line.contains("scanning=[]"), "{line}");
}

#[test]
fn a_cancelled_root_returns_to_idle_readiness_without_a_complete_outcome() {
    let mut app = start_scan_cancel_probe();
    app.press("id:scan-probe-start-a").unwrap();
    app.press("id:scan-probe-start-b").unwrap();
    app.press("id:scan-probe-progress-a").unwrap();
    app.press("id:scan-probe-progress-b").unwrap();
    wait_screen_text(&mut app, "Scan Drive A \u{b7} scanning (12)");
    wait_screen_text(&mut app, "Scan Drive B \u{b7} scanning (5)");

    app.press("id:library-cancel-scan >> nth=0").unwrap();
    wait_screen_text(&mut app, "Scan Drive A \u{b7} registered");
    wait_screen_text(&mut app, "Scan Drive B \u{b7} scanning (5)");
    let texts = screen_text(&app);
    assert!(
        !texts.contains("Scan Drive A \u{b7} scanning"),
        "the cancelled root leaves the scanning state: {texts}"
    );
    assert_eq!(
        app.screen().count("id:toast-card").unwrap(),
        0,
        "a cancelled root publishes no Complete outcome and raises no toast"
    );
    let line = read_scan_probe(&mut app);
    assert!(line.contains("cancelled=[/mnt/scan-a]"), "{line}");
    assert!(line.contains("scanning=[/mnt/scan-b]"), "{line}");
}

#[test]
fn rescan_all_requests_every_available_root() {
    let mut app = start_scan_cancel_probe();
    app.press("id:library-rescan-all").unwrap();
    let line = read_scan_probe(&mut app);
    assert!(
        line.contains("requested=[/mnt/scan-a,/mnt/scan-b]"),
        "Rescan all still requests every available root: {line}"
    );
}

#[test]
fn set_kind_removable_works_for_a_root_below_the_volume_mount() {
    let volume_mount = mount("studio");
    let root = volume_mount.join("Music");
    let record = local_record("lp-studio", "Studio Drive", &root);
    let mut paths = LibraryPaths::default();
    paths.hydrate(&settings(vec![record], &[]));
    let observer = FakeVolumeObserver::default();
    observer.mount(removable_volume(
        &volume_mount,
        "vol-studio",
        "Studio Drive",
    ));
    apply_observer(&mut paths, &observer);

    let mut saved = MockSettingsStore::default();
    paths.set_kind(&root, LibraryPathKind::Removable, &mut saved);

    let record = &paths.records()[0];
    assert_eq!(record.kind, LibraryPathKind::Removable);
    assert_eq!(
        record.identity_source,
        VolumeIdentitySource::StableVolumeId,
        "the volume mounted at the drive root supplies the removable identity"
    );
    assert_eq!(record.identity_value.as_deref(), Some("vol-studio"));
    assert_eq!(
        paths.availability(&root),
        Some(Availability::Available {
            mount_path: volume_mount.clone()
        }),
        "a Removable root below the mount is available through the volume's identity"
    );
}

#[test]
fn usb_drive_reported_as_fixed_can_be_made_removable() {
    let volume_mount = PathBuf::from(r"E:\");
    let root = PathBuf::from(r"E:\Music");
    let record = local_record("lp-usb", "USB Drive", &root);
    let mut paths = LibraryPaths::default();
    paths.hydrate(&settings(vec![record], &[]));
    let observer = FakeVolumeObserver::default();
    // What the Windows adapter reports for a fixed-classified USB drive: the
    // GUID the OS gave it, on a volume the OS calls Local.
    let usb = riff_infra::filesystem::volumes::windows::convert_windows_volume(
        &riff_infra::filesystem::volumes::windows::NativeWindowsVolume {
            mount_path: volume_mount.clone(),
            drive_type: riff_infra::filesystem::volumes::windows::WindowsDriveType::Fixed,
            volume_guid_path: Some(r"\\?\Volume{11111111-2222-3333-4444-555555555555}\".to_owned()),
            label: Some("USB Drive".to_owned()),
            read_only: false,
            file_system: Some("exFAT".to_owned()),
            device_target: None,
        },
    );
    assert_eq!(usb.kind, VolumeKind::Local);
    observer.mount(usb);
    apply_observer(&mut paths, &observer);

    let mut saved = MockSettingsStore::default();
    paths.set_kind(&root, LibraryPathKind::Removable, &mut saved);

    let record = &paths.records()[0];
    assert_eq!(record.kind, LibraryPathKind::Removable);
    assert_eq!(
        paths.availability(&root),
        Some(Availability::Available {
            mount_path: volume_mount.clone()
        }),
        "switching a fixed-reported USB drive to Removable must not make it unavailable"
    );
}

// --- End-to-end: a normalized store on the real Diagnostics screen ----------

/// The props of the real-store Diagnostics probe: the Application Store file
/// the test seeded and upgraded.
#[derive(Clone, PartialEq, nsh_core::element::Props)]
pub(crate) struct NormalizedStoreProbeProps {
    /// The Application Store path the probe opens.
    pub store_path: String,
}

/// The headless app behind the end-to-end Diagnostics test: the real
/// Application Store is the runtime's Settings store and the source of the
/// Library Path records the Settings Library page lists, so the pump projects
/// the real hydrated records and the real screen paints them.
#[component]
pub(crate) fn NormalizedStoreProbeApp(props: NormalizedStoreProbeProps) -> impl IntoElement {
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), Vec::new());

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let library = Arc::new(Mutex::new(LibrarySession::default()));
    let (changes_tx, _changes_rx) = unbounded::<StoreChanged>();
    let mut store = SqliteStore::open_and_migrate(Path::new(&props.store_path), changes_tx)
        .expect("the upgraded store opens");
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &store,
        &ChannelTransport::new(unbounded().0),
    );
    // No volume is mounted: the removable record with its stable identity is
    // Unavailable, so Diagnostics leads with the reconnect verdict.
    {
        let mut lib = library.lock_or_recover();
        lib.library_paths
            .apply_volume_snapshot(&VolumeSnapshot::default(), &mut store);
    }

    let views = SessionViews::new(
        Box::new(MockLibraryQueryStore {
            library_counts: LibraryCounts {
                tracks: 0,
                artists: 0,
                albums: 0,
                genres: 0,
            },
            ..MockLibraryQueryStore::default()
        }),
        Box::new(MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );
    let runtime = mock_runtime(MockRuntime {
        playback,
        library: Arc::clone(&library),
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(store),
        relocations: Box::new(crate::mocks::MockRelocations::for_library(Arc::clone(
            &library,
        ))),
        session_views: views,
        ..Default::default()
    });
    let model = stored(UiModel::new(runtime, None));
    install(model);

    view().flex_1().flex_col().child(riff_gui_shell::install(
        model,
        riff_gui::composition::surfaces(),
    ))
}

fn normalized_store_desktop(store_path: PathBuf) -> EngineConfig {
    let mut config = EngineConfig::new(
        nsh_testing::windowed_root_with::<NormalizedStoreProbeApp>(move || {
            NormalizedStoreProbeProps {
                store_path: store_path.to_string_lossy().into_owned(),
            }
        })
        .translations(riff_gui_model::i18n::translations()),
    );
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config.clock = nsh_core::time::Clock::manual(SystemTime::now());
    config
}

/// One Track's stored `path_key`, read through the store's own connection.
fn stored_track_path_key(store: &SqliteStore, path: &str) -> String {
    store
        .with_connection(|conn| {
            conn.query_row(
                "SELECT path_key FROM tracks WHERE path = ?1",
                [path],
                |row| row.get::<_, String>(0),
            )
        })
        .expect("reading the stored path_key works")
}

/// Every stored Track path, sorted.
fn stored_track_paths(store: &SqliteStore) -> Vec<String> {
    store
        .with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT path FROM tracks ORDER BY path")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect()
        })
        .expect("reading the stored Track paths works")
}

/// Whether the one-time verbatim normalization marker is still pending.
fn verbatim_normalization_pending(store: &SqliteStore) -> bool {
    store
        .with_connection(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM store_metadata \
                 WHERE key = 'verbatim_path_normalization_pending'",
                [],
                |row| row.get::<_, i64>(0),
            )
        })
        .expect("reading the normalization marker works")
        != 0
}

/// The top edge of the laid-out node `test_id` names.
fn node_top(screen: &nsh_testing::Screen, test_id: &str) -> f32 {
    let id = screen
        .id(&format!("id:{test_id}"))
        .unwrap_or_else(|error| panic!("{test_id} is on the screen: {error}"));
    screen
        .layout_nodes()
        .into_iter()
        .find(|node| node.id == id)
        .map_or_else(
            || panic!("{test_id} lays out"),
            |node| node.bounds.origin.y.0,
        )
}

/// The plan's end-to-end Verification: a store written before the
/// verbatim-path normalization (a Windows `\\?\C:\Music` record and Track)
/// upgrades on open, and the real Settings → Library Diagnostics screen shows
/// the record's plain `path key: c:/music` (never `/?/`) under the verdict-first
/// layout; the Track's own key `c:/music/a.flac` is asserted at the store.
#[test]
fn normalized_store_diagnostics_show_the_plain_path_key_and_verdict_layout() {
    const PREFIXED_ROOT: &str = r"\\?\C:\Music";
    const PREFIXED_TRACK: &str = r"\\?\C:\Music\a.flac";
    const PLAIN_ROOT: &str = r"C:\Music";
    const PLAIN_TRACK: &str = r"C:\Music\a.flac";

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("riff.sqlite3");
    let (changes_tx, _changes_rx) = unbounded::<StoreChanged>();
    let mut store = SqliteStore::open_and_migrate(&db_path, changes_tx).unwrap();

    // The pre-fix store: the record and Track carry the verbatim spelling the
    // old build stored, under a case-insensitive volume policy.
    let mut record = removable_record("lp-music", "Music", Path::new(PREFIXED_ROOT), "4A2F-11C0");
    record.path_policy = PathIdentityPolicy {
        case_insensitive: true,
        unicode_normalizing: false,
    };
    store
        .save_library_path_records(std::slice::from_ref(&record))
        .unwrap();
    let track = Track::fresh_scan(
        TrackId(PREFIXED_TRACK.to_string()),
        PathBuf::from(PREFIXED_TRACK),
        TrackMetadata {
            title: Some("Track".to_string()),
            artist: Some("Artist".to_string()),
            album: Some("Album".to_string()),
            album_artist: Some("Artist".to_string()),
            ..TrackMetadata::default()
        },
        Some(Duration::from_secs(60)),
        Some(44_100),
        Some(2),
        None,
    );
    store.apply_scan_batch(&[track]).unwrap();
    assert_eq!(
        stored_track_path_key(&store, PREFIXED_TRACK),
        "/?/c:/music/a.flac",
        "the fixture must carry the pre-fix verbatim key"
    );

    // The upgrade: the store is at schema 36 with the verbatim rows in place;
    // dropping the migration row makes the next open run migration 036 again,
    // whose pending marker the open pass then normalizes.
    store
        .with_connection(|conn| {
            conn.execute("DELETE FROM schema_migrations WHERE version = 36", [])
        })
        .expect("dropping migration 36's row works");
    drop(store);
    let (changes_tx, _changes_rx) = unbounded::<StoreChanged>();
    let reopened = SqliteStore::open_and_migrate(&db_path, changes_tx).unwrap();
    assert_eq!(
        reopened.load_settings().unwrap().library_path_records[0].last_mount_path,
        PathBuf::from(PLAIN_ROOT),
        "the record path is rewritten to the plain spelling"
    );
    assert_eq!(
        stored_track_paths(&reopened),
        vec![PLAIN_TRACK.to_string()],
        "the Track path is rewritten to the plain spelling"
    );
    assert_eq!(
        stored_track_path_key(&reopened, PLAIN_TRACK),
        "c:/music/a.flac",
        "the converted path keys as plain `c:/music/a.flac`, not `/?/c:/music/a.flac`"
    );
    assert!(
        !verbatim_normalization_pending(&reopened),
        "the pass cleared its pending marker"
    );
    drop(reopened);

    // The real screen over the upgraded store.
    let mut app = Headless::start(normalized_store_desktop(db_path.clone())).unwrap();
    app.wait_for("id:rail-tab-settings").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for("id:library-path").unwrap();
    app.press("id:library-diagnostics >> nth=0").unwrap();
    app.wait_for("id:library-diagnostics-block").unwrap();

    // Verdict first, then the Registered/Observed identity pair, then the
    // collapsed technical details.
    wait_screen_text(
        &mut app,
        "Not connected — the drive isn't mounted. Reconnect it, or use Locate if it moved.",
    );
    assert_eq!(
        text_of(&app, "id:library-diagnostics-verdict"),
        "Not connected — the drive isn't mounted. Reconnect it, or use Locate if it moved."
    );
    assert_eq!(
        text_of(&app, "id:library-diagnostics-registered"),
        "Windows volume ID · 4A2F-11C0"
    );
    assert_eq!(
        text_of(&app, "id:library-diagnostics-observed"),
        "— no volume mounted"
    );
    let verdict_top = node_top(app.screen(), "library-diagnostics-verdict");
    let registered_top = node_top(app.screen(), "library-diagnostics-registered");
    let observed_top = node_top(app.screen(), "library-diagnostics-observed");
    let technical_top = node_top(app.screen(), "library-diagnostics-technical-toggle");
    assert!(
        verdict_top < registered_top
            && registered_top < observed_top
            && observed_top < technical_top,
        "the verdict sits above the identity facts, which sit above the technical details"
    );
    assert_eq!(
        app.screen()
            .count("id:library-diagnostics-path-key")
            .unwrap(),
        0,
        "technical details start collapsed"
    );
    app.press("id:library-diagnostics-technical-toggle")
        .unwrap();
    // Diagnostics shows the record's own path key: `c:/music` for the
    // `C:\Music` Library Path root (the plan's "Diagnostics showing `c:/music`
    // (no `/?/`)"), while the Track's stored key is `c:/music/a.flac`.
    wait_screen_text(&mut app, "path key: c:/music");
    assert_eq!(
        text_of(&app, "id:library-diagnostics-path-key"),
        "path key: c:/music"
    );
    assert_eq!(
        text_of(&app, "id:library-diagnostics-path-policy"),
        "policy: case-insensitive, byte-exact unicode"
    );
    assert!(
        !screen_text(&app).contains("/?/"),
        "the verbatim marker never reaches the screen: {}",
        screen_text(&app)
    );
}
