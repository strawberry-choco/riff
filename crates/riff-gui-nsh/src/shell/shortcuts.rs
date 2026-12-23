//! The keyboard map's one source of truth: every binding riff implements,
//! grouped by the surface it serves. The shortcut sheet renders this table,
//! the menus take their shortcut labels from it, and
//! `docs/technical/keyboard-contract.md` repeats it. A key is added here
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

    /// The heading the sheet shows.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Global => "Global",
            Self::Transport => "Transport",
            Self::Navigation => "Navigation",
            Self::Lists => "Lists",
            Self::Queue => "Queue",
            Self::Forms => "Forms",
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
    pub(crate) action: &'static str,
}

impl Shortcut {
    /// The keystroke a menu item shows for this row. Only rows that are one
    /// binding have one; a menu never labels an item with a gesture.
    pub(crate) fn menu_keystroke(self) -> &'static str {
        self.keystroke
            .expect("a menu-labelled shortcut is one keystroke")
    }
}

/// A row for one real keystroke.
const fn key(
    group: Group,
    keystroke: &'static str,
    keys: &'static str,
    action: &'static str,
) -> Shortcut {
    Shortcut {
        group,
        keystroke: Some(keystroke),
        keys,
        action,
    }
}

/// A row for a platform gesture or a group of keys.
const fn gesture(group: Group, keys: &'static str, action: &'static str) -> Shortcut {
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
    "Play the focused track",
);

/// Put the focused track next (`Shift+Enter`).
pub(crate) const PLAY_NEXT: Shortcut = key(
    Group::Lists,
    "shift+enter",
    "Shift+Enter",
    "Play the focused track next",
);

/// Append the focused track to the queue (`Ctrl+Shift+Enter`).
pub(crate) const ADD_TO_QUEUE: Shortcut = key(
    Group::Lists,
    "ctrl+shift+enter",
    "Ctrl+Shift+Enter",
    "Add the focused track to the queue",
);

/// Remove the focused row (a playlist entry or an upcoming queue row).
pub(crate) const REMOVE: Shortcut = key(
    Group::Lists,
    "delete",
    "Delete",
    "Remove the focused playlist entry or Up Next row",
);

/// Show or hide the Properties pane (`Ctrl+I`).
pub(crate) const INSPECTOR: Shortcut =
    key(Group::Global, "ctrl+i", "Ctrl+I", "Show or hide Properties");

/// Play the focused upcoming queue row now (`Enter`).
pub(crate) const QUEUE_PLAY: Shortcut = key(
    Group::Queue,
    "enter",
    "Enter",
    "Play the focused upcoming track now",
);

/// Every row the sheet teaches and the docs repeat, in table order.
pub(crate) const ALL: &[Shortcut] = &[
    // Global.
    key(
        Group::Global,
        "mod+k",
        "Ctrl+K",
        "Activate the Library tab and focus the search field",
    ),
    key(Group::Global, "f1", "F1", "Open keyboard shortcuts"),
    key(Group::Global, "shift+/", "?", "Open keyboard shortcuts"),
    key(Group::Global, "escape", "Esc", "Dismiss the topmost layer"),
    key(
        Group::Global,
        "ctrl+u",
        "Ctrl+U",
        "Open Up Next and focus the queue",
    ),
    INSPECTOR,
    key(
        Group::Global,
        "ctrl+b",
        "Ctrl+B",
        "Show or hide the left pane",
    ),
    key(
        Group::Global,
        "tab",
        "Tab",
        "Move to the next control and clear the cursor",
    ),
    key(
        Group::Global,
        "shift+tab",
        "Shift+Tab",
        "Move to the previous control and clear the cursor",
    ),
    // Transport.
    key(
        Group::Transport,
        "space",
        "Space",
        "Play or pause when no control holds the cursor",
    ),
    key(Group::Transport, "ctrl+left", "Ctrl+Left", "Previous track"),
    key(Group::Transport, "ctrl+right", "Ctrl+Right", "Next track"),
    key(
        Group::Transport,
        "shift+left",
        "Shift+Left",
        "Seek back 5 seconds",
    ),
    key(
        Group::Transport,
        "shift+right",
        "Shift+Right",
        "Seek forward 5 seconds",
    ),
    key(Group::Transport, "ctrl+up", "Ctrl+Up", "Volume up 5%"),
    key(Group::Transport, "ctrl+down", "Ctrl+Down", "Volume down 5%"),
    key(Group::Transport, "m", "M", "Mute or unmute"),
    // Navigation.
    key(Group::Navigation, "up", "Up", "Move the cursor up"),
    key(Group::Navigation, "down", "Down", "Move the cursor down"),
    key(
        Group::Navigation,
        "left",
        "Left",
        "Move left: column, parent folder, left pane, rail or chrome",
    ),
    key(
        Group::Navigation,
        "right",
        "Right",
        "Move right: column, first child, stage, right rail or pane",
    ),
    gesture(
        Group::Navigation,
        "Enter / Space",
        "Activate the focused control or row",
    ),
    // Lists.
    PLAY,
    PLAY_NEXT,
    ADD_TO_QUEUE,
    key(Group::Lists, "f", "F", "Favorite the focused track"),
    key(
        Group::Lists,
        "shift+f10",
        "Shift+F10",
        "Open the focused row's menu",
    ),
    key(
        Group::Lists,
        "alt+up",
        "Alt+Up",
        "Move the focused playlist entry or rail tab up",
    ),
    key(
        Group::Lists,
        "alt+down",
        "Alt+Down",
        "Move the focused playlist entry or rail tab down",
    ),
    REMOVE,
    key(
        Group::Lists,
        "backspace",
        "Backspace",
        "Remove the focused playlist entry or Up Next row",
    ),
    // Queue.
    QUEUE_PLAY,
    key(
        Group::Queue,
        "space",
        "Space",
        "Play the focused upcoming track now",
    ),
    key(
        Group::Queue,
        "delete",
        "Delete",
        "Remove the focused upcoming row (the playing row stays)",
    ),
    key(
        Group::Queue,
        "backspace",
        "Backspace",
        "Remove the focused upcoming row (the playing row stays)",
    ),
    gesture(
        Group::Queue,
        "Tab",
        "Reach the contextual Clear upcoming control",
    ),
    // Forms.
    gesture(
        Group::Forms,
        "Tab / Shift+Tab",
        "Move between fields, sliders and controls, each with the focus ring",
    ),
    gesture(
        Group::Forms,
        "Enter / Space",
        "Press the focused switch, choice or button",
    ),
    key(
        Group::Forms,
        "enter",
        "Enter",
        "Commit a smart-list editor value",
    ),
    key(
        Group::Forms,
        "escape",
        "Esc",
        "Cancel the tag edit or editor; a dirty smart-list draft asks first",
    ),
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
