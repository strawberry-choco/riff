//! The All Tracks stage: the virtual track list over the bounded Session
//! Projection (`virtual_list` over `track_count` and `track_row`), with the
//! inspector beside it. The egui crate's `ui/app.rs` `render_flat_view` is
//! the behavior contract: the flat list's reads, its empty copy, and the
//! row selection.
//!
//! The read discipline is P0 correction 22's: the direct per-row read
//! pattern misses the scroll budget by orders of magnitude, so the store is
//! only ever read by the **prefetch window** — the viewability handler
//! keeps a warm window of rows around the viewport (reads issued in
//! ascending index order, so the projection's page fetches stay sequential)
//! and the row bindings index into it with no store read; a binding the
//! window does not cover (the first frame, a jump faster than the report)
//! falls back to the seam's own read. Covers ride their own, narrower window
//! over the same rows — the viewport plus its lookback and
//! [`COVER_LOOKAHEAD`] — because the View half holding them is bounded
//! ([`crate::model::COVER_VIEWS_CAP`]) and evicts in insertion order: asking
//! it for more covers than it can hold makes it push out the covers the
//! viewport is showing, and the tiles flicker between art and placeholder as
//! the list scrolls. The arrivals land through the covers revision signal.

use nsh_core::prelude::*;
use riff_backend::domain::Track;
use riff_backend::domain::messages::LibraryKey;
use std::sync::Arc;

use crate::bridge::UiModel;
use crate::bridge::rows::{row_of, track_row_of};
use crate::bridge::state::UiState;
use crate::components::loading;
use crate::model::StageKind;
use crate::screens::library::search;
use crate::shell::Focus;
use riff_gui_nsh_components::track_row::{RowMode, TrackRowView};
use riff_gui_nsh_theme::icons::Icon;
use riff_gui_nsh_theme::tokens;

/// How far behind the viewport the warm window keeps rows, in rows (one
/// viewport's worth: the reverse scroll's grace).
pub const PREFETCH_LOOKBACK: usize = 50;
/// How far ahead of the viewport the warm row window reaches, in rows. With
/// the projection's 8-window page cache this bounds the read burst per
/// report; the covers ahead of the viewport reach far less ([`COVER_LOOKAHEAD`]),
/// because what holds them is bounded.
pub const PREFETCH_LOOKAHEAD: usize = 250;

/// How far ahead of the viewport the *covers* are asked for, in rows.
///
/// Far shorter than [`PREFETCH_LOOKAHEAD`] on purpose. A prefetched row costs
/// only its `Arc`, while a cover lives in the View half only until
/// [`crate::model::COVER_VIEWS_CAP`] pushes it out, and the View half evicts
/// in insertion order. An ask window wider than that cap therefore makes each
/// report re-ask the covers the viewport is showing — its own arrivals have
/// already evicted them — so the tiles flip between art and placeholder while
/// the list scrolls. The lookback (50), a viewport's ~20 rows and this reach
/// fit the 200-entry cap with room for the inspector's card, so what an
/// arrival evicts is a cover the scroll walked away from, never one on screen.
pub const COVER_LOOKAHEAD: usize = 100;

/// The stage: the list beside the inspector. The list keeps its scroll
/// while mounted (the framework's own) and its element ref reaches the
/// shell's traversal, whose Enter selects and whose steps reveal through
/// `scroll_to_index`. The search query rides the row window's stamp — the
/// same listing the flat view always was, now under the stage table.
pub fn stage(
    model: Stored<UiModel>,
    state: UiState,
    list: ElementRef,
    focus: Focus,
) -> impl IntoElement {
    let listing = track_listing(
        model,
        state,
        list,
        focus,
        0,
        TrackListingSpec {
            kind: Listing::Flat,
            stage_id: StageKind::Flat,
            plain: (LibraryKey::NoTracksYet, super::ADD_FOLDER_HINT),
            filtered: (
                LibraryKey::NoMatchingTracks,
                LibraryKey::NothingInLibraryMatches,
            ),
            test_id: "track-list",
            empty_action: true,
            glyph: Icon::ListMusic,
        },
    );
    crate::screens::library::browse::stage_shell_with_header(
        state.palette,
        Some(
            crate::components::sort_header::track_header(model, state, Listing::Flat.row_mode())
                .into_element(),
        ),
        listing,
    )
}

/// Which listing a track stage renders and what it says when empty — the
/// one spec the two track stages differ in, beside the handles they share.
pub(crate) struct TrackListingSpec {
    /// The listing the window serves (the flat seam or an album's display
    /// copy).
    pub kind: Listing,
    /// The stage's identity; its scroll memory slot when the stage keeps
    /// one ([`StageKind::remembers_scroll`]), which `Tracks` does not.
    pub stage_id: StageKind,
    /// The empty state's wording when no needle stands.
    pub plain: search::CopyPair,
    /// The empty state's wording when the needle matched nothing.
    pub filtered: search::CopyPair,
    /// The virtual list's test id.
    pub test_id: &'static str,
    /// Whether the plain empty state offers the first-run pair (add a
    /// folder, open Settings). Only the flat stage does: an empty album or
    /// playlist is not the first-run library.
    pub empty_action: bool,
    /// The glyph the plain empty state wears, the surface's own identity.
    pub glyph: Icon,
}

/// The one track listing every track stage renders: the virtual list over
/// the warm row window, its query-aware empty state, and the viewability
/// handler that restores and remembers the stage's scroll position when the
/// stage keeps one, and drives the prefetch window.
pub(crate) fn track_listing(
    model: Stored<UiModel>,
    state: UiState,
    list: ElementRef,
    focus: Focus,
    column: usize,
    spec: TrackListingSpec,
) -> impl IntoElement {
    let palette = state.palette;
    let viewport_height = signal(0.0_f32);
    let restore_armed = stored(true);
    let TrackListingSpec {
        kind,
        stage_id,
        plain,
        filtered,
        test_id,
        empty_action,
        glyph,
    } = spec;
    let empty_stage = stage_id.clone();
    let empty = loading::or_empty(
        palette,
        viewport_height,
        move || !state.stage_loaded(&empty_stage),
        move || {
            if empty_action {
                search::empty_state_for_with_action_glyph(
                    palette,
                    glyph,
                    move || state.search.get(),
                    plain,
                    filtered,
                    move || crate::screens::library::empty_actions(model, state),
                )
                .into_element()
            } else {
                search::empty_state_for_with_glyph(
                    palette,
                    glyph,
                    move || state.search.get(),
                    plain,
                    filtered,
                )
                .into_element()
            }
        },
    );
    let mode = kind.row_mode();
    let count_stage = stage_id.clone();
    let memory_stage = stage_id;
    let remembers_scroll = memory_stage.remembers_scroll();
    nsh_core::element::list(
        move || state.stage_row_count(&count_stage),
        move |at| {
            // The index is read INSIDE the bindings (P0 correction 12):
            // copying it out here would freeze the row the cell shows. The
            // list revision rides the copied handle, read beside the
            // window (a read inside the borrow subscribes nothing): a pump
            // reset re-resolves every visible row.
            let revision = state.list_revision;
            let facts = move || {
                let _ = revision.get();
                facts_of(model, at.index(), kind)
            };
            row_of(model, state, mode, column, facts, focus, None)
        },
    )
    .estimated_item_size(px(tokens::ROW_H))
    .flex_1()
    .element_ref(&list)
    .test_id(test_id)
    .on_layout(move |bounds: &Bounds<Points>| {
        viewport_height.set(bounds.size.height.0);
    })
    .on_viewable_items_change(move |items: &ViewableItems| {
        // The report's own pair drives the window; a None report (no
        // viewable row) skips the fill. The restore reads the slot the
        // previous visit left, the save records this report's position —
        // that order, or the save would overwrite the memory before the
        // restore read it.
        if let Some(viewable) = items.viewable {
            if remembers_scroll {
                restore_position(model, &state, &memory_stage, list, restore_armed);
                remember_position(model, &state, &memory_stage, viewable.0);
            }
            prefetch_as(model, &state, viewable, kind);
        }
    })
    .empty(empty)
}

/// One row's facts, out of the warm window — a miss falls back to the
/// listing's own read under the window's own stamp (the first frame before
/// the first report; the fallback runs inside the binding, the spike's
/// direct pattern, and costs no more than the pattern it replaces). The
/// stamp carries the search needle as well as the sort, so a filtered
/// listing's rows read the same way the flat one did; an album listing's
/// miss reads the stage's display copy, never the flat seam.
fn facts_of(model: Stored<UiModel>, index: usize, kind: Listing) -> TrackRowView {
    let track = model.with(|m| track_at(m, index, kind));
    facts_from(model, index, track)
}

/// The row view out of a store row: `Option` because a listing's tail can
/// be asked past its end while the count signal and the rows disagree for
/// one frame — the egui flat view's `continue`.
#[must_use]
fn facts_from(model: Stored<UiModel>, index: usize, track: Option<Arc<Track>>) -> TrackRowView {
    track.map_or_else(
        || TrackRowView::blank(index),
        |track| track_row_of(model, &track, index),
    )
}

/// The prefetch window: the report's viewable range widened by the lookback
/// and the lookahead, clamped to the listing. Rows the window already holds
/// are kept (no re-read); the missing ones are read in ascending index
/// order — the sorted-read discipline P0 correction 22 asks for. Covers are
/// asked for over their own, narrower window ([`window_bounds`] with
/// [`COVER_LOOKAHEAD`]): ahead of the viewport, but bounded by what the View
/// half can hold. No signal is written here: the covers repaint through the
/// pump's revision bump, the rows through the cells' own rebinds.
pub fn prefetch(model: Stored<UiModel>, state: &UiState, viewable: (usize, usize)) {
    prefetch_as(model, state, viewable, Listing::Flat);
}

/// The one window the two track stages share, over the listing `kind`
/// names: the flat list reads the seam by stamp, an album's tracks index
/// the display copy the pump read for the stage. The stamp is re-checked
/// here (the same values the pump stamps with), so a stale window never
/// serves.
pub(crate) fn prefetch_as(
    model: Stored<UiModel>,
    state: &UiState,
    viewable: (usize, usize),
    kind: Listing,
) {
    let (first, last) = viewable;
    let total = state.list_total.get();
    let Some((start, end)) = window_bounds(first, last, total, PREFETCH_LOOKAHEAD) else {
        return;
    };
    let Some((cover_start, cover_end)) = window_bounds(first, last, total, COVER_LOOKAHEAD) else {
        return;
    };
    model.with(|m| {
        refill_window(m, start, end, kind);
        want_covers(m, cover_start, cover_end);
    });
}

/// Which listing a track stage's window serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Listing {
    /// The flat All Tracks list (the search query included): rows read the
    /// seam by the window's stamp.
    Flat,
    /// An album's tracks: rows index the stage's display copy.
    Album,
}

impl Listing {
    /// The row columns this listing draws. The listing is the context the
    /// row cannot read for itself: the flat list is the whole collection, so
    /// a row carries its own art and all three names; an album's column
    /// names and pictures the album beside the row, so its rows spend the
    /// width on the sequence number instead ([`RowMode`]). The listing's
    /// header takes the same answer, so the strip names exactly the columns
    /// the rows fill.
    pub(crate) fn row_mode(self) -> RowMode {
        match self {
            Self::Flat => RowMode::Library,
            Self::Album => RowMode::Album,
        }
    }
}

/// The window's clamped bounds over the report `[first, last]`, reaching
/// `lookahead` rows ahead of it and [`PREFETCH_LOOKBACK`] behind, or `None`
/// when the range holds nothing: a report computed against an older, larger
/// total can clamp below its own start once the listing shrinks under it
/// (a library shrink while scrolled deep), and an inverted range would
/// underflow the refill's length arithmetic. Each caller chooses its reach —
/// the row window [`PREFETCH_LOOKAHEAD`], the cover window [`COVER_LOOKAHEAD`]
/// — so the cover window can never outrun the row window.
#[must_use]
fn window_bounds(
    first: usize,
    last: usize,
    total: usize,
    lookahead: usize,
) -> Option<(usize, usize)> {
    if total == 0 {
        return None;
    }
    let start = first.saturating_sub(PREFETCH_LOOKBACK);
    let end = last.saturating_add(lookahead).min(total - 1);
    (start <= end).then_some((start, end))
}

/// Fill the window over `[start, end]`, keeping the rows it already holds
/// and reading the missing ones ascending. The missing rows are [`track_at`]'s
/// read, so the warm window and the keyboard traversal can never disagree
/// about which row an index is. `start` may not exceed `end` —
/// [`window_bounds`] guarantees it for the handler.
pub(crate) fn refill_window(model: &mut UiModel, start: usize, end: usize, kind: Listing) {
    if let Some((held_start, held_end)) = model.list_window.covers()
        && held_start <= start
        && end <= held_end
    {
        return;
    }
    let (old_start, old_rows) = model.list_window.take();
    let len = end - start + 1;
    let mut rows: Vec<Option<Arc<Track>>> = std::iter::repeat_n(None, len).collect();
    let mut missing = Vec::new();
    for (at, row) in rows.iter_mut().enumerate() {
        let index = start + at;
        let held = index
            .checked_sub(old_start)
            .and_then(|offset| old_rows.get(offset))
            .and_then(Clone::clone);
        match held {
            Some(track) => *row = Some(track),
            None => missing.push(index),
        }
    }
    // The reads, ascending — the projection's page fetches stay sequential
    // and the FIFO window cache never thrashes (the span is bounded). Each
    // missing row is the traversal's own read ([`track_at`]), so a listing
    // kind is added in one place: the window it probes is empty here (the
    // rows were taken above), and the album kind copies the stage's display
    // copy, so its refill still costs no store read at all.
    for index in &missing {
        rows[*index - start] = track_at(model, *index, kind);
    }
    model.list_window.fill(start, rows);
}

/// Ask the View half for every row of the cover window `[start, end]`, in
/// ascending row order; the decision half's arrived and in-flight sets absorb
/// the repeats. The window is [`window_bounds`]' with [`COVER_LOOKAHEAD`], a
/// subset of the row window the refill just filled, so every row it names is
/// in hand.
fn want_covers(model: &mut UiModel, start: usize, end: usize) {
    for index in start..=end {
        let Some(track) = model.list_window.row(index) else {
            continue;
        };
        if model.covers.want_track(
            model.rt.covers.as_ref(),
            track.id.clone(),
            track.file_path.clone(),
            crate::bridge::covers::COVER_THUMB,
        ) {}
    }
}

/// The keyboard traversal's read: the track at `index`, for Enter's
/// selection — the same window-then-seam read the row bindings take. Runs
/// under the caller's stored borrow.
#[must_use]
pub(crate) fn track_at(model: &mut UiModel, index: usize, kind: Listing) -> Option<Arc<Track>> {
    model.list_window.row(index).or_else(|| match kind {
        Listing::Flat => model.rt.session_views.track_row(
            model.list_window.query(),
            model.list_window.sort(),
            index,
        ),
        Listing::Album => model.album_rows.get(index).cloned(),
    })
}

/// The stage's content fingerprint for the scroll memory: the needle the
/// search signal carries, the listing sort the window is stamped with, and
/// the Library generation the UI last saw — the egui fingerprint's three
/// parts, read where the handler already holds the model.
fn fingerprint(model: &mut UiModel, state: &UiState) -> (String, u8, u64) {
    (
        state.search.get(),
        model.list_window.sort().as_sort_key(),
        state.library_revision.get(),
    )
}

/// Save the stage's position: every viewability report records the stage's
/// first viewable row — the egui protocol's per-frame end-section, adapted
/// to the stage table. Cheap, and the restore below reads it back.
pub(crate) fn remember_position(
    model: Stored<UiModel>,
    state: &UiState,
    slot: &StageKind,
    first_viewable: usize,
) {
    model.with(|m| {
        let (query, sort_key, generation) = fingerprint(m, state);
        m.scroll_memory
            .remember(slot, &query, sort_key, generation, first_viewable);
    });
}

/// Restore the stage's position once per mount: the first viewability
/// report after the list remounts scrolls it back to the remembered row —
/// `scroll_to_index`, the plan's restoration — when the memory's slot
/// still matches the stage's content identity. A stale fingerprint (the
/// query, the sort or the Library moved behind the position) leaves the
/// list at the top, the egui reset contract. `armed` is the mount's
/// one-shot flag, created by the stage component so it dies with it.
pub(crate) fn restore_position(
    model: Stored<UiModel>,
    state: &UiState,
    slot: &StageKind,
    list: ElementRef,
    armed: Stored<bool>,
) {
    if !armed.get() {
        return;
    }
    armed.replace(false);
    let (query, sort_key, generation) = model.with(|m| fingerprint(m, state));
    let Some(row) = model.with(|m| m.scroll_memory.restore(slot, &query, sort_key, generation))
    else {
        return;
    };
    list.scroll_to_index(
        u32::try_from(row).unwrap_or(u32::MAX),
        percentage(0.0),
        px(0.0),
        false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shrunk_total_never_produces_an_inverted_window() {
        // A report computed while the listing was 50_000 rows lands after
        // the library shrank to 100: the clamp pins the end below the
        // start, and the bounds answer None instead of underflowing the
        // refill's length arithmetic.
        let bounds = window_bounds(40000, 40028, 100, PREFETCH_LOOKAHEAD);
        assert_eq!(bounds, None, "the shrunk total yields no window");
        // The healthy cases stand: the full clamp, and the last row's tail.
        assert_eq!(
            window_bounds(0, 28, 50_000, PREFETCH_LOOKAHEAD),
            Some((0, 278))
        );
        assert_eq!(
            window_bounds(49_990, 49_999, 50_000, PREFETCH_LOOKAHEAD),
            Some((49_940, 49_999))
        );
        assert_eq!(
            window_bounds(10, 20, 0, PREFETCH_LOOKAHEAD),
            None,
            "an empty listing has no window"
        );
    }

    #[test]
    fn the_cover_window_fits_the_view_half_so_visible_covers_survive_the_scroll() {
        // A report deep in a 50k listing. The View half holds its covers in
        // insertion order, up to 200; were the cover window the row window
        // (~320 rows), the lookahead's own arrivals would push out the
        // viewport's covers, and every later report would re-ask them — the
        // tiles flip between art and placeholder while the list scrolls.
        let (first, last) = (20_000, 20_019);
        let (start, end) =
            window_bounds(first, last, 50_000, COVER_LOOKAHEAD).expect("a cover window");
        // The invariant the narrower reach exists for: the cover window lies
        // inside the row window for the same report, so every row the covers
        // are asked for is one the refill already read.
        let (row_start, row_end) =
            window_bounds(first, last, 50_000, PREFETCH_LOOKAHEAD).expect("a row window");
        assert!(
            row_start <= start && end <= row_end,
            "the cover window [{start}, {end}] lies inside the row window [{row_start}, {row_end}]"
        );
        let key = |index: usize| {
            crate::bridge::covers::cover_cache_key(
                &format!("/music/{index:05}.wav"),
                crate::bridge::covers::COVER_THUMB,
            )
        };
        let mut views = crate::model::CoverViews::default();
        for index in start..=end {
            views.insert(
                key(index),
                nsh_core::element::ImageSrc::rgba(1, 1, vec![0; 4]),
                4,
            );
        }
        for index in first..=last {
            assert!(
                views.get(&key(index)).is_some(),
                "row {index}'s cover survived the window's arrivals"
            );
        }
    }
}
