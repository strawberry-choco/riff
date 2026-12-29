//! macOS volume observation: `/Volumes` + `diskutil` plist parsing + neutral
//! conversion.
//!
//! The pure parsing and conversion helpers compile on every host and are
//! covered by `volume_adapter_tests.rs`; the observation function touches the
//! macOS mount table and `/Volumes` directory. Removable volumes identify by
//! their filesystem UUID, never by a `/Volumes` mount-folder name.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use riff_library::domain::volume::{
    ObservedVolume, VolumeIdentity, VolumeIdentitySource, VolumeKind,
};

use super::convert::{
    MACOS_DEFAULT_POLICY, is_network_filesystem, is_optical_filesystem, non_empty, normalize_uuid,
    options_read_only, policy_from_mount_options, read_collection_marker,
};

/// One parsed `/sbin/mount` entry on macOS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacosMountEntry {
    /// The mounted device or network source (`/dev/disk3s1`, `//server/share`).
    pub device: String,
    /// The mount point (`/`, `/Volumes/My Drive`).
    pub mount_path: PathBuf,
    /// The filesystem type (`apfs`, `exfat`, `smbfs`, ...).
    pub filesystem: String,
    /// Mount options that followed the filesystem type.
    pub options: Vec<String>,
}

/// One macOS volume as observed from `/Volumes`, `/sbin/mount`, and
/// `diskutil info -plist`, before neutral conversion. Every field is plain
/// data so conversion fixtures run on any OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMacosVolume {
    /// The mount point (`/` or `/Volumes/<name>`).
    pub mount_path: PathBuf,
    /// The filesystem UUID (`VolumeUUID`) reported by DiskArbitration/diskutil.
    pub volume_uuid: Option<String>,
    /// The user-facing volume name reported by diskutil.
    pub volume_name: Option<String>,
    /// The filesystem type reported by the mount table or diskutil.
    pub filesystem: Option<String>,
    /// The mount options reported by the mount table.
    pub mount_options: Vec<String>,
    /// Whether diskutil reports the volume mounted read-only.
    pub read_only: bool,
    /// Whether the volume is removable media or an external device.
    pub removable: bool,
    /// Whether the volume is optical media.
    pub optical: bool,
    /// The source device/URL for a network mount, when the mount table has one.
    pub network_source: Option<String>,
}

/// The fields parsed from `diskutil info -plist` that the observer uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiskutilPlistInfo {
    /// `VolumeUUID` for a filesystem volume, when reported.
    pub volume_uuid: Option<String>,
    /// `VolumeName` for a filesystem volume, when reported.
    pub volume_name: Option<String>,
    /// `FilesystemType` (for example `apfs`, `exfat`, `hfs`).
    pub filesystem_type: Option<String>,
    /// `ReadOnlyVolume`, when reported.
    pub read_only_volume: Option<bool>,
    /// `Internal`: whether the disk is built into this Mac.
    pub internal: Option<bool>,
    /// `RemovableMedia`, when reported.
    pub removable_media: Option<bool>,
    /// `OpticalMedia`, when reported.
    pub optical_media: Option<bool>,
}

/// Convert one native macOS observation into the neutral volume shape.
///
/// Network mounts stay [`VolumeKind::Network`] with a
/// [`VolumeIdentitySource::NetworkIdentity`] value and are never removable.
/// Other volumes take identity from their filesystem UUID
/// ([`VolumeIdentitySource::StableVolumeId`]); a removable/optical volume
/// without a UUID falls back to its label, and a mount-folder name alone stays
/// a non-removable path identity.
#[must_use]
pub fn convert_macos_volume(native: &NativeMacosVolume) -> ObservedVolume {
    let mount_path = native.mount_path.to_string_lossy().into_owned();
    let filesystem = native.filesystem.as_deref().unwrap_or("");
    let label = non_empty(native.volume_name.as_deref());
    let network = is_network_filesystem(filesystem);
    let optical = native.optical || is_optical_filesystem(filesystem);
    let kind = if network {
        VolumeKind::Network
    } else if optical {
        VolumeKind::Optical
    } else if native.removable {
        VolumeKind::Removable
    } else {
        VolumeKind::Local
    };

    let identity = if network {
        let value =
            non_empty(native.network_source.as_deref()).unwrap_or_else(|| mount_path.clone());
        VolumeIdentity::new(VolumeIdentitySource::NetworkIdentity, value)
    } else if matches!(kind, VolumeKind::Removable | VolumeKind::Optical) {
        if let Some(uuid) = non_empty(native.volume_uuid.as_deref()) {
            VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, normalize_uuid(&uuid))
        } else if let Some(label) = &label {
            VolumeIdentity::new(VolumeIdentitySource::RemovableLabel, label.clone())
        } else {
            VolumeIdentity::new(VolumeIdentitySource::LocalPath, mount_path)
        }
    } else if let Some(uuid) = non_empty(native.volume_uuid.as_deref()) {
        // An external drive can be reported non-removable (an SSD enclosure or
        // a USB drive the OS classifies as fixed). Report the UUID the OS gave
        // us so a Library Path can be reclassified as Removable; a mount path
        // alone stays the identity when no UUID exists.
        VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, normalize_uuid(&uuid))
    } else {
        VolumeIdentity::new(VolumeIdentitySource::LocalPath, mount_path)
    };

    let read_only = native.read_only || options_read_only(&native.mount_options);
    let policy = policy_from_mount_options(MACOS_DEFAULT_POLICY, &native.mount_options);
    let mut volume = ObservedVolume::new(native.mount_path.clone(), kind, identity, policy);
    volume.label = label;
    volume.read_only = read_only;
    volume
}

/// Parse `/sbin/mount` output into mount entries.
///
/// Each line has the shape `<device> on <mount_path> (<fstype>, <options...>)`.
/// Malformed lines are skipped.
#[must_use]
pub fn parse_macos_mount_output(text: &str) -> Vec<MacosMountEntry> {
    text.lines().filter_map(parse_macos_mount_line).collect()
}

fn parse_macos_mount_line(line: &str) -> Option<MacosMountEntry> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let (device, rest) = line.split_once(" on ")?;
    let (mount_path, parenthesized) = rest.rsplit_once(" (")?;
    let options_text = parenthesized.strip_suffix(')')?;
    let mut parts = options_text
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty());
    let filesystem = parts.next()?.to_owned();
    Some(MacosMountEntry {
        device: device.trim().to_owned(),
        mount_path: PathBuf::from(mount_path.trim()),
        filesystem,
        options: parts.map(str::to_owned).collect(),
    })
}

/// Parse the fields the observer needs from `diskutil info -plist` XML.
///
/// The parser is a small plist reader for the exact `<key>...</key>` +
/// `<string>...</string>` / `<true/>` / `<false/>` pairs diskutil emits; it
/// does not need a plist dependency for this narrow read.
#[must_use]
pub fn parse_diskutil_plist(xml: &str) -> DiskutilPlistInfo {
    DiskutilPlistInfo {
        volume_uuid: plist_string(xml, "VolumeUUID"),
        volume_name: plist_string(xml, "VolumeName"),
        filesystem_type: plist_string(xml, "FilesystemType"),
        read_only_volume: plist_bool(xml, "ReadOnlyVolume"),
        internal: plist_bool(xml, "Internal"),
        removable_media: plist_bool(xml, "RemovableMedia"),
        optical_media: plist_bool(xml, "OpticalMedia"),
    }
}

fn plist_after_key<'a>(xml: &'a str, key: &str) -> Option<&'a str> {
    let marker = format!("<key>{key}</key>");
    let start = xml.find(&marker)? + marker.len();
    Some(xml[start..].trim_start())
}

fn plist_string(xml: &str, key: &str) -> Option<String> {
    let rest = plist_after_key(xml, key)?;
    let rest = rest.strip_prefix("<string>")?;
    let end = rest.find("</string>")?;
    Some(xml_unescape(rest[..end].trim()))
}

fn plist_bool(xml: &str, key: &str) -> Option<bool> {
    let rest = plist_after_key(xml, key)?;
    if rest.starts_with("<true/>") || rest.starts_with("<true />") || rest.starts_with("<true>") {
        Some(true)
    } else if rest.starts_with("<false/>")
        || rest.starts_with("<false />")
        || rest.starts_with("<false>")
    {
        Some(false)
    } else {
        None
    }
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn diskutil_info(mount_point: &Path) -> DiskutilPlistInfo {
    let output = Command::new("/usr/sbin/diskutil")
        .arg("info")
        .arg("-plist")
        .arg(mount_point)
        .output();
    match output {
        Ok(output) if output.status.success() => {
            parse_diskutil_plist(&String::from_utf8_lossy(&output.stdout))
        }
        _ => DiskutilPlistInfo::default(),
    }
}

fn mount_table() -> std::io::Result<String> {
    let output = Command::new("/sbin/mount").output()?;
    if !output.status.success() {
        return Err(std::io::Error::other(format!(
            "/sbin/mount exited with {}",
            output.status
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Observe the host's mounted macOS volumes (`/` and `/Volumes` entries).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn observe() -> std::io::Result<Vec<ObservedVolume>> {
    let mounts = parse_macos_mount_output(&mount_table()?);
    let mounts_by_path: HashMap<PathBuf, MacosMountEntry> = mounts
        .into_iter()
        .map(|entry| (entry.mount_path.clone(), entry))
        .collect();

    let mut mount_points = vec![PathBuf::from("/")];
    let mut volume_paths = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/Volumes") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_text = name.to_string_lossy();
            if name_text.starts_with('.') {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() || !file_type.is_dir() {
                continue;
            }
            volume_paths.push(entry.path());
        }
    }
    volume_paths.sort();
    for path in volume_paths {
        if !mount_points.contains(&path) {
            mount_points.push(path);
        }
    }

    let mut volumes = Vec::new();
    for mount_point in mount_points {
        let mount_entry = mounts_by_path.get(&mount_point);
        if mount_entry.is_none() && mount_point != Path::new("/") {
            // A leftover directory in /Volumes that the mount table does not
            // report as mounted is not a volume.
            continue;
        }
        let diskutil = diskutil_info(&mount_point);
        let filesystem = mount_entry
            .map(|entry| entry.filesystem.clone())
            .or_else(|| diskutil.filesystem_type.clone());
        let mount_options = mount_entry
            .map(|entry| entry.options.clone())
            .unwrap_or_default();
        let network = filesystem.as_deref().is_some_and(is_network_filesystem);
        let network_source = if network {
            mount_entry
                .map(|entry| entry.device.trim().to_owned())
                .filter(|device| !device.is_empty())
        } else {
            None
        };
        let is_root = mount_point == Path::new("/");
        let removable = diskutil.removable_media.unwrap_or(false)
            || diskutil.optical_media.unwrap_or(false)
            || diskutil.internal.map_or(!is_root, |internal| !internal);
        let optical = diskutil.optical_media.unwrap_or(false)
            || filesystem.as_deref().is_some_and(is_optical_filesystem);
        let native = NativeMacosVolume {
            mount_path: mount_point,
            volume_uuid: diskutil.volume_uuid,
            volume_name: diskutil.volume_name,
            filesystem,
            mount_options,
            read_only: diskutil.read_only_volume.unwrap_or(false),
            removable,
            optical,
            network_source,
        };
        let mut volume = convert_macos_volume(&native);
        volume.marker_id = read_collection_marker(&volume.mount_path);
        volumes.push(volume);
    }
    Ok(volumes)
}
