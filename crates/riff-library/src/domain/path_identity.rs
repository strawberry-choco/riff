//! Library Path path identity: comparison key and membership rules.
//!
//! [`PathIdentityPolicy`] is the stored data
//! ([`riff_persistence::path_identity`]); this module owns the functions that
//! turn a raw path spelling into a comparison key and answer component-boundary
//! membership from that key. Nothing here reads the Store or the filesystem
//! and nothing infers a policy from the process OS: the caller passes the
//! policy observed for the volume beside the raw spelling it wants compared.
//!
//! Normalization runs in this fixed order:
//!
//! 1. every `\` becomes `/`;
//! 2. repeated `/` collapse to one;
//! 3. trailing `/` is stripped, except for a lone root `/` or a drive root
//!    such as `c:/`;
//! 4. if `case_insensitive`, Unicode full lowercase;
//! 5. if `unicode_normalizing`, Unicode NFC.
//!
//! The raw spelling is never changed by these functions; callers keep the raw
//! text for Store reads and display and store only the derived key beside it.

use unicode_normalization::UnicodeNormalization;

pub use riff_persistence::path_identity::PathIdentityPolicy;

/// Normalize `raw` into its comparison key under `policy`.
///
/// Separators become `/`, repeated separators collapse, and a trailing
/// separator is removed except for a lone root `/` or a drive root such as
/// `c:/`. Then `policy` decides whether the key is lowercased (Unicode full
/// lowercase) and/or NFC-normalized. The raw spelling is not modified.
#[must_use]
pub fn path_key(raw: &str, policy: PathIdentityPolicy) -> String {
    let mut key = normalize_separators(raw);
    if policy.case_insensitive {
        key = key.to_lowercase();
    }
    if policy.unicode_normalizing {
        key = key.nfc().collect();
    }
    key
}

fn normalize_separators(raw: &str) -> String {
    // One pass: map `\` to `/` and drop every `/` that follows a separator.
    let mut normalized = String::with_capacity(raw.len());
    let mut previous_slash = false;
    for c in raw.chars() {
        if c == '/' || c == '\\' {
            if !previous_slash {
                normalized.push('/');
            }
            previous_slash = true;
        } else {
            normalized.push(c);
            previous_slash = false;
        }
    }
    let is_lone_root = normalized == "/";
    let is_drive_root = normalized.len() == 3
        && normalized.as_bytes()[0].is_ascii_alphabetic()
        && normalized.as_bytes()[1] == b':'
        && normalized.as_bytes()[2] == b'/';
    if !is_lone_root && !is_drive_root {
        while normalized.ends_with('/') {
            normalized.pop();
        }
    }
    normalized
}

/// Inclusive lower prefix and exclusive upper bound for an indexed range scan
/// over `path_key` (`lower <= key < upper`).
///
/// `root_key` is a key produced by [`path_key`]. A root key that does not end
/// in `/` gets `/` appended for the lower prefix, so the range holds every
/// descendant key but not the root key itself (a caller that also wants the
/// root row matches `key = root_key` beside it). A root key that already ends
/// in `/` (`/`, `c:/`) is its own lower prefix, so every key under it falls
/// in the range. The exclusive upper bound is the lower prefix with its final
/// `/` moved to `0` (the next byte after `/` in ASCII). Callers still apply
/// [`key_is_within`] to filter out keys that reach the range without a
/// component boundary.
#[must_use]
pub fn key_prefix_range(root_key: &str) -> (String, String) {
    let lower = if root_key.is_empty() || root_key.ends_with('/') {
        root_key.to_string()
    } else {
        format!("{root_key}/")
    };
    let upper = if lower.is_empty() {
        // An empty root admits the empty key and every absolute key (`/...`).
        // `/` sorts just below `0`, so `0` is an exclusive upper bound for
        // both; the range may include other keys below `0`, which callers
        // filter with [`key_is_within`].
        "0".to_string()
    } else {
        let mut upper = lower.clone();
        // `lower` always ends in `/` here: either it already did, or it was
        // just appended above.
        upper.pop();
        upper.push('0');
        upper
    };
    (lower, upper)
}

/// Whether `candidate_key` is `root_key` itself or a descendant of it.
///
/// Both arguments are keys already computed by [`path_key`]. Membership is at
/// a component boundary: a root key that does not end in `/` matches only the
/// identical key or a key that continues it with `/`, so `m:/music` never
/// contains `m:/music2/a.flac`. A root key that already ends in `/` (`/` or
/// `c:/`) is a root prefix and matches any key that starts with it.
#[must_use]
pub fn key_is_within(root_key: &str, candidate_key: &str) -> bool {
    if candidate_key == root_key {
        return true;
    }
    if root_key.ends_with('/') {
        return candidate_key.starts_with(root_key);
    }
    candidate_key
        .strip_prefix(root_key)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Convenience wrapper: compute both keys under `policy` and test
/// component-boundary membership with [`key_is_within`].
#[must_use]
pub fn is_within(root_raw: &str, candidate_raw: &str, policy: PathIdentityPolicy) -> bool {
    let root_key = path_key(root_raw, policy);
    let candidate_key = path_key(candidate_raw, policy);
    key_is_within(&root_key, &candidate_key)
}

/// Replace the root prefix of `raw` with `new_root_raw` when `raw` lies
/// within `old_root_raw` under `policy` at a component boundary.
///
/// Returns `None` when the policy key of `raw` is not within the policy key
/// of `old_root_raw` (see [`key_is_within`]). Membership is decided through
/// the policy keys — never a byte prefix or raw equality — so a stored
/// spelling differing from the root by case or Unicode form on a folding
/// volume is included, while a sibling such as `m:/music2` is not.
///
/// The returned path keeps the raw spelling of the remainder below the root
/// (`Artist/Track.FLAC`, separators and case untouched); only the matched
/// root prefix is replaced by `new_root_raw`. Separator runs at the new
/// boundary collapse to one separator, using the new root's own separator
/// style when it has one.
///
/// This is pure text and policy work: it reads no Store and no filesystem.
#[must_use]
pub fn relocate_raw_path(
    raw: &str,
    old_root_raw: &str,
    new_root_raw: &str,
    policy: PathIdentityPolicy,
) -> Option<String> {
    let raw_key = path_key(raw, policy);
    let old_key = path_key(old_root_raw, policy);
    if !key_is_within(&old_key, &raw_key) {
        return None;
    }
    // A filesystem-root old root ("/") contains every absolute raw path; its
    // remainder is the raw path with its leading separator run trimmed.
    if old_key == "/" {
        return Some(join_relocated(new_root_raw, raw));
    }
    let old_parts = RawPathParts::new(old_root_raw);
    let raw_parts = RawPathParts::new(raw);
    if old_parts.components.is_empty() {
        return (raw_key == old_key).then(|| join_relocated(new_root_raw, ""));
    }
    if raw_parts.is_absolute != old_parts.is_absolute {
        return None;
    }
    if raw_parts.components.len() < old_parts.components.len() {
        return None;
    }
    let matches_prefix = raw_parts.components.iter().zip(&old_parts.components).all(
        |(raw_component, old_component)| {
            path_key(raw_component, policy) == path_key(old_component, policy)
        },
    );
    if !matches_prefix {
        return None;
    }
    let matched = old_parts.components.len();
    if raw_parts.components.len() == matched {
        return Some(join_relocated(new_root_raw, ""));
    }
    let boundary = raw_parts.spans[matched - 1].1;
    Some(join_relocated(new_root_raw, &raw[boundary..]))
}

/// The raw components of a path (separator runs delimited) with their byte
/// spans in the original spelling, plus whether the path starts with a
/// separator.
struct RawPathParts<'a> {
    components: Vec<&'a str>,
    spans: Vec<(usize, usize)>,
    is_absolute: bool,
}

impl<'a> RawPathParts<'a> {
    fn new(raw: &'a str) -> Self {
        let mut components = Vec::new();
        let mut spans = Vec::new();
        let mut start: Option<usize> = None;
        for (index, ch) in raw.char_indices() {
            if ch == '/' || ch == '\\' {
                if let Some(begin) = start.take() {
                    components.push(&raw[begin..index]);
                    spans.push((begin, index));
                }
            } else if start.is_none() {
                start = Some(index);
            }
        }
        if let Some(begin) = start {
            components.push(&raw[begin..]);
            spans.push((begin, raw.len()));
        }
        Self {
            components,
            spans,
            is_absolute: raw.starts_with('/') || raw.starts_with('\\'),
        }
    }
}

/// Join `new_root_raw` and the raw remainder slice with one boundary
/// separator, preserving the remainder's own spelling below the boundary.
fn join_relocated(new_root_raw: &str, remainder_raw: &str) -> String {
    let root = new_root_raw.trim_end_matches(['/', '\\']);
    let remainder = remainder_raw.trim_start_matches(['/', '\\']);
    if remainder.is_empty() {
        if root.is_empty() && new_root_raw.starts_with(['/', '\\']) {
            return new_root_raw.to_string();
        }
        return root.to_string();
    }
    let separator = if new_root_raw.ends_with(['/', '\\']) {
        new_root_raw.chars().last().unwrap_or('/')
    } else if root.contains('\\') && !root.contains('/') {
        '\\'
    } else if root.contains('/') && !root.contains('\\') {
        '/'
    } else {
        remainder_raw
            .chars()
            .next()
            .filter(|ch| *ch == '/' || *ch == '\\')
            .unwrap_or('/')
    };
    let mut result = String::with_capacity(root.len() + remainder.len() + 1);
    result.push_str(root);
    result.push(separator);
    result.push_str(remainder);
    result
}

#[cfg(test)]
mod tests {
    use super::{
        PathIdentityPolicy, is_within, key_is_within, key_prefix_range, path_key, relocate_raw_path,
    };

    const EXACT: PathIdentityPolicy = PathIdentityPolicy::DEFAULT;
    const CASE_INSENSITIVE: PathIdentityPolicy = PathIdentityPolicy {
        case_insensitive: true,
        unicode_normalizing: false,
    };
    const NORMALIZING: PathIdentityPolicy = PathIdentityPolicy {
        case_insensitive: false,
        unicode_normalizing: true,
    };
    const CASE_INSENSITIVE_NORMALIZING: PathIdentityPolicy = PathIdentityPolicy {
        case_insensitive: true,
        unicode_normalizing: true,
    };

    #[test]
    fn path_key_normalizes_separators_and_trailing_separators() {
        let cases: &[(&str, &str)] = &[
            // Mixed separators become `/`.
            ("M:\\music\\a.flac", "M:/music/a.flac"),
            ("M:/music\\a.flac", "M:/music/a.flac"),
            // Repeated separators collapse, including mixed runs.
            ("/mnt//usb///music", "/mnt/usb/music"),
            ("M:\\\\music\\\\album", "M:/music/album"),
            ("M:\\/\\music", "M:/music"),
            // Trailing separators are stripped.
            ("/mnt/usb/music/", "/mnt/usb/music"),
            ("/mnt/usb/music///", "/mnt/usb/music"),
            ("M:\\music\\", "M:/music"),
            ("M:\\music///", "M:/music"),
            // Lone roots and drive roots keep their final `/`.
            ("/", "/"),
            ("///", "/"),
            ("\\", "/"),
            ("M:\\", "M:/"),
            ("M:/", "M:/"),
            ("M:\\\\", "M:/"),
            // Empty stays empty.
            ("", ""),
        ];
        for (raw, expected) in cases {
            assert_eq!(path_key(raw, EXACT), *expected, "raw {raw:?}");
            assert_eq!(path_key(raw, CASE_INSENSITIVE), expected.to_lowercase());
        }
    }

    #[test]
    fn path_key_case_insensitive_folds_mixed_case() {
        let root_upper = path_key("N:\\Music", CASE_INSENSITIVE);
        let root_lower = path_key("n:\\music", CASE_INSENSITIVE);
        assert_eq!(root_upper, "n:/music");
        assert_eq!(root_upper, root_lower);

        let file_upper = path_key("M:\\Music\\Artist\\Track.FLAC", CASE_INSENSITIVE);
        let file_lower = path_key("m:\\music\\artist\\track.flac", CASE_INSENSITIVE);
        assert_eq!(file_upper, "m:/music/artist/track.flac");
        assert_eq!(file_upper, file_lower);

        // The drive letter folds too.
        assert_eq!(path_key("M:\\", CASE_INSENSITIVE), "m:/");
        assert_eq!(path_key("m:\\", CASE_INSENSITIVE), "m:/");
    }

    #[test]
    fn path_key_case_sensitive_preserves_distinct_case() {
        assert_eq!(path_key("M:\\Music\\Artist", EXACT), "M:/Music/Artist");
        assert_ne!(path_key("M:\\Music", EXACT), path_key("m:\\music", EXACT));
        assert_ne!(
            path_key("M:\\Music\\Track.flac", EXACT),
            path_key("M:\\Music\\track.flac", EXACT)
        );
        assert_ne!(path_key("M:\\", EXACT), path_key("m:\\", EXACT));
    }

    #[test]
    fn path_key_unicode_normalizing_treats_canonical_equivalents_as_equal() {
        // U+00E9 (precomposed é) vs "e" + U+0301 (decomposed).
        let precomposed = "/Volumes/My Disc/Caf\u{00e9}/Track.flac";
        let decomposed = "/Volumes/My Disc/Cafe\u{0301}/Track.flac";
        assert_eq!(
            path_key(precomposed, NORMALIZING),
            path_key(decomposed, NORMALIZING)
        );
        // The normalizing key is the NFC form, not either raw spelling.
        assert_eq!(
            path_key(decomposed, NORMALIZING),
            "/Volumes/My Disc/Caf\u{00e9}/Track.flac"
        );
        // Uppercase É: U+00C9 vs "E" + U+0301.
        assert_eq!(
            path_key("/Music/\u{00c9}l\u{00e9}phant", NORMALIZING),
            path_key("/Music/E\u{0301}le\u{0301}phant", NORMALIZING)
        );
    }

    #[test]
    fn path_key_without_normalization_keeps_precomposed_and_decomposed_apart() {
        let precomposed = "/Volumes/My Disc/Caf\u{00e9}/Track.flac";
        let decomposed = "/Volumes/My Disc/Cafe\u{0301}/Track.flac";
        assert_ne!(path_key(precomposed, EXACT), path_key(decomposed, EXACT));
        assert_ne!(
            path_key(precomposed, CASE_INSENSITIVE),
            path_key(decomposed, CASE_INSENSITIVE)
        );
        // Normalization off means the raw precomposed spelling survives.
        assert_eq!(
            path_key(precomposed, EXACT),
            "/Volumes/My Disc/Caf\u{00e9}/Track.flac"
        );
    }

    #[test]
    fn path_key_case_insensitive_normalizing_lowercases_before_nfc() {
        // U+00C9 lowercases to U+00E9; decomposed E + U+0301 lowercases to
        // e + U+0301, and both NFC to U+00E9.
        let upper_precomposed = "/Volumes/My Disc/Caf\u{00c9}/Track.flac";
        let lower_decomposed = "/Volumes/My Disc/cafe\u{0301}/track.flac";
        assert_eq!(
            path_key(upper_precomposed, CASE_INSENSITIVE_NORMALIZING),
            path_key(lower_decomposed, CASE_INSENSITIVE_NORMALIZING)
        );
        assert_eq!(
            path_key(upper_precomposed, CASE_INSENSITIVE_NORMALIZING),
            "/volumes/my disc/caf\u{00e9}/track.flac"
        );
    }

    #[test]
    fn path_key_full_lowercase_handles_multi_character_mappings() {
        // U+0130 (İ) full-lowercases to "i" + U+0307; NFC does not compose it
        // back to a precomposed character.
        let dotted = path_key("/Music/\u{0130}stanbul", CASE_INSENSITIVE);
        assert_eq!(dotted, "/music/i\u{0307}stanbul");
        // U+1E9E (ẞ) full-lowercases to U+00DF (ß), one character.
        assert_eq!(
            path_key("/Music/STRASSE\u{1e9e}", CASE_INSENSITIVE),
            "/music/strasse\u{00df}"
        );
    }

    #[test]
    fn path_key_platform_shapes() {
        let cases: &[(&str, &str)] = &[
            // Windows drive letter.
            ("N:\\music\\a.flac", "N:/music/a.flac"),
            // Windows mounted folder (a drive-mounted NTFS directory).
            (
                "C:\\Mounts\\Vacation Drive\\Music\\a.flac",
                "C:/Mounts/Vacation Drive/Music/a.flac",
            ),
            // Windows volume GUID path (the repeated leading separators
            // collapse like any other run).
            (
                "\\\\?\\Volume{6f9a7c1e-2b3d-4f5a-9c8e-1a2b3c4d5e6f}\\Music\\a.flac",
                "/?/Volume{6f9a7c1e-2b3d-4f5a-9c8e-1a2b3c4d5e6f}/Music/a.flac",
            ),
            // macOS mounted volume.
            (
                "/Volumes/Vacation Drive/Music/a.flac",
                "/Volumes/Vacation Drive/Music/a.flac",
            ),
            // macOS system root.
            ("/", "/"),
            // Linux user mount root.
            (
                "/media/alice/USB Music/Artist/a.flac",
                "/media/alice/USB Music/Artist/a.flac",
            ),
            ("/run/media/alice/USB/", "/run/media/alice/USB"),
        ];
        for (raw, expected) in cases {
            assert_eq!(path_key(raw, EXACT), *expected, "raw {raw:?}");
        }
    }

    #[test]
    fn is_within_case_insensitive_root_with_mixed_case_files() {
        let root = "N:\\Music";
        for candidate in [
            "N:\\Music",
            "N:\\Music\\",
            "n:\\music",
            "n:/music/",
            "N:\\Music\\Artist\\Track.FLAC",
            "n:\\MUSIC\\artist\\track.flac",
            "N:/Music/Artist/Track.flac",
        ] {
            assert!(
                is_within(root, candidate, CASE_INSENSITIVE),
                "{candidate:?} should be within {root:?}"
            );
        }
        // Mixed-case root spelling too.
        assert!(is_within(
            "n:/MuSiC/",
            "N:\\MUSIC\\a.flac",
            CASE_INSENSITIVE
        ));
    }

    #[test]
    fn is_within_case_sensitive_volumes_keep_distinct_names_apart() {
        let root = "/Volumes/Archive/Music";
        assert!(is_within(root, "/Volumes/Archive/Music", EXACT));
        assert!(is_within(root, "/Volumes/Archive/Music/a.flac", EXACT));
        assert!(!is_within(root, "/Volumes/Archive/music/a.flac", EXACT));
        assert!(!is_within(
            "/Volumes/Archive/Music",
            "/Volumes/Archive/MUSIC/a.flac",
            EXACT
        ));
        assert!(is_within("M:\\Music", "M:\\Music\\A.flac", EXACT));
        assert!(!is_within("M:\\Music", "M:\\music\\A.flac", EXACT));
        assert!(!is_within("M:\\Music", "m:\\Music\\A.flac", EXACT));
        assert!(is_within("/Music/Track", "/Music/Track", EXACT));
        assert!(is_within("/Music/Track", "/Music/Track/a.flac", EXACT));
        assert!(!is_within("/Music/Track", "/Music/track/a.flac", EXACT));
    }

    #[test]
    fn is_within_unicode_normalizing_volume_matches_canonical_equivalents() {
        let precomposed = "/Volumes/My Disc/Caf\u{00e9}";
        let decomposed = "/Volumes/My Disc/Cafe\u{0301}";
        assert!(is_within(precomposed, decomposed, NORMALIZING));
        assert!(is_within(decomposed, precomposed, NORMALIZING));
        assert!(is_within(
            precomposed,
            "/Volumes/My Disc/Cafe\u{0301}/Track.flac",
            NORMALIZING
        ));
        assert!(is_within(
            "/Volumes/My Disc/Cafe\u{0301}",
            "/Volumes/My Disc/Caf\u{00e9}/Track.flac",
            NORMALIZING
        ));
        // Without normalization the spellings stay distinct, while a
        // candidate that spells the root the same way still matches.
        assert!(!is_within(precomposed, decomposed, EXACT));
        assert!(!is_within(decomposed, precomposed, EXACT));
        assert!(is_within(
            decomposed,
            "/Volumes/My Disc/Cafe\u{0301}/a.flac",
            EXACT
        ));
        assert!(!is_within(
            decomposed,
            "/Volumes/My Disc/Caf\u{00e9}/a.flac",
            EXACT
        ));
    }

    #[test]
    fn is_within_never_uses_a_bare_byte_prefix() {
        // Sibling prefix trap on each platform shape.
        assert!(!is_within(
            "M:\\music",
            "M:\\music2\\a.flac",
            CASE_INSENSITIVE
        ));
        assert!(!is_within(
            "/Volumes/My Disc/Music",
            "/Volumes/My Disc/Music2/a.flac",
            EXACT
        ));
        assert!(!is_within(
            "/media/alice/USB",
            "/media/alice/USB2/a.flac",
            EXACT
        ));
        assert!(!is_within(
            "/mnt/usb/mus",
            "/mnt/usb/music/a.flac",
            CASE_INSENSITIVE
        ));
        assert!(!is_within(
            "/mnt/usb/music-archive",
            "/mnt/usb/music-archive2/a.flac",
            EXACT
        ));
        // A prefix that ends mid-component.
        assert!(!is_within("m:/music", "m:/music2", CASE_INSENSITIVE));
        assert!(!is_within("m:/music", "m:/music.flac", CASE_INSENSITIVE));
    }

    #[test]
    fn is_within_distinguishes_macos_mount_name_changes() {
        let old_mount = "/Volumes/Vacation Drive/Music";
        assert!(is_within(
            old_mount,
            "/Volumes/Vacation Drive/Music/a.flac",
            CASE_INSENSITIVE_NORMALIZING
        ));
        // The same drive mounted under a different name is a different root.
        assert!(!is_within(
            old_mount,
            "/Volumes/Vacation Drive 1/Music/a.flac",
            CASE_INSENSITIVE_NORMALIZING
        ));
        // Duplicate mount names on macOS get a numeric suffix; that is a
        // different root, not a descendant.
        assert!(!is_within(
            old_mount,
            "/Volumes/Vacation Drive 2/Music/a.flac",
            CASE_INSENSITIVE_NORMALIZING
        ));
        assert!(!is_within(
            "/Volumes/Music",
            "/Volumes/Music 1/a.flac",
            CASE_INSENSITIVE_NORMALIZING
        ));
        assert!(!is_within(
            "/Volumes/Music",
            "/Volumes/Music2/a.flac",
            CASE_INSENSITIVE_NORMALIZING
        ));
    }

    #[test]
    fn is_within_handles_roots_that_keep_their_trailing_separator() {
        // POSIX root contains every absolute path, never a relative one.
        assert!(is_within("/", "/Volumes/My Disc/Music/a.flac", EXACT));
        assert!(is_within("/", "/", EXACT));
        assert!(!is_within("/", "Volumes/My Disc", EXACT));
        assert!(!is_within("/mnt/usb", "/mnt/usb2/a.flac", EXACT));

        // Windows drive root covers the whole drive, under its own spelling
        // and, when case-insensitive, under any drive-letter case.
        assert!(is_within("M:\\", "M:\\Music\\a.flac", EXACT));
        assert!(is_within("M:\\", "M:/", EXACT));
        assert!(is_within("M:\\", "M:\\", EXACT));
        assert!(!is_within("M:\\", "N:\\Music\\a.flac", EXACT));
        assert!(is_within("M:\\", "m:\\Music\\a.flac", CASE_INSENSITIVE));
        assert!(!is_within("M:\\", "m:\\Music\\a.flac", EXACT));
        assert!(is_within(
            "C:\\Mounts\\Vacation Drive\\Music\\",
            "C:\\Mounts\\Vacation Drive\\Music\\a.flac",
            EXACT
        ));

        // A root key ending in `/` accumulates any key under it.
        assert!(key_is_within("m:/", "m:/music/a.flac"));
        assert!(!key_is_within("m:/", "n:/music/a.flac"));
    }

    #[test]
    fn is_within_compares_with_the_same_policy_on_both_sides() {
        // A case-insensitive root on a case-sensitive policy does not match a
        // case-different candidate even though one side would fold.
        assert!(!is_within("m:\\music", "M:\\Music\\a.flac", EXACT));
        assert!(is_within(
            "m:\\music",
            "M:\\Music\\a.flac",
            CASE_INSENSITIVE
        ));
        // Different policies on the two raw sides are resolved by passing one
        // policy to the call.
        assert!(is_within(
            "m:/music",
            "M:/Music/a.flac",
            CASE_INSENSITIVE_NORMALIZING
        ));
    }

    #[test]
    fn is_within_does_not_match_a_parent_or_an_unrelated_path() {
        assert!(!is_within("/mnt/usb/music/album", "/mnt/usb/music", EXACT));
        assert!(!is_within("/mnt/usb/music", "/mnt/usb/other/a.flac", EXACT));
        assert!(!is_within(
            "M:\\music",
            "N:\\music\\a.flac",
            CASE_INSENSITIVE
        ));
        assert!(!is_within(
            "\\\\server-a\\share\\music",
            "\\\\server-b\\share\\music\\a.flac",
            CASE_INSENSITIVE
        ));
        assert!(!is_within(
            "/Volumes/DriveA/Music",
            "/Volumes/DriveB/Music/a.flac",
            CASE_INSENSITIVE
        ));
    }

    #[test]
    fn key_prefix_range_follows_membership_on_computed_keys() {
        // Non-root roots: the range holds the root itself, a descendant, and
        // excludes a sibling that shares the raw prefix.
        let cases: &[(&str, &str, &str, PathIdentityPolicy)] = &[
            (
                "M:\\music",
                "M:\\Music\\a.flac",
                "M:\\music2\\a.flac",
                CASE_INSENSITIVE,
            ),
            (
                "/Volumes/My Disc/Music",
                "/Volumes/My Disc/Music/album/a.flac",
                "/Volumes/My Disc/Music 2/a.flac",
                CASE_INSENSITIVE_NORMALIZING,
            ),
            (
                "/media/alice/USB",
                "/media/alice/USB/a.flac",
                "/media/alice/USB2/a.flac",
                EXACT,
            ),
            (
                "/mnt/usb/mus",
                "/mnt/usb/mus/a.flac",
                "/mnt/usb/music/a.flac",
                CASE_INSENSITIVE,
            ),
            (
                "\\\\?\\Volume{6f9a7c1e-2b3d-4f5a-9c8e-1a2b3c4d5e6f}\\Music",
                "\\\\?\\Volume{6f9a7c1e-2b3d-4f5a-9c8e-1a2b3c4d5e6f}\\Music\\a.flac",
                "\\\\?\\Volume{6f9a7c1e-2b3d-4f5a-9c8e-1a2b3c4d5e6f}\\Music2\\a.flac",
                CASE_INSENSITIVE,
            ),
        ];
        for (root_raw, descendant, sibling, policy) in cases {
            let root_key = path_key(root_raw, *policy);
            let (lower, upper) = key_prefix_range(&root_key);
            // A non-root lower bound is "root/" (strictly after the root key
            // itself), and the exclusive upper bound is still above it.
            assert_eq!(lower.as_str(), format!("{root_key}/"));
            assert!(root_key < lower && lower < upper, "bounds for {root_key:?}");

            for (candidate_raw, expected) in
                [(*root_raw, true), (*descendant, true), (*sibling, false)]
            {
                let candidate_key = path_key(candidate_raw, *policy);
                let in_range = lower <= candidate_key && candidate_key < upper;
                // The range holds descendants only; the root row itself is
                // matched separately by `key = root_key`.
                assert_eq!(
                    in_range,
                    expected && candidate_key != root_key,
                    "range ({lower:?}, {upper:?}) vs key {candidate_key:?} (root {root_key:?})"
                );
                assert_eq!(
                    key_is_within(&root_key, &candidate_key),
                    expected,
                    "membership for {candidate_key:?} under {root_key:?}"
                );
            }
        }

        // Root keys that end in `/` are their own lower bound and admit every
        // key under the root.
        let root_cases: &[(&str, &[&str], &[&str], PathIdentityPolicy)] = &[
            ("/", &["/", "/mnt/usb/a.flac"], &["mnt/usb/a.flac"], EXACT),
            (
                "M:\\",
                &["M:\\", "M:\\Music\\a.flac", "M:/music/a.flac"],
                &["N:\\Music\\a.flac"],
                CASE_INSENSITIVE,
            ),
        ];
        for (root_raw, descendants, outsiders, policy) in root_cases {
            let root_key = path_key(root_raw, *policy);
            let (lower, upper) = key_prefix_range(&root_key);
            assert_eq!(lower, root_key);
            for candidate_raw in *descendants {
                let candidate_key = path_key(candidate_raw, *policy);
                assert!(
                    lower <= candidate_key && candidate_key < upper,
                    "{candidate_key:?}"
                );
                assert!(
                    key_is_within(&root_key, &candidate_key),
                    "{candidate_key:?}"
                );
            }
            for candidate_raw in *outsiders {
                let candidate_key = path_key(candidate_raw, *policy);
                assert!(
                    !key_is_within(&root_key, &candidate_key),
                    "{candidate_key:?}"
                );
            }
        }
    }

    #[test]
    fn key_prefix_range_bounds_are_literal_examples() {
        assert_eq!(
            key_prefix_range("m:/music"),
            ("m:/music/".to_string(), "m:/music0".to_string())
        );
        assert_eq!(
            key_prefix_range("/mnt/usb/music"),
            ("/mnt/usb/music/".to_string(), "/mnt/usb/music0".to_string())
        );
        // Root keys that end in `/` are their own lower bound.
        assert_eq!(key_prefix_range("/"), ("/".to_string(), "0".to_string()));
        assert_eq!(
            key_prefix_range("c:/"),
            ("c:/".to_string(), "c:0".to_string())
        );
        // `/` (0x2F) sorts directly before `0` (0x30).
        assert!('/' < '0');
    }

    #[test]
    fn key_prefix_range_on_an_empty_root_keeps_empty_and_absolute_keys() {
        // The degenerate empty root still includes the empty key itself and
        // every key `key_is_within` accepts for it.
        let (lower, upper) = key_prefix_range("");
        assert_eq!(lower, "");
        assert_eq!(upper, "0");
        for candidate in ["", "/", "/mnt/usb/a.flac"] {
            assert!(
                lower.as_str() <= candidate && candidate < upper.as_str(),
                "{candidate:?}"
            );
            assert!(key_is_within("", candidate), "{candidate:?}");
        }
        assert!(!key_is_within("", "relative/a.flac"));
    }

    #[test]
    fn key_prefix_range_range_holds_for_every_descendant_key_under_a_root() {
        // Every descendant key (not the root itself, which the strict lower
        // bound excludes) that key_is_within accepts must fall inside the range.
        let roots = [
            ("m:/music", CASE_INSENSITIVE),
            ("/Volumes/My Disc", CASE_INSENSITIVE_NORMALIZING),
            ("/", EXACT),
            ("c:/", CASE_INSENSITIVE),
        ];
        let candidates = [
            "M:\\Music",
            "M:\\Music\\Album\\01 Track.flac",
            "m:\\music\\sub\\a.mp3",
            "/Volumes/My Disc/Caf\u{00e9}/a.flac",
            "/Volumes/My Disc/Cafe\u{0301}/a.flac",
            "/Volumes/My Disc/a.flac",
            "/Volumes/My Disc 2/a.flac",
            "/mnt/usb/a.flac",
            "/",
            "C:\\Music\\a.flac",
            "c:/",
            "C:/Music/a.flac",
        ];
        for (root_key, policy) in roots {
            let (lower, upper) = key_prefix_range(root_key);
            for candidate_raw in candidates {
                let candidate_key = path_key(candidate_raw, policy);
                if key_is_within(root_key, &candidate_key)
                    && candidate_key != root_key
                    && !root_key.ends_with('/')
                {
                    assert!(
                        lower <= candidate_key && candidate_key < upper,
                        "within {root_key:?} but outside ({lower:?}, {upper:?}): {candidate_key:?}"
                    );
                }
                if key_is_within(root_key, &candidate_key) && root_key.ends_with('/') {
                    assert!(
                        lower <= candidate_key && candidate_key < upper,
                        "under root key {root_key:?} but outside ({lower:?}, {upper:?}): {candidate_key:?}"
                    );
                }
            }
        }
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one table-driven test covers every relocation case at the pure seam"
    )]
    fn relocate_raw_path_replaces_only_the_root_prefix_at_a_component_boundary() {
        let cases: &[(&str, &str, &str, PathIdentityPolicy, Option<&str>)] = &[
            (
                "M:\\music\\Artist\\Track.flac",
                "M:\\music",
                "N:\\music",
                CASE_INSENSITIVE,
                Some("N:\\music\\Artist\\Track.flac"),
            ),
            (
                "m:\\MUSIC\\Artist\\Track.FLAC",
                "M:\\music",
                "N:\\music",
                CASE_INSENSITIVE,
                Some("N:\\music\\Artist\\Track.FLAC"),
            ),
            (
                "/Volumes/Old/music/Artist/File.flac",
                "/Volumes/Old/music",
                "/Volumes/New/music",
                EXACT,
                Some("/Volumes/New/music/Artist/File.flac"),
            ),
            // Unicode-equivalent root spelling; the raw remainder spelling survives.
            (
                "/Volumes/Cafe\u{0301}/music/Artist/Caf\u{00e9}.flac",
                "/Volumes/Caf\u{00e9}/music",
                "/Volumes/New/music",
                NORMALIZING,
                Some("/Volumes/New/music/Artist/Caf\u{00e9}.flac"),
            ),
            // The root itself and a trailing-separator spelling map to the new root.
            (
                "M:\\music",
                "M:\\music",
                "N:\\music",
                CASE_INSENSITIVE,
                Some("N:\\music"),
            ),
            (
                "M:\\music\\",
                "M:\\music",
                "N:\\music",
                CASE_INSENSITIVE,
                Some("N:\\music"),
            ),
            // A sibling sharing a byte prefix is not inside the root.
            (
                "M:\\music2\\Track.flac",
                "M:\\music",
                "N:\\music",
                CASE_INSENSITIVE,
                None,
            ),
            // Case-sensitive policies keep case as part of the comparison.
            (
                "M:\\music\\A.flac",
                "M:\\music",
                "N:\\music",
                EXACT,
                Some("N:\\music\\A.flac"),
            ),
            ("m:\\music\\A.flac", "M:\\music", "N:\\music", EXACT, None),
            (
                "M:\\Music\\A.flac",
                "M:\\music",
                "N:\\music",
                CASE_INSENSITIVE,
                Some("N:\\music\\A.flac"),
            ),
            (
                "M:\\music\\a.flac",
                "M:\\music",
                "N:\\music",
                EXACT,
                Some("N:\\music\\a.flac"),
            ),
            // Drive root relocation keeps one separator.
            (
                "M:\\Artist\\Track.flac",
                "M:\\",
                "N:\\",
                CASE_INSENSITIVE,
                Some("N:\\Artist\\Track.flac"),
            ),
            // Unix filesystem root.
            (
                "/mnt/usb/Artist/Track.flac",
                "/",
                "/media/new",
                EXACT,
                Some("/media/new/mnt/usb/Artist/Track.flac"),
            ),
            // Repeated separators collapse.
            (
                "//Volumes//Old//music//a.flac",
                "/Volumes/Old/music",
                "/Volumes/New/music",
                EXACT,
                Some("/Volumes/New/music/a.flac"),
            ),
            // A trailing separator on the new root does not double the boundary.
            (
                "/Volumes/Old/music/a.flac",
                "/Volumes/Old/music",
                "/Volumes/New/music/",
                EXACT,
                Some("/Volumes/New/music/a.flac"),
            ),
            // A drive-root new root with a trailing separator keeps it.
            (
                "M:\\music\\a.flac",
                "M:\\music",
                "N:\\",
                CASE_INSENSITIVE,
                Some("N:\\a.flac"),
            ),
            // Outside any old root.
            (
                "/Volumes/Old/music/a.flac",
                "/Volumes/Other",
                "/Volumes/New",
                EXACT,
                None,
            ),
        ];
        for (raw, old_root, new_root, policy, expected) in cases {
            assert_eq!(
                relocate_raw_path(raw, old_root, new_root, *policy).as_deref(),
                *expected,
                "raw {raw:?}, old {old_root:?}, new {new_root:?}, policy {policy:?}"
            );
        }
    }
}
