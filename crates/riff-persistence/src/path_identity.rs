//! Library Path path-identity policy: stored data bits shared across crates.
//!
//! A volume's comparison rules are data carried by the Library Path record,
//! never inferred from the process OS. [`PathIdentityPolicy`] holds the two
//! rule bits; the comparison-key and membership functions that consume them
//! live in `riff_library::domain::path_identity`, where Unicode
//! normalization is available.
//!
//! The Windows verbatim-prefix peel lives here too, because it is pure string
//! work every layer needs and no layer owns: [`peel_verbatim_prefix`] is the
//! one shared boundary normalizer and [`display_path`] the one display
//! wrapper built on it.

use std::path::Path;

/// The longest plain path (in UTF-16 code units, the Windows path limit's
/// unit) the peel will convert to. `MAX_PATH` is 260 and includes the
/// terminating NUL, so a plain spelling of 260 units or more could not be
/// used as an ordinary Win32 path — it has to keep its verbatim form.
const MAX_PLAIN_PATH_UNITS: usize = 259;

/// Peel a Windows verbatim path spelling back to its plain form.
///
/// Only the two forms that have a plain equivalent are converted:
///
/// - `\\?\<drive>:\...` → `<drive>:\...`
/// - `\\?\UNC\server\share\...` → `\\server\share\...`
///
/// Every other `\\?\` form (`\\?\Volume{GUID}\...`, `\\?\GLOBALROOT...`,
/// device paths) has no plain equivalent and is returned unchanged. The
/// conversion is also refused when the plain result would not be usable as
/// a plain path: the verbatim form exists precisely for paths that do not
/// fit the ordinary length limit, so a long path keeps its prefix (a
/// conservative, dependency-free version of the same rule `dunce` applies).
///
/// This is pure string work: no filesystem access, no OS-conditional
/// behavior, and an identity value is never passed through it.
#[must_use]
pub fn peel_verbatim_prefix(raw: &str) -> String {
    let Some(rest) = raw.strip_prefix(r"\\?\") else {
        return raw.to_owned();
    };
    let converted = if let Some(unc) = rest.strip_prefix(r"UNC\")
        && is_unc_target(unc)
    {
        format!(r"\\{unc}")
    } else if is_drive_path(rest) {
        rest.to_owned()
    } else {
        return raw.to_owned();
    };
    if converted.encode_utf16().count() > MAX_PLAIN_PATH_UNITS {
        return raw.to_owned();
    }
    converted
}

/// Whether `rest` (what follows `\\?\`) starts a drive-letter path: a single
/// ASCII letter, a colon, then a separator (`C:\...`).
fn is_drive_path(rest: &str) -> bool {
    let bytes = rest.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// Whether `unc` (what follows `\\?\UNC\`) names at least a server and a
/// share (`server\share...`): a bare server or an empty target has no plain
/// UNC equivalent and is refused.
fn is_unc_target(unc: &str) -> bool {
    let mut parts = unc.split('\\');
    let server = parts.next().unwrap_or_default();
    let share = parts.next().unwrap_or_default();
    !server.is_empty() && !share.is_empty()
}

/// The path as a person reads it: Windows' verbatim prefixes that have a
/// plain equivalent (`\\?\<drive>:\...` and `\\?\UNC\...`) are peeled off
/// through [`peel_verbatim_prefix`], because they are a filesystem detail,
/// not part of where the file lives.
#[must_use]
pub fn display_path(path: &Path) -> String {
    peel_verbatim_prefix(&path.to_string_lossy())
}

/// How a raw path is folded into its comparison key.
///
/// A value of this type is recorded beside a Library Path and passed
/// explicitly to every path comparison; the process OS never decides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PathIdentityPolicy {
    /// Fold case before comparing (case-insensitive volumes).
    pub case_insensitive: bool,
    /// Compare Unicode canonical equivalents as equal (normalizing volumes).
    pub unicode_normalizing: bool,
}

impl Default for PathIdentityPolicy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl PathIdentityPolicy {
    /// The bit pattern reserved for callers that hold no volume observation:
    /// exact bytes, no case folding, no Unicode normalization.
    pub const DEFAULT: Self = Self {
        case_insensitive: false,
        unicode_normalizing: false,
    };

    /// Pack the policy into one byte: `case_insensitive` is bit 0 and
    /// `unicode_normalizing` is bit 1.
    #[must_use]
    pub const fn bits(self) -> u8 {
        (self.case_insensitive as u8) | ((self.unicode_normalizing as u8) << 1)
    }

    /// Unpack a policy from its stored byte. Bits above the two rule bits
    /// are ignored, so older readers and newer writers do not corrupt each
    /// other's unknown flags.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self {
            case_insensitive: bits & 1 != 0,
            unicode_normalizing: bits & 2 != 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PathIdentityPolicy, display_path, peel_verbatim_prefix};
    use std::path::Path;

    #[test]
    fn peel_converts_drive_letter_and_unc_verbatim_paths() {
        assert_eq!(peel_verbatim_prefix(r"\\?\C:\Music"), r"C:\Music");
        assert_eq!(
            peel_verbatim_prefix(r"\\?\D:\Music\Neon\a.flac"),
            r"D:\Music\Neon\a.flac"
        );
        assert_eq!(
            peel_verbatim_prefix(r"\\?\UNC\server\share"),
            r"\\server\share"
        );
        assert_eq!(
            peel_verbatim_prefix(r"\\?\UNC\server\share\Music\a.flac"),
            r"\\server\share\Music\a.flac"
        );
    }

    #[test]
    fn peel_leaves_every_other_verbatim_form_unchanged() {
        for raw in [
            r"\\?\Volume{6f9a7c1e-2b3d-4f5a-9c8e-1a2b3c4d5e6f}\Music",
            r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy1\Music",
            r"\\?\PIPE\name",
            r"\\?\C:",
            r"\\?\C",
            r"\\?\1:\Music",
            r"\\?\Volume",
            r"\\?\UNC\",
            r"\\?\UNC\server",
            r"\\?\UNC\\share",
        ] {
            assert_eq!(peel_verbatim_prefix(raw), raw, "raw: {raw}");
        }
    }

    #[test]
    fn peel_leaves_plain_and_unrelated_paths_unchanged() {
        for raw in [
            r"C:\Music\Neon\a.flac",
            r"\\server\share\Music",
            "/music/a.flac",
            "",
        ] {
            assert_eq!(peel_verbatim_prefix(raw), raw, "raw: {raw}");
        }
    }

    #[test]
    fn peel_refuses_a_plain_result_that_would_not_fit_the_plain_limit() {
        // 259 UTF-16 units after peeling is the last usable plain length.
        let at_limit = format!(r"\\?\C:\{}", "a".repeat(259 - 3));
        assert_eq!(peel_verbatim_prefix(&at_limit), &at_limit[4..]);
        // One more unit and the plain form could not be used, so it stays verbatim.
        let over_limit = format!(r"\\?\C:\{}", "a".repeat(260 - 3));
        assert_eq!(peel_verbatim_prefix(&over_limit), over_limit);
        // The same guard applies to a UNC spelling.
        let unc_over = format!(r"\\?\UNC\server\share\{}", "a".repeat(300));
        assert_eq!(peel_verbatim_prefix(&unc_over), unc_over);
    }

    #[test]
    fn display_path_is_the_peel_of_the_lossy_string() {
        assert_eq!(
            display_path(Path::new(r"\\?\C:\Music\Neon\a.flac")),
            r"C:\Music\Neon\a.flac"
        );
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\server\share\a.flac")),
            r"\\server\share\a.flac"
        );
        assert_eq!(display_path(Path::new("/music/a.flac")), "/music/a.flac");
        assert_eq!(
            display_path(Path::new(r"\\?\Volume{abc}\Music")),
            r"\\?\Volume{abc}\Music",
            "a volume-GUID root is an identity spelling, never peeled"
        );
    }

    #[test]
    fn bits_pack_each_rule_into_its_documented_bit() {
        let cases = [
            (PathIdentityPolicy::DEFAULT, 0),
            (
                PathIdentityPolicy {
                    case_insensitive: true,
                    unicode_normalizing: false,
                },
                1,
            ),
            (
                PathIdentityPolicy {
                    case_insensitive: false,
                    unicode_normalizing: true,
                },
                2,
            ),
            (
                PathIdentityPolicy {
                    case_insensitive: true,
                    unicode_normalizing: true,
                },
                3,
            ),
        ];
        for (policy, expected) in cases {
            assert_eq!(policy.bits(), expected);
            assert_eq!(PathIdentityPolicy::from_bits(expected), policy);
        }
    }

    #[test]
    fn from_bits_ignores_unknown_high_bits() {
        for (raw, expected) in [(0xff, 3), (0x04, 0), (0xfd, 1), (0xfe, 2)] {
            assert_eq!(PathIdentityPolicy::from_bits(raw).bits(), expected);
        }
    }
}
