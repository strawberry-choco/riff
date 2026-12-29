//! Windows volume observation: neutral conversion plus the Win32 enumerator.
//!
//! The pure conversion half of this module compiles on every host and is
//! covered by `volume_adapter_tests.rs`; only the Win32 observation leaf is
//! compiled on Windows. Removable and optical volumes identify by their
//! volume GUID path, never by a drive letter.

use std::path::PathBuf;

use riff_library::domain::volume::{
    ObservedVolume, VolumeIdentity, VolumeIdentitySource, VolumeKind,
};

use super::convert::{WINDOWS_DEFAULT_POLICY, non_empty};

/// The drive type reported by Win32's `GetDriveTypeW`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowsDriveType {
    /// The drive type could not be determined.
    Unknown,
    /// The root path is not recognized as a drive root.
    NoRootDir,
    /// Removable media (USB thumb drive, memory card, floppy).
    Removable,
    /// Fixed media (internal disk, fixed virtual disk).
    Fixed,
    /// A network drive or mapped network share.
    Remote,
    /// An optical disc drive.
    CdRom,
    /// A RAM disk.
    RamDisk,
}

impl WindowsDriveType {
    /// Map a raw Win32 `GetDriveTypeW` return value to the neutral drive type.
    #[must_use]
    pub fn from_raw(raw: u32) -> Self {
        match raw {
            1 => Self::NoRootDir,
            2 => Self::Removable,
            3 => Self::Fixed,
            4 => Self::Remote,
            5 => Self::CdRom,
            6 => Self::RamDisk,
            _ => Self::Unknown,
        }
    }
}

/// One Windows volume as observed from the Win32 volume APIs, before neutral
/// conversion. Every field is plain data so conversion fixtures run on any OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeWindowsVolume {
    /// The mount point (`E:\` or a mounted folder root ending in `\`).
    pub mount_path: PathBuf,
    /// The Win32 drive type for the mount point.
    pub drive_type: WindowsDriveType,
    /// The volume GUID path (`\\?\Volume{GUID}\`) when Win32 reports one.
    pub volume_guid_path: Option<String>,
    /// The volume label reported by `GetVolumeInformationW`.
    pub label: Option<String>,
    /// Whether the volume is mounted read-only.
    pub read_only: bool,
    /// The filesystem name (for example `NTFS`, `exFAT`).
    pub file_system: Option<String>,
    /// The `QueryDosDeviceW` target for the mount point, when available.
    pub device_target: Option<String>,
}

/// Convert one native Windows observation into the neutral volume shape.
///
/// Every volume reports the identity the OS gave it: a volume GUID path is a
/// [`VolumeIdentitySource::StableVolumeId`], never a drive letter. A fixed
/// drive can still be removable media (many USB drives report `DRIVE_FIXED`
/// on Windows), so a Local volume keeps the GUID it observed too — that is
/// what lets the user reclassify a Library Path as Removable and have a
/// stable identity to match. A volume with no GUID path falls back to its
/// label only when it is removable/optical, and a mount path alone remains a
/// non-removable path identity.
#[must_use]
pub fn convert_windows_volume(native: &NativeWindowsVolume) -> ObservedVolume {
    let mount_path = native.mount_path.to_string_lossy().into_owned();
    let label = non_empty(native.label.as_deref());
    let kind = match native.drive_type {
        WindowsDriveType::Removable => VolumeKind::Removable,
        WindowsDriveType::Fixed | WindowsDriveType::RamDisk => VolumeKind::Local,
        WindowsDriveType::Remote => VolumeKind::Network,
        WindowsDriveType::CdRom => VolumeKind::Optical,
        WindowsDriveType::Unknown | WindowsDriveType::NoRootDir => VolumeKind::Unknown,
    };

    let identity = match kind {
        VolumeKind::Network => {
            let target =
                non_empty(native.device_target.as_deref()).unwrap_or_else(|| mount_path.clone());
            VolumeIdentity::new(VolumeIdentitySource::NetworkIdentity, target)
        }
        VolumeKind::Local | VolumeKind::Unknown => {
            // A fixed drive can still be removable media (many USB drives report
            // DRIVE_FIXED on Windows). Report the GUID the OS gave us so a
            // Library Path can be reclassified as Removable; the path stays the
            // identity only when no GUID exists.
            if let Some(guid) = native
                .volume_guid_path
                .as_deref()
                .and_then(canonical_volume_guid_path)
            {
                VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, guid)
            } else {
                VolumeIdentity::new(VolumeIdentitySource::LocalPath, mount_path)
            }
        }
        VolumeKind::Removable | VolumeKind::Optical => {
            if let Some(guid) = native
                .volume_guid_path
                .as_deref()
                .and_then(canonical_volume_guid_path)
            {
                VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, guid)
            } else if let Some(label) = &label {
                VolumeIdentity::new(VolumeIdentitySource::RemovableLabel, label.clone())
            } else {
                VolumeIdentity::new(VolumeIdentitySource::LocalPath, mount_path)
            }
        }
    };

    let mut volume = ObservedVolume::new(
        native.mount_path.clone(),
        kind,
        identity,
        WINDOWS_DEFAULT_POLICY,
    );
    volume.label = label;
    volume.read_only = native.read_only;
    volume
}

/// Canonicalize a Win32 volume GUID path to `\\?\Volume{<lowercase-guid>}\`.
///
/// Returns `None` for anything that is not a volume GUID root, including a
/// drive letter path, so a path spelling can never be mistaken for a stable
/// volume identity.
fn canonical_volume_guid_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix(r"\\?\Volume{")
        .or_else(|| trimmed.strip_prefix(r"\\?\volume{"))?;
    let (guid, tail) = rest.split_once('}')?;
    let guid = guid.trim();
    if guid.is_empty() || !(tail.is_empty() || tail == "\\") {
        return None;
    }
    Some(format!(r"\\?\Volume{{{}}}\", guid.to_ascii_lowercase()))
}

// --- Win32 observation leaf ------------------------------------------------

#[cfg(target_os = "windows")]
mod native {
    #![allow(unsafe_code)]

    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDriveTypeW, GetLogicalDriveStringsW,
        GetVolumeInformationW, GetVolumeNameForVolumeMountPointW, GetVolumePathNamesForVolumeNameW,
        QueryDosDeviceW,
    };

    use super::{NativeWindowsVolume, ObservedVolume, WindowsDriveType, convert_windows_volume};
    use crate::filesystem::volumes::convert::read_collection_marker;

    /// The Win32 `FILE_READ_ONLY_VOLUME` volume flag.
    const FILE_READ_ONLY_VOLUME_FLAG: u32 = 0x0008_0000;
    /// Buffer capacity for volume names / mount paths returned by Win32.
    const MAX_PATH_UNITS: usize = 260;
    /// Buffer capacity for `GetVolumeInformationW`'s filesystem name.
    const FILE_SYSTEM_NAME_UNITS: usize = 64;
    /// Buffer capacity for `QueryDosDeviceW`'s target list.
    const DOS_DEVICE_TARGET_UNITS: usize = 1024;
    /// Buffer capacity for `GetVolumePathNamesForVolumeNameW`'s path list.
    const VOLUME_PATH_NAMES_UNITS: usize = 1024;

    fn wide_units(len: usize) -> u32 {
        u32::try_from(len).unwrap_or(u32::MAX)
    }

    fn to_wide_null(text: &str) -> Vec<u16> {
        OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn wide_string(buffer: &[u16]) -> String {
        let end = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end])
    }

    /// Parse a Win32 multi-string (null-separated, double-null terminated).
    fn parse_multi_sz(buffer: &[u16]) -> Vec<String> {
        let mut strings = Vec::new();
        let mut current = Vec::new();
        for &unit in buffer {
            if unit == 0 {
                if current.is_empty() {
                    break;
                }
                strings.push(String::from_utf16_lossy(&current));
                current.clear();
            } else {
                current.push(unit);
            }
        }
        if !current.is_empty() {
            strings.push(String::from_utf16_lossy(&current));
        }
        strings
    }

    fn with_trailing_separator(path: &str) -> String {
        if path.ends_with('\\') {
            path.to_owned()
        } else {
            format!("{path}\\")
        }
    }

    fn is_drive_root(path: &str) -> bool {
        let bytes = path.as_bytes();
        bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\'
    }

    fn is_volume_guid_path(path: &str) -> bool {
        path.to_ascii_lowercase().starts_with(r"\\?\volume")
    }

    /// Enumerate `X:\` drive roots with `GetLogicalDriveStringsW`.
    fn logical_drive_roots() -> std::io::Result<Vec<String>> {
        // SAFETY: a null buffer with length 0 is the documented way to query
        // the required buffer size.
        let needed = unsafe { GetLogicalDriveStringsW(0, std::ptr::null_mut()) };
        if needed == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let capacity = usize::try_from(needed)
            .unwrap_or(MAX_PATH_UNITS)
            .saturating_add(1);
        let mut buffer = vec![0u16; capacity];
        // SAFETY: `buffer` is a writable allocation of `capacity` UTF-16 units
        // and the length is passed in units.
        let written =
            unsafe { GetLogicalDriveStringsW(wide_units(buffer.len()), buffer.as_mut_ptr()) };
        if written == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let written = usize::try_from(written)
            .unwrap_or(buffer.len())
            .min(buffer.len());
        buffer.truncate(written);
        Ok(parse_multi_sz(&buffer))
    }

    /// Enumerate mounted-folder roots for volumes that have no drive letter.
    ///
    /// The volume's own GUID path is skipped: it is an addressing name, not a
    /// distinct mount point beside a drive letter or folder mount.
    fn mounted_folder_roots(drive_roots: &[String]) -> Vec<String> {
        let mut folder_roots = Vec::new();
        let mut volume_name = [0u16; MAX_PATH_UNITS];
        // SAFETY: `volume_name` is a writable 260-unit buffer.
        let handle =
            unsafe { FindFirstVolumeW(volume_name.as_mut_ptr(), wide_units(volume_name.len())) };
        if handle == INVALID_HANDLE_VALUE {
            return folder_roots;
        }
        loop {
            let volume = wide_string(&volume_name);
            if !volume.is_empty() {
                let volume_wide = to_wide_null(&volume);
                let mut paths = vec![0u16; VOLUME_PATH_NAMES_UNITS];
                let mut required = 0u32;
                // SAFETY: `volume_wide` is null-terminated and `paths` is a
                // writable buffer whose length is passed in UTF-16 units.
                let ok = unsafe {
                    GetVolumePathNamesForVolumeNameW(
                        volume_wide.as_ptr(),
                        paths.as_mut_ptr(),
                        wide_units(paths.len()),
                        std::ptr::from_mut(&mut required),
                    )
                };
                if ok != 0 {
                    for path in parse_multi_sz(&paths) {
                        if is_drive_root(&path)
                            || is_volume_guid_path(&path)
                            || drive_roots
                                .iter()
                                .any(|existing| existing.eq_ignore_ascii_case(&path))
                            || folder_roots
                                .iter()
                                .any(|existing: &String| existing.eq_ignore_ascii_case(&path))
                        {
                            continue;
                        }
                        let path = with_trailing_separator(&path);
                        if !folder_roots
                            .iter()
                            .any(|existing: &String| existing.eq_ignore_ascii_case(&path))
                        {
                            folder_roots.push(path);
                        }
                    }
                }
            }
            // SAFETY: `handle` is the live FindFirstVolumeW handle and
            // `volume_name` is a writable 260-unit buffer.
            let more = unsafe {
                FindNextVolumeW(
                    handle,
                    volume_name.as_mut_ptr(),
                    wide_units(volume_name.len()),
                )
            };
            if more == 0 {
                break;
            }
        }
        // SAFETY: closes the FindFirstVolumeW handle exactly once.
        unsafe {
            FindVolumeClose(handle);
        }
        folder_roots
    }

    fn volume_guid_path_for(mount_point: &str) -> Option<String> {
        let mount_wide = to_wide_null(mount_point);
        let mut buffer = [0u16; MAX_PATH_UNITS];
        // SAFETY: `mount_wide` is null-terminated and `buffer` is writable
        // with its length passed in UTF-16 units.
        let ok = unsafe {
            GetVolumeNameForVolumeMountPointW(
                mount_wide.as_ptr(),
                buffer.as_mut_ptr(),
                wide_units(buffer.len()),
            )
        };
        if ok == 0 {
            return None;
        }
        let path = wide_string(&buffer);
        (!path.is_empty()).then_some(path)
    }

    fn volume_information(mount_point: &str) -> (Option<String>, Option<String>, bool) {
        let mount_wide = to_wide_null(mount_point);
        let mut volume_name = [0u16; MAX_PATH_UNITS];
        let mut file_system = [0u16; FILE_SYSTEM_NAME_UNITS];
        let mut serial_number = 0u32;
        let mut max_component_length = 0u32;
        let mut file_system_flags = 0u32;
        // SAFETY: all pointers are valid for the documented buffer lengths;
        // the optional out-pointers point to local variables.
        let ok = unsafe {
            GetVolumeInformationW(
                mount_wide.as_ptr(),
                volume_name.as_mut_ptr(),
                wide_units(volume_name.len()),
                std::ptr::from_mut(&mut serial_number),
                std::ptr::from_mut(&mut max_component_length),
                std::ptr::from_mut(&mut file_system_flags),
                file_system.as_mut_ptr(),
                wide_units(file_system.len()),
            )
        };
        if ok == 0 {
            return (None, None, false);
        }
        let label = wide_string(&volume_name);
        let fs = wide_string(&file_system);
        (
            (!label.is_empty()).then_some(label),
            (!fs.is_empty()).then_some(fs),
            file_system_flags & FILE_READ_ONLY_VOLUME_FLAG != 0,
        )
    }

    fn device_target(mount_point: &str) -> Option<String> {
        let device_name = mount_point.trim_end_matches('\\');
        if device_name.is_empty() || device_name.contains('\\') {
            // QueryDosDeviceW takes an MS-DOS device name such as `C:`, not a
            // mounted-folder path.
            return None;
        }
        let name_wide = to_wide_null(device_name);
        let mut buffer = vec![0u16; DOS_DEVICE_TARGET_UNITS];
        // SAFETY: `name_wide` is null-terminated and `buffer` is writable
        // with its capacity passed in UTF-16 units.
        let written = unsafe {
            QueryDosDeviceW(
                name_wide.as_ptr(),
                buffer.as_mut_ptr(),
                wide_units(buffer.len()),
            )
        };
        if written == 0 {
            return None;
        }
        let written = usize::try_from(written)
            .unwrap_or(buffer.len())
            .min(buffer.len());
        parse_multi_sz(&buffer[..written]).into_iter().next()
    }

    fn observe_mount_point(mount_point: &str) -> NativeWindowsVolume {
        let mount_point = with_trailing_separator(mount_point);
        let mount_wide = to_wide_null(&mount_point);
        // SAFETY: `mount_wide` is a null-terminated root path.
        let drive_type_raw = unsafe { GetDriveTypeW(mount_wide.as_ptr()) };
        let drive_type = WindowsDriveType::from_raw(drive_type_raw);
        let (label, file_system, read_only) = volume_information(&mount_point);
        NativeWindowsVolume {
            mount_path: PathBuf::from(&mount_point),
            drive_type,
            volume_guid_path: volume_guid_path_for(&mount_point),
            label,
            read_only,
            file_system,
            device_target: device_target(&mount_point),
        }
    }

    /// Observe the host's mounted Windows volumes.
    pub(super) fn observe() -> std::io::Result<Vec<ObservedVolume>> {
        let drive_roots = logical_drive_roots()?;
        let mut mount_points = drive_roots.clone();
        mount_points.extend(mounted_folder_roots(&drive_roots));
        Ok(mount_points
            .iter()
            .map(|mount_point| {
                let mut volume = convert_windows_volume(&observe_mount_point(mount_point));
                volume.marker_id = read_collection_marker(&volume.mount_path);
                volume
            })
            .collect())
    }
}

/// Observe the host's mounted Windows volumes.
#[cfg(target_os = "windows")]
pub(super) fn observe() -> std::io::Result<Vec<ObservedVolume>> {
    native::observe()
}
