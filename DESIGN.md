---
name: riff
description: A quiet, offline collection manager for the music you already own.
colors:
  unlit: "#0e0d0c"
  floor: "#121110"
  wall: "#161514"
  lamp-wash: "#1f1d1b"
  raised: "#282521"
  amber-spill: "#2a1c0e"
  bone: "#ededf0"
  bone-dim: "#a8a8b4"
  smoke: "#8e8e9a"
  hairline: "rgba(255, 255, 255, 0.08)"
  edge: "rgba(255, 255, 255, 0.10)"
  lamp-amber: "#f0821e"
  lamp-amber-ink: "#f0821e" # deepens to #9a3412 in the light family
  lamp-amber-bright: "#ffb833"
  focus-violet: "#a78bfa"
  confirm-green: "#22c55e"
  caution-amber: "#eab308"
  fault-red: "#ff5252"
  info-blue: "#3b82f6"
typography:
  display:
    fontFamily: "IBM Plex Sans"
    fontSize: "30px"
    fontWeight: 600
  headline:
    fontFamily: "IBM Plex Sans"
    fontSize: "20px"
    fontWeight: 600
  title:
    fontFamily: "IBM Plex Sans"
    fontSize: "18px"
    fontWeight: 600
  body:
    fontFamily: "IBM Plex Sans"
    fontSize: "14px"
    fontWeight: 400
  label:
    fontFamily: "IBM Plex Sans"
    fontSize: "12px"
    fontWeight: 400
  label-strong:
    fontFamily: "IBM Plex Sans"
    fontSize: "12px"
    fontWeight: 500
  readout:
    fontFamily: "monospace"
    fontSize: "12px"
    fontWeight: 400
rounded:
  xs: "3px"
  sm: "6px"
  md: "10px"
  xl: "18px"
  full: "999px"
spacing:
  xs: "4px"
  sm: "6px"
  md: "8px"
  lg: "12px"
  xl: "16px"
  xxl: "24px"
components:
  button-primary:
    backgroundColor: "{colors.lamp-amber}"
    textColor: "{colors.unlit}"
    rounded: "{rounded.sm}"
    padding: "6px 8px"
  button-secondary:
    backgroundColor: "transparent"
    textColor: "{colors.bone-dim}"
    rounded: "{rounded.sm}"
    padding: "6px 8px"
  button-danger:
    backgroundColor: "transparent"
    textColor: "{colors.fault-red}"
    rounded: "{rounded.sm}"
    padding: "6px 8px"
  button-icon-ghost:
    backgroundColor: "transparent"
    textColor: "{colors.bone-dim}"
    rounded: "{rounded.full}"
    size: "32px"
    width: "32px"
    height: "32px"
  play-primary:
    backgroundColor: "{colors.lamp-amber}"
    textColor: "{colors.unlit}"
    rounded: "{rounded.full}"
    size: "40px"
    width: "40px"
    height: "40px"
  nav-row:
    backgroundColor: "transparent"
    textColor: "{colors.bone-dim}"
    rounded: "{rounded.sm}"
    padding: "4px 6px"
  nav-row-active:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.bone}"
    rounded: "{rounded.sm}"
    padding: "4px 6px"
  track-row:
    backgroundColor: "transparent"
    textColor: "{colors.bone}"
    rounded: "{rounded.sm}"
    padding: "0 6px"
    height: "44px"
  track-row-selected:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.bone}"
    rounded: "{rounded.sm}"
    padding: "0 6px"
    height: "44px"
  search-field:
    backgroundColor: "{colors.lamp-wash}"
    textColor: "{colors.bone}"
    rounded: "{rounded.full}"
    padding: "8px"
    width: "280px"
  settings-card:
    backgroundColor: "{colors.wall}"
    rounded: "{rounded.md}"
    padding: "12px 16px"
  switch:
    backgroundColor: "{colors.raised}"
    rounded: "{rounded.full}"
    width: "32px"
    height: "18px"
---

# Design System: riff

## Overview

**Creative North Star: "The Listening Room"**

A room that is dark until something is playing. The walls are warm charcoal, never pure black; the only light in the room is one amber lamp, and it is pointed at whatever is live — the track that is playing, the row you selected, the switch you turned on, the one button that starts everything. Everything else in the room recedes into the wall so thoroughly that you notice it only when your pointer or your arrow keys land on it.

This is an application, not a stage. The room's job is to disappear behind the music, so the system's expression lives in restraint and in exactness: a four-step type scale with no intermediate sizes, a neutral ladder where every grey is tinted warm, hairline separators instead of boxes, and generous 44px rows that make a 400-track listing feel unhurried. Density is high — columns of artists, albums and tracks sit side by side — but the air between them is deliberate, never tight.

The visual anti-reference is the streaming client: gradient cards, cover-art walls, colored genre tags, glowing primary buttons, and accent color sprayed across the chrome. riff's surface is one material (warm dark), one lamp (amber), and the discipline to leave 90% of the screen unlit. The second refusal is skeuomorphism — no wood, no leather, no chrome knobs, no drop shadows inside the window. Depth is a tonal step plus a 1px line, never a cast shadow.

**Key Characteristics:**
- One material: warm near-black surfaces in five tonal steps, #0e0d0c to #282521.
- One lamp: amber reserved for live state (playing, selected, on, primary action) and the brand mark. Fills stay `#f0821e` in both families; text and icons take the brand ink, which deepens to `#9a3412` on light.
- Amber-tinted hover washes instead of grey ones — hovering a row warms it rather than lightening it.
- Four type sizes (12 / 14 / 20 / 30), one family (IBM Plex Sans with regional CJK extensions), one monospace role (clock readouts).
- Flat at rest, hairline-separated; no riff-authored surface casts a shadow.
- Chrome is a fixed titlebar (56px) and player bar (88px) around two 40px tool rails and foldable in-flow panes — a 280px left tool pane and a 300px right tool pane shared by Properties and Fidelity — that never scroll away.
- Every control is invisible until pointed at or keyboard-focused.

## Colors

A single warm neutral ladder carrying one amber accent, with a keyboard-focus violet that deliberately shares no hue with the brand.

### Primary
- **Lamp Amber** (`#f0821e`): the room's only lamp, as a fill. It appears on the brand mark, the fill of the play/pause circle, the fill of a switch in the on position, and the primary action button. It is never decoration and never a section tint.
- **Lamp Amber Ink** (`#f0821e` dark, `#9a3412` light): the same lamp as text, icons and thin marks. It appears on the wordmark, the title and marker of the row that is currently playing, an engaged toggle (shuffle, repeat, mute, queue), the licence link, the queue's `NOW` readout, the selected appearance radio's ring and dot, and the played portion of the seek and volume rails. The fill value reads only 1.9 to 2.4:1 on a light panel, so light deepens the ink until every one of those marks clears its WCAG floor.
- **Lamp Amber Bright** (`#ffb833`): used only as the light stop of the play circle's vertical gradient (bright at the top, `#f0821e` at the bottom). It does not appear as a flat fill anywhere.

### Secondary
- **Focus Violet** (`#a78bfa`): the keyboard-focus ring, and nothing else. A violet no other token wears, so focus can never be mistaken for brand emphasis. On light surfaces it deepens to `#6d28d9`; under High Contrast it becomes gold (`#ffd700` on dark, `#7a5f00` on light) because violet cannot hold 3:1 against a dimmed surface.

### Tertiary
- **Confirm Green** (`#22c55e`), **Caution Amber** (`#eab308`), **Fault Red** (`#ff5252`), **Info Blue** (`#3b82f6`): status only, never surface fills. On the light family, warning and error move to the deep end of their own hue (`#854d0e`, `#991b1b`) because those slots paint text and a bright yellow reads 1.25:1 on a light panel.

### Neutral
- **Unlit** (`#0e0d0c`): the window background — the room with the lights off.
- **Floor** (`#121110`): the track/row plane and the settings page canvas, one step up from the window so a listing reads as a floor you walk on.
- **Wall** (`#161514`): panels and cards — the titlebar, both tool rails and tool panes, the player bar, a settings card.
- **Lamp Wash** (`#1f1d1b`): hover fills on solid controls, popover background, the search field's well.
- **Raised** (`#282521`): the selected band — the active tool tab, the active pane row, the selected track row, a pressed control, the switch track when off.
- **Amber Spill** (`#2a1c0e`): the wash under a hovered row. Hovering warms a row toward amber rather than lightening it toward grey; this is the single most distinctive move in the system.
- **Bone** (`#ededf0`), **Bone Dim** (`#a8a8b4`), **Smoke** (`#8e8e9a`): the three ink rungs. Bone is primary text and the wordmark's neighbours; Bone Dim is every secondary column, nav label and icon; Smoke is metadata, durations, counts, section headers and hints. Finding Ink (`#d9a29a` dark, `#8c3a45` light) is the fourth rung: a fact about the file that disagrees with itself, never a status colour and never the lamp.
- **Hairline** (`rgba(255,255,255,0.08)`), **Edge** (`rgba(255,255,255,0.10)`): the 1px separators between bands and the slightly stronger 1px outline on bordered controls.

The light family is **derived, not designed separately**: surfaces mirror channel-wise (the warm cast flips cool — `#0e0d0c` becomes `#f1f2f3`, `#282521` becomes `#d7dade`), ink mirrors its ladder (`#ededf0` becomes `#12120f`), lines flip white to black at unchanged alphas, and the amber fill is untouched. Three exceptions are deliberate: the brand ink deepens from `#f0821e` to `#9a3412` because the fill value cannot carry text or a rail on a light panel; the amber spill is re-derived from the amber itself at ~9% coverage rather than mirrored (mirroring it would turn it blue); and the two muted ink rungs, warning and error are chosen against the light surfaces directly at the same AA floor rather than inverted. High Contrast is a **token-set variant over each base**, never a third design: brand, `on_brand` and the four status colours inherit, while the light-bearing slots are re-picked — the planes pinned to the family's extreme (pure black under dark, pure white under light, the warm/cool cast kept in the steps above), the three ink rungs stepped to clear 7:1 on every fill (dark `#ffffff` / `#e0e0e6` / `#c2c2cc`, light `#000000` / `#1a1a1a` / `#333333`), the hover wash strengthened, and hairlines and borders raised until they clear 3:1 on every plane (white 46% / 60% under dark, black 46% / 60% under light). The pinned planes are the one sanctioned exception to the Warm Black Rule below.

### Named Rules

**The One Lamp Rule.** Amber marks what is *live* — playing, selected, on, primary. The fill is family-invariant and carries `Unlit` text; text, icons and rails take the brand ink, which deepens on light. If a surface is not in one of those four states, it does not get amber. A screen with six amber marks has failed; a screen with one or two has found the lamp.

**The Warm Black Rule.** There is no pure black and no neutral grey in this system. Dark surfaces lean warm brown (`#161514`, not `#161616`); light surfaces lean cool blue. If a colour looks like a default slate from a UI kit, it is wrong. (High Contrast is the sole exception: its window is pinned to pure black or pure white, and the warm/cool cast lives in the surfaces above it.)

**The Spill Rule.** Hover warms; it does not lighten. A hovered row takes `#2a1c0e`, an amber-tinted spill, never `rgba(255,255,255,0.05)`. Selection then steps up to `#282521`. Hover and selection must remain distinguishable at a glance.

## Typography

**Display Font:** IBM Plex Sans (embedded Regular / Medium / SemiBold, plus the regional IBM Plex Sans SC / TC / JP / KR faces; no system fallback chain, all TTFs ship in the binary)
**Body Font:** IBM Plex Sans
**Label/Mono Font:** the platform's `monospace` (Consolas / Menlo / DejaVu Sans Mono), used only for time readouts

**Character:** one humanist sans at three weights, doing every job in the room. IBM Plex Sans's tall x-height and open apertures keep 12px metadata legible at a glance and 14px track rows scannable down a column of four hundred. There is no display face: the largest type in the app is the same family as the smallest, scaled up and given weight. The restraint is the point — a second family would be a second voice in a room built for one. The SC, TC, JP and KR faces are regional extensions of that same family, selected by the active interface locale.

### Hierarchy
- **Display** (600, 30px): the Now Playing title, and nothing else. One per screen.
- **Headline** (600, 20px): the current screen or panel title — the settings page, a playlist's, a smart list's, the rule editor's, a duplicate group's title. One per screen; section headings inside a page stay labels.
- **Title** (600, 18px): the `riff` wordmark. Sized large enough to sit beside an 18×20 mark, not large enough to be a headline. The one size outside the four steps; the only text tier a role setter does not cover.
- **Body** (400, 14px): the workhorse. Nav rows, track titles, artist and album columns, button labels, setting names.
- **Label** (400, 12px): metadata and structure — durations, counts, artist/album readouts, pane toolbars (`SMART LISTS`, `PLAYLISTS`), hints. Medium (500) for the tool tabs' rotated labels and card headings.
- **Readout** (400, 12px, monospace): elapsed and total time. Tabular by nature so the digits do not shift as they count.

No line-height or letter-spacing tokens are declared: the framework's defaults carry them. Section headers are uppercase at 12px with no added tracking — the uppercase itself does the work.

### Named Rules

**The Four Steps Rule.** 12, 14, 20, 30. Nothing between them. A 16px heading or a 13px hint is a bug, not a refinement — the scale's power is that every jump is visible.

**The One Family Rule.** IBM Plex Sans for everything except clock readouts. No second sans, no serif for "warmth", no decorative face for the Now Playing title. A CJK locale appends its regional IBM Plex face to the end of the same stack so Han forms match the interface language without introducing a second family.

## Layout

A fixed titlebar and player bar around two tool rails, foldable in-flow panes and one elastic stage:

- **Titlebar** — 56px, full width, drag region. Brand cluster at the left, one 280px pill search field on the window's center line, and the `?` shortcuts control at the right flank, whose right padding reserves the platform's caption-button region. There is no Details toggle, Tools menu or Settings gear: the tool rails own those jobs. Notices settle in the toast stack, never in the titlebar.
- **Middle** — fills all remaining height. Left to right: a 40px left tool rail, an optional 280px left tool pane, the elastic stage, an optional 300px right tool pane and a 40px right tool rail. Rails and panes sit on `Wall` with 1px `Hairline` boundaries; the stage keeps its own background per surface. Panes narrow the stage in flow and never overlay it.
- **Player bar** — 88px, pinned at the bottom, never scrolls. Inside it, 16px side insets and a 12px vertical inset leave a 64px band: a 32px seek row over a 40px transport row. The bar splits into three zones — a 250px-max now-playing cluster, a center column protected at a 152px minimum, and a right cluster — with 20px gaps between them.
- **Up Next** — a 360×280 panel anchored to the stage rectangle, inset 12px and clamped to the stage's width, floating above the player bar when the queue is open. It never covers a tool pane or either rail.

The stage is a **row of elastic columns**: every list column prefers 280px, and the columns carve up the stage's width between them — shrinking proportionally when it is tight, with the last (absorbing) column taking the remainder when there is room to spare. There are no media breakpoints and no horizontal scrolling. The left pane is open by default on the Library tab; the right pane starts folded with Properties as its default active tab. Both panes are fixed-width (280px left, 300px right, no resize handles), fold to nothing in flow, and are user-controlled alone: selection updates an open right pane in place and never opens a folded one, and resizing the window never changes either pane's state. Properties and Fidelity share the one right pane, its open state and its active tab; both persist with the tool layout. There is no narrow-width gate. The Settings tab uses the same left pane for its five pages, with the selected page in the stage and no inner rail or Back control; Duplicates splits the same way, controls and group list in the pane and the selected group's detail in the stage.

The window's floor is 800×600, enforced by the platform's minimum size. At that floor the default state keeps a 440px stage (40px rail + 280px Library pane + 440px stage + 40px right rail), with the 440px seek row, 320px hero and 620px shortcut sheet still fitting. Opening both panes at the floor is an explicit user choice that leaves a 140px stage; panes never auto-fold. Below 600px the frame would clip or collapse, which is a broken frame rather than a compact one. A smaller window is a redesign, not a resize.

Rhythm comes from six spacing steps: 4 (a glyph beside its label inside one control), 6 (a thumbnail beside its text, the row's own horizontal padding), 8 (siblings in a row), 12 (boundary between grouped regions, and the panes' own padding), 16 (a card's inner padding, the gap between a setting's label and its control), 24 (the settings page gutter and the gap between cards). Track rows are 44px tall; the cover tile inside them is 32px.

### Named Rules

**The Fixed Frame Rule.** The titlebar (56px) and player bar (88px) span the full window, the tool rails keep 40px each, and the panes keep their fixed 280px and 300px widths. The frame never scrolls with the content — the stage and each pane scroll themselves, the room stays put.

**The Absorbing Column Rule.** Lists add columns to the right until the window runs out of room; the last column is the one that grows into the remainder, and when the stage is short of room every column shrinks proportionally instead of the stage scrolling sideways. A new column is never inserted in the middle.

**The In-Flow Detail Rule.** The right pane is a shell pane in flow, not a stage column and not a floating layer. Properties and Fidelity share its one open state, with Properties as the default active tab. It starts folded, is user-controlled, and never auto-opens on selection: a row press or selection change updates an open pane and cannot open a closed one; opening and switching are explicit — a right-rail tab press, Ctrl+I, the Track menu's `Analyze Fidelity` or `Inspect Fidelity`, or the Properties `FIDELITY` block. An open pane narrows the stage in flow; the user owns its open state, resizing never changes it, and there is no narrow-width gate. On unsupported views (Settings, Now Playing, the Smart Playlist editor) and with nothing selected it shows the centered `Select track` placeholder; Escape folds it only when it shows a readout or report, never a placeholder-only pane.

## Elevation & Depth

**The window is flat.** No riff-authored surface casts a shadow — not a tool rail or pane, not the queue panel, not a settings card, not a menu a riff module builds. Depth inside the window is conveyed by exactly two devices: the five-step surface ladder (Unlit → Floor → Wall → Lamp Wash → Raised) and the 1px hairline. A settings card is `Wall` on a `Floor` canvas with a hairline border; a selected row is `Raised` on `Floor` with no border at all.

Four shadow tokens do exist — menu and window, each in a dark and a light variant — because the framework draws popovers and context menus itself and reads them. They are not applied by any surface riff authors: outside the token catalogue screen, no call site uses them. Treat them as a framework contract, not as an available elevation.

### Shadow Vocabulary
- **Menu, dark** (`0 8px 20px rgba(0,0,0,0.45)`): framework popovers, context menus and tooltips over the dark family.
- **Menu, light** (`0 8px 20px rgba(0,0,0,0.18)`): the same geometry at the lower coverage a bright canvas needs.
- **Window, dark** (`0 12px 28px rgba(0,0,0,0.47)`): floating windows over the dark family, one step larger than a menu.
- **Window, light** (`0 12px 28px rgba(0,0,0,0.20)`): the same drop, light coverage.

### Named Rules

**The Flat Wall Rule.** A surface riff draws is flat. If you find yourself reaching for a shadow to separate two regions, use a tonal step or a hairline instead. The only permitted exception is a framework-rendered popover, which the framework shadows on its own.

**The Two-Device Rule.** Separation is either a step on the surface ladder or a 1px line — one of the two, decided by whether the boundary is a change of plane (ladder) or a change of region within one plane (hairline). Never both, and never a border plus a shadow.

## Shapes

Soft industrial: corners grow with the surface. A 3px radius on a 32px cover tile, 6px on every control (buttons, nav rows, track rows, inputs, segmented choice), 10px on cards, popovers and the queue panel, 18px for large containers and the Now Playing hero cover, and full-round for pills, the switch, the seek rail, the volume rail and every circular transport button.

Borders are always 1px and always a token: `Hairline` between regions and bands, `Edge` on bordered controls and segmented buttons. The primary play/pause circle carries a 1.5px border that is transparent at rest and takes `Edge` on hover — a ring that appears rather than a fill that changes.

The brand mark is four rounded bars (`[0.55, 0.95, 0.70, 0.40]` of the box height, 10% inset, radius half the bar width) in flat amber, 18×20 in the titlebar. One SVG file feeds both the titlebar and the tray icon so they cannot drift.

### Named Rules

**The Radius Follows Size Rule.** Small object, small radius. A control is always 6px regardless of its height; a panel is always 10px; only the hero gets 18px. The radius ladder is read from the surface's role, never from how it looks in one screenshot.

## Motion

**Character: the lamp comes up, never travels.** Motion is luminance first. A state change settles a color onto the thing that just became live; the room does not slide, zoom, bounce or stagger. The only position changes are short and anchored: the switch knob crossing its track, and a floating surface — a toast or the queue panel — rising a few points off the edge it belongs to.

**The ladder.** Five tempos, all decelerating into rest (`cubic-bezier(0.16, 1, 0.3, 1)`), all collapsed to zero under Reduce Motion:

| Token | Tempo | What it governs |
|---|---|---|
| `MOTION_HOVER_MS` | 100 ms | Hover washes, the reveal of a hidden row control, the play circle's press scale |
| `MOTION_ENTRANCE_MS` | 120 ms | A toast's arrival — fade plus a 6px rise |
| `MOTION_DEFAULT_MS` | 180 ms | A state color settling: the playing title handing the amber over, a switch's track and knob |
| `MOTION_LAYER_MS` | 200 ms | The queue panel's arrival — fade plus a 6px rise off the bar |
| `MOTION_REDUCED_MS` | 0 ms | Every riff-authored tween when Reduce Motion is on |

**The Lamp Handoff Rule.** When playback moves to another row, the amber on the title does not jump: it fades down on the old row and up on the new one over `MOTION_DEFAULT_MS`. Nothing else about the row changes — no background, no icon, no bar.

**The Anchored Layer Rule.** A floating layer enters from the edge it belongs to. The queue panel fades and rises 6px off the player bar; it never slides in from the stage edge, the screen edge, or off-window. A layer with no anchoring edge does not animate in.

**The No Travel Rule.** Navigation between screens is a cut. Rows, columns, the tool rails, the panes and the stage never slide, cross-fade or reflow through a transition; folding a pane, switching tabs and committing a reorder are instant cuts with no width tween, ghost or shadow. The fixed frame is what makes the room feel still, and moving content through it would spend that stillness for nothing.

**The One Loop Rule.** The loading spinner is the only looping motion. Every other animation is a one-shot state change, ends where it started or at rest, and is interruptible because it is a style transition rather than a sequence.

### Named Rules

**The Reduce Motion Tempo-Zero Rule.** Reduce Motion resolves every riff-authored duration to `0 ms` and removes the authored entrances outright; the spinner holds still. It never desaturates the palette, removes the focus ring, or hides a state change — the color lands on the first frame, exactly where the moving version would have ended. Riff's toggle and the OS setting resolve as one predicate for riff-authored motion, and the choice takes effect on the same frame; nsh's native surfaces (popup menus, scrollbars, its own popup looks) read only the OS flag, because riff has no hook into the framework environment.

## Components

### Buttons
- **Shape:** 6px radius (`{rounded.sm}`), 6px vertical and 8px horizontal padding, `body` type at 14px.
- **Primary:** amber fill, `Unlit` text on it — the reverse of the room, so the one affirmative action reads as lit from within. One per card or band, never two.
- **Secondary:** transparent with a 1px `Edge` border and `Bone Dim` text; hover fills with `Amber Spill`.
- **Danger:** the same hairline box as secondary, with `Fault Red` text. Weight lives in the colour, never in a louder fill.
- **Hover / Focus:** hover is a wash or a border shift at 100ms; keyboard focus adds the 1px violet ring (see Focus, below).

### Icon buttons
- **Shape:** a 32px circle with a 16px glyph, transparent at rest. Hover fills `Lamp Wash`, press fills `Raised`, and the glyph warms from `Bone Dim` to `Bone`.
- **Engaged state:** a toggle that is *on* (shuffle, repeat, mute, queue) paints its glyph in brand ink in **every** state, including rest. Brand ink states outrank hover ink.
- **Primary play/pause:** a 40px circle carrying the amber vertical gradient, an 18px `Unlit` glyph, a transparent 1.5px ring that turns `Edge` on hover, and `Raised` fill while pressed (the gradient is removed on press).

### Search field
- **Style:** a full-round pill, 280px wide, on `Lamp Wash`, 8px padding, 14px `Bone` text, `Smoke` placeholder. It sits on the titlebar's center line and is the only input in the chrome.
- **Focus:** `Ctrl+K` sends the cursor into it; the violet ring appears around the pill. Escape clears the needle, restores the full listing, and surrenders focus.

### Track row (signature)
The central reading surface of the app — one anatomy, three column sets, chosen by the listing that hosts the row: a 24px favorite cell, an identity cell, truncating 14px text columns, then the tail (missing marker, playing marker, duration). 44px tall, 6px radius, transparent at rest, amber spill on hover, `Raised` when selected, a 1px violet ring when the keyboard traversal names it.

- **Library row** (All Tracks, a folder's tracks, search results): the 32px cover tile, then title / artist / album / time. The art identifies a track whose album is named nowhere else on screen.
- **Album row** (the Tracks column): the file's own track number in the cover's place, then title / time. The album is named and pictured beside the column, so the row spends its width on the one fact only it can carry — the curator's sequence. A file with no number shows `-`, the same "unknown" the duration column uses.
- **Playlist row** (a playlist or a smart list): the row's place in the list, the cover, then title / artist / time. A list is an order of tracks from everywhere, so the position leads and the album column would be noise.
- **Playing row:** the title — and only the title — turns brand ink. No background change, no left bar, no icon. The marker keeps its 16px column whether the row is playing or not, so the text columns never shift under the row the eye is on.
- **Favorite:** a 16px heart in the leading cell — the outline glyph in `Smoke` when unset, the filled glyph in `Bone` (`ink`) when set, one silhouette in both states. The whole cell is the press target. The heart is not a lamp mark: in a favorites-heavy collection a field of amber would compete with the one row that is playing.
- **Missing:** a `(missing)` label in 12px `Smoke` plus a `▸` playing marker, both muted. A dangling playlist entry stays visible and struck through at the text level rather than removed.
- **Listing header:** a 28px strip above the listing, laid out on the row's own grid rather than in its corner — the sort menu in the leading cell, then the columns' names in 12px `Smoke`: `Title`, `Artist`, `Album`, `Time`, and the album listing's `#` over the number cell. Every named column is a press target: a press takes that field's order, a second reverses it, and the field's label brightens to `Bone Dim` with `↑` or `↓` while it holds the listing. The file order has no column of its own, so the leading cell states it (`# ↑`, `# ↓`) there and is the sort glyph everywhere else, opening the ten-row menu — the strip always says the order once, never twice. Time sits in the duration's 44px box, so the column's name and its digits share a right edge. No rule, no fill: the header is the same plane as the listing it heads.

### Navigation
- **Tool rails:** two 40px strips (`Wall`, 1px `Hairline` facing the pane or stage) at the outer edges, 4px vertical padding, 2px gaps between tabs. The left rail holds six tabs — Library, Smart Lists, Playlists, Duplicates, Flagged Tracks, Settings — and the right rail holds two tabs — Properties and Fidelity — in that fixed order, with no reordering. Every tab is 32px wide with a content-sized height: 8px top pad (compacting toward 4px when height is tight), its 12px/500 title kept unwrapped on one line and rotated 90° counter-clockwise (reading bottom-to-top), sized by its natural width (which becomes the title's visual height), a 4px one-space gap, a 16px glyph, and 8px bottom pad (compacting with the top). Because the title reads bottom-to-top, the glyph sits ahead of it in reading order, one space below the title. The left rail scrolls itself when its six titled tabs outgrow the window height at the 800×600 floor. Inactive left tabs sit transparent with a `Bone Dim` glyph and label; hover takes an `Amber Spill` wash and `Bone` ink. The active tab on either rail wears a `Raised` band with `Bone` glyph and label, kept whether its pane is open or folded. A picked-up drag tab wears `Raised` and `Bone` with the `Grabbing` cursor; a resting tab shows `Grab` on hover. Keyboard focus adds the 1px `Focus Violet` ring on top of the state band. No count badges, no shadows, no floating ghost, no travel. Every tab is a `Tab` in a `Tablist` with an accessible label and selected state. Left tabs reorder by pointer drag (past a 4pt slop, with a 2px `Lamp Amber Ink` insertion mark inset 4px from the rail edges, committing once on release inside the rail and restoring on Escape) or by Alt+Up/Down on the focused tab.
- **Pane rows:** the same row anatomy in every left-pane tool — 14px `Bone Dim` label, optional 16px leading glyph, optional 12px `Smoke` count at the right, 4px/6px padding, 6px radius. Transparent at rest, amber spill on hover, `Raised` with a `Bone` label when active or selected. The Settings pane's five page rows carry icons and labels; the Duplicates pane's group rows are 44px with a 14px `Bone` title over a 12px artist/copy line.
- **Pane toolbars:** 12px uppercase `Smoke` (`SMART LISTS`, `PLAYLISTS`) with the New `+` control beside them. Not a link, never amber. The Library pane has no heading, and no pane carries a fold chevron — the rail tab is the one fold control.
- **Right pane (Properties and Fidelity):** 300px wide, 1px `Hairline` on its left edge, a fixed-height header over a scrolling body, and a single centered 12px `Smoke` `Select track` placeholder when empty or unsupported. Properties' header names the selection kind (`TRACK`/`ALBUM`/`ARTIST`/`GENRE`, or `PROPERTIES`) and Fidelity's shows `FIDELITY`, both at 12px `Smoke` with a 24px close control on the right that folds the shared pane; Fidelity's header also carries a dense secondary `Analyze` action while a resolved Track is selected on a supported view. Selection never uses amber; the insertion mark and the Duplicates primary action are the only new amber marks. The Properties readout's cover is pressable once the tile holds pixels; an artless well is not a control. Pressing it opens the enlarged cover popup on the shell's modal sheet seam (card `560 x 620`, the art at the 512px hero box in its natural aspect ratio, centred); Escape, its Close control, the platform's modal dismissal or a vanished cover closes it without folding the pane, and no other sheet opens over it.
- **Fidelity pane:** the Fidelity tab's report in the right pane — Track title and artist, a verdict-free summary band, a still monochrome ink spectrogram with frequency and time axes and a level legend, and a collapsed `Measurements` disclosure. The header's `Analyze` action shows only when a Track is selected and submits a targeted analysis for it. Facts are `Bone` and missing values or state words are `Smoke`; no status colour and no amber appear in the data area — library facts are not live state (the One Lamp Rule). A finding is the one fact the data area may colour, and it is painted once: the summary band carries the finding count with a leading 12px marker in `Finding Ink` over the first finding's plain sentence, with the findings' own evidence behind `Why these flags?`. Opening `Measurements` shows the file facts group and the audio facts group over the label-over-value rows with their definition tooltips, then the 120-bar loudness distribution with its caption in a tooltip; the rows render clean there, so no alert is painted twice. A failed report reads `Could not analyze` with the stored reason; a silent Track shows format, integrity and file rows only; an unanalyzed Track reads `Not analyzed` and selection never starts analysis. Pressing the spectrogram chart opens an enlarged popup of the same chart over the shell; Escape or Close dismisses the popup without folding the pane or leaving Fidelity. The pane never takes over the stage.

### Cards
- **Corner Style:** 10px (`{rounded.md}`).
- **Background:** `Wall` on a `Floor` canvas.
- **Border:** 1px `Hairline`. No shadow.
- **Internal Padding:** 16px horizontal, 12px top, 8px bottom; rows inside separated by 1px `Hairline` dividers.
- **Header:** the card's name in 12px Medium `Smoke`, above the first row and below no rule.

### Form controls
- **Switch:** a 32×18 pill with a 14px knob and a 2px inset. Off: `Raised` track, `Edge` border, `Bone Dim` knob. On: amber track, amber border, `Unlit` knob. The whole pill is the target, not the knob.
- **Segmented choice:** a `Lamp Wash` pill containing 6px-radius segments separated by 4px; the selected segment takes `Raised` fill and a 1px `Edge` border with `Bone` text, the others transparent with `Bone Dim`.
- **Text input:** `Lamp Wash` fill, 6px radius, 8px padding, `Bone` text.
- **Focus:** every focusable control paints a 1px ring in `Focus Violet` (`#a78bfa`; `#6d28d9` on light; gold under High Contrast) — a border, not a glow, not an outline offset.

### Empty state (signature)
Icon, title, hint — 16px glyph in `Smoke`, 14px `Bone Dim` line, 12px `Smoke` hint, centred in the available space with 6px gaps. Every surface with nothing to show uses this block rather than blank space; the copy is the surface's own words.

### Tooltip
- **Bubble:** a `Lamp Wash` panel, 1px `Edge` border, 10px radius, 8px padding, 12px `Bone Dim` text, at most 220px wide before it wraps. No shadow: a tooltip is a surface riff draws, and riff draws flat.
- **When:** a gloss on something the surface states too tersely for its own good — a state word ("Mixed across 7 tracks" → the values the album's tracks carry), a name cut to fit. Never a second copy of its trigger's words, and never the only route to an action or to a fact the keyboard cannot reach.
- **Timing:** the framework's half second under the pointer; the keyboard's focus shows it at once, and Escape dismisses it.

### Fidelity pane
The Fidelity report is a right-pane readout, not a stage screen. It shares the 300px right pane with Properties and follows the selected Track in place; selection never opens a folded pane or switches the active right tab. An explicit open (`Analyze Fidelity`, `Inspect Fidelity`, or the Properties `FIDELITY` block) selects the Track, activates the Fidelity tab and unfolds the pane. With no Track selected, an Album/Artist/Genre selection, an unsupported view, or a removed Track, the pane shows the shared placeholder or removed-Track empty state rather than a report. Loading and failure states for the visual parts leave the measured facts readable above them.

- **Full-width bands:** the report body is a single column of full-width bands at the pane's inner width (275 px), separated by hairlines — no cards, no side-by-side columns, no extra horizontal padding. Header (`FIDELITY`, `Analyze`, close) and identity (title over artist) are unchanged. The summary band carries the verdict-free answer: on a clean file, `No flags found` in `Bone` over the muted `A clean spectrum is not a certificate of lossless provenance.`; on a file with findings, the finding count with a 12 px alert marker in `Finding Ink`, then the first finding's plain sentence in `Bone`, then a full-width `Why these flags?` disclosure row. `Why these flags?` opens the findings' own evidence beneath the summary in one column — sentence first, then the detail, the rule thresholds and the band-limited alternative-cause note in `Smoke`. No rule or note text is visible while it is collapsed. `Measurements` is the second disclosure: one full-width row, `Measurements` at left and the count of measured values with a chevron at right, its calibration line (`Finding thresholds were calibrated against a small corpus of synthetic reference files, which contains no real-world transcodes.`) in a tooltip. Open, it groups the `File` rows (format, integrity, file) over the `Audio` rows in the single-column label-over-value anatomy, then the loudness distribution. Both disclosures reset to collapsed when the shown Track changes.
- **Ink spectrogram:** a still image scaled to the pane's inner width inside the 300px frame. Every intensity maps through one monochrome ink ramp interpolated from `surface_2` (the -90 dBFS floor) to `ink` (0 dBFS full scale). There is no rainbow, no status colour and no amber in the data area; the palette belongs to the frontend and the ramp resolves through the active `Palette`, so it works in all five appearance modes — Dark, Light, System, and both High Contrast variants — and inherits each mode's contrast. The legend shows the same ramp between `-90 dBFS` and `0 dBFS`, with its dBFS range in the legend's accessible label and tooltip; the kHz frequency axis runs 0 to Nyquist and the time axis runs 0 to the decoded duration. The pane's chart keeps only the axis endpoints — the max and min frequency labels and the time endpoints — so the image keeps its width; the enlarged popup keeps every label. The image has an accessible label and every fact is also text. Pressing the chart opens an enlarged popup on the shell's modal sheet seam (card `1080 x 500`, the same chart drawn 300 px high with the same axes and legend); Escape, its Close control, the platform's modal dismissal or a vanished held scene closes it without folding the pane, and no other sheet opens over it. V1 is static: no cursor, zoom or marker.
- **Bounded memory:** the inspector grid is at most 1024 time columns by 256 frequency rows (262,144 bytes) and the RGBA frame at most four times that (1,048,576 bytes). The pane holds at most one grid/frame pair and drops both when the right pane folds, when the active tab leaves Fidelity, when the shown Track changes, or when a new inspection replaces them. The pixels never enter the Cover Cache, its byte budget, or a disk cache; no spectrogram is persisted.
- **Loudness distribution:** 120 bars drawn from ordinary views across -60 to 0 LUFS. Its caption, `3 s short-term loudness, 100 ms grid; values below -60 LUFS in the first bin`, is a tooltip on the chart rather than a visible line. It is a display distribution, not an LRA plot, and carries no LRA label or bracket. No chart library is added: `nsh-base`'s `plot` feature stays off and the histogram is ordinary views.
- **Findings:** a finding is a fact about the file that disagrees with itself, stated in `Finding Ink` — the data area's only colour, never a status colour and never the lamp. The emphasis is painted once, in the summary band: the finding count with its 12 px alert marker in `Finding Ink`, over the first finding's plain sentence. A measured row in the open `Measurements` band is never given a finding marker or `Finding Ink`, so the same alert is never shown twice. The failed state carries no `no flags` note — its own block says what failed. The rule line — the rule's thresholds over the values measured on this file — and the alternative-cause note for a possible-transcode or possible-upscale finding (because a genuinely band-limited master looks the same) are available on explicit disclosure, under `Why these flags?`, not inline. The Flagged Tracks list rows carry the flag count in `Finding Ink` (or the first finding's kind word in `Bone Dim`) in the tail, and the header's flagged count wears `Finding Ink` while `failed` wears `Fault Red` text. The Fidelity right-rail tab carries a 4px `Finding Ink` dot when the selected track has findings; the Properties `FIDELITY` block gains a trailing chevron, and its Flags row takes `Finding Ink` with the first finding sentence as its value.
- **Read-only:** the report is read-only and never writes the file — `riff` never changes your files. It carries nothing library-wide: the coverage counts and pass controls live on the Flagged Tracks pane.

## Do's and Don'ts

### Do:
- **Do** paint amber only for live state: playing, selected, on, primary action, brand mark. Text and icons take the brand ink, `#9a3412` on light. Audit any screen for more than three amber marks and remove the weakest.
- **Do** use the amber spill (`#2a1c0e`) for hover and the `Raised` step (`#282521`) for selection, in that order, so hover and selection never collapse into the same tone.
- **Do** separate regions with a tonal step **or** a 1px hairline — pick one per boundary, and use `Hairline` between bands and `Edge` on controls.
- **Do** keep to 12 / 14 / 20 / 30 (plus the 18px wordmark), and to IBM Plex Sans at three weights.
- **Do** keep the frame fixed — 56px titlebar, 88px player bar, 40px tool rails, 280px left pane, 300px right pane — so the room never moves while the stage and panes scroll.
- **Do** give the keyboard a 1px violet ring on every focusable control, and keep the traversal order matching the visual order — chrome, left rail, left pane rows, stage, right rail (Properties then Fidelity), queue.
- **Do** render a missing file as a still-visible row with muted `(missing)` text; the collection can be broken and the interface must not flinch.
- **Do** size the radius from the surface's role: 6 for controls, 10 for panels, 18 for the hero only.

### Don't:
- **Don't** build a streaming client: no gradient cards, no cover-art walls, no colored genre chips, no glowing buttons, no accent sprayed across the chrome.
- **Don't** use pure black or a neutral grey. Dark surfaces are warm; light surfaces are cool.
- **Don't** apply a shadow to anything riff draws. Depth inside the window is tonal plus hairline; shadows belong to framework popovers alone.
- **Don't** introduce a second typeface, a display serif, italics for emphasis, or a size between the four steps.
- **Don't** use the focus violet as decoration, a category colour, or a brand accent — it means "the keyboard is here" and nothing else.
- **Don't** use status colours (`#22c55e`, `#eab308`, `#ff5252`, `#3b82f6`) as surface fills or tags; they paint small status text and nothing more.
- **Don't** use `Fault Red` or `Caution Amber` for library facts — those mean the app failed or the user must act. A finding is a fact about the file: state it in `Finding Ink` plus a leading marker; a fact that disagrees with itself is the one thing the data area is allowed to colour.
- **Don't** paint the Fidelity spectrogram as a rainbow or in a status colour, or put amber in the Fidelity data area; the ramp is `surface_2` to `ink`, and library facts never wear the lamp; `Finding Ink` never paints the spectrogram.
- **Don't** box a track row in a card, or alternate row stripes. Rows live on the floor, separated by spacing, never by lines or zebra fills.
- **Don't** add a texture: no wood, leather, brushed metal, noise overlay, or skeuomorphic knob.
- **Don't** slide, cross-fade or reflow between screens, or stagger a listing's rows into place. Navigation is a cut, pane folds and rail reorders are instant, and a listing appears whole; the room's stillness is the frame's to keep.
- **Don't** animate a hovered element's own position. A hover warms; it never moves the row out from under the pointer.
- **Don't** paint a dragged tab with a ghost or shadow, or use amber for selection. Selection is `Raised`; amber marks the lamp (and the drag insertion rule).
