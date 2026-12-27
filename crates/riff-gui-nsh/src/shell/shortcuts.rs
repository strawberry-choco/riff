//! The keyboard map's one source of truth: every binding riff implements,
//! grouped by the surface it serves. The shortcut sheet renders this table,
//! and the menus take their shortcut labels from it. A key is added here
//! beside its handler — never to the sheet alone, or the reference would
//! teach a key that does nothing.
//!
//! A row whose `keystroke` is `Some` is one real binding (or, for a menu
//! row, the binding a menu item carries as its label); a row whose
//! `keystroke` is `None` documents a gesture that belongs to the platform
//! (a Tab stop, the arrow walk) or a group of keys, and `keys` is its
//! display text. The display strings are authored once here rather than
//! derived from the platform, so the sheet reads the same in tests on every
//! engine OS; menus render the platform's own label from `keystroke`.

use riff_backend::domain::messages::ShellKey;

/// The sheet's six groups, in reading order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Group {
    Global,
    Transport,
    Navigation,
    Lists,
    Queue,
    Forms,
}

impl Group {
    /// Every group, in the order the sheet paints them.
    pub(crate) const ALL: [Self; 6] = [
        Self::Global,
        Self::Transport,
        Self::Navigation,
        Self::Lists,
        Self::Queue,
        Self::Forms,
    ];

    /// The heading key the sheet shows.
    pub(crate) const fn label(self) -> ShellKey {
        match self {
            Self::Global => ShellKey::ShortcutsGroupGlobal,
            Self::Transport => ShellKey::ShortcutsGroupTransport,
            Self::Navigation => ShellKey::ShortcutsGroupNavigation,
            Self::Lists => ShellKey::ShortcutsGroupLists,
            Self::Queue => ShellKey::ShortcutsGroupQueue,
            Self::Forms => ShellKey::ShortcutsGroupForms,
        }
    }
}

/// One row of the reference: the group it teaches under, the nsh keystroke
/// that fires it (`None` for a gesture or a row naming several keys), the
/// keys as the sheet shows them, and what they do.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shortcut {
    pub(crate) group: Group,
    pub(crate) keystroke: Option<&'static str>,
    pub(crate) keys: &'static str,
    pub(crate) action: ShellKey,
}

impl Shortcut {
    /// The keystroke a menu item shows for this row, when it names exactly
    /// one: a gesture or a row naming several keys has none, and a menu never
    /// labels an item with it.
    pub(crate) fn menu_keystroke(self) -> Option<&'static str> {
        self.keystroke
    }
}

/// A row for one real keystroke.
const fn key(
    group: Group,
    keystroke: &'static str,
    keys: &'static str,
    action: ShellKey,
) -> Shortcut {
    Shortcut {
        group,
        keystroke: Some(keystroke),
        keys,
        action,
    }
}

/// A row for a platform gesture or a group of keys.
const fn gesture(group: Group, keys: &'static str, action: ShellKey) -> Shortcut {
    Shortcut {
        group,
        keystroke: None,
        keys,
        action,
    }
}

// The menu rows: the track and collection menus take their labels from these
// constants, so a menu label cannot drift from the sheet's row.

/// Play the focused track (`Ctrl+Enter`).
pub(crate) const PLAY: Shortcut = key(
    Group::Lists,
    "ctrl+enter",
    "Ctrl+Enter",
    ShellKey::ShortcutPlayFocused,
);

/// Put the focused track next (`Shift+Enter`).
pub(crate) const PLAY_NEXT: Shortcut = key(
    Group::Lists,
    "shift+enter",
    "Shift+Enter",
    ShellKey::ShortcutPlayFocusedNext,
);

/// Append the focused track to the queue (`Ctrl+Shift+Enter`).
pub(crate) const ADD_TO_QUEUE: Shortcut = key(
    Group::Lists,
    "ctrl+shift+enter",
    "Ctrl+Shift+Enter",
    ShellKey::ShortcutAddFocusedToQueue,
);

/// Remove the focused row (a playlist entry or an upcoming queue row).
pub(crate) const REMOVE: Shortcut = key(
    Group::Lists,
    "delete",
    "Delete",
    ShellKey::ShortcutRemoveFocusedEntry,
);

/// Show or hide the Properties pane (`Ctrl+I`).
pub(crate) const INSPECTOR: Shortcut = key(
    Group::Global,
    "ctrl+i",
    "Ctrl+I",
    ShellKey::ShortcutToggleProperties,
);

/// Play the focused upcoming queue row now (`Enter`).
pub(crate) const QUEUE_PLAY: Shortcut = key(
    Group::Queue,
    "enter",
    "Enter",
    ShellKey::ShortcutPlayFocusedUpcoming,
);

/// Every row the sheet teaches and the docs repeat, in table order.
pub(crate) const ALL: &[Shortcut] = &[
    // Global.
    key(
        Group::Global,
        "mod+k",
        "Ctrl+K",
        ShellKey::ShortcutFocusSearch,
    ),
    key(Group::Global, "f1", "F1", ShellKey::ActionOpenShortcuts),
    key(Group::Global, "shift+/", "?", ShellKey::ActionOpenShortcuts),
    key(
        Group::Global,
        "escape",
        "Esc",
        ShellKey::ShortcutDismissLayer,
    ),
    key(
        Group::Global,
        "ctrl+u",
        "Ctrl+U",
        ShellKey::ShortcutOpenUpNext,
    ),
    INSPECTOR,
    key(
        Group::Global,
        "ctrl+b",
        "Ctrl+B",
        ShellKey::ShortcutToggleLeftPane,
    ),
    key(Group::Global, "tab", "Tab", ShellKey::ShortcutNextControl),
    key(
        Group::Global,
        "shift+tab",
        "Shift+Tab",
        ShellKey::ShortcutPreviousControl,
    ),
    // Transport.
    key(
        Group::Transport,
        "space",
        "Space",
        ShellKey::ShortcutPlayPauseIdle,
    ),
    key(
        Group::Transport,
        "ctrl+left",
        "Ctrl+Left",
        ShellKey::ActionPreviousTrack,
    ),
    key(
        Group::Transport,
        "ctrl+right",
        "Ctrl+Right",
        ShellKey::ActionNextTrack,
    ),
    key(
        Group::Transport,
        "shift+left",
        "Shift+Left",
        ShellKey::ShortcutSeekBack,
    ),
    key(
        Group::Transport,
        "shift+right",
        "Shift+Right",
        ShellKey::ShortcutSeekForward,
    ),
    key(
        Group::Transport,
        "ctrl+up",
        "Ctrl+Up",
        ShellKey::ShortcutVolumeUp,
    ),
    key(
        Group::Transport,
        "ctrl+down",
        "Ctrl+Down",
        ShellKey::ShortcutVolumeDown,
    ),
    key(Group::Transport, "m", "M", ShellKey::ShortcutMuteUnmute),
    // Navigation.
    key(Group::Navigation, "up", "Up", ShellKey::ShortcutCursorUp),
    key(
        Group::Navigation,
        "down",
        "Down",
        ShellKey::ShortcutCursorDown,
    ),
    key(
        Group::Navigation,
        "left",
        "Left",
        ShellKey::ShortcutMoveLeft,
    ),
    key(
        Group::Navigation,
        "right",
        "Right",
        ShellKey::ShortcutMoveRight,
    ),
    gesture(
        Group::Navigation,
        "Enter / Space",
        ShellKey::ShortcutActivateControl,
    ),
    // Lists.
    PLAY,
    PLAY_NEXT,
    ADD_TO_QUEUE,
    key(Group::Lists, "f", "F", ShellKey::ShortcutFavoriteTrack),
    key(
        Group::Lists,
        "shift+f10",
        "Shift+F10",
        ShellKey::ShortcutRowMenu,
    ),
    key(
        Group::Lists,
        "alt+up",
        "Alt+Up",
        ShellKey::ShortcutMoveEntryUp,
    ),
    key(
        Group::Lists,
        "alt+down",
        "Alt+Down",
        ShellKey::ShortcutMoveEntryDown,
    ),
    REMOVE,
    key(
        Group::Lists,
        "backspace",
        "Backspace",
        ShellKey::ShortcutRemoveFocusedEntry,
    ),
    // Queue.
    QUEUE_PLAY,
    key(
        Group::Queue,
        "space",
        "Space",
        ShellKey::ShortcutPlayFocusedUpcoming,
    ),
    key(
        Group::Queue,
        "delete",
        "Delete",
        ShellKey::ShortcutRemoveUpcoming,
    ),
    key(
        Group::Queue,
        "backspace",
        "Backspace",
        ShellKey::ShortcutRemoveUpcoming,
    ),
    gesture(Group::Queue, "Tab", ShellKey::ShortcutReachClearUpcoming),
    // Forms.
    gesture(
        Group::Forms,
        "Tab / Shift+Tab",
        ShellKey::ShortcutMoveControls,
    ),
    gesture(
        Group::Forms,
        "Enter / Space",
        ShellKey::ShortcutPressControl,
    ),
    key(
        Group::Forms,
        "enter",
        "Enter",
        ShellKey::ShortcutCommitValue,
    ),
    key(Group::Forms, "escape", "Esc", ShellKey::ShortcutCancelEdit),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Every row that names a keystroke parses: a typo would panic when the
    /// menus build their labels, and the sheet would teach a key no
    /// `on_key` could bind.
    #[test]
    fn every_menu_keystroke_is_a_real_keystroke() {
        for shortcut in ALL {
            if let Some(keystroke) = shortcut.keystroke {
                nsh_core::keymap::Keystroke::parse_with(keystroke, false)
                    .unwrap_or_else(|error| panic!("{keystroke}: {error}"));
            }
        }
    }

    /// The sheet paints groups in [`Group::ALL`]'s order and holds no empty
    /// group: every heading is followed by at least one row.
    #[test]
    fn every_group_has_rows() {
        for group in Group::ALL {
            assert!(
                ALL.iter().any(|shortcut| shortcut.group == group),
                "{group:?} has no rows"
            );
        }
    }

    /// The menu rows are in the table, so the sheet and the docs list the
    /// keys the menus label.
    #[test]
    fn the_menu_rows_are_part_of_the_reference() {
        for shortcut in [PLAY, PLAY_NEXT, ADD_TO_QUEUE, REMOVE] {
            assert!(
                ALL.iter().any(|row| {
                    row.group == shortcut.group
                        && row.keystroke == shortcut.keystroke
                        && row.action == shortcut.action
                }),
                "{shortcut:?} is missing from the sheet"
            );
        }
    }
}
