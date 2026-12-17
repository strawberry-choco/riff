# Inline Tag Editor in the Detail Panel

**Status**: Accepted
**Date**: 2026-09-16

Tag editing today is a modal reachable only from a single context-menu item: "Edit Tags" on a Track row, behind the advanced toggle. The modal ([`crate::ui::prompts::tag_edit_modal`](../../crates/riff-gui-components/src/prompts.rs)) edits one Track at a time across seven fields (Title, Artist, Album, Album Artist, Genre, Year, Track Number), submits one [`TagEditRequest`](../../crates/riff-backend/src/app/tag_edit_service.rs) per save, and reports one [`TagEditOutcome`](../../crates/riff-backend/src/app/tag_edit_service.rs) — file tags and Store facts as one durable change (ADR 0006). The readout panels already summarize some tag data (Artist / Album / Genre rows) but are strictly display-only, and the Album readout aggregates nothing: it shows only the album-level year and genre plus aggregate plays and path.

## Decision

Replace the Edit Tags modal with an **Inline Tag Editor** inside the Detail Panel (the right-column selection readout). The panel gains a tag section of exactly the seven modal fields; on the Album readout each field is **aggregated** across every Track of the Album. Editing happens in place with a Save bar underneath, and saving on the Album readout applies the edit to **every Track of the Album**.

Agreed rules:

- **Tag section field set**: exactly the fields the modal could edit — Title, Artist, Album, Album Artist, Genre, Year, Track Number — in that order. Duration ("length") is derived data, not an editable tag, and is not included.
- **Track readout**: the tag section replaces the redundant Artist / Album / Genre detail rows. Plays, Last played, and Path stay as detail rows below.
- **Album readout**: the tag section replaces the Released / Genre detail rows. Tracks · total time, Plays, Last played, and Path stay.
- **Aggregation (Tag Aggregation)**: one row per field. All Tracks share the value → the value as-is. Values differ → orange `(different)` text. No Track carries the value → grey `(none)` text (an em-dash was also considered; the grey `(none)` label was chosen for scannability). The rule applies per field; a field like Year that is missing on some Tracks and present on others renders `(different)`, never a partial value.
- **Album editing (Batch Tag Edit)**: editing an aggregated row and saving submits one `TagEditRequest` per album Track through the existing Tag Edit service (N durable changes, serialized by the worker). Partial failure is reported, never silent.
- **Commit model**: inline fields with a Save bar; **Enter** saves, **Esc** cancels, Tab moves between fields; Save is disabled while a write is in flight; switching the selection mid-edit discards the draft (the modal's Cancel semantics, kept).
- **Album save payload (dirty-only)**: only fields whose typed text differs from the row's original displayed value are submitted (the `TagEdit` contract "only `Some` fields are written" applies directly). A `(different)` row left with an empty input is treated as untouched and skipped — a shared field cannot be blanked across the Album by accident; clearing a shared tag stays a single-Track action. Save is disabled when nothing is dirty, so an empty batch submits nothing and writes no files.
- **Batch outcome surfacing**: the Save bar shows a spinner while any request is in flight; when all outcomes land, a line under the bar reports "Saved N of M tracks", or "Saved N of M tracks — k failed: <reason>" (first failure reason, orange). The titlebar status line keeps its per-request outcome reporting.
- **Background completion**: requests already submitted keep completing even if the selection moves away; each outcome lands in the titlebar status line as today, whether or not the Detail Panel still shows that Track or Album. The editor stops rendering when its selection leaves; it is never resurrected.
- **Modal retirement**: the Edit Tags modal is deleted — the modal state struct, the `prompts.rs` modal seam, and its golden image. The context-menu item becomes an entry point into the inline editor (select the Track and focus the editor).
- **Editing is un-gated**: tag editing is available to every user, not behind the advanced toggle. The advanced-only gating of the "Edit Tags" context-menu item is removed; the tag section in the Detail Panel is editable for all.

The single durable change per `TagEditRequest` (ADR 0006) is unchanged; a batch save is deliberately N durable changes, not one atomic transaction, so a mid-batch failure leaves earlier Tracks saved and is reported as a partial failure.

## Considered Options

- **Keep the modal, add a read-only tag display (rejected)**: two tag-editing surfaces for one feature, and no path from seeing a `(different)` Album field to fixing it. The modal stays the single entry point only in name; the display and the edit surface drift apart.
- **Album readout display-only; edit Track by Track (rejected)**: the whole point of surfacing aggregation is to fix a wrong Year or Genre in one gesture. Treating `(different)` as display-only forces the user to enter each Track's readout.
- **Album save writes every field to every Track (rejected)**: rewrites untouched shared values, and an empty `(different)` input would silently blank a field on every Track. Edits instead submit only what the user changed (the `TagEdit` contract "only `Some` fields are written" supports this directly).
- **Chosen**: inline seven-field editor on both readouts, aggregation rules above, batch save through one request per Track.
- **Duration as an aggregated tag row (rejected)**: it is derived, not editable; a multi-Track Album would render `(different)` nearly always, which is noise.

## Amendment (2026-09-29) — one door, and who owns it

The decision stands. Two claims it makes about the editor's *entry* are now
backed by a named owner rather than by a routing convention.

- **The editor has one entry point, and the Track-menu host is it.** This record said
  the context-menu item "becomes an entry point into the inline editor (select
  the Track and focus the editor)". That is now true of *every* surface: a
  Track row's "Edit Tags" item is answered by the per-app Track-menu host
  (`app/track_menu.rs`), which selects the Track and opens the same per-selection
  draft through the same `InlineTagEditor` controller the Detail Panel's tag rows
  open. The Detail Panel's own path is unchanged and stays where it is — the
  readout's tag rows — so the two are the same opening reached two ways, not two
  editors. Unifying them into one call site was out of scope for the change that
  made the host: the Detail Panel's rows are a *rendered readout* that happens to
  be editable, while the menu item is a *gesture answer*, and collapsing them
  would have coupled the readout's rendering to the Track-menu dispatch for no
  behavioural gain.
- **The Inline Tag Editor is one of the host's owned handles**, which is what let
  the Tracks Column stop intercepting. The Tracks Column's menu report used to be
  caught by that column and dispatched by hand, because the detail-action applier
  held neither the Playlist Store nor this editor — and "Edit Tags" needs the
  editor. Moving the handle into the host is what removed the intercept; the
  intent was not dropped to make room for it, and a whole-frame test drives it
  from a real Tracks Column row.

## Consequences

- `TagEditState` and the `prompts.rs::tag_edit_modal` widget are deleted; the tag editor moves into the Detail Panel and is owned by the rendered selection (TrackId / Album identity), with a per-selection draft.
- The Detail Panel widget seam ([`crate::ui::selection`](../../crates/riff-gui/src/ui/selection.rs)) gains tag-row rendering modes (value / edit field / `(different)` / `(none)`) and a Save bar; `app.rs` resolves per-field aggregation from the Session Views and owns the batch submission loop.
- Golden images re-baselined with the change, and a golden comparison now fails if the behaviour regresses. The tag-edit outcome already surfaces through the titlebar status line (`apply_tag_edit_outcome`), so outcome plumbing reuses an existing surface.
- Advanced-product policy changes: the advanced-only gating of tag editing is removed; editing and its display are available to all users. New user-facing copy is introduced for partial batch failure ("Saved N of M tracks — k failed: <reason>") and for missing values (grey `(none)`).

## Amendment (2026-12-03) — the mixed row stops spending the lamp

The decision stands; one display rule changes.

The aggregation rule above says values that differ render "orange `(different)` text".
The Album readout now renders **`Mixed across N tracks` in `Smoke`**, N being the
number of Tracks the readout aggregated, and the row's tooltip lists the distinct
values those Tracks carry (`(none)` for a Track that carries none; four named, the
rest counted).

Two reasons, both from the design system rather than the data model:

- **Amber means live.** The One Lamp Rule reserves amber for state — the playing
  row, the focused control, the switch that is on. A warning-coloured tag value
  spent the room's one lamp on a fact about the library.
- **The word answered nothing.** `(different)` states a comparison without its
  terms: different from what? The row now names the album's own scope, and the
  bubble names the field's actual spread, so the state is explained where the word
  was not.

`(none)` keeps its place and its muted ink: it is the absence of a value, and the
row says so in as many words. The tag editor's field placeholder keeps the terse
`(different)`: it is a hint inside an empty input, where a sentence would read as
a value the save might carry, and the readout above it has already said the
sentence.

## Amendment (2026-12-17) — tag outcomes no longer ride a titlebar status line

The inline editor and its batch decisions stand. The titlebar status slot named
above is retired in the nsh frontend (ADR 0022): a batch's outcome surfaces as
the editor's inline status line and a settled Success or Error toast, and the
per-request outcomes keep settling even when the selection leaves.
