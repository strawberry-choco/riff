# riff — Design Critique

Provenance: target `C:/projects/riff` · review date 2026-12-16 · source `HEAD e1339ce` · 26 findings (6 P1, 15 P2, 5 P3)

Method: design review only (detector not applicable, native platform).

## Design Health Score

| # | Heuristic | Score | Key Issue |
|---|-----------|-------|-----------|
| 1 | Visibility of System Status | 3 | Scan line, toasts, playing and selection states exist. Sidebar highlights can lie about the active screen (F5), the smart-list count holds while typing (F13), and Clear appears with nothing upcoming (F24). F5, F13, F24 → 4 |
| 2 | Match System / Real World | 3 | Copy is plain and product-specific. "is not missing" double-negates beside the Not switch (F12), duration wells lose their units (F16), and the native picker is demoted behind a typed path field (F17). F12, F16, F17 → 4 |
| 3 | User Control and Freedom | 3 | Escape order, cancels and discard guards are thorough. Playlist-entry and tag writes have no undo (F19), and Play/Shuffle are dead controls on an empty playlist (F10). F19, F10 → 4 |
| 4 | Consistency and Standards | 3 | One visual system, but focus rings diverge (F3), hover overrides selection (F7), button and destructive styles drift (F8), and the missing row breaks the row grid (F9). F3, F7, F8 → 4 |
| 5 | Error Prevention | 3 | Confirmation bands and dirty-draft guards are good. Empty-playlist Play is active (F10), zero-upcoming Clear is offered (F24), and tag inputs have no inline validation (F18). F10, F18, F24 → 4 |
| 6 | Recognition Rather Than Recall | 2 | Playing a track is hidden behind double-click or the context menu (F2); metadata facts live in pointer-only tooltips (F4); playlist reorder has no handle (F11); duration units vanish (F16). F2, F4, F11, F16 → 3 |
| 7 | Flexibility and Efficiency of Use | 3 | Strong keyboard traversal, shortcuts, sort headers and advanced mode. No multi-select for hand-picked batches; reorder is drag or alt-key only (F11). F11 → 4 |
| 8 | Aesthetic and Minimalist Design | 3 | The Listening Room discipline holds. Redundancy remains: Title/Artist repeated in the inspector tag block (F4), and two seek rows in Now Playing (F26). F4, F26 → 4 |
| 9 | Error Recovery | 2 | Outcomes reach toasts and inline lines, but several paths print raw backend errors with no recovery step (F21), invalid tag values get a generic sentence (F18), and off-screen smart-editor errors have no summary (F14). F14, F18, F21 → 3 |
| 10 | Help and Documentation | 3 | The shortcut sheet is generated from the same table as the bindings and About exposes it. It does not teach the hidden row gestures or search scope (F2, F11), and some empty states give the wrong next step (F23). F2, F11, F23 → 4 |
| **Total** | | **28/40** | **Good — address weak areas, solid foundation** |

## Design Specificity Verdict

**LLM assessment**: Strongly authored. The Listening Room is not decoration on a generic shell: the warm five-step surface ladder, one amber lamp, amber-spill hover, flat surfaces, fixed 56/280/88 frame, four-step type scale, and context-dependent track-row anatomy all show up in the code and are enforced by token sweeps. The voice is quiet and declarative ("Clear upcoming", "Mixed across N tracks", "(missing)"), not marketing copy. The places where it slips toward a generic player are behavioral, not visual: hidden double-click play, unmarked drag reorder, and status/navigation states that stop matching the screen.

**Deterministic scan**: not applicable (native platform).

**Visual overlays**: none — native platform; no browser or live overlay path.

## Overall Impression

A genuinely disciplined system — rare in having a written design law and code that mostly follows it. The biggest opportunity is not more styling. It is making the edges truthful and operable: the 800×600 floor currently breaks the browse and Settings layouts, several controls have no visible focus ring, and the inspector readout stops short of the metadata the product promises. Fix those while keeping the restraint, and the room disappears behind the music as intended.

## What's Working

- **The Listening Room in code.** Tokens, palette variants, type roles and motion live in one store and are swept so views cannot invent colors or sizes, not merely name them in a doc.
- **The signature track row.** One anatomy with context-switched columns, a held playing-marker slot, a checkable heart Tab stop, a composed accessible label, and a header sharing the row's own grid and grow factors.
- **Keyboard and feedback architecture.** One traversal cursor plus visible native rings, a documented Escape order, a shortcut sheet and menus fed from one shortcut table, confirmation bands, discard guards, and severity-shaped toasts with paused lifetimes.

## Priority Issues

### [F1 · P1] The supported 800×600 floor clips the browse drill and Settings

**What**: At 800 px with the sidebar's fixed 280 px, the stage is 520 px. Artists→Albums→Tracks shrinks three columns to ~173 px each; the column body is ~149 px and the album track row's fixed cells (heart 24 + number 24 + playing slot 16 + gap + duration 44 + row gaps/padding) need ~144 px, leaving about 5 px for the title. Genres→Artists→Albums→Tracks at 800 gives each column ~130 px and ~106 px of body width — narrower than the fixed cells, so the tail clips. Separately, Settings nests its 200 px rail beside the persistent 280 px sidebar: at 800 the page has ~320 px, leaving ~240 px inside a Library card row, where Watch + switch + Rescan + Remove + gaps consume ~227 px — the path gets ~10 px. DESIGN.md promises 800×600 as the floor. Evidence: `crates/riff-gui-nsh/src/screens/library/browse.rs:115-201`, `crates/riff-gui-nsh/src/components/track_row.rs:245-310`, `crates/riff-gui-nsh/src/screens/settings/mod.rs:32-64`, `crates/riff-gui-nsh/src/screens/settings/library.rs:119-173`.
**Why it matters**: At the stated minimum window the core track column and folder path become unreadable, and the Settings screen stacks two navigation rails.
**Fix**: Give columns a width floor and switch the stage to a stacked/fewer-column presentation below it; allow the album track row to drop secondary fixed cells or shrink them at narrow widths; let Settings take the full middle region (hide the global sidebar or fold its rail into horizontal tabs); move path-row actions into an overflow control at narrow widths. Add 800×600 layout tests for a 4-column drill and a path row.
**Suggested command**: `$impeccable adapt`

### [F2 · P1] Playing a track has no visible affordance

**What**: A row press selects; playback is only on double-click (`components/track_row.rs:282-290`, `screens/library/folders.rs:381-396`) or via right-click/Shift+F10 or Ctrl+Enter. Hover shows only an amber wash; there is no play control on the row. Queue rows at least state their gestures in `accessibility_description` (`screens/queue.rs:429-438`); track rows do not.
**Why it matters**: The first click on a track appears to do nothing audible. A first-time listener must guess an undisclosed double-click or open a context menu before music starts.
**Fix**: Reveal a play affordance in the row's tail (or over the cover) on hover and keyboard focus, keeping single-press selection or making that control the play target. Add an accessibility description stating "Press selects, double press plays" to track rows, and teach the gesture in the library empty state or shortcut sheet.
**Suggested command**: `$impeccable polish`

### [F3, F6 · P1] The accessibility floor fails: focus rings and light-theme status contrast

**What**: Several Tab-reachable pressable controls and text inputs paint no visible focus ring: sidebar `playlist-create`, the create-row `playlist-name` input, Create/Cancel, `smart-list-create`, `smart-lists-collapse` (`shell/sidebar.rs:260-347,395-436`); inspector `tag-edit-open` pencil (`screens/inspector.rs:477-500`); queue `queue-remove` (`screens/queue.rs:511-527`); playlist `playlist-rename-input` (`screens/playlists.rs:179-190`); and custom-list `custom-list-rename-input` (`screens/smart_playlists/mod.rs:503-530`). These are Tab stops — `nsh-core`'s `focusable` docs state that an unset `focusable` on a pressable view makes it a stop (`nsh-core/src/element/builder.rs:2278-2285`), and riff sets no `focusable(false)`/`focus_stop` — so the defect is a missing visible ring, not unreachability. `choice_row` segments are not part of this finding: they reserve a 1 px border and `.focus_visible` recolors it (`screens/settings/mod.rs:564-590`). Smart-editor `bool_choice` and `value_input` add a border only while focused, shifting geometry instead of reserving it (`screens/smart_playlists/editor.rs:697-732,875-915`). Separately, light-family `success` stays `#22c55e` and `info` stays `#3b82f6` (`theme/palette.rs:260-267`); on the toast surface `#e0e2e4` those 16 px status glyphs measure **1.75:1** and **2.83:1**, below the 3:1 non-text floor, and High Contrast light inherits the same values.
**Why it matters**: Keyboard users lose their place on real controls, and light-theme users can barely see success/info toast glyphs. Both contradict the shipping accessibility baseline in PRODUCT.md.
**Fix**: Route every pressable and text input through the shared reserved-border `tab_ring` helper (replace border-adding `focus_visible` closures with it); add Tab-ring tests for each named control. Deepen `success` and `info` in the light palette the way warning/error already are, and add contrast assertions across all four variants.
**Suggested command**: `$impeccable audit`

### [F4 · P1] The inspector readout is incomplete, repetitive, and hides facts behind pointer-only tooltips

**What**: `track_readout` lists only Title, Artist, Album, Genre, Year (`screens/inspector.rs:596-620`) while the tag editor and features.md include Album artist and Track number; `album_tag_rows` explicitly narrows to those five (`inspector.rs:732-760`). Title and Artist are already the cover's headline and subtitle, so the tag block repeats them. For mixed album fields the actual values live only in a hover tooltip attached to a non-focusable `view` (`inspector.rs:507-548`), and the Details Path row truncates with no tooltip (`inspector.rs:572-590`), making long paths unreadable.
**Why it matters**: The archivist cannot verify album artist or track number without entering edit mode, keyboard users cannot reach the mixed-value list at all, and the path — often the only disambiguator for duplicate files — is cut off. Duplication also spends the 300 px panel on facts already on screen.
**Fix**: Show all seven daily tags in the readout, omit Title/Artist where the headline/subtitle already state them, render mixed values inline or make the row focusable with an accessible description, and give Path a tooltip or wrap. Consider a read-only Measurements disclosure for ReplayGain.
**Suggested command**: `$impeccable polish`

### [F5 · P1] Sidebar highlights and playlist-row navigation disagree with the active screen

**What**: `SidebarTarget::Playlist` in `shell/sidebar.rs:609-660` sets the open list without setting `view_mode = Library`, while `ShellBranch::of` checks `Settings`/`NowPlaying` before `open` (`shell/layout.rs:230-250`). Clicking a playlist row while in Settings or Now Playing therefore highlights the row and changes nothing on screen. Opening a playlist from Folders leaves both Folders and the playlist highlighted because `is_active(Folders)` ignores `nav.open` (`sidebar.rs:560-575`). Entering Settings from an open playlist leaves that playlist row active, and Settings' "Back to the library" returns to the playlist because `open` survives the view-mode change.
**Why it matters**: Navigation does not tell the truth about where the user is; one press appears broken and another shows two current locations.
**Fix**: Make a playlist row land on Library like every other list row (preserving the query if desired, but resetting view mode and browse mode); derive the active row from the mounted branch so Folders is active only when no list is open and Settings has no active list row; mark the Settings gear active while open and relabel Back or clear the open list consistently.
**Suggested command**: `$impeccable polish`

## Persona Red Flags

**Alex (Power User)**: Keyboard shortcuts and the traversal cursor are strong, but Enter on a focused row only selects (Ctrl+Enter plays), there is no multi-select for batch add-to-playlist, reorder has no handle or drop indicator, and Tab hits controls in the sidebar/inspector that paint no ring. Search scope is invisible when he is in Artists vs All Tracks.

**Sam (Accessibility-Dependent)**: Tab stops on sidebar create/collapse, rename inputs, the inspector edit pencil, and queue remove have no visible ring; `bool_choice`/`value_input` jump 1 px when focused. Mixed album values exist only in a tooltip on a non-focusable view; the truncated Path has no gloss. On light theme, success and info toast glyphs are 1.75:1 and 2.83:1.

**Maya (Collector)**: First click on a track opens Details and plays nothing; she must discover double-click. From Settings, a playlist row does nothing. At the 800×600 window floor the Tracks column collapses to a title sliver and Settings path rows lose the path. Settings → Library always leads with `/path/to/music` and a primary "Add folder" even on macOS/Windows where she expects the native picker. Missing playlist entries misalign with the rows around them.

**Priya (Archivist)**: The inspector readout omits Album artist and Track number, so she must open the editor just to verify the two fields she cares most about; the album editor then replaces the readout with `(different)` placeholders that omit the count and values. Emptying a field does not clear a tag — it produces "Enter a value to save" — and there is no undo after a file write.

## Minor Observations

- [F22] The player bar's truncated now-playing zone has an accessible label but no tooltip, despite the comment claiming one (`shell/player_bar.rs:103-130,204-220`).
- [F23] Built-in smart-list empty states always offer "Browse All Tracks"; Recently Added points to Settings in its hint but the button goes to All Tracks, and Never Played claims every track has a play even on an empty library.
- [F24] With a current track and zero upcoming, the queue header still offers "Clear upcoming" and asks "Clear 0 upcoming?" (`screens/queue.rs:120-240`).
- [F25] The PLAYLISTS `+` opens an inline create row while the SMART LISTS `+` immediately opens a full-screen editor; neither has a tooltip, and the vocabulary alternates between Smart Lists, Smart Playlists, and list.
- [F26] Now Playing shows a second seek row directly above the player bar's seek row, and its expand toggle label says "Exit expanded player" while the screen is called Now Playing. The duplicate seek is documented as intentional; worth reconsidering.

## Questions to Consider

- What if a row's primary pointer gesture played the track and selection followed the cursor, instead of making play a hidden second click?
- Should "Search your library…" become a real all-library result view rather than filtering whichever Library section was last open?
- If 800×600 is a hard promise, what collapses first: the global sidebar in Settings, the number of browse columns, or the secondary cells in a track row?
- Should ReplayGain status be visible from the player bar, not only inside Settings and the tag editor?

## All Findings

26 findings: 6 P1, 15 P2, 5 P3.

| ID | P | H | Where | What | Fix |
|---|----|---|-------|------|-----|
| F1 | P1 | 8 | `browse.rs:115-201`, `settings/mod.rs:32-64`, `settings/library.rs:119-173` | 800×600 floor collapses 3/4-column browse Tracks column and Settings path rows; Settings stacks two rails | Per-column minimums with stacked/condensed fallback; narrow row variant; full-stage Settings or horizontal rail; overflow path actions; 800×600 tests |
| F2 | P1 | 6 | `track_row.rs:282-290`, `browse.rs:459`, `folders.rs:381`, `queue.rs:429` | Track play is double-click/context-menu only; no visible play affordance or gesture description on track rows | Hover/focus play control; accessible description; teach gesture |
| F3 | P1 | 4 | `sidebar.rs:260-347,395-436`, `inspector.rs:477-500`, `queue.rs:511-527`, `playlists.rs:179-190`, `smart_playlists/mod.rs:503-530`, `editor.rs:697-732,875-915` | Tab-reachable pressables/inputs without a visible ring; two focus styles shift geometry. `choice_row` excluded — it reserves a border and recolors it | Use shared reserved-border ring everywhere; add Tab-ring tests |
| F4 | P1 | 2 | `inspector.rs:507-548,572-590,596-635,732-760` | Readout omits Album artist/Track number, repeats Title/Artist, mixed values tooltip-only on non-focusable row, Path truncates silently | Complete the tag set; dedupe; inline/focusable mixed values; gloss Path |
| F5 | P1 | 1 | `sidebar.rs:560-660`, `layout.rs:230-250` | Playlist row dead from Settings/Now Playing; double active bands over Folders; Back label returns to playlist | Land Library on playlist press; derive active row from branch; active Settings; consistent Back |
| F6 | P1 | 1 | `palette.rs:260-267` | Light success 1.75:1 and info 2.83:1 on toast surface, below 3:1 | Deepen light success/info; contrast tests across variants |
| F7 | P2 | 4 | `track_row.rs:273-281`, `browse.rs:450-458`, `folders.rs:372-380`, `sidebar.rs:495-510`, `settings/mod.rs:180-188`, `queue.rs:393-401` | Hover fill overrides selected/active band, breaking the Spill Rule | Condition hover fill on selected state; add hovered-selected style tests |
| F8 | P2 | 4 | `button.rs:30-198`, `playlists.rs:228`, `queue.rs:184`, `smart_playlists/mod.rs:682`, `settings/library.rs:240` | Three undocumented button densities; destructive triggers/confirms styled as secondary or ink_2; Settings clear is red | Unify button hierarchy and danger ink for destructive actions |
| F9 | P2 | 4 | `playlists.rs:448-541` | Missing playlist row skips cover cell, misaligns filename, adds always-visible trailing trash | Reuse Playlist row anatomy; reserve cover slot; place marker in tail; hover-reveal remove |
| F10 | P2 | 5 | `playlists.rs:69-118` | Play/Shuffle stay enabled on empty or all-missing playlist and do nothing | Disable/dim when `valid_ids` is empty, matching smart lists |
| F11 | P2 | 6 | `playlists.rs:340-405` | Drag-anywhere reorder with no handle, ghost, or insertion indicator | Add hover/focus grip and drop indicator; keep keyboard/menu paths |
| F12 | P2 | 2 | `editor.rs:450-462,593-616` | Choosing "is not missing" also shows Not switch on — double negation | Hide Not for absence comparison or drop the negated comparison option |
| F13 | P2 | 1 | `editor.rs:271-287,875-915` | Live count holds old value while typing; text/duration commit only on Enter; invalid Enter silent | Commit on blur or show "Enter to apply"; surface invalid state |
| F14 | P2 | 9 | `editor.rs:1523-1570,470` | Save with invalid rules shows reasons only under off-screen rows; no footer summary or scroll | Footer error summary; jump to first problem; focus it |
| F15 | P2 | 4 | `smart_playlists/mod.rs:503-530` vs `playlists.rs:179-190` | Custom-list rename band opens without focusing its input; playlist rename auto-focuses | Add auto-focus and matching ring |
| F16 | P2 | 6 | `editor.rs:770-800,875-915` | Duration wells' hh/mm/ss placeholders disappear once filled, leaving three bare numbers | Persistent unit suffix/labels |
| F17 | P2 | 2 | `settings/library.rs:60-110`, `platform/library_paths.rs:113-136` | Library settings leads with Unix-style typed path and primary "Add folder"; native picker is secondary "Browse…" on every OS | Platform-adaptive primary picker on macOS/Windows; typed path as fallback; neutral placeholder |
| F18 | P2 | 9 | `model.rs:828-856`, `tag_editor.rs:361-430` | Emptying a tag cannot clear it; invalid numeric input gives generic "Enter a value to save"; no inline validation | Support clearing tags; per-field validation; explain dirty/save state |
| F19 | P2 | 3 | `playlists.rs:509-525`, `menus/track.rs:260-280`, `tag_editor.rs:361-430` | No undo for playlist entry removal/reorder or saved tag writes; confirmations uneven | One-step undo for list edits; confirmation/diff preview for file writes |
| F20 | P2 | 6 | `tag_editor.rs:200-255`, `model.rs:815-826` | Album editor replaces readout with `(different)`, dropping count/values; Save album doesn't say how many tracks | Use "Mixed across N tracks" in placeholders/tooltips; state track count on Save |
| F21 | P2 | 9 | `playlists.rs:598-622`, `smart_playlists/mod.rs:604-620`, `menus/track.rs:260-280`, `settings/library.rs:352` | Backend error strings surfaced verbatim in status lines/toasts, often with no recovery step | Map to plain product sentences with next action; keep technical detail logged |
| F22 | P3 | 6 | `player_bar.rs:103-130,204-220` | Truncated now-playing title/meta has no tooltip despite comment claiming one | Bind a flat tooltip carrying full title and meta |
| F23 | P3 | 2 | `smart_playlists/mod.rs:102-150` | Built-in empty states always offer Browse All Tracks; Recently Added and Never Played copy mismatches empty library | Give each kind its own action/copy (Add folder when library empty) |
| F24 | P3 | 5 | `queue.rs:120-240` | Clear upcoming offered and confirmable with zero upcoming ("Clear 0 upcoming?") | Hide Clear when `up_next_total == 0` |
| F25 | P3 | 4 | `sidebar.rs:254-277,395-436`, `editor.rs:189-205` | PLAYLISTS `+` and SMART LISTS `+` behave differently with no tooltip; Smart Lists / Smart Playlists / list terminology drifts | Same affordance pattern, tooltips, one term |
| F26 | P3 | 4 | `now_playing.rs:252-282`, `player_bar.rs:245-280,672` | Now Playing duplicates the bar's seek row; "Exit expanded player" conflicts with "Now Playing" | Show one seek control per view; align vocabulary |

## Since Last Run

This is the first saved critique for this target; no prior snapshot exists under `.impeccable/critique/`.

## Run Notes

- **Target slug**: not computed — the Impeccable `context` launcher timed out, so this report was written directly to `.impeccable/critique/riff-design-review-2026-12-16.md` rather than through `critique-storage write`.
- **Ignore list**: `.impeccable/critique/ignore.md` read — 1 entry (inspector auto-open above 1000 px and the resulting proportional compression are deliberate; not reported).
- **Assessment**: native platform → design review only inline; no sub-agent split, no degraded banner required.
- **Detector / browser / overlays**: not applicable (native nsh frontend; no web markup, no CDP/browser path). No live-server or temp files created.
- **Visual evidence**: docs screenshots could not be inspected visually by this model; findings are grounded in the production source, headless layout/shell/flow tests, and token values (contrast computed directly from palette hexes).
- **Focus-ring correction**: `choice_row` segments reserve a 1 px border recolored by `.focus_visible` and are excluded from F3; the verified gap set is Tab-reachable pressables/inputs with no visible ring.
- **Tracking**: this file is untracked and `.impeccable/critique/` is not gitignored; no tracked source files were changed.

## Next Steps

Priority direction: choose one of the following.

1. **Accessibility baseline (F3, F6)** — focus rings and light-theme status contrast; smallest, highest-trust fixes.
2. **Layout floor (F1)** — make 800×600 genuinely usable in browse and Settings.
3. **Core player and library ergonomics (F2, F4, F5, F9–F11)** — play affordance, inspector metadata, navigation truth, missing rows.

Scope: top 5 Priority Issues only; all P1/P2 findings (F1–F21); or all 26 findings including P3 cleanups. Re-run `$impeccable critique` after fixes to see the score improve.
