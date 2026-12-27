//! The application layer's half of the sidebar name rule: a candidate name
//! against the six Built-in Smart Playlists' display names.
//!
//! The store's mutation path holds the cross-table half of the rule — no name
//! may be held by two sidebar rows, compared trimmed and Rust-lowercased
//! (`SqliteStore::reject_taken_sidebar_name`). It deliberately cannot hold this
//! half: the Built-in Smart Playlists exist only as code ([`SmartPlaylistKind`]
//! and its `display_name`), never as rows in either table, so no query can see
//! them and no constraint can name them. Without this check a listener could
//! create a Playlist or a Custom Smart Playlist called "Most Played" beside the
//! built-in row of the same name, and the sidebar would show two rows reading
//! the same thing (user story 8).
//!
//! Every gesture that names a sidebar row asks this one function — the
//! editor's Save asks it on its own refusal ladder, and each of the three
//! sidebar writes (the "New Playlist" create, the playlist rename, and the
//! Custom Smart Playlist rename the sidebar menu opens) asks it inside its
//! own commit helper, so any future caller of those paths inherits the
//! check — so the check and its wording exist once. The
//! one name no gesture picks is Duplicate's: the store mints `Copy of …` in
//! its own transaction, and no such name can be a Built-in display name. The
//! comparison trims and folds exactly the way the store's rule does (Rust's
//! full-Unicode `to_lowercase`, never SQLite's ASCII-only `lower()`): a name
//! is identity, and the two halves of one rule must not fold differently.
//!
//! [`SmartPlaylistKind`]: crate::domain::SmartPlaylistKind

use crate::domain::SmartPlaylistKind;
use crate::domain::messages::{Key, ModelKey};

/// A name refused because one of the six Built-in Smart Playlists already
/// answers to it: the typed refusal sentence and the built-in list it names.
///
/// The frontend renders it in the active locale from its `key` field and
/// [`Self::name_key`]; the backend formats no English prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinNameConflict {
    /// The built-in list holding the name.
    pub kind: SmartPlaylistKind,
    /// The refusal sentence's key; its `%{name}` argument is
    /// [`Self::name_key`] rendered in the active locale.
    pub key: Key,
}

impl BuiltinNameConflict {
    /// The translation key for the built-in list's display name.
    #[must_use]
    pub const fn name_key(self) -> Key {
        self.kind.display_name_key()
    }
}

/// Why `name` may not be given to a sidebar row because one of the six
/// Built-in Smart Playlists already answers to it, or `None` when none does.
///
/// The name is trimmed and folded the way the store's cross-table rule folds
/// it, so `"  most played "` collides with the built-in `Most Played` exactly
/// as `"most played"` does. The refusal names the built-in list the sidebar
/// actually shows rather than the candidate, so the reason reads the same
/// whatever case the listener typed.
#[must_use]
pub fn builtin_smart_list_name_conflict(name: &str) -> Option<BuiltinNameConflict> {
    let wanted = name.trim().to_lowercase();
    SmartPlaylistKind::ALL
        .into_iter()
        .find(|kind| kind.display_name().to_lowercase() == wanted)
        .map(|kind| BuiltinNameConflict {
            kind,
            key: Key::Model(ModelKey::NameBuiltinConflict),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_builtin_name_conflict_returns_the_key_and_the_named_list() {
        let conflict = builtin_smart_list_name_conflict("  most played ")
            .expect("the folded built-in name collides");
        assert_eq!(conflict.kind, SmartPlaylistKind::MostPlayed);
        assert_eq!(conflict.key, ModelKey::NameBuiltinConflict.into());
        assert_eq!(conflict.name_key(), ModelKey::SmartListMostPlayed.into());
        assert!(builtin_smart_list_name_conflict("Not a built-in").is_none());
    }
}
