//! Shared pure conversion rules for the volume adapters.
//!
//! Everything here is platform-neutral and compiled on every host: mount
//! option interpretation, network/pseudo filesystem classification, UUID
//! canonicalization, and the neutral snapshot diff. The per-platform modules
//! build plain native-shaped structs and delegate their decisions to these
//! helpers so the same rules are asserted on Windows, macOS, and Linux.

use std::path::Path;

use riff_library::domain::volume::{ObservedVolume, PathIdentityPolicy, VolumeChangeEvent};

/// The path identity policy a volume is assumed to have when no observation
/// supplied one — the one platform adapter fact every consumer reads
/// (`SystemVolumeObserver` defaults, `SqliteStore`'s legacy backfills, and the
/// Composition Root's injected `LibraryPaths` default). Windows and macOS
/// volumes are case-insensitive by default (macOS also normalization-
/// insensitive); other platforms compare exact bytes.
#[must_use]
pub fn platform_default_policy() -> PathIdentityPolicy {
    #[cfg(target_os = "windows")]
    {
        PathIdentityPolicy {
            case_insensitive: true,
            unicode_normalizing: false,
        }
    }
    #[cfg(target_os = "macos")]
    {
        PathIdentityPolicy {
            case_insensitive: true,
            unicode_normalizing: true,
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        PathIdentityPolicy::DEFAULT
    }
}

/// The hidden collection-marker file name at a volume root. Only an explicit
/// opt-in writes it; the observers read it best-effort when present.
pub const COLLECTION_MARKER_FILE: &str = ".riff-library";

/// Read the collection-marker id from `<mount>/.riff-library`, when present
/// and non-empty. Best-effort: missing or unreadable files mean no marker.
#[must_use]
pub fn read_collection_marker(mount_path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(mount_path.join(COLLECTION_MARKER_FILE)).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// The id a marker file's text names, when non-empty (pure, for conversion
/// helpers and tests).
#[must_use]
pub fn marker_id_from_text(text: Option<&str>) -> Option<String> {
    let trimmed = text?.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// The path-identity policy observed for a Windows volume by default.
///
/// Windows filesystems are case-insensitive and do not normalize Unicode.
pub const WINDOWS_DEFAULT_POLICY: PathIdentityPolicy = PathIdentityPolicy {
    case_insensitive: true,
    unicode_normalizing: false,
};

/// The path-identity policy observed for a macOS volume by default.
///
/// macOS volumes are case-insensitive and Unicode-normalizing (NFD).
pub const MACOS_DEFAULT_POLICY: PathIdentityPolicy = PathIdentityPolicy {
    case_insensitive: true,
    unicode_normalizing: true,
};

/// The path-identity policy observed for a Linux volume by default.
///
/// Linux mount points are case-sensitive and preserve the exact byte spelling.
pub const LINUX_DEFAULT_POLICY: PathIdentityPolicy = PathIdentityPolicy::DEFAULT;

/// Trim a native string field, treating an empty result as absent.
pub fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Canonicalize a volume UUID string: trimmed and ASCII lowercase.
///
/// macOS `diskutil` and Linux `/dev/disk/by-uuid` spell the same filesystem
/// UUID in different case; comparing the lowercase spelling keeps one stable
/// identity value per volume.
pub fn normalize_uuid(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

/// Lowercase filesystem-type prefixes that denote a network filesystem.
const NETWORK_FILESYSTEM_PREFIXES: &[&str] = &[
    "nfs",
    "cifs",
    "smb",
    "afp",
    "webdav",
    "davfs",
    "sshfs",
    "fuse.sshfs",
    "ceph",
    "gluster",
    "afs",
    "9p",
];

/// Virtual/pseudo filesystem types that are not a mounted volume a Library
/// Path could live on.
const PSEUDO_FILESYSTEMS: &[&str] = &[
    "proc",        // Linux procfs
    "sysfs",       // Linux sysfs
    "devtmpfs",    // Linux device tree
    "devpts",      // Linux pseudo terminals
    "tmpfs",       // memory-only mount
    "cgroup",      // Linux control groups
    "cgroup2",     // Linux unified control groups
    "pstore",      // persistent kernel log
    "securityfs",  // Linux security subsystem
    "debugfs",     // kernel debug
    "tracefs",     // ftrace
    "configfs",    // kernel configuration
    "fusectl",     // FUSE control
    "mqueue",      // POSIX message queues
    "hugetlbfs",   // huge pages
    "bpf",         // BPF filesystem
    "autofs",      // automounter control
    "rpc_pipefs",  // NFS client pipes
    "nsfs",        // namespaces
    "efivarfs",    // UEFI variables
    "ramfs",       // memory filesystem
    "overlay",     // container overlay root, not a user volume
    "squashfs",    // read-only image mount
    "devfs",       // macOS device tree
    "fdescfs",     // BSD file descriptors
    "linprocfs",   // BSD Linux proc compatibility
    "linsysfs",    // BSD Linux sys compatibility
    "kernfs",      // Linux kernel filesystem
    "selinuxfs",   // SELinux
    "binfmt_misc", // binary formats
    "nfsd",        // kernel NFS server control
    "map",         // macOS automount map
];

/// Whether a mount's filesystem type is a network filesystem.
///
/// The match is a lowercase prefix because mount tables spell variants as
/// `nfs`/`nfs4`, `cifs`/`smb3`/`smbfs`, `afpfs`, `fuse.sshfs`, and so on.
pub fn is_network_filesystem(filesystem: &str) -> bool {
    let filesystem = filesystem.trim().to_ascii_lowercase();
    if filesystem.is_empty() {
        return false;
    }
    NETWORK_FILESYSTEM_PREFIXES
        .iter()
        .any(|prefix| filesystem.starts_with(prefix))
}

/// Whether a mount's filesystem type is a virtual/pseudo filesystem that is
/// not a mounted volume a Library Path could live on.
pub fn is_pseudo_filesystem(filesystem: &str) -> bool {
    let filesystem = filesystem.trim().to_ascii_lowercase();
    PSEUDO_FILESYSTEMS.contains(&filesystem.as_str())
}

/// Whether a mount's filesystem type is an optical disc filesystem.
pub fn is_optical_filesystem(filesystem: &str) -> bool {
    let filesystem = filesystem.trim().to_ascii_lowercase();
    matches!(filesystem.as_str(), "iso9660" | "udf" | "cd9660" | "cdda")
}

/// Whether a mount's option list marks it read-only.
///
/// The last read-only/read-write token wins, matching how mount tables carry
/// overrides. Both Linux (`ro`/`rw`) and macOS (`read-only`/`read-read`)
/// spellings are recognized.
pub fn options_read_only(options: &[String]) -> bool {
    let mut read_only = false;
    for option in options {
        match option.trim().to_ascii_lowercase().as_str() {
            "ro" | "read-only" | "readonly" | "rdonly" => read_only = true,
            "rw" | "read-write" | "readwrite" => read_only = false,
            _ => {}
        }
    }
    read_only
}

/// Apply path-identity policy overrides carried by mount options.
///
/// `base` is the platform default policy. An option that names an override
/// wins; the last such option wins among several. Options that do not name a
/// path rule leave the base untouched.
pub fn policy_from_mount_options(
    base: PathIdentityPolicy,
    options: &[String],
) -> PathIdentityPolicy {
    let mut policy = base;
    for option in options {
        match option.trim().to_ascii_lowercase().as_str() {
            "case_insensitive" | "case-insensitive" | "ignorecase" | "casefold" => {
                policy.case_insensitive = true;
            }
            "case_sensitive" | "case-sensitive" | "noignorecase" => {
                policy.case_insensitive = false;
            }
            "unicode_normalizing" | "normalize" | "normalizing" => {
                policy.unicode_normalizing = true;
            }
            "no_unicode_normalization" | "no-normalize" | "no_normalize" | "nonormalize" => {
                policy.unicode_normalizing = false;
            }
            _ => {}
        }
    }
    policy
}

/// Diff two volume snapshots into the neutral change events.
///
/// A volume appearing at an empty mount path is [`VolumeChangeEvent::Mounted`],
/// a volume whose mount path is now occupied by a volume with a different
/// identity is [`VolumeChangeEvent::Replaced`], and a volume whose mount path
/// disappeared is [`VolumeChangeEvent::Unmounted`]. A volume whose identity is
/// unchanged at the same mount path produces no event, regardless of label or
/// read-only flag changes.
pub fn diff_volumes(
    previous: &[ObservedVolume],
    current: &[ObservedVolume],
) -> Vec<VolumeChangeEvent> {
    let mut events = Vec::new();
    for volume in current {
        match previous
            .iter()
            .find(|existing| existing.mount_path == volume.mount_path)
        {
            None => events.push(VolumeChangeEvent::Mounted {
                mount_path: volume.mount_path.clone(),
            }),
            Some(existing) if existing.identity != volume.identity => {
                events.push(VolumeChangeEvent::Replaced {
                    mount_path: volume.mount_path.clone(),
                });
            }
            Some(_) => {}
        }
    }
    for volume in previous {
        if !current
            .iter()
            .any(|candidate| candidate.mount_path == volume.mount_path)
        {
            events.push(VolumeChangeEvent::Unmounted {
                mount_path: volume.mount_path.clone(),
            });
        }
    }
    events
}
