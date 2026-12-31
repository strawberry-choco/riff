//! Cross-platform volume adapter contract tests.
//!
//! The platform adapters report the neutral [`ObservedVolume`] shape and
//! neutral [`VolumeChangeEvent`] shapes from `riff-library`. These tests pin
//! the native-observation conversion for all three platforms on every host, so
//! the Windows, macOS, and Linux conversion rules run here without a real USB
//! device; one ignored smoke test exercises the live `SystemVolumeObserver`
//! on the current host (see `docs/technical/volume-adapter-smoke.md`).

use std::path::PathBuf;

use riff_infra::filesystem::volumes::SystemVolumeObserver;
use riff_infra::filesystem::volumes::convert::{
    diff_volumes, is_network_filesystem, is_pseudo_filesystem, options_read_only,
    policy_from_mount_options,
};
use riff_infra::filesystem::volumes::linux::{
    NativeLinuxMount, block_device_candidates, convert_linux_mount, parse_proc_mounts,
};
use riff_infra::filesystem::volumes::macos::{
    NativeMacosVolume, convert_macos_volume, parse_diskutil_plist, parse_macos_mount_output,
};
use riff_infra::filesystem::volumes::windows::{
    NativeWindowsVolume, WindowsDriveType, convert_windows_volume,
};
use riff_library::domain::volume::{
    ObservedVolume, PathIdentityPolicy, VolumeChangeEvent, VolumeIdentity, VolumeIdentitySource,
    VolumeKind,
};
use riff_library::infra::ports::VolumeObserver;

const WINDOWS_COLLECTOR_POLICY: PathIdentityPolicy = PathIdentityPolicy {
    case_insensitive: true,
    unicode_normalizing: false,
};
const MACOS_COLLECTOR_POLICY: PathIdentityPolicy = PathIdentityPolicy {
    case_insensitive: true,
    unicode_normalizing: true,
};

fn windows_removable(
    mount_path: &str,
    guid: Option<&str>,
    label: Option<&str>,
) -> NativeWindowsVolume {
    NativeWindowsVolume {
        mount_path: PathBuf::from(mount_path),
        drive_type: WindowsDriveType::Removable,
        volume_guid_path: guid.map(str::to_owned),
        label: label.map(str::to_owned),
        read_only: false,
        file_system: Some("exFAT".to_owned()),
        device_target: Some(r"\Device\HarddiskVolume5".to_owned()),
    }
}

fn macos_volume(
    mount_path: &str,
    uuid: Option<&str>,
    name: Option<&str>,
    removable: bool,
) -> NativeMacosVolume {
    NativeMacosVolume {
        mount_path: PathBuf::from(mount_path),
        volume_uuid: uuid.map(str::to_owned),
        volume_name: name.map(str::to_owned),
        filesystem: Some("exfat".to_owned()),
        mount_options: Vec::new(),
        read_only: false,
        removable,
        optical: false,
        network_source: None,
    }
}

fn linux_removable(mount_path: &str, uuid: Option<&str>, label: Option<&str>) -> NativeLinuxMount {
    NativeLinuxMount {
        device: "/dev/sdb1".to_owned(),
        mount_path: PathBuf::from(mount_path),
        filesystem: "exfat".to_owned(),
        options: vec!["rw".to_owned(), "relatime".to_owned()],
        stable_uuid: uuid.map(str::to_owned),
        label: label.map(str::to_owned),
        removable: true,
    }
}

// --- Windows ---------------------------------------------------------------

#[test]
fn windows_removable_volume_reports_guid_identity_not_drive_letter() {
    let native = windows_removable(
        r"E:\",
        Some(r"\\?\Volume{11111111-2222-3333-4444-555555555555}\"),
        Some("USB STICK"),
    );

    let volume = convert_windows_volume(&native);

    assert_eq!(volume.mount_path, PathBuf::from(r"E:\"));
    assert_eq!(volume.kind, VolumeKind::Removable);
    assert_eq!(
        volume.identity,
        VolumeIdentity::new(
            VolumeIdentitySource::StableVolumeId,
            r"\\?\Volume{11111111-2222-3333-4444-555555555555}\",
        )
    );
    assert_ne!(volume.identity.value, r"E:\");
    assert_eq!(volume.label.as_deref(), Some("USB STICK"));
    assert!(!volume.read_only);
    assert_eq!(volume.path_policy, WINDOWS_COLLECTOR_POLICY);
}

#[test]
fn windows_guid_identity_is_case_canonicalized() {
    let upper = windows_removable(
        r"E:\",
        Some(r"\\?\Volume{AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE}\"),
        None,
    );
    let lower = windows_removable(
        r"E:\",
        Some(r"\\?\Volume{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}\"),
        None,
    );

    let upper = convert_windows_volume(&upper);
    let lower = convert_windows_volume(&lower);

    assert_eq!(
        upper.identity.value,
        r"\\?\Volume{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}\"
    );
    assert_eq!(upper.identity, lower.identity);
}

#[test]
fn windows_drive_letter_alone_never_creates_removable_identity() {
    let drive_letter_only = windows_removable(r"E:\", None, None);
    let volume = convert_windows_volume(&drive_letter_only);

    assert_eq!(volume.kind, VolumeKind::Removable);
    assert_eq!(
        volume.identity,
        VolumeIdentity::new(VolumeIdentitySource::LocalPath, r"E:\")
    );
    assert!(
        !volume.identity.is_removable(),
        "a reused drive letter must never stand in for volume identity"
    );
    assert_ne!(
        volume.identity.value,
        convert_windows_volume(&windows_removable(
            r"E:\",
            Some(r"\\?\Volume{11111111-2222-3333-4444-555555555555}\"),
            None,
        ))
        .identity
        .value
    );

    let labelled = convert_windows_volume(&windows_removable(r"E:\", None, Some("USB")));
    assert_eq!(
        labelled.identity,
        VolumeIdentity::new(VolumeIdentitySource::RemovableLabel, "USB")
    );
}

#[test]
fn windows_drive_letter_path_is_not_a_volume_guid_path() {
    let bad_guid = windows_removable(r"E:\", Some(r"E:\"), None);
    let volume = convert_windows_volume(&bad_guid);
    assert_eq!(
        volume.identity,
        VolumeIdentity::new(VolumeIdentitySource::LocalPath, r"E:\")
    );
    assert!(!volume.identity.is_removable());
}

#[test]
fn windows_reused_drive_letter_with_a_different_volume_reports_replaced() {
    let first = convert_windows_volume(&windows_removable(
        r"E:\",
        Some(r"\\?\Volume{11111111-2222-3333-4444-555555555555}\"),
        Some("FIRST"),
    ));
    let second = convert_windows_volume(&windows_removable(
        r"E:\",
        Some(r"\\?\Volume{99999999-2222-3333-4444-555555555555}\"),
        Some("SECOND"),
    ));

    assert_ne!(first.identity, second.identity);
    assert_eq!(
        diff_volumes(&[first], &[second]),
        vec![VolumeChangeEvent::Replaced {
            mount_path: PathBuf::from(r"E:\"),
        }]
    );
}

#[test]
fn windows_local_and_network_volumes_keep_their_own_identity_sources() {
    let local = convert_windows_volume(&NativeWindowsVolume {
        mount_path: PathBuf::from(r"C:\"),
        drive_type: WindowsDriveType::Fixed,
        volume_guid_path: Some(r"\\?\Volume{00000000-0000-0000-0000-000000000001}\".to_owned()),
        label: Some("Windows".to_owned()),
        read_only: true,
        file_system: Some("NTFS".to_owned()),
        device_target: Some(r"\Device\HarddiskVolume3".to_owned()),
    });
    assert_eq!(local.kind, VolumeKind::Local);
    assert_eq!(
        local.identity,
        VolumeIdentity::new(
            VolumeIdentitySource::StableVolumeId,
            r"\\?\Volume{00000000-0000-0000-0000-000000000001}\"
        ),
        "a fixed drive still reports the GUID the OS gave it, so the user can reclassify it as Removable"
    );
    assert!(local.identity.is_removable());
    assert!(local.read_only);
    assert_eq!(local.path_policy, WINDOWS_COLLECTOR_POLICY);

    let local_without_guid = convert_windows_volume(&NativeWindowsVolume {
        mount_path: PathBuf::from(r"D:\"),
        drive_type: WindowsDriveType::Fixed,
        volume_guid_path: None,
        label: Some("Scratch".to_owned()),
        read_only: false,
        file_system: Some("NTFS".to_owned()),
        device_target: None,
    });
    assert_eq!(
        local_without_guid.identity,
        VolumeIdentity::new(VolumeIdentitySource::LocalPath, r"D:\"),
        "without a GUID the path stays the identity"
    );

    let network = convert_windows_volume(&NativeWindowsVolume {
        mount_path: PathBuf::from(r"Z:\"),
        drive_type: WindowsDriveType::Remote,
        volume_guid_path: None,
        label: Some("share".to_owned()),
        read_only: false,
        file_system: Some("NTFS".to_owned()),
        device_target: Some(r"\\server\share".to_owned()),
    });
    assert_eq!(network.kind, VolumeKind::Network);
    assert_eq!(
        network.identity,
        VolumeIdentity::new(VolumeIdentitySource::NetworkIdentity, r"\\server\share")
    );
    assert!(!network.identity.is_removable());
    assert_eq!(network.path_policy, WINDOWS_COLLECTOR_POLICY);
}

// --- macOS -----------------------------------------------------------------

#[test]
fn macos_duplicate_mount_names_with_different_uuids_are_different_volumes() {
    let first = convert_macos_volume(&macos_volume(
        "/Volumes/ARCHIVE",
        Some("12345678-ABCD-EF01-2345-6789ABCDEF01"),
        Some("ARCHIVE"),
        true,
    ));
    let second = convert_macos_volume(&macos_volume(
        "/Volumes/ARCHIVE",
        Some("87654321-ABCD-EF01-2345-6789ABCDEF02"),
        Some("ARCHIVE"),
        true,
    ));

    assert_eq!(first.kind, VolumeKind::Removable);
    assert_eq!(
        first.identity,
        VolumeIdentity::new(
            VolumeIdentitySource::StableVolumeId,
            "12345678-abcd-ef01-2345-6789abcdef01",
        )
    );
    assert_ne!(first.identity.value, "ARCHIVE");
    assert_ne!(first.identity.value, "/Volumes/ARCHIVE");
    assert_ne!(first.identity, second.identity);
    assert_eq!(first.path_policy, MACOS_COLLECTOR_POLICY);
    assert_eq!(
        diff_volumes(&[first], &[second]),
        vec![VolumeChangeEvent::Replaced {
            mount_path: PathBuf::from("/Volumes/ARCHIVE"),
        }]
    );
}

#[test]
fn macos_mount_name_alone_never_creates_removable_identity() {
    let no_uuid_no_name = convert_macos_volume(&macos_volume("/Volumes/USB", None, None, true));
    assert_eq!(
        no_uuid_no_name.identity,
        VolumeIdentity::new(VolumeIdentitySource::LocalPath, "/Volumes/USB")
    );
    assert!(!no_uuid_no_name.identity.is_removable());

    let labelled = convert_macos_volume(&macos_volume("/Volumes/USB", None, Some("USB"), true));
    assert_eq!(
        labelled.identity,
        VolumeIdentity::new(VolumeIdentitySource::RemovableLabel, "USB")
    );
}

#[test]
fn macos_local_volume_keeps_its_uuid_as_a_stable_identity() {
    let local = convert_macos_volume(&NativeMacosVolume {
        mount_path: PathBuf::from("/"),
        volume_uuid: Some("12345678-ABCD-EF01-2345-6789ABCDEF01".to_owned()),
        volume_name: Some("Macintosh HD".to_owned()),
        filesystem: Some("apfs".to_owned()),
        mount_options: vec!["local".to_owned()],
        read_only: false,
        removable: false,
        optical: false,
        network_source: None,
    });

    assert_eq!(local.kind, VolumeKind::Local);
    assert_eq!(
        local.identity,
        VolumeIdentity::new(
            VolumeIdentitySource::StableVolumeId,
            "12345678-abcd-ef01-2345-6789abcdef01"
        ),
        "an external drive reported non-removable still reports the UUID the OS gave it, so the user can reclassify it as Removable"
    );
    assert!(local.identity.is_removable());

    let without_uuid = convert_macos_volume(&NativeMacosVolume {
        mount_path: PathBuf::from("/Volumes/scratch"),
        volume_uuid: None,
        volume_name: Some("Scratch".to_owned()),
        filesystem: Some("exfat".to_owned()),
        mount_options: vec!["local".to_owned()],
        read_only: false,
        removable: false,
        optical: false,
        network_source: None,
    });
    assert_eq!(
        without_uuid.identity,
        VolumeIdentity::new(VolumeIdentitySource::LocalPath, "/Volumes/scratch"),
        "without a UUID the mount path stays the identity"
    );
}

#[test]
fn macos_network_volume_stays_network_identity() {
    let native = NativeMacosVolume {
        mount_path: PathBuf::from("/Volumes/share"),
        volume_uuid: Some("12345678-ABCD-EF01-2345-6789ABCDEF01".to_owned()),
        volume_name: Some("share".to_owned()),
        filesystem: Some("smbfs".to_owned()),
        mount_options: vec!["nodev".to_owned(), "nosuid".to_owned()],
        read_only: false,
        removable: false,
        optical: false,
        network_source: Some("//server/share".to_owned()),
    };
    let volume = convert_macos_volume(&native);

    assert_eq!(volume.kind, VolumeKind::Network);
    assert_eq!(
        volume.identity,
        VolumeIdentity::new(VolumeIdentitySource::NetworkIdentity, "//server/share")
    );
    assert!(!volume.identity.is_removable());
    assert_eq!(volume.path_policy, MACOS_COLLECTOR_POLICY);
}

#[test]
fn macos_read_only_and_policy_can_be_overridden_by_mount_options() {
    let native = NativeMacosVolume {
        mount_path: PathBuf::from("/Volumes/CASE"),
        volume_uuid: Some("12345678-ABCD-EF01-2345-6789ABCDEF01".to_owned()),
        volume_name: Some("CASE".to_owned()),
        filesystem: Some("apfs".to_owned()),
        mount_options: vec![
            "ro".to_owned(),
            "case_sensitive".to_owned(),
            "no_normalize".to_owned(),
        ],
        read_only: false,
        removable: true,
        optical: false,
        network_source: None,
    };
    let volume = convert_macos_volume(&native);

    assert!(volume.read_only);
    assert_eq!(volume.path_policy, PathIdentityPolicy::DEFAULT);
}

#[test]
fn macos_mount_output_parser_splits_device_mount_path_and_options() {
    let text = "\
/dev/disk3s1s1 on / (apfs, local, read-only, journaled)
/dev/disk4s1 on /Volumes/My Drive (exfat, local, nodev, nosuid, noowners)
//user@server/share on /Volumes/share (smbfs, nodev, nosuid, mounted by user)
devfs on /dev (devfs, local, nobrowse)
";
    let entries = parse_macos_mount_output(text);

    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0].mount_path, PathBuf::from("/"));
    assert_eq!(entries[0].filesystem, "apfs");
    assert_eq!(entries[0].options, vec!["local", "read-only", "journaled"]);
    assert_eq!(entries[1].mount_path, PathBuf::from("/Volumes/My Drive"));
    assert_eq!(entries[1].device, "/dev/disk4s1");
    assert_eq!(entries[2].device, "//user@server/share");
    assert_eq!(entries[2].filesystem, "smbfs");
}

#[test]
fn macos_diskutil_plist_parser_reads_identity_and_flags() {
    let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>VolumeName</key>
  <string>My &amp; Drive</string>
  <key>VolumeUUID</key>
  <string>12345678-ABCD-EF01-2345-6789ABCDEF01</string>
  <key>FilesystemType</key>
  <string>exfat</string>
  <key>ReadOnlyVolume</key>
  <false/>
  <key>Internal</key>
  <false/>
  <key>RemovableMedia</key>
  <true/>
  <key>OpticalMedia</key>
  <false/>
</dict>
</plist>
"#;
    let info = parse_diskutil_plist(plist);

    assert_eq!(
        info.volume_uuid.as_deref(),
        Some("12345678-ABCD-EF01-2345-6789ABCDEF01")
    );
    assert_eq!(info.volume_name.as_deref(), Some("My & Drive"));
    assert_eq!(info.filesystem_type.as_deref(), Some("exfat"));
    assert_eq!(info.read_only_volume, Some(false));
    assert_eq!(info.internal, Some(false));
    assert_eq!(info.removable_media, Some(true));
    assert_eq!(info.optical_media, Some(false));
}

// --- Linux -----------------------------------------------------------------

#[test]
fn linux_removable_volume_uses_by_uuid_identity_and_sysfs_flag() {
    let volume = convert_linux_mount(&linux_removable(
        "/media/user/KINGSTON",
        Some("ABCD-1234"),
        Some("KINGSTON"),
    ))
    .expect("removable exfat mount is reported");

    assert_eq!(volume.mount_path, PathBuf::from("/media/user/KINGSTON"));
    assert_eq!(volume.kind, VolumeKind::Removable);
    assert_eq!(
        volume.identity,
        VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, "abcd-1234")
    );
    assert_eq!(volume.label.as_deref(), Some("KINGSTON"));
    assert!(!volume.read_only);
    assert_eq!(volume.path_policy, PathIdentityPolicy::DEFAULT);
}

#[test]
fn linux_label_fallback_only_when_no_stable_uuid_exists() {
    let labelled = convert_linux_mount(&linux_removable("/media/user/USB", None, Some("USB")))
        .expect("removable mount is reported");
    assert_eq!(
        labelled.identity,
        VolumeIdentity::new(VolumeIdentitySource::RemovableLabel, "USB")
    );

    let bare = convert_linux_mount(&linux_removable("/media/user/USB", None, None))
        .expect("removable mount is reported");
    assert_eq!(
        bare.identity,
        VolumeIdentity::new(VolumeIdentitySource::LocalPath, "/media/user/USB")
    );
    assert!(
        !bare.identity.is_removable(),
        "a mount path alone must not establish removable identity"
    );
}

#[test]
fn linux_reused_mount_path_with_a_different_uuid_reports_replaced() {
    let first = convert_linux_mount(&linux_removable(
        "/media/user/ARCHIVE",
        Some("AAAA-1111"),
        Some("ARCHIVE"),
    ))
    .expect("removable mount is reported");
    let second = convert_linux_mount(&linux_removable(
        "/media/user/ARCHIVE",
        Some("BBBB-2222"),
        Some("ARCHIVE"),
    ))
    .expect("removable mount is reported");

    assert_ne!(first.identity, second.identity);
    assert_eq!(
        diff_volumes(&[first], &[second]),
        vec![VolumeChangeEvent::Replaced {
            mount_path: PathBuf::from("/media/user/ARCHIVE"),
        }]
    );
}

#[test]
fn linux_local_mount_keeps_its_uuid_as_a_stable_identity() {
    let mount = NativeLinuxMount {
        device: "/dev/nvme0n1p2".to_owned(),
        mount_path: PathBuf::from("/"),
        filesystem: "ext4".to_owned(),
        options: vec!["rw".to_owned()],
        stable_uuid: Some("abcd-1234".to_owned()),
        label: Some("root".to_owned()),
        removable: false,
    };
    let volume = convert_linux_mount(&mount).expect("ext4 root is reported");

    assert_eq!(volume.kind, VolumeKind::Local);
    assert_eq!(
        volume.identity,
        VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, "abcd-1234"),
        "a drive the kernel does not flag removable still reports its by-uuid, so the user can reclassify it as Removable"
    );
    assert!(volume.identity.is_removable());

    let without_uuid = NativeLinuxMount {
        device: "/dev/nvme0n1p3".to_owned(),
        mount_path: PathBuf::from("/mnt/scratch"),
        filesystem: "ext4".to_owned(),
        options: vec!["rw".to_owned()],
        stable_uuid: None,
        label: None,
        removable: false,
    };
    let volume = convert_linux_mount(&without_uuid).expect("mount is reported");
    assert_eq!(
        volume.identity,
        VolumeIdentity::new(VolumeIdentitySource::LocalPath, "/mnt/scratch"),
        "without a UUID the mount path stays the identity"
    );
}

#[test]
fn linux_network_mounts_stay_network_and_never_removable() {
    let nfs = NativeLinuxMount {
        device: "server:/export".to_owned(),
        mount_path: PathBuf::from("/mnt/share"),
        filesystem: "nfs4".to_owned(),
        options: vec!["ro".to_owned(), "vers=4.2".to_owned()],
        stable_uuid: Some("should-not-win".to_owned()),
        label: Some("should-not-win".to_owned()),
        removable: true,
    };
    let volume = convert_linux_mount(&nfs).expect("network mount is reported");
    assert_eq!(volume.kind, VolumeKind::Network);
    assert_eq!(
        volume.identity,
        VolumeIdentity::new(VolumeIdentitySource::NetworkIdentity, "server:/export")
    );
    assert!(!volume.identity.is_removable());
    assert!(volume.read_only);
    assert_eq!(volume.path_policy, PathIdentityPolicy::DEFAULT);

    for filesystem in ["cifs", "smb3", "smbfs"] {
        let mount = NativeLinuxMount {
            device: "//server/share".to_owned(),
            mount_path: PathBuf::from("/mnt/share"),
            filesystem: filesystem.to_owned(),
            options: vec!["rw".to_owned()],
            stable_uuid: None,
            label: None,
            removable: false,
        };
        let volume = convert_linux_mount(&mount).expect("network mount is reported");
        assert_eq!(volume.kind, VolumeKind::Network, "{filesystem}");
        assert_eq!(
            volume.identity.source,
            VolumeIdentitySource::NetworkIdentity
        );
        assert!(!volume.identity.is_removable());
    }
}

#[test]
fn linux_pseudo_filesystems_are_not_reported_volumes() {
    for filesystem in ["proc", "sysfs", "tmpfs", "devtmpfs", "cgroup2", "autofs"] {
        let mount = NativeLinuxMount {
            device: "proc".to_owned(),
            mount_path: PathBuf::from("/proc"),
            filesystem: filesystem.to_owned(),
            options: vec![],
            stable_uuid: None,
            label: None,
            removable: false,
        };
        assert!(
            convert_linux_mount(&mount).is_none(),
            "{filesystem} must not be reported as a volume"
        );
        assert!(is_pseudo_filesystem(filesystem));
    }
    let ext4 = linux_removable("/", None, None);
    assert!(
        convert_linux_mount(&NativeLinuxMount {
            filesystem: "ext4".to_owned(),
            removable: false,
            ..ext4
        })
        .is_some()
    );
}

#[test]
fn linux_proc_mounts_parser_decodes_octal_escapes_and_options() {
    let text = "\
/dev/sdb1 /media/user/My\\040USB exfat rw,nosuid,nodev 0 0
server:/export\\040share /mnt/my\\040share nfs4 ro,vers=4.2 0 0
proc /proc proc rw,nosuid 0 0
";
    let entries = parse_proc_mounts(text);

    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].device, "/dev/sdb1");
    assert_eq!(entries[0].mount_path, PathBuf::from("/media/user/My USB"));
    assert_eq!(entries[0].filesystem, "exfat");
    assert_eq!(entries[0].options, vec!["rw", "nosuid", "nodev"]);
    assert_eq!(entries[1].device, "server:/export share");
    assert_eq!(entries[1].mount_path, PathBuf::from("/mnt/my share"));
    assert_eq!(entries[1].options, vec!["ro", "vers=4.2"]);
}

#[test]
fn linux_removable_sysfs_candidates_handle_partition_naming() {
    assert_eq!(
        block_device_candidates("sdb1"),
        vec!["sdb1".to_owned(), "sdb".to_owned()]
    );
    assert_eq!(
        block_device_candidates("/dev/sdb1"),
        vec!["sdb1".to_owned(), "sdb".to_owned()]
    );
    assert_eq!(
        block_device_candidates("nvme0n1p1"),
        vec!["nvme0n1p1".to_owned(), "nvme0n1".to_owned()]
    );
    assert_eq!(
        block_device_candidates("mmcblk0p1"),
        vec!["mmcblk0p1".to_owned(), "mmcblk0".to_owned()]
    );
    assert_eq!(
        block_device_candidates("sr0"),
        vec!["sr0".to_owned(), "sr".to_owned()]
    );
}

#[test]
fn linux_mount_option_policy_override_is_data_on_all_platforms() {
    let options = vec![
        "rw".to_owned(),
        "case_insensitive".to_owned(),
        "normalize".to_owned(),
    ];
    assert_eq!(
        policy_from_mount_options(PathIdentityPolicy::DEFAULT, &options),
        PathIdentityPolicy {
            case_insensitive: true,
            unicode_normalizing: true,
        }
    );
    assert!(options_read_only(&["rw".to_owned(), "ro".to_owned()]));
    assert!(!options_read_only(&["ro".to_owned(), "rw".to_owned()]));
}

// --- Neutral shape and change events ---------------------------------------

#[test]
fn all_platforms_report_the_same_neutral_volume_and_event_shape() {
    let volumes: Vec<ObservedVolume> = vec![
        convert_windows_volume(&windows_removable(
            r"E:\",
            Some(r"\\?\Volume{11111111-2222-3333-4444-555555555555}\"),
            Some("WIN"),
        )),
        convert_macos_volume(&macos_volume(
            "/Volumes/MAC",
            Some("12345678-ABCD-EF01-2345-6789ABCDEF01"),
            Some("MAC"),
            true,
        )),
        convert_linux_mount(&linux_removable(
            "/media/user/LINUX",
            Some("ABCD-1234"),
            Some("LINUX"),
        ))
        .expect("removable mount is reported"),
    ];

    for volume in &volumes {
        assert_eq!(volume.kind, VolumeKind::Removable);
        assert_eq!(volume.identity.source, VolumeIdentitySource::StableVolumeId);
        assert!(volume.identity.is_removable());
        assert!(volume.label.is_some());
        assert!(!volume.read_only);
    }

    // Mounted: a new volume appears at a new mount path.
    assert_eq!(
        diff_volumes(&volumes[..2], &volumes),
        vec![VolumeChangeEvent::Mounted {
            mount_path: PathBuf::from("/media/user/LINUX"),
        }]
    );

    // Unmounted: a volume disappears.
    assert_eq!(
        diff_volumes(&volumes, &volumes[..2]),
        vec![VolumeChangeEvent::Unmounted {
            mount_path: PathBuf::from("/media/user/LINUX"),
        }]
    );

    // Same volume, same mount: no event.
    assert_eq!(
        diff_volumes(&volumes, &volumes),
        [] as [riff_library::domain::VolumeChangeEvent; 0]
    );
}

#[test]
fn network_detection_is_shared_by_the_mac_and_linux_adapters() {
    for fstype in [
        "nfs",
        "nfs4",
        "cifs",
        "smb3",
        "smbfs",
        "afpfs",
        "fuse.sshfs",
    ] {
        assert!(is_network_filesystem(fstype), "{fstype} is a network fs");
    }
    for fstype in ["ext4", "exfat", "vfat", "ntfs", "apfs", "hfs"] {
        assert!(!is_network_filesystem(fstype), "{fstype} is a local fs");
    }
}

// --- Live observer contract ------------------------------------------------

fn assert_observer<T: VolumeObserver + Send + Sync>() {}

#[test]
fn system_volume_observer_implements_the_volume_observer_port() {
    assert_observer::<SystemVolumeObserver>();
    let observer = SystemVolumeObserver::new();

    // The real host observation must return the neutral shape and must not
    // panic; its contents depend on what is mounted on the runner.
    let snapshot = observer.snapshot();
    for volume in &snapshot.volumes {
        assert!(!volume.mount_path.as_os_str().is_empty());
        assert_ne!(volume.identity.value, "");
        if volume.kind == VolumeKind::Network {
            assert_eq!(
                volume.identity.source,
                VolumeIdentitySource::NetworkIdentity
            );
            assert!(!volume.identity.is_removable());
        }
        if volume.kind == VolumeKind::Local {
            assert!(
                matches!(
                    volume.identity.source,
                    VolumeIdentitySource::LocalPath | VolumeIdentitySource::StableVolumeId
                ),
                "a local volume reports its stable id when the OS has one, else its path"
            );
        }
    }

    let first_poll: Vec<VolumeChangeEvent> = observer.poll_changes();
    // A second poll with no intervening mount change must be quiet.
    assert!(
        observer.poll_changes().is_empty(),
        "the second poll repeated an event drained by the first: {first_poll:?}"
    );
}

/// Manual smoke path (see `docs/technical/volume-adapter-smoke.md`): prints the
/// live snapshot, then watches for mount/unmount/replace events. Ignored so the
/// normal suite never depends on a real removable device.
#[test]
#[ignore = "manual smoke path: needs a real removable volume; see docs/technical/volume-adapter-smoke.md"]
fn smoke_system_volume_observer_prints_snapshot_and_changes() {
    let observer = SystemVolumeObserver::new();
    for volume in observer.snapshot().volumes {
        println!(
            "volume mount={} kind={:?} identity={:?}:{} label={:?} read_only={} policy={:?}:{:?}",
            volume.mount_path.display(),
            volume.kind,
            volume.identity.source,
            volume.identity.value,
            volume.label,
            volume.read_only,
            volume.path_policy.case_insensitive,
            volume.path_policy.unicode_normalizing,
        );
    }

    let seconds = std::env::var("RIFF_VOLUME_SMOKE_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(15);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    println!("watching for {seconds}s for mount changes; plug or unplug the test volume now");
    while std::time::Instant::now() < deadline {
        for event in observer.poll_changes() {
            println!("event {event:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

#[test]
fn collection_marker_file_is_read_trimmed_best_effort_and_never_created_by_reading() {
    let dir = tempfile::tempdir().unwrap();
    let mount = dir.path().join("volume");
    std::fs::create_dir_all(&mount).unwrap();
    assert_eq!(
        riff_infra::filesystem::volumes::convert::read_collection_marker(&mount),
        None,
        "an absent marker file reads as no marker"
    );
    assert!(
        !mount.join(".riff-library").exists(),
        "reading never creates a marker file"
    );
    std::fs::write(mount.join(".riff-library"), "  lp-record-7 \n").unwrap();
    assert_eq!(
        riff_infra::filesystem::volumes::convert::read_collection_marker(&mount).as_deref(),
        Some("lp-record-7"),
        "the marker id is trimmed"
    );
    assert_eq!(
        riff_infra::filesystem::volumes::convert::marker_id_from_text(Some(" \n ")),
        None
    );
}
