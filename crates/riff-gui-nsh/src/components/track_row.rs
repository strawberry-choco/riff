//! The track row: one anatomy every track listing shows — favorite, an
//! identity cell, truncating text columns, duration, missing marker, playing
//! marker — with the cells chosen by the listing that hosts it ([`RowMode`]):
//! the whole collection shows art and all three names, an album's own list
//! shows the curator's number instead, a playlist prefixes the position. The
//! selection contract is the egui crate's `ui/app.rs`
//! `interactive_track_row` ported: a press selects (the session write
//! mirrored to the selection signal, [`select_track`]), the heart toggles the
//! favorite flag through the one durable write
//! ([`crate::menus::track::set_favorite`], the same call the context menu
//! makes).
//!
//! One display model, [`TrackRowView`]: the caller resolves the row's facts
//! (the list reads its warm window), and the builder reads them inside
//! every binding, beside the signals that move — so a recycled cell
//! re-resolves under its new row and a moved selection or playback
//! repaints without a structural rebuild (P0 corrections 12 and 21). The
//! row never touches the store: all reads ride the caller's closure and
//! the signal handles.

use std::time::Duration;

use nsh_core::Checked;
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::domain::messages::ComponentsKey;
use riff_backend::domain::{PlaylistId, Track, TrackId};

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::i18n::tr;
use crate::shell::{Focus, Slot};
use riff_gui_nsh_theme::icons::{Icon, bound_icon};
use riff_gui_nsh_theme::motion::MotionWash;
use riff_gui_nsh_theme::tokens;
use riff_gui_nsh_theme::type_roles::TypeRole;

/// One row's display facts, resolved by the caller (the egui `TrackRow`'s
/// shape, widened to the columns the nsh row shows).
///
/// Every listing builds these through [`TrackRowView::of`]: the mapping from a
/// store row's columns (the display title, artist and album, the length, the
/// favorite flag) is one rule, and four listings had each spelled it out.
#[derive(Debug, Clone)]
pub struct TrackRowView {
    /// The row's position in the listing — the traversal's address, and the
    /// number a playlist row paints.
    pub index: usize,
    pub id: TrackId,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// The file's own track number — the curator's sequence an album's
    /// listing paints. `None` reads as the dash, the same "unknown" the
    /// duration column uses.
    pub track_number: Option<u32>,
    /// `None` paints the dash (unknown duration).
    pub duration: Option<Duration>,
    pub favorite: bool,
    /// The file's location on disk as a person reads it; empty for a row
    /// whose listing does not show it.
    pub file_path: String,
    /// The file's format (its upper-case extension); empty when unknown or
    /// when the listing does not show it.
    pub format: String,
    /// A track the store lists whose file is gone. The flat All Tracks
    /// listing carries only scanned-and-present rows, so the list fills
    /// this `false`; the marker's proof is a synthetic row (recorded in the
    /// N6 trail). Playlists' dangling entries light it for real at N10.
    pub missing: bool,
    /// A Track whose Library Path is not currently Available (offline volume,
    /// relocation pending, or conflict), painted as an Offline marker before
    /// any failed playback attempt. Resolved from the Library Session's
    /// cached availability, never a Store read.
    pub offline: bool,
}

impl TrackRowView {
    /// The row a store row shows, at its position in the listing. The one
    /// place a track's columns become a row's, so a new column reaches every
    /// listing at once.
    #[must_use]
    pub fn of(track: &Track, index: usize) -> Self {
        Self {
            index,
            id: track.id.clone(),
            title: crate::model::render_text_or_key(
                track.metadata.display_title_or_key(&track.file_path),
            ),
            artist: crate::model::render_text_or_key(track.metadata.display_artist_or_key()),
            album: crate::model::render_text_or_key(track.metadata.display_album_or_key()),
            track_number: track.metadata.track_number,
            duration: track.duration,
            favorite: track.favorite,
            file_path: crate::model::display_path(&track.file_path),
            format: format_label(&track.file_path),
            // A row that resolved to a store row is present by definition;
            // the marker is a dangling entry's, and its caller sets it.
            missing: false,
            offline: false,
        }
    }

    /// The blank row a listing's tail answers with while the count signal and
    /// the rows disagree for one frame, at `index`.
    #[must_use]
    pub(crate) fn blank(index: usize) -> Self {
        Self::unread(index, TrackId(String::new()), false)
    }

    /// A dangling playlist entry: its id is known, its columns are not, and
    /// the missing marker paints.
    #[must_use]
    pub(crate) fn missing(id: TrackId) -> Self {
        Self::unread(0, id, true)
    }

    /// A row with no columns read: the shape both blanks share, so the two
    /// differ only in the marker they paint.
    fn unread(index: usize, id: TrackId, missing: bool) -> Self {
        Self {
            index,
            id,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            track_number: None,
            duration: None,
            favorite: false,
            file_path: String::new(),
            format: String::new(),
            missing,
            offline: false,
        }
    }
}

/// One row's display facts with its Library Path availability resolved from
/// the Library Session's cached availability decisions: a Track under a
/// non-Available Library Path is marked Offline before any playback attempt.
#[must_use]
pub fn track_row_of(model: Stored<UiModel>, track: &Track, index: usize) -> TrackRowView {
    let mut row = TrackRowView::of(track, index);
    row.offline = model.with(|m| {
        let library = m.rt.library.lock_or_recover();
        !library.library_paths.is_path_available(&track.file_path)
    });
    row
}

/// The column set a listing's rows show — one anatomy, the cells the listing
/// around the row makes worth their width.
///
/// The row itself cannot tell where it is drawn, and the same row used to
/// serve every context: an album's track list repeated the artist and album
/// on all seven lines while the album stood named 20 px to the left, and the
/// one fact that list alone carried — its sequence — was absent. The mode is
/// the caller's statement of that context, so a listing chooses the columns
/// it can fill and none it repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowMode {
    /// The whole collection — All Tracks, a folder's tracks, search results:
    /// the art identifies a track whose album is named nowhere else on
    /// screen, so the row carries the cover and all three names.
    Library,
    /// One album's own track list, in the Tracks column: the album is named
    /// and pictured beside the column, so its rows spend the width on the
    /// curator's number instead of repeating the names and the art.
    Album,
    /// An ordered list of chosen tracks — a playlist or a smart list: the
    /// position carries the list's order, the art and the artist name each
    /// entry, and the album column would be noise.
    Playlist,
    /// A Duplicate Group's copies: the title, then the facts that tell one
    /// copy from another — file path, format and duration.
    Duplicate,
}

impl RowMode {
    /// The sequence cell's text. The library listing has no sequence of its
    /// own and builds no cell; an album's rows carry the file's own number,
    /// the dash when it carries none; a playlist's rows carry their place in
    /// the list.
    fn number(self, row: &TrackRowView) -> String {
        match self {
            Self::Library | Self::Duplicate => String::new(),
            Self::Album => row
                .track_number
                .map_or_else(|| "-".to_owned(), |number| number.to_string()),
            Self::Playlist => row.index.saturating_add(1).to_string(),
        }
    }
}

/// The row's cursor slot: its listing's stage column (the
/// [`crate::model::stage_plan_parts`] index the listing is drawn in) and the
/// row's index in that listing. The flat and album-listing stages are the
/// plan's single column, 0; a browse plan's Tracks column carries its own
/// index.
#[must_use]
pub(crate) fn row_slot(column: usize, index: usize) -> Slot {
    Slot::Stage { column, row: index }
}

/// One track row: band, favorite heart, the mode's identity cell (cover or
/// number), the mode's text columns, duration, the missing and playing
/// markers. `column` is the stage column the listing is drawn in.
pub fn row_of(
    model: Stored<UiModel>,
    state: UiState,
    mode: RowMode,
    column: usize,
    facts: impl Fn() -> TrackRowView + Clone + 'static,
    focus: Focus,
) -> impl IntoElement {
    row_of_in(model, state, mode, column, facts, focus, None)
}

/// The row inside a user playlist: the same anatomy plus the menu's Remove
/// from Playlist item, which acts on `playlist`.
#[allow(clippy::too_many_lines)]
pub fn row_of_in(
    model: Stored<UiModel>,
    state: UiState,
    mode: RowMode,
    column: usize,
    facts: impl Fn() -> TrackRowView + Clone + 'static,
    focus: Focus,
    playlist: Option<PlaylistId>,
) -> impl IntoElement {
    let palette = state.palette;
    let selection = state.selection;
    let playback = state.playback;
    let selected = {
        let facts = facts.clone();
        move || selection.get().as_ref() == Some(&facts().id)
    };
    let selected_a11y = selected.clone();
    // The egui row's now-playing fact: this row IS the player's current
    // track (the indicator paints whether or not playback is running, the
    // egui `is_current`).
    let playing = {
        let facts = facts.clone();
        move || {
            playback
                .get()
                .current
                .as_ref()
                .is_some_and(|current| current.id == facts().id)
        }
    };
    let heart_facts = facts.clone();
    let press_facts = facts.clone();
    let menu_facts = facts.clone();
    let menu_playlist = playlist;
    let cover_facts = facts.clone();
    let number_facts = facts.clone();
    let path_facts = facts.clone();
    let format_facts = facts.clone();
    let missing_facts = facts.clone();
    let focused = {
        let facts = facts.clone();
        move || focus.is(row_slot(column, facts().index))
    };
    let title_facts = facts.clone();
    let artist_facts = facts.clone();
    let album_facts = facts.clone();
    let duration_facts = facts.clone();
    let playing_tint = playing.clone();
    let label_facts = facts.clone();
    let label_playing = playing.clone();

    // The leading cells follow the listing's context: the number stands where
    // the art would in an album's own list — the album is pictured beside the
    // column — and in front of the art in a playlist, whose rows are drawn
    // from everywhere.
    let mut cells: Vec<AnyElement> = Vec::with_capacity(5);
    cells.push(favorite_cell(model, state, heart_facts).into_element());
    if matches!(mode, RowMode::Album | RowMode::Playlist) {
        cells.push(number_cell(palette, mode, number_facts).into_element());
    }
    if mode != RowMode::Album && mode != RowMode::Duplicate {
        cells.push(cover_cell(model, state, cover_facts).into_element());
    }
    cells.push(
        columns(
            palette,
            playing_tint,
            mode,
            ColumnFacts {
                title: title_facts,
                artist: artist_facts,
                album: album_facts,
                path: path_facts,
                format: format_facts,
            },
        )
        .into_element(),
    );
    cells.push(tail(palette, playing, missing_facts, duration_facts).into_element());

    let row = view()
        .h(px(tokens::ROW_H))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_SM))
        .rounded(px(tokens::RADIUS_SM))
        .test_id("track-row")
        .label(move || composed_label(&label_facts(), mode, label_playing()))
        .accessibility_state(move || AccessibilityState {
            selected: selected_a11y(),
            ..AccessibilityState::default()
        })
        .selected_row(palette, selected)
        .on_press(move |event: &PressEvent| {
            let row = press_facts();
            select_track(model, row.id.clone());
            // The egui row's `double_clicked` arm: select, then play. A
            // dangling entry has no file to play.
            if event.clicks == 2 && !row.missing {
                crate::menus::track::play(model, row.id);
            }
        })
        .on_context_menu(move |event: &ContextMenuEvent| {
            let row = menu_facts();
            let subject = crate::menus::track::TrackMenuSubject {
                id: row.id,
                favorite: row.favorite,
                resolved: !row.missing,
                playlist: menu_playlist.clone(),
                entry_position: menu_playlist.as_ref().map(|_| row.index),
            };
            crate::menus::track::open_track_menu(model, subject, event.page_position);
        })
        .children(cells);
    // Both rings share one treatment through two independent mechanisms:
    // `tab_ring` reserves the rest border and paints the native-focus state,
    // `ring_when` binds the cursor colour. The order is not load-bearing —
    // the Tab helper's rest colour is static while the cursor colour is a
    // bound part, and statics resolve before bound parts, so the cursor
    // colour wins either way; the `focus_visible` variant still wins while
    // a native Tab focus holds the row.
    riff_gui_nsh_theme::ring::ring_when(
        riff_gui_nsh_theme::ring::tab_ring(row, palette),
        focused,
        palette,
    )
}

/// The file's format: its upper-case extension, or empty when the path
/// carries none.
fn format_label(path: &std::path::Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_uppercase)
        .unwrap_or_default()
}

/// The row's art: the 32 px tile the library and playlist listings lead
/// with, where the tracks are not all one album's.
fn cover_cell(
    model: Stored<UiModel>,
    state: UiState,
    facts: impl Fn() -> TrackRowView + Clone + 'static,
) -> impl IntoElement {
    view()
        .w(px(tokens::ROW_COVER))
        .h(px(tokens::ROW_COVER))
        .rounded(px(tokens::RADIUS_XS))
        .test_id("row-cover")
        .child(riff_gui_nsh_components::cover::tile(
            state.palette,
            move || facts().id.0,
            crate::bridge::covers::COVER_THUMB,
            crate::bridge::covers::cover_lookup(model, state.covers),
        ))
}

/// The row's sequence cell: the album's own track number in its track list,
/// the position in a playlist. Right-aligned and tabular, so the digits line
/// up down the column, and in the 12 px `Smoke` the durations read in.
fn number_cell(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    mode: RowMode,
    facts: impl Fn() -> TrackRowView + Clone + 'static,
) -> impl IntoElement {
    sequence_cell(palette, move || mode.number(&facts()))
}

/// The sequence cell's chrome — the fixed box, the right-aligned tabular
/// digits in the durations' 12 px `Smoke` — shared by every row that carries
/// a place in its listing, the dangling playlist entry included.
pub(crate) fn sequence_cell(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    line: impl Fn() -> String + Clone + 'static,
) -> impl IntoElement {
    text(line)
        .w(px(tokens::ROW_NUMBER_W))
        .text_right()
        .tabular_nums()
        .role_label()
        .text_color(move || palette.get().ink_3)
        .test_id("row-number")
}

/// The gloss a truncated column raises: the cell's own full value in a
/// `surface_2` bubble, so a long title, artist or album stays readable
/// without the inspector. The core lifts it while the pointer rests on the
/// cell (and the keyboard's focus shows it the same way, per the hint
/// contract). Shared with the queue's title cell, which truncates under the
/// same rule.
pub(crate) fn text_tooltip(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    test_id: &'static str,
    value: String,
) -> impl IntoElement {
    view()
        .max_w(px(tokens::TOOLTIP_MAX_W))
        .p(px(tokens::SPACE_MD))
        .rounded(px(tokens::RADIUS_MD))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().border)
        .bg(move || palette.get().surface_2)
        .test_id(test_id)
        .child(
            text(value)
                .role_label()
                .text_color(move || palette.get().ink_2),
        )
}

/// The five per-row fact closures the text columns read; all are clones of
/// the row's one `facts` closure, so one type parameter carries them.
struct ColumnFacts<F> {
    title: F,
    artist: F,
    album: F,
    path: F,
    format: F,
}

/// The mode's text columns: the title (brand-tinted while the row is the
/// player's current track) always; the artist everywhere but an album's own
/// list; the album only in the library listing. Each truncates, each reads
/// its facts inside its own binding, and each carries a tooltip over those
/// same facts so a recycled cell glosses the value it currently draws.
///
/// The leftover width is shared by role, not equally: [`tokens::COLUMN_GROW`]
/// gives the title the most room, then the artist, then the album, and each
/// cell grows from a zero basis so only the factors divide the space. The
/// listing header heads these cells with the same factors, which is what
/// keeps every label over its own column.
#[allow(clippy::too_many_lines)]
fn columns<F>(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    playing: impl Fn() -> bool + Clone + 'static,
    mode: RowMode,
    facts: ColumnFacts<F>,
) -> impl IntoElement
where
    F: Fn() -> TrackRowView + Clone + 'static,
{
    let ColumnFacts {
        title,
        artist,
        album,
        path,
        format,
    } = facts;
    let mut cells: Vec<AnyElement> = Vec::with_capacity(3);
    let title_tip = title.clone();
    cells.push(
        text(move || title().title)
            .flex_grow(tokens::COLUMN_GROW[0])
            .flex_shrink(1.0)
            .basis(px(0.0))
            .role_body()
            .truncate()
            .text_color(move || {
                if playing() {
                    palette.get().brand_ink
                } else {
                    palette.get().ink
                }
            })
            .transition_default()
            .test_id("row-title")
            .tooltip(
                dynamic(move || {
                    text_tooltip(palette, "row-title-tooltip", title_tip().title).into_element()
                })
                .into_element(),
            )
            .into_element(),
    );
    if mode == RowMode::Duplicate {
        let path_tip = path.clone();
        cells.push(
            text(move || path().file_path)
                .flex_grow(tokens::COLUMN_GROW[1])
                .flex_shrink(1.0)
                .basis(px(0.0))
                .role_label()
                .truncate()
                .text_color(move || palette.get().ink_2)
                .test_id("row-path")
                .tooltip(
                    dynamic(move || {
                        text_tooltip(palette, "row-path-tooltip", path_tip().file_path)
                            .into_element()
                    })
                    .into_element(),
                )
                .into_element(),
        );
        cells.push(
            text(move || format().format)
                .w(px(tokens::ROW_FORMAT_W))
                .role_label()
                .truncate()
                .text_color(move || palette.get().ink_3)
                .test_id("row-format")
                .into_element(),
        );
    }
    if mode != RowMode::Album && mode != RowMode::Duplicate {
        let artist_tip = artist.clone();
        cells.push(
            text(move || artist().artist)
                .flex_grow(tokens::COLUMN_GROW[1])
                .flex_shrink(1.0)
                .basis(px(0.0))
                .role_body()
                .truncate()
                .text_color(move || palette.get().ink_2)
                .test_id("row-artist")
                .tooltip(
                    dynamic(move || {
                        text_tooltip(palette, "row-artist-tooltip", artist_tip().artist)
                            .into_element()
                    })
                    .into_element(),
                )
                .into_element(),
        );
    }
    if mode == RowMode::Library {
        let album_tip = album.clone();
        cells.push(
            text(move || album().album)
                .flex_grow(tokens::COLUMN_GROW[2])
                .flex_shrink(1.0)
                .basis(px(0.0))
                .role_body()
                .truncate()
                .text_color(move || palette.get().ink_2)
                .test_id("row-album")
                .tooltip(
                    dynamic(move || {
                        text_tooltip(palette, "row-album-tooltip", album_tip().album).into_element()
                    })
                    .into_element(),
                )
                .into_element(),
        );
    }
    view()
        .flex_1()
        .flex_row()
        .gap(px(tokens::SPACE_SM))
        .children(cells)
}

/// The row's composed accessible name: the columns it paints, then the
/// states it paints. The heart stays its own checkable stop, so a reader
/// hears the row as one line and then the control that changes it.
fn composed_label(row: &TrackRowView, mode: RowMode, playing: bool) -> String {
    composed_label_with(row, mode, playing, tr)
}

/// [`composed_label`] rendering state words through an explicit lookup.
fn composed_label_with(
    row: &TrackRowView,
    mode: RowMode,
    playing: bool,
    text: impl Fn(ComponentsKey) -> String,
) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(8);
    if !row.title.is_empty() {
        parts.push(row.title.clone());
    }
    if mode == RowMode::Duplicate {
        if !row.file_path.is_empty() {
            parts.push(row.file_path.clone());
        }
        if !row.format.is_empty() {
            parts.push(row.format.clone());
        }
    } else {
        if !row.artist.is_empty() {
            parts.push(row.artist.clone());
        }
        if !row.album.is_empty() {
            parts.push(row.album.clone());
        }
    }
    parts.push(riff_gui_nsh_components::time::duration(row.duration));
    if row.favorite {
        parts.push(text(ComponentsKey::TrackFavorite));
    }
    if playing {
        parts.push(text(ComponentsKey::TrackPlaying));
    }
    if row.missing {
        parts.push(text(ComponentsKey::TrackMissing));
    }
    if row.offline {
        parts.push(text(ComponentsKey::TrackOffline));
    }
    parts.join(", ")
}

/// [`composed_label`] in an explicit locale, for unit tests without a
/// reactive runtime.
#[cfg(test)]
fn composed_label_in(locale: &str, row: &TrackRowView, mode: RowMode, playing: bool) -> String {
    composed_label_with(row, mode, playing, |key| {
        crate::i18n::tr_in(locale, key, &[])
    })
}

/// The row's tail: the missing marker, the playing marker, the duration.
///
/// The playing marker's column is held open in every row, playing or not:
/// the marker is the row's statement about the player, and letting it eat
/// width out of the text columns would shift those columns under the one
/// row the eye is on. The missing marker keeps no room when it is absent —
/// neither width nor gap — so an ordinary row's tail is exactly the playing
/// column and the duration, and the listing's header can name Time over a
/// fixed edge. The gaps are cells' own margins for the same reason: the
/// marker's slot must not pay a gap for a cell that draws nothing.
fn tail(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    playing: impl Fn() -> bool + Clone + 'static,
    missing: impl Fn() -> TrackRowView + Clone + 'static,
    duration: impl Fn() -> TrackRowView + Clone + 'static,
) -> impl IntoElement {
    let marker_margin = {
        let missing = missing.clone();
        move || {
            if missing().missing || missing().offline {
                px(tokens::SPACE_SM)
            } else {
                px(0.0)
            }
        }
    };
    let missing_marker_facts = missing.clone();
    let offline_marker_facts = missing;
    view()
        .flex_row()
        .items_center()
        .child(
            view().mr(marker_margin.clone()).child(
                when(
                    move || missing_marker_facts().missing,
                    move || missing_marker(palette).into_element(),
                )
                .otherwise(|| view().into_element()),
            ),
        )
        .child(
            view().mr(marker_margin).child(
                when(
                    move || offline_marker_facts().offline,
                    move || offline_marker(palette).into_element(),
                )
                .otherwise(|| view().into_element()),
            ),
        )
        .child(
            view()
                .w(px(tokens::ROW_MARK_W))
                .items_center()
                .justify_center()
                .mr(px(tokens::SPACE_SM))
                .test_id("row-playing-slot")
                .child(
                    when(playing, move || now_playing_marker(palette).into_element())
                        .otherwise(|| view().into_element()),
                ),
        )
        .child(
            text(move || riff_gui_nsh_components::time::duration(duration().duration))
                .w(px(tokens::ROW_DURATION_W))
                .text_right()
                .tabular_nums()
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("row-duration"),
        )
}

/// The favorite cell: the heart the egui row carries in its leading cell —
/// the filled glyph and primary ink when the track IS a favorite, the
/// outline glyph and muted ink when not, and a press commits the flip (the
/// egui heart's same durable write, whose committed mutation bumps the
/// generation the pump answers).
///
/// One SVG element serves both states: its source and tint are bindings, so
/// a toggle swaps the drawing in place. Branching the tree instead would
/// remount an SVG inside a recycled row cell, the framework path that once
/// painted its broken-image block.
///
/// The heart is its own labeled, checkable Tab stop (F14): screen readers
/// hear "Favorite" or "Favorited" beside its checked state, and the core's
/// focus-visible ring paints the same token every other control uses. The
/// cell itself is the press target, so it takes the row's full height beside
/// its 32 px width — the whole 32x44 box is pressable, not the 16 px glyph
/// alone.
fn favorite_cell(
    model: Stored<UiModel>,
    state: UiState,
    facts: impl Fn() -> TrackRowView + Clone + 'static,
) -> impl IntoElement {
    let palette = state.palette;
    let tint_facts = facts.clone();
    let source_facts = facts.clone();
    let press_facts = facts.clone();
    let state_facts = facts.clone();
    let label_facts = facts;
    let outline = Icon::Heart.source();
    let filled = Icon::HeartFilled.source();
    let heart = view()
        .w(px(tokens::FAVORITE_COL_W))
        .h_full()
        .items_center()
        .justify_center()
        .test_id("row-favorite")
        .label(move || {
            tr(if label_facts().favorite {
                ComponentsKey::TrackFavorited
            } else {
                ComponentsKey::TrackFavoriteLabel
            })
        })
        .accessibility_state(move || AccessibilityState {
            checked: Some(if state_facts().favorite {
                Checked::True
            } else {
                Checked::False
            }),
            ..AccessibilityState::default()
        })
        .on_press(move || {
            crate::menus::track::set_favorite(
                model,
                press_facts().id.clone(),
                !press_facts().favorite,
            );
        })
        .child(bound_icon(
            tokens::ICON_INLINE,
            move || {
                if source_facts().favorite {
                    filled.clone()
                } else {
                    outline.clone()
                }
            },
            move || {
                if tint_facts().favorite {
                    palette.get().ink
                } else {
                    palette.get().ink_3
                }
            },
        ));
    // The heart paints the same native Tab ring as every other control; it
    // is its own labeled, checkable stop beside the row's cursor ring.
    riff_gui_nsh_theme::ring::tab_ring(heart, palette)
}

/// The missing marker: the egui playlist-entry row's `(missing)` suffix, as
/// its own muted label.
fn missing_marker(palette: Signal<riff_gui_nsh_theme::Palette>) -> impl IntoElement {
    text(tr(ComponentsKey::TrackMissingMarker))
        .role_label()
        .text_color(move || palette.get().ink_3)
        .test_id("row-missing")
}

/// The offline marker: a compact label naming why a Track cannot play right
/// now (its Library Path volume is not connected).
fn offline_marker(palette: Signal<riff_gui_nsh_theme::Palette>) -> impl IntoElement {
    text(tr(ComponentsKey::TrackOfflineMarker))
        .role_label()
        .text_color(move || palette.get().ink_3)
        .test_id("track-offline")
}

/// The playing marker: the glyph the egui row paints on the track currently
/// loaded in the player, brand-tinted like the egui row's label. Text, for
/// the same reason the cover placeholder is: a recycled cell rebuilds it on
/// every covers revision, and a re-mounted SVG painted the framework's
/// broken-image block in the live drive.
fn now_playing_marker(palette: Signal<riff_gui_nsh_theme::Palette>) -> impl IntoElement {
    text("\u{25b6}")
        .text_size(px(tokens::PLACEHOLDER_GLYPH))
        .text_color(move || palette.get().brand_ink)
        .test_id("row-playing")
}

/// The duration's right-aligned value lives in
/// [`riff_gui_nsh_components::time`]: one grammar for the row cell, the seek
/// readouts and the bar clocks.
///
/// One selection: the egui row's click write, through the library guard and
/// `apply` shape — a selection write mutates no store, so the pump is not
/// its carrier). A row press updates an already-open Properties pane; it
/// never opens or folds the pane itself.
pub(crate) fn select_track(model: Stored<UiModel>, id: TrackId) {
    let selection = model.with(|m| m.state.selection);
    model.with(|m| {
        m.rt.library.lock_or_recover().selected_track = Some(id.clone());
    });
    selection.set(Some(id));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view_at(index: usize, track_number: Option<u32>) -> TrackRowView {
        TrackRowView {
            index,
            id: TrackId(format!("/music/{index}.wav")),
            title: "A Track".to_owned(),
            artist: "An Artist".to_owned(),
            album: "An Album".to_owned(),
            track_number,
            duration: Some(Duration::from_secs(201)),
            favorite: false,
            file_path: format!("/music/{index}.wav"),
            format: "WAV".to_owned(),
            missing: false,
            offline: false,
        }
    }

    #[test]
    fn a_rows_ring_names_the_stage_column_it_is_drawn_in() {
        assert_eq!(
            row_slot(2, 7),
            Slot::Stage { column: 2, row: 7 },
            "a browse plan's Tracks column keeps its plan index"
        );
        assert_eq!(
            row_slot(0, 0),
            Slot::Stage { column: 0, row: 0 },
            "the flat and album listings are the single column"
        );
    }

    #[test]
    fn the_sequence_cell_names_the_listings_own_order() {
        assert_eq!(RowMode::Album.number(&view_at(4, Some(3))), "3");
        assert_eq!(RowMode::Album.number(&view_at(4, None)), "-");
        assert_eq!(RowMode::Playlist.number(&view_at(4, Some(3))), "5");
        assert_eq!(
            RowMode::Playlist.number(&view_at(4, None)),
            "5",
            "a playlist numbers its rows by place, not by tag"
        );
        assert_eq!(
            RowMode::Library.number(&view_at(4, Some(3))),
            "",
            "the library listing builds no sequence cell"
        );
    }

    #[test]
    fn the_label_composes_every_fact_the_row_paints() {
        let mut row = view_at(0, None);
        row.favorite = true;
        assert_eq!(
            composed_label_in("en", &row, RowMode::Library, true),
            "A Track, An Artist, An Album, 3:21, favorite, playing"
        );
        assert_eq!(
            composed_label_in("pl", &row, RowMode::Library, true),
            "A Track, An Artist, An Album, 3:21, ulubiony, odtwarzany"
        );
        row.missing = true;
        assert_eq!(
            composed_label_in("en", &row, RowMode::Library, false),
            "A Track, An Artist, An Album, 3:21, favorite, missing"
        );
        assert_eq!(
            composed_label_in("en", &TrackRowView::blank(0), RowMode::Library, false),
            "-"
        );
    }

    #[test]
    fn a_duplicate_row_names_the_path_and_format_instead_of_the_artist_and_album() {
        let row = view_at(0, None);
        assert_eq!(row.format, "WAV");
        assert_eq!(
            composed_label_in("en", &row, RowMode::Duplicate, false),
            "A Track, /music/0.wav, WAV, 3:21"
        );
        assert_eq!(RowMode::Duplicate.number(&row), "");
    }
}
