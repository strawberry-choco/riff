# The keyboard contract

riff's whole window is operable from the keyboard: a single traversal cursor
covers the chrome, the left tool rail, the left pane's rows, the active stage,
the right rail and Up Next; Enter and Space activate whatever the cursor names;
every Tab stop and every cursor row paints the same focus ring; and one Escape
order unwinds the surface stack. F1 or `?` — or the title bar's
question-mark control — opens this contract in the app as the shortcut sheet.

The sheet, the context menus and this document all read the one table in
`crates/riff-gui-nsh/src/shell/shortcuts.rs`. If a key is not in that table it
is either not bound or deliberately undocumented (the debug-only evidence
levers `mod+alt+*`).

## The focus model

### One cursor, six segments

`crates/riff-gui-nsh/src/shell/focus.rs` owns the model. The shell has exactly
one traversal position, a `Slot`:

- `Chrome(ChromeSlot)` — a title-bar, player-bar or toast control. Slots are
  typed, not numeric indexes: `Search`, `Info`, `Previous`, `Play`, `Next`,
  `Stop`, `Shuffle`, `Repeat`, `Queue`, `Mute`, `Expand`, `Shortcuts`,
  `Toast`. The title bar's question-mark control is the `Shortcuts` slot, the
  last control the bars paint; `Toast` is appended after it while a toast card
  shows. There is no Settings, Tools or Details slot — the tool rails own them.
- `Rail(row)` — a left-rail tool tab, indexed in visual order (`left_tool_order`).
- `Sidebar(row)` — a row of the active left pane, in display order. Every
  left-pane tool shares this segment: Library sections, Smart Lists, Playlists,
  Duplicate Group rows and Settings pages. The segment is empty while the pane
  is folded.
- `Stage { column, row }` — a row of the active stage. `column` is the stage
  plan's index (`model::stage_plan_parts`); a single-listing stage (All Tracks,
  a playlist, a smart list, the folder tree, a Duplicate Group's Tracks) uses
  column 0.
- `RightRail(row)` — the right rail's two tabs in fixed order: row 0 is
  Properties and row 1 is Fidelity.
- `Queue(row)` — a row of Up Next. Row 0 is the pinned current track; row
  `n > 0` is upcoming-window position `n - 1`, exactly the position the row's
  promote/remove press passes.

The chrome is an availability vector, not a fixed count: `Stop` exists only in
advanced mode, `Queue` only while the queue toggle renders (every screen but
Now Playing), and `Toast` only while the toast stack has a card. The rail tabs
and the right-rail tabs are always present; the pane-row segment has zero rows
while the left pane is folded, and the stage's rows follow the active Tool tab's
stage. A step enumerates the shape, so an unavailable control or hidden row is
never a dead landing.

### Movement

| From | Up / Left | Down / Right |
|---|---|---|
| Nothing | — | first available chrome slot (`Search`) |
| Chrome | previous available slot, wrapping | next available slot; past the last one, `Rail(0)` |
| Rail | previous tab, wrapping | next tab, wrapping |
| Sidebar | previous row, wrapping | next row, wrapping |
| RightRail | previous tab, wrapping | next tab, wrapping |
| Stage | previous row in the column, wrapping | next row in the column, wrapping |
| Queue | previous queue row, wrapping | next queue row, wrapping |

The side pairs differ at the segment edges. Chrome Right past the last slot
enters `Rail(0)`; Rail Left returns to the chrome's first slot, and Rail Right
enters the open pane's first row (`Sidebar(0)`), or the stage's first non-empty
column while the pane is folded. Pane Left returns to the rail (row clamped);
pane Right enters the stage's last non-empty column. Stage Left moves to the
previous non-empty column, or the pane when it is open, or the rail when it is
folded; Stage Right moves to the next non-empty column, otherwise the right
rail's first tab (`RightRail(0)`, Properties). RightRail Left returns to the
stage's last non-empty column, else the left pane when it has rows, else the
left rail, else the chrome; RightRail Right returns to the chrome. Up and Down
on the right rail walk both tabs in fixed order and wrap between Properties and
Fidelity. Queue Left returns to the pane when it has rows, else the rail, else
the chrome; Queue Right returns to the chrome. The folder tree owns Left/Right
before this generic walk: Right expands a collapsed folder or enters its first
child, Left collapses an expanded folder or climbs to its parent.

### Clamp and normalize

`shape(state)` reads the same signals the surfaces render from, and one
`normalize_focus` effect (in `shell/layout.rs`) maps the cursor onto the live
shape whenever anything that can change it moves: nav/view, the active left
tab, the pane fold, the left-tool order, the active right tab, search, queue
open, list totals, playlist and smart-list detail, Duplicate Groups and their
selection, folder expansion, the folder target cache and the custom-list total.
Rules:

- an unavailable chrome slot becomes the nearest available one;
- a rail tab past the end clamps to the last tab; a right-rail tab past the end
  clamps to the last tab (`RightRail(1)`, Fidelity);
- a sidebar row past the end clamps to the last row; folding the left pane
  clears the pane-row count to zero, so a cursor standing there clears;
- a stage column or row past the end clamps; an empty column is skipped, never
  landed on; a stage with no rows clears the cursor;
- a queue row past the end clamps; a closed queue segment clears it;
- a stage switch clears stage and queue focus but keeps chrome, rail, right
  rail and pane focus (clamped to the new shape).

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
| Ctrl+K | Activate the Library tab, focus the search field and show the filtered Library listing without changing the pane's fold state |
| F1 | Open keyboard shortcuts |
| ? | Open keyboard shortcuts |
| Esc | Dismiss the topmost layer |
| Ctrl+U | Open Up Next and focus the queue |
| Ctrl+I | Show or hide Properties: with Properties active, toggle the right pane; with Fidelity active, activate Properties and open the pane |
| Ctrl+B | Show or hide the left pane |
| Tab | Move to the next control and clear the cursor |
| Shift+Tab | Move to the previous control and clear the cursor |

The sheet's short label for Ctrl+I is `Show or hide Properties`; Ctrl+I always
names Properties, even while Fidelity is the active right tab.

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
| Left | Move left: column, parent folder, left pane, rail or chrome |
| Right | Move right: column, first child, stage, right rail or pane |
| Enter / Space | Activate the focused control or row |

Activation goes through one action table per region, and the keyboard calls
the same functions the pointer press calls. Enter and Space on a focused left
rail tab follow the click rules — an inactive tab activates, opens its pane if
folded and lands its stage view; the active tab toggles only its pane — while
Enter and Space on a right-rail tab follow the same press rules as a click: an
inactive tab becomes active, switches the shared right pane's content and opens
the pane if folded; the active tab toggles only the shared right pane. Right-tab
activation never changes the left tab, stage or selection. A focused chrome
control never falls through to global playback.

### Lists

| Keys | Action |
|---|---|
| Ctrl+Enter | Play the focused track |
| Shift+Enter | Play the focused track next |
| Ctrl+Shift+Enter | Add the focused track to the queue |
| F | Favorite the focused track |
| Shift+F10 | Open the focused row's menu |
| Alt+Up | Move the focused playlist entry or left-rail tab up |
| Alt+Down | Move the focused playlist entry or left-rail tab down |
| Delete | Remove the focused playlist entry or Up Next row |
| Backspace | Remove the focused playlist entry or Up Next row |

The row verbs resolve the focused row through the same read the row's press
uses, so the key and the pointer can never name different rows. Missing
playlist entries stay focusable for reorder and remove but have no playback
verb. Custom smart lists have no manual reorder because their order is rule-
or sort-derived. Alt+Up/Down on a focused left-rail tab moves it one slot in
the visual order, keeps the cursor on it and persists the order through the
same scalar a pointer reorder commits; the active tab, pane fold and stage stay
unchanged. A live pointer drag on the rail is cancelled by Escape before any
other layer.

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

0. **A live left-rail drag** — cancels the drag and restores the original tab
   order before any other layer sees the key.
1. **The framework/native menu** — OS-owned; the platform dismisses it before
   the app sees the key.
2. **The shortcut sheet** — closes the sheet and nothing under it.
3. **An armed destructive confirmation** — the playlist delete band, the
   Settings clear-library band, the Up Next clear band, the smart editor's
   discard band and the tag editor's discard band. Only the band closes.
4. **Inline edit bands** — playlist and custom-list rename; the tag editor
   (the editor cancels, Properties stays).
5. **Up Next** — closes the panel and returns the cursor to the queue toggle.
6. **The search field and query** — clears the session query and the field's
   visible text (the field is keyed on `search_epoch`, so the native input is
   remounted empty), restoring the full listing.
7. **Now Playing, Duplicates, Settings, the smart-list editor, the active right
   pane** — each screen's dismissal. Now Playing closes to the active left
   tab's view; Duplicates and Settings return to the previously active navigation
   tab (Library when none) without changing the pane's fold state; the smart-list
   editor asks through its discard band when dirty; the active right pane closes
   only when it is open and shows a readout (Properties) or a report (Fidelity),
   so a placeholder-only pane stays open — its rail tab or Ctrl+I folds it.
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

The acceptance seam is the existing headless shell suite,
`tests/nsh_shell_tests.rs`: it mounts the real production shell over the mock
ports and drives keys, presses, typing, focus commands and style reads. The
same shell is read through `tests/nsh_layout_tests.rs` for laid-out boxes and
palette styles of the rails, panes, stage and Up Next, with `Headless::drag`
and `drag_and_hold` driving pointer rail reorders; `tests/nsh_flow_tests.rs`
and `tests/nsh_duplicate_tests.rs` cover the Settings tab, Duplicates split and
dirty-draft guards. The pure traversal math in `focus.rs` keeps unit tests;
those are supporting regression, not acceptance.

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
   title bar's question-mark control on the right flank opens the same sheet.
2. **`?` stays typing.** Ctrl+K to the search field, type `?`: the field shows
   `?` and the sheet does not open.
3. **Focus containment.** With the sheet open, Tab and Shift+Tab cycle only
   the sheet's Close control (and any link/control inside the sheet); they
   never reach the title bar or the stage. The ring follows.
4. **Dismissal and restore.** Escape closes the sheet; Close closes it; focus
   returns to the opener and the next Enter acts on the same chrome slot or
   control. The traversal cursor did not move.
5. **Ring geometry.** Arrow-step across the chrome, the left rail, the left
   pane's rows, a stage row, both right-rail tabs and an Up Next row: the same
   ring paints and no control shifts by a pixel (the 1 px border is reserved at
   rest). Tab through a settings switch, a sort header, a tag field and the
   seek slider: the same ring paints.
6. **High contrast.** Switch to a high-contrast theme: the ring is gold and
   remains visible on every surface above. Switch back; the violet returns.
7. **Escape order.** Start a left-rail drag and press Escape (the drag
   cancels, the original order returns); open a track context menu and press
   Escape (menu closes only); open the sheet over Up Next and press Escape
   (sheet closes, queue stays); arm the playlist delete band and press Escape
   (band closes, header stays); open the tag editor and press Escape (editor
   cancels, Properties stays); press Escape again (the right pane closes); with
   a Fidelity report showing, Escape folds the right pane; with a placeholder-only
   Properties or Fidelity pane open, Escape leaves it open (its rail tab or
   Ctrl+I folds it); type in search and press Escape (query and visible text
   clear, listing restores); from Duplicates or Settings, Escape returns to
   the previously active tab; with nothing else open, Escape clears the cursor.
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
12. **Tool rails and panes.** On Library, click Smart Lists, Playlists,
    Duplicates, Settings and back to Library: each opens its pane in flow and
    shows its stage (Duplicates splits with scope, pass, coverage and group
    rows in the pane and the selected group's title, evidence and Tracks in
    the stage; Settings pages in the pane with no Back). Clicking the active
    tab folds only its pane, keeping its raised band and rotated label. Drag a
    left tab past a few points and release inside the rail: a 2 px amber
    insertion mark tracks the gap, the order commits once, and Escape mid-drag
    restores it; Alt+Up/Down on a focused tab moves it one slot. Ctrl+B toggles
    the left pane; Ctrl+I names Properties (starts folded, shows `Select track`
    when empty, updates on selection only while open, and stays open across
    resize; both panes open at 800×600 leave a 140 px stage): with Properties
    active it toggles the right pane, and with Fidelity active it activates
    Properties and opens the pane. The right rail holds Properties then Fidelity
    in fixed order with no reordering: clicking the inactive tab switches the
    shared pane and opens it if folded, clicking the active tab folds or unfolds
    only the pane, and switching right tabs leaves the left tab, stage and
    selection alone. Up/Down on the right rail walks and wraps both tabs;
    Enter/Space follows the same press rules.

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
