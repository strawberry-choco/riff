//! Contract tests for the volume observation port and its fake snapshot.
//!
//! These cover the domain volume shape, the identity-source distinction
//! between removable and path-only identities, and the neutral change events
//! the fake reports for lifecycle tests.

use std::path::{Path, PathBuf};

use riff_library::domain::PathIdentityPolicy;
use riff_library::domain::volume::{
    LibraryPathKind, ObservedVolume, VolumeChangeEvent, VolumeIdentity, VolumeIdentitySource,
    VolumeKind, VolumeSnapshot,
};
use riff_library::infra::ports::VolumeObserver;
use riff_library::test_support::FakeVolumeObserver;

fn policy(case_insensitive: bool, unicode_normalizing: bool) -> PathIdentityPolicy {
    PathIdentityPolicy {
        case_insensitive,
        unicode_normalizing,
    }
}

fn removable(mount: &str, id: &str) -> ObservedVolume {
    ObservedVolume::new(
        PathBuf::from(mount),
        VolumeKind::Removable,
        VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, id),
        policy(true, true),
    )
}

#[test]
fn identity_sources_distinguish_removable_from_non_removable() {
    let cases = [
        (VolumeIdentitySource::StableVolumeId, true),
        (VolumeIdentitySource::RemovableLabel, true),
        (VolumeIdentitySource::CollectionMarker, true),
        (VolumeIdentitySource::NetworkIdentity, false),
        (VolumeIdentitySource::LocalPath, false),
    ];

    for (source, expected_removable) in cases {
        let identity = VolumeIdentity::new(source, "value");
        assert_eq!(
            identity.is_removable(),
            expected_removable,
            "source {source:?} removable classification"
        );
    }
}

#[test]
fn identity_source_spellings_round_trip() {
    let cases = [
        (VolumeIdentitySource::CollectionMarker, "marker"),
        (VolumeIdentitySource::StableVolumeId, "volume_id"),
        (VolumeIdentitySource::RemovableLabel, "label"),
        (VolumeIdentitySource::NetworkIdentity, "network"),
        (VolumeIdentitySource::LocalPath, "local_path"),
    ];

    for (source, spelling) in cases {
        assert_eq!(source.as_str(), spelling);
        assert_eq!(VolumeIdentitySource::from_str(spelling), Some(source));
    }
    assert_eq!(VolumeIdentitySource::from_str("unknown"), None);
}

#[test]
fn path_only_identity_is_never_a_removable_identity() {
    let by_path = VolumeIdentity::new(VolumeIdentitySource::LocalPath, "M:\\music");
    assert!(!by_path.is_removable());

    // A removable volume can carry a path-only identity observation, and that
    // identity still never establishes removable-volume identity.
    let volume = ObservedVolume::new(
        PathBuf::from("M:\\music"),
        VolumeKind::Removable,
        by_path,
        PathIdentityPolicy::DEFAULT,
    );
    assert!(!volume.identity.is_removable());
}

#[test]
fn identity_equality_is_on_source_and_value() {
    let a = VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, "vol-1");
    let same = VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, "vol-1");
    let other_value = VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, "vol-2");
    let other_source = VolumeIdentity::new(VolumeIdentitySource::RemovableLabel, "vol-1");

    assert_eq!(a, same);
    assert_ne!(a, other_value);
    assert_ne!(a, other_source);
}

#[test]
fn snapshot_reports_volumes_identities_mount_paths_and_policies() {
    let local = ObservedVolume::new(
        PathBuf::from("/home/user/Music"),
        VolumeKind::Local,
        VolumeIdentity::new(VolumeIdentitySource::LocalPath, "/home/user/Music"),
        policy(false, false),
    );
    let usb = removable("/Volumes/Vacation Drive", "AAAA-BBBB").with_label("Vacation Drive");
    let network = ObservedVolume::new(
        PathBuf::from("\\\\nas\\music"),
        VolumeKind::Network,
        VolumeIdentity::new(VolumeIdentitySource::NetworkIdentity, "smb://nas/music"),
        policy(true, false),
    )
    .with_label("NAS Music")
    .with_read_only();
    let optical = ObservedVolume::new(
        PathBuf::from("D:\\"),
        VolumeKind::Optical,
        VolumeIdentity::new(VolumeIdentitySource::RemovableLabel, "ARCHIVE_2024"),
        policy(true, false),
    );
    let unknown = ObservedVolume::new(
        PathBuf::from("/mnt/unknown"),
        VolumeKind::Unknown,
        VolumeIdentity::new(VolumeIdentitySource::RemovableLabel, "UNKNOWN"),
        PathIdentityPolicy::DEFAULT,
    );

    let fake = FakeVolumeObserver::with_volumes([local, usb, network.clone(), optical, unknown]);
    let snapshot = fake.snapshot();
    assert_eq!(snapshot.volumes.len(), 5);
    assert_eq!(
        snapshot.volumes[1].mount_path,
        PathBuf::from("/Volumes/Vacation Drive")
    );
    assert_eq!(snapshot.volumes[1].identity.value, "AAAA-BBBB");
    assert_eq!(snapshot.volumes[1].path_policy, policy(true, true));
    assert_eq!(snapshot.volumes[1].label.as_deref(), Some("Vacation Drive"));

    let observed_network = &snapshot.volumes[2];
    assert_eq!(observed_network, &network);
    assert_eq!(observed_network.kind, VolumeKind::Network);
    assert_eq!(
        observed_network.identity.source,
        VolumeIdentitySource::NetworkIdentity
    );
    assert!(observed_network.read_only);
    assert_eq!(snapshot.volumes[4].kind, VolumeKind::Unknown);
    assert!(!snapshot.volumes[4].read_only);
    assert_eq!(snapshot.volumes[4].path_policy.bits(), 0);
}

#[test]
fn mount_and_unmount_events_are_neutral_and_drained_on_poll() {
    let fake = FakeVolumeObserver::new();
    assert_eq!(fake.poll_changes(), Vec::new());

    let usb = removable("M:\\", "vol-usb");
    fake.mount(usb.clone());
    assert_eq!(
        fake.snapshot(),
        VolumeSnapshot {
            volumes: vec![usb.clone()]
        }
    );
    assert_eq!(
        fake.poll_changes(),
        vec![VolumeChangeEvent::Mounted {
            mount_path: PathBuf::from("M:\\")
        }]
    );
    assert_eq!(
        fake.poll_changes(),
        Vec::new(),
        "poll drains pending events"
    );

    let removed = fake.unmount(Path::new("M:\\"));
    assert_eq!(removed, Some(usb));
    assert_eq!(
        fake.snapshot(),
        VolumeSnapshot {
            volumes: Vec::new()
        }
    );
    assert_eq!(
        fake.poll_changes(),
        vec![VolumeChangeEvent::Unmounted {
            mount_path: PathBuf::from("M:\\")
        }]
    );
}

#[test]
fn mounting_a_different_volume_at_an_occupied_path_reports_replaced() {
    let fake = FakeVolumeObserver::new();
    let first = removable("M:\\", "vol-1");
    let second = removable("M:\\", "vol-2");

    fake.mount(first);
    assert_eq!(fake.poll_changes().len(), 1);

    fake.mount(second.clone());
    assert_eq!(
        fake.snapshot(),
        VolumeSnapshot {
            volumes: vec![second]
        }
    );
    assert_eq!(
        fake.poll_changes(),
        vec![VolumeChangeEvent::Replaced {
            mount_path: PathBuf::from("M:\\")
        }]
    );
}

#[test]
fn replacing_an_occupied_path_emits_replaced_from_the_volumes_view_too() {
    let fake = FakeVolumeObserver::new();
    let first = removable("/Volumes/Drive", "vol-1");
    let second = removable("/Volumes/Drive", "vol-2");

    // An initial snapshot with no pending events, then the volume swaps.
    fake.set_volumes([first]);
    assert_eq!(fake.poll_changes(), Vec::new());

    fake.replace(second.clone());
    assert_eq!(
        fake.snapshot(),
        VolumeSnapshot {
            volumes: vec![second]
        }
    );
    assert_eq!(
        fake.poll_changes(),
        vec![VolumeChangeEvent::Replaced {
            mount_path: PathBuf::from("/Volumes/Drive")
        }]
    );
}

#[test]
fn mounting_the_same_volume_again_is_not_a_change() {
    let fake = FakeVolumeObserver::new();
    let usb = removable("/media/user/VACATION", "vol-usb");

    fake.mount(usb.clone());
    let _ = fake.poll_changes();

    fake.mount(usb.clone());
    assert_eq!(fake.snapshot(), VolumeSnapshot { volumes: vec![usb] });
    assert_eq!(fake.poll_changes(), Vec::new());
}

#[test]
fn unmounting_an_unobserved_path_is_a_no_op() {
    let fake = FakeVolumeObserver::new();
    assert_eq!(fake.unmount(Path::new("Z:\\")), None);
    assert_eq!(fake.poll_changes(), Vec::new());
}

#[test]
fn fake_implements_the_send_sync_observer_port() {
    fn assert_port<T: VolumeObserver + Send + Sync>(_observer: &T) {}

    let fake = FakeVolumeObserver::new();
    assert_port(&fake);

    let observer: &dyn VolumeObserver = &fake;
    fake.mount(removable("/mnt/usb", "vol-usb"));
    assert_eq!(observer.snapshot().volumes.len(), 1);
    assert_eq!(
        observer.poll_changes(),
        vec![VolumeChangeEvent::Mounted {
            mount_path: PathBuf::from("/mnt/usb")
        }]
    );
}

#[test]
fn library_path_kind_spellings_round_trip() {
    for (kind, spelling) in [
        (LibraryPathKind::Local, "local"),
        (LibraryPathKind::Removable, "removable"),
        (LibraryPathKind::Network, "network"),
    ] {
        assert_eq!(kind.as_str(), spelling);
        assert_eq!(LibraryPathKind::from_str(spelling), Some(kind));
    }
    assert_eq!(LibraryPathKind::from_str("optical"), None);
}
