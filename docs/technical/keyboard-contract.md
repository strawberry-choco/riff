# The keyboard contract

riff's whole window is operable from the keyboard: a single traversal cursor
covers the chrome, the sidebar, the active stage and Up Next; Enter and Space
activate whatever the cursor names; every Tab stop and every cursor row paints
the same focus ring; and one Escape order unwinds the surface stack. F1 or `?`
— or the title bar's question-mark control — opens this contract in the app
as the shortcut sheet.

The sheet, the context menus and this document all read the one table in
`crates/riff-gui-nsh/src/shell/shortcuts.rs`. If a key is not in that table it
is either not bound or deliberately undocumented (the debug-only evidence
levers `mod+alt+*`).

## The focus model

### One cursor, four segments

`crates/riff-gui-nsh/src/shell/focus.rs` owns the model. The shell has exactly
one traversal position, a `Slot`:

- `Chrome(ChromeSlot)` — a title-bar, player-bar or toast control. Slots are
  typed, not numeric indexes: `Search`, `Info`, `Previous`, `Play`, `Next`,
  `Stop`, `Shuffle`, `Repeat`, `Queue`, `Mute`, `Expand`, `Shortcuts`,
  `Settings`, `Toast`. The title bar's question-mark control is the
  `Shortcuts` slot, immediately before the Settings gear in paint order.
- `Sidebar(row)` — a row of the sectioned nav, in display order.
- `Stage { column, row }` — a row of the active stage. `column` is the stage
  plan's index (`model::stage_plan_parts`); a single-listing stage (All Tracks,
  a playlist, a smart list, the folder tree) uses column 0.
- `Queue(row)` — a row of Up Next. Row 0 is the pinned current track; row
  `n > 0` is upcoming-window position `n - 1`, exactly the position the row's
  promote/remove press passes.

The chrome is an availability vector, not a fixed count: `Stop` exists only in
advanced mode, `Queue` only while the queue toggle renders (every screen but
Now Playing), and `Toast` only while the toast stack has a card. A step
enumerates the vector, so an unavailable control is never a dead landing.

### Movement

| From | Up / Left | Down / Right |
|---|---|---|
| Nothing | — | first available chrome slot (`Search`) |
| Chrome | previous available slot, wrapping | next available slot; past the last one, `Sidebar(0)` when the sidebar has rows |
| Sidebar | previous row, wrapping | next row, wrapping |
| Stage | previous row in the column, wrapping | next row in the column, wrapping |
| Queue | previous queue row, wrapping | next queue row, wrapping |

The side pairs differ at the segment edges: Sidebar Right enters the stage's
last non-empty column; Stage Left moves to the previous non-empty column, or
the sidebar at the first; Stage Right moves to the next non-empty column, or
the chrome at the last; Queue Left returns to the sidebar and Right to the
chrome. The folder tree owns Left/Right before this generic walk: Right expands
a collapsed folder or enters its first child, Left collapses an expanded
folder or climbs to its parent.

### Clamp and normalize

`shape(state)` reads the same signals the surfaces render from, and one
`normalize_focus` effect (in `shell/layout.rs`) maps the cursor onto the live
shape whenever anything that can change it moves: nav/view, search, queue
open, list totals, playlist and smart-list detail, folder expansion, the
folder target cache and the custom-list total. Rules:

- an unavailable chrome slot becomes the nearest available one;
- a sidebar row past the end clamps to the last row;
- a stage column or row past the end clamps; an empty column is skipped, never
  landed on; a stage with no rows clears the cursor;
- a queue row past the end clamps; a closed queue segment clears it;
- a stage switch clears stage and queue focus but keeps chrome and sidebar.

The one-shot `focus_request` signal lets a handler whose write is itself a
stage switch (a browse drill that opens a column) name where the cursor should
follow; the normalize pass consumes it, then clamps it if the new column turned
out empty. No phantom row is ever selected.

### Reveal, and the two focus mechanisms

Each stage owns the element handles it already needs, and a step scrolls the
focused row into view (`scroll_to_index` with a half-viewport offset; the
folder tree scrolls its own region). The cursor is *style*, not platform
focus: rows paint with `.project_focused(...)`. Tab is the platform's own
focus path and rows stay native Tab stops, painting with `.focus_visible`.
Tab/Shift+Tab clears the traversal cursor so only the native ring shows while
a form control has focus. An arrow step focuses the shell's zero-sized
neutral anchor, so a stale Tab focus cannot press itself when Enter or Space
arrives.

Native focus does not follow the visual cursor: nsh has no API that moves the
platform's keyboard focus onto a virtualized row (see
[nsh 0.6.1 and the seam](#nsh-061-and-the-test-seam)). Tab remains the
assistive-technology path; the cursor is the sighted keyboard user's path.

## Bindings

`mod` is Command on macOS and Control elsewhere. The sheet shows the
platform-neutral labels below, with a note that Ctrl is Command on macOS; the
context menus render the platform's own label from the same keystroke.

### Global

| Keys | Action |
|---|---|
| Ctrl+K | Focus the search field and land on the Library |
| F1 | Open keyboard shortcuts |
| ? | Open keyboard shortcuts |
| Esc | Dismiss the topmost layer |
| Ctrl+U | Open Up Next and focus the queue |
| Ctrl+I | Show or hide the inspector for the current selection |
| Tab | Move to the next control and clear the cursor |
| Shift+Tab | Move to the previous control and clear the cursor |

F1 and `?` are bound under `When::Auto`: F-keys fire even while a text field
has the keyboard focus, while `?` (`shift+/`) is an editing character there, so
typing a question mark in the search field types it instead of opening the
sheet. Both open the modal from any view, including Settings, Now Playing, Up
Next and the editors.

### Transport

| Keys | Action |
|---|---|
| Space | Play or pause when no control holds the cursor |
| Ctrl+Left | Previous track |
| Ctrl+Right | Next track |
| Shift+Left | Seek back 5 seconds |
| Shift+Right | Seek forward 5 seconds |
| Ctrl+Up | Volume up 5% |
| Ctrl+Down | Volume down 5% |
| M | Mute or unmute |

Space with a cursor on a control or row activates that control or row instead;
Space with no cursor keeps the global play/pause. Seek clamps to the track and
is a no-op when no duration is known; volume clamps to `0..=1`.

### Navigation

| Keys | Action |
|---|---|
| Up | Move the cursor up |
| Down | Move the cursor down |
| Left | Move left: column, parent folder, sidebar or chrome |
| Right | Move right: column, first child or stage |
| Enter / Space | Activate the focused control or row |

Activation goes through one action table per region, and the keyboard calls
the same functions the pointer press calls. A focused chrome control never
falls through to global playback.

### Lists

| Keys | Action |
|---|---|
| Ctrl+Enter | Play the focused track |
| Shift+Enter | Play the focused track next |
| Ctrl+Shift+Enter | Add the focused track to the queue |
| F | Favorite the focused track |
| Shift+F10 | Open the focused row's menu |
| Alt+Up | Move the focused playlist entry up |
| Alt+Down | Move the focused playlist entry down |
| Delete | Remove the focused playlist entry or Up Next row |
| Backspace | Remove the focused playlist entry or Up Next row |

The row verbs resolve the focused row through the same read the row's press
uses, so the key and the pointer can never name different rows. Missing
playlist entries stay focusable for reorder and remove but have no playback
verb. Custom smart lists have no manual reorder because their order is rule-
or sort-derived.

### Queue

| Keys | Action |
|---|---|
| Enter | Play the focused upcoming track now |
| Space | Play the focused upcoming track now |
| Shift+Enter | Move the focused upcoming track to play next |
| Delete | Remove the focused upcoming row (the playing row stays) |
| Backspace | Remove the focused upcoming row (the playing row stays) |
| F | Favorite the focused track (the playing row included) |
| Shift+F10 | Open the focused upcoming row's menu |
| Tab | Reach the contextual Clear upcoming control |

A single pointer press selects an upcoming row; a double press plays it now.
The pinned current row is focusable but takes no play or remove. F still
toggles its track's favorite flag. Enter and Space play the focused row now,
Shift+Enter promotes it, and Delete removes it. The Shift+F10 menu carries
Play now, Play next and Remove, so a keyboard user reaches the same verbs.
The Clear control stays a native Tab stop, asks for confirmation and clears
only the upcoming portion while something plays.

### Forms

| Keys | Action |
|---|---|
| Tab / Shift+Tab | Move between fields, sliders and controls, each with the focus ring |
| Enter / Space | Press the focused switch, choice or button |
| Enter | Commit a smart-list editor value |
| Esc | Cancel the tag edit or editor; a dirty smart-list draft asks first |

Every pressable control is a native focus stop by default and carries a label.
Text fields, sliders, switches, choice rows, sort headers, header actions and
overlay closes all paint the Tab ring.

## The one Escape order

One binding at the shell root (`When::Always`, because a native field owns its
own keys and a field-local `on_key_down` never sees Escape on a desktop). One
dispatcher in `shell/escape.rs`, first match wins; every layer is idempotent
and reads untracked state:

1. **The framework/native menu** — OS-owned; the platform dismisses it before
   the app sees the key.
2. **The shortcut sheet** — closes the sheet and nothing under it.
3. **An armed destructive confirmation** — the playlist delete band, the
   Settings clear-library band, the Up Next clear band, the smart editor's
   discard band. Only the band closes.
4. **Inline edit bands** — playlist and custom-list rename; the tag editor
   (the editor cancels, the inspector stays).
5. **Up Next** — closes the panel and returns the cursor to the queue toggle.
6. **The search field and query** — clears the session query and the field's
   visible text (the field is keyed on `search_epoch`, so the native input is
   remounted empty), restoring the full listing.
7. **Now Playing, Settings, the smart-list editor, the inspector** — each
   screen's dismissal; a dirty smart-editor draft asks through its discard
   band (which layer 3 owns on a later Escape).
8. **The traversal cursor** — cleared last.

The field's own key handling is not a second dispatcher: the search input has
no Escape binding of its own, so the order cannot diverge by focus.

## The design system's focus rule

One helper and one palette token govern every ring.

- **One helper.** `ring_when` in `shell/mod.rs` paints a hairline border while
  a predicate holds; `ring` is the chrome-cursor shorthand and `tab_ring` the
  native-focus variant.
- **One palette token.** Every ring reads `palette.focus_ring` from the runtime
  `Palette` signal. High contrast is a palette variant
  (`theme/palette.rs`'s `Palette::high_contrast`), so the ring resolves to the
  high-contrast colour through the same read; no surface ever hardcodes a
  focus colour.
- **A reserved 1 px border.** The ring is `BORDER_HAIRLINE` wide and the border
  is set at rest (transparent) as well as focused, so focus never shifts
  geometry. Do not replace it with an outline or a shadow: those do not occupy
  layout and cannot be read back by the test seam.
- **Two mechanisms, not one.** The cursor ring uses `.project_focused` plus
  the palette colour (pure style; the platform focus stays on the neutral
  anchor). The Tab ring uses `.focus_visible` with the same border and the
  same reactive colour (the core's own focus state; a pointer press does not
  paint it).
- **One row may need both.** A row that is both a cursor stop and a native Tab
  stop paints `project_focused` for the cursor and `focus_visible` for Tab.

## nsh 0.6.1 and the test seam

### What the pinned framework actually provides

Two premises from the original critique are false and are corrected here:

- **nsh 0.6.1 does have an active descendant.**
  `Accessible::accessibility_active_descendant` exists
  (`nsh-core-0.6.1/src/element/builder.rs`), resolves to a node id
  (`core/relations.rs`), and nsh-base's own listbox, combobox, select and
  command palette use it for recycled rows. `Screen::active_descendant` can
  read it in tests. Only macOS declares that its screen reader follows the
  relation; Windows has no code reading it.
- **Headless Windows does move focus on Tab.** `tabs_to_views()` returns true
  for macOS, Windows, Linux and the web, and the headless test
  `tab_stops_at_fields_and_controls_on_windows` proves the cycle. A "Tab does
  not move focus on Windows" result means the probe never set
  `environment.os` (headless defaults to iOS) or tested a field-local
  `on_key_down`, which no desktop delivers to a focused native input.

What nsh lacks is narrower: **there is no API that moves the platform's
keyboard focus onto an individual virtualized row.** The ARIA mechanism keeps
the container focused and names the active row; it does not focus the row.
The traversal cursor therefore stays a visual cursor, and Tab stays the
assistive-technology path.

Why active-descendant is still out of scope (a spec decision, not a framework
limit): riff's rows are recycled and the visual cursor is deliberately separate
from the platform focus; wiring the relation would require one focused
container per stage, a stable row identity through virtualization, and a
screen-reader story only macOS reads today. The contract records the
limitation instead of shipping a half-synced focus that jumps twice.

Windows headless does lack two things (Linux headless has them): raw
`KeyDown`/`KeyUp` delivery to a focused custom view, and the `Shift+F10`
context-menu route. `Headless::press_key` still matches the keymap itself on
every engine OS, so a binding is testable there; a raw-event or
platform-context-menu behavior needs a Linux probe.

### The acceptance seam

The one acceptance seam is the existing headless shell suite,
`tests/nsh_shell_tests.rs`: it mounts the real production shell over the mock
ports and drives keys, presses, typing, focus commands and style reads. The
pure traversal math in `focus.rs` keeps unit tests; those are supporting
regression, not acceptance.

- Keys: `press_key("f1")`, `press_key("ctrl+u")`, `press_key("shift+/")`.
- Presses: `press("id:shortcut-sheet-close")`.
- Typing: `type_text("id:search", "neon")`.
- Rendered state: `wait_for("id:shortcut-sheet")`, `wait_for_gone(...)`.
- Native focus: `screen().commands()` contains `(NodeId, Command::Focus)`;
  `Command::Focus` is the assertion for "focus starts on Close" and "focus
  returns to the opener".
- Rendered ring colour: attach `Headless::observe` and collect
  `MountItem::ViewStyle { id, style }`, then read
  `style.borders.colors` (top, right, bottom, left; `0xRRGGBBAA`) for the node
  `Screen::id(selector)` names. Pair the two on every remount; the observer is
  keyed by node id, not by selector. Never assert a ring by poking a signal.

Limits of the seam: there is no real screen reader, no OS chrome and no native
menu. Window caption buttons, tray menus, native pickers, global media keys,
raw key events, `Shift+F10` on Windows and the screen-reader behaviors stay
manual.

## Manual verification

Run this checklist on Windows, macOS and Linux, in dark, light and high
contrast (Settings → Appearance). "Ring" means the palette focus colour:
violet in dark and light, gold in high contrast.

### Every platform, every theme

1. **Open from anywhere.** From All Tracks, Settings, Now Playing, an open Up
   Next, a playlist and the smart-list editor: press `F1`; the sheet appears
   with Close focused and every group (Global, Transport, Navigation, Lists,
   Queue, Forms) visible. Close it. Repeat from the same places with `?`. The
   title bar's question-mark control, left of the Settings gear, opens the
   same sheet.
2. **`?` stays typing.** Ctrl+K to the search field, type `?`: the field shows
   `?` and the sheet does not open.
3. **Focus containment.** With the sheet open, Tab and Shift+Tab cycle only
   the sheet's Close control (and any link/control inside the sheet); they
   never reach the title bar or the stage. The ring follows.
4. **Dismissal and restore.** Escape closes the sheet; Close closes it; focus
   returns to the opener and the next Enter acts on the same chrome slot or
   control. The traversal cursor did not move.
5. **Ring geometry.** Arrow-step across the chrome, the sidebar, a stage row
   and an Up Next row: the same ring paints and no control shifts by a pixel
   (the 1 px border is reserved at rest). Tab through a settings switch, a
   sort header, a tag field and the seek slider: the same ring paints.
6. **High contrast.** Switch to a high-contrast theme: the ring is gold and
   remains visible on every surface above. Switch back; the violet returns.
7. **Escape order.** Open a track context menu and press Escape (menu closes
   only); open the sheet over Up Next and press Escape (sheet closes, queue
   stays); arm the playlist delete band and press Escape (band closes, header
   stays); open the tag editor and press Escape (editor cancels, inspector
   stays); press Escape again (inspector closes); type in search and press
   Escape (query and visible text clear, listing restores); with nothing else
   open, Escape clears the cursor.
8. **Menus.** Right-click a resolved track: Play, Play Next, Add to Queue and
   (on a playlist row) Remove from Playlist show the shortcut labels. Their
   labels agree with the sheet's Lists group.
9. **About link.** Settings → About → Keyboard shortcuts opens the sheet; the
   row sits under Help with the note that F1/? opens the same reference.
10. **Transport and rows.** Ctrl+Left/Right change track; Shift+Left/Right
    seek; Ctrl+Up/Down change volume; M mutes. Ctrl+Enter plays the focused
    row, Shift+Enter plays next, Ctrl+Shift+Enter queues it, F favorites it,
    Shift+F10 opens its menu.
11. **Queue.** Ctrl+U opens Up Next and focuses the pinned row; Down to an
    upcoming row, Enter plays it now, Shift+Enter promotes it, Delete
    removes it, F favorites it, Shift+F10 opens its menu, and the pinned row
    refuses play, promote and remove; Escape closes the panel and returns to
    the queue toggle.

### Platform notes

- **macOS.** Menus render ⌘-based labels; the sheet's body notes Ctrl is
  Command. On laptops whose function row defaults to media keys, hold `fn` for
  F1. The traffic-light close and native menu dismissal stay OS-owned.
- **Windows.** Caption buttons and the tray stay OS-owned. `Shift+F10` opens
  the row menu from the keyboard. Check the custom caption buttons are not
  Tab stops.
- **Linux.** `Shift+F10` and raw key events are available in the real app (and
  in a Linux headless probe); verify the same row-menu step. The tray is not
  part of the headless probe. It needs a session bus and a StatusNotifier
  host.
