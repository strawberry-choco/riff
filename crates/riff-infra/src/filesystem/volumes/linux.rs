//! Linux volume observation: `/proc/mounts` + `/dev/disk/by-uuid` +
//! `/sys/block/<dev>/removable` + neutral conversion.
//!
//! The pure parsing and conversion helpers compile on every host and are
//! covered by `volume_adapter_tests.rs`; the observation function reads the
//! host's mount table and disk links. Removable volumes identify by their
//! filesystem UUID from `/dev/disk/by-uuid`, never by a mount path; a label is
//! used only when no stable UUID exists.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use riff_library::domain::volume::{
    ObservedVolume, VolumeIdentity, VolumeIdentitySource, VolumeKind,
};

use super::convert::{
    LINUX_DEFAULT_POLICY, is_network_filesystem, is_optical_filesystem, is_pseudo_filesystem,
    non_empty, normalize_uuid, options_read_only, policy_from_mount_options,
    read_collection_marker,
};

/// One parsed `/proc/mounts` entry, before resolving disk identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcMountEntry {
    /// The decoded device/source field (`/dev/sdb1`, `server:/export`).
    pub device: String,
    /// The decoded mount point.
    pub mount_path: PathBuf,
    /// The filesystem type (`ext4`, `exfat`, `nfs4`, ...).
    pub filesystem: String,
    /// The decoded comma-separated mount options.
    pub options: Vec<String>,
}

/// One Linux volume as observed from `/proc/mounts`, `/dev/disk/by-uuid`,
/// `/dev/disk/by-label`, and `/sys/block/<dev>/removable`, before neutral
/// conversion. Every field is plain data so conversion fixtures run on any OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeLinuxMount {
    /// The device/source from the mount table (`/dev/sdb1`, `server:/export`).
    pub device: String,
    /// The mount point (`/media/user/USB`, `/mnt/share`).
    pub mount_path: PathBuf,
    /// The filesystem type.
    pub filesystem: String,
    /// The mount options.
    pub options: Vec<String>,
    /// The filesystem UUID resolved from `/dev/disk/by-uuid`, when present.
    pub stable_uuid: Option<String>,
    /// The filesystem label resolved from `/dev/disk/by-label`, when present.
    pub label: Option<String>,
    /// Whether `/sys/block/<dev>/removable` reports the device as removable.
    pub removable: bool,
}

/// Convert one native Linux mount into the neutral volume shape.
///
/// Returns `None` for virtual/pseudo filesystems. Network mounts (`nfs`,
/// `cifs`, `smb3`, `smbfs`, ...) become [`VolumeKind::Network`] with the mount
/// source as [`VolumeIdentitySource::NetworkIdentity`] and are never
/// removable. Other mounts take identity from the by-uuid value
/// ([`VolumeIdentitySource::StableVolumeId`]); a removable/optical mount
/// without a UUID falls back to its label only, and a mount path alone stays a
/// non-removable path identity.
#[must_use]
pub fn convert_linux_mount(native: &NativeLinuxMount) -> Option<ObservedVolume> {
    let filesystem = native.filesystem.trim().to_ascii_lowercase();
    if filesystem.is_empty() || is_pseudo_filesystem(&filesystem) {
        return None;
    }
    if native.mount_path.as_os_str().is_empty() {
        return None;
    }
    let mount_path = native.mount_path.to_string_lossy().into_owned();
    let label = non_empty(native.label.as_deref());
    let network = is_network_filesystem(&filesystem);
    let optical = is_optical_filesystem(&filesystem) || is_optical_device(&native.device);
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
        let source = native.device.trim();
        let value = if source.is_empty() {
            mount_path.clone()
        } else {
            source.to_owned()
        };
        VolumeIdentity::new(VolumeIdentitySource::NetworkIdentity, value)
    } else if matches!(kind, VolumeKind::Removable | VolumeKind::Optical) {
        if let Some(uuid) = non_empty(native.stable_uuid.as_deref()) {
            VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, normalize_uuid(&uuid))
        } else if let Some(label) = &label {
            VolumeIdentity::new(VolumeIdentitySource::RemovableLabel, label.clone())
        } else {
            VolumeIdentity::new(VolumeIdentitySource::LocalPath, mount_path.clone())
        }
    } else if let Some(uuid) = non_empty(native.stable_uuid.as_deref()) {
        // An external drive can be reported non-removable (a USB bridge the
        // kernel does not flag as removable). Report the by-uuid value the OS
        // gave us so a Library Path can be reclassified as Removable; a mount
        // path alone stays the identity when no UUID exists.
        VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, normalize_uuid(&uuid))
    } else {
        VolumeIdentity::new(VolumeIdentitySource::LocalPath, mount_path.clone())
    };

    let read_only = options_read_only(&native.options);
    let policy = policy_from_mount_options(LINUX_DEFAULT_POLICY, &native.options);
    let mut volume = ObservedVolume::new(native.mount_path.clone(), kind, identity, policy);
    volume.label = label;
    volume.read_only = read_only;
    Some(volume)
}

fn is_optical_device(device: &str) -> bool {
    let device = device.trim();
    let name = device.strip_prefix("/dev/").unwrap_or(device);
    name.starts_with("sr") || name.starts_with("cdrom")
}

/// Parse `/proc/mounts` text into entries, decoding the kernel's octal escapes.
///
/// Lines that are empty, comments, or have fewer than four fields are skipped.
#[must_use]
pub fn parse_proc_mounts(text: &str) -> Vec<ProcMountEntry> {
    text.lines().filter_map(parse_proc_mount_line).collect()
}

fn parse_proc_mount_line(line: &str) -> Option<ProcMountEntry> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let mut fields = line.split_whitespace();
    let device = decode_mount_escape(fields.next()?);
    let mount_path = decode_mount_escape(fields.next()?);
    let filesystem = fields.next()?.to_owned();
    let options_text = fields.next()?;
    let options = options_text
        .split(',')
        .map(str::trim)
        .filter(|option| !option.is_empty())
        .map(str::to_owned)
        .collect();
    Some(ProcMountEntry {
        device,
        mount_path: PathBuf::from(mount_path),
        filesystem,
        options,
    })
}

/// Decode the octal escapes (`\040` for space, `\011` for tab, ...) that
/// `/proc/mounts` uses for whitespace and control characters.
fn decode_mount_escape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' && index + 3 < bytes.len() {
            let first = bytes[index + 1].wrapping_sub(b'0');
            let second = bytes[index + 2].wrapping_sub(b'0');
            let third = bytes[index + 3].wrapping_sub(b'0');
            if first <= 7 && second <= 7 && third <= 7 {
                let value = (u32::from(first) << 6) | (u32::from(second) << 3) | u32::from(third);
                decoded.push(u8::try_from(value).unwrap_or(0));
                index += 4;
                continue;
            }
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Candidate sysfs block-device names for a mounted device, most specific
/// first: the device itself, its partition base (`sdb1` -> `sdb`,
/// `nvme0n1p1` -> `nvme0n1`), and a trailing-digit base for whole disks whose
/// names end in digits (`sr0` -> `sr`). The observer picks the first candidate
/// that exists under `/sys/block`.
#[must_use]
pub fn block_device_candidates(device: &str) -> Vec<String> {
    let device = device.trim();
    let name = device.strip_prefix("/dev/").unwrap_or(device);
    if name.is_empty() {
        return Vec::new();
    }
    let mut candidates = vec![name.to_owned()];
    if let Some(base) = strip_partition_suffix(name)
        .or_else(|| strip_trailing_digits(name))
        .filter(|base| *base != name)
    {
        candidates.push(base.to_owned());
    }
    candidates
}

/// Strip a `p<digits>` partition suffix when the disk name before it ends in a
/// digit (`mmcblk0p1`, `nvme0n1p1`, `loop0p1`).
fn strip_partition_suffix(name: &str) -> Option<&str> {
    let digits_start = name
        .trim_end_matches(|character: char| character.is_ascii_digit())
        .len();
    if digits_start == 0 || digits_start == name.len() {
        return None;
    }
    let base = name[..digits_start].strip_suffix('p')?;
    if base.is_empty() || !base.as_bytes().last().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    Some(base)
}

fn strip_trailing_digits(name: &str) -> Option<&str> {
    let end = name
        .trim_end_matches(|character: char| character.is_ascii_digit())
        .len();
    (end > 0 && end < name.len()).then(|| &name[..end])
}

// --- Linux observation leaf -------------------------------------------------

fn collect_disk_links(directory: &Path) -> HashMap<PathBuf, String> {
    let mut links = HashMap::new();
    let Ok(entries) = std::fs::read_dir(directory) else {
        return links;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() {
            continue;
        }
        let path = entry.path();
        let resolved = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        links.insert(resolved, name);
    }
    links
}

fn device_key(device: &str) -> Option<PathBuf> {
    let device = device.trim();
    if device.is_empty() {
        return None;
    }
    let path = PathBuf::from(device);
    Some(std::fs::canonicalize(&path).unwrap_or(path))
}

fn sysfs_removable(device: &str) -> bool {
    if !device.trim().starts_with("/dev/") {
        return false;
    }
    for candidate in block_device_candidates(device) {
        let path = PathBuf::from("/sys/block")
            .join(&candidate)
            .join("removable");
        if let Ok(text) = std::fs::read_to_string(path) {
            return text.trim() == "1";
        }
    }
    false
}

/// Observe the host's mounted Linux volumes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) fn observe() -> std::io::Result<Vec<ObservedVolume>> {
    let mounts_text = std::fs::read_to_string("/proc/mounts")
        .or_else(|_| std::fs::read_to_string("/proc/self/mounts"))?;
    let entries = parse_proc_mounts(&mounts_text);
    let uuid_by_device = collect_disk_links(Path::new("/dev/disk/by-uuid"));
    let label_by_device = collect_disk_links(Path::new("/dev/disk/by-label"));

    let mut volumes: Vec<ObservedVolume> = Vec::new();
    for entry in entries {
        if is_pseudo_filesystem(&entry.filesystem) {
            continue;
        }
        let key = device_key(&entry.device);
        let stable_uuid = key
            .as_ref()
            .and_then(|key| uuid_by_device.get(key).cloned());
        let label = key
            .as_ref()
            .and_then(|key| label_by_device.get(key).cloned());
        let removable = sysfs_removable(&entry.device);
        let native = NativeLinuxMount {
            device: entry.device,
            mount_path: entry.mount_path,
            filesystem: entry.filesystem,
            options: entry.options,
            stable_uuid,
            label,
            removable,
        };
        let Some(mut volume) = convert_linux_mount(&native) else {
            continue;
        };
        volume.marker_id = read_collection_marker(&volume.mount_path);
        if let Some(existing) = volumes
            .iter_mut()
            .find(|existing| existing.mount_path == volume.mount_path)
        {
            *existing = volume;
        } else {
            volumes.push(volume);
        }
    }
    Ok(volumes)
}
