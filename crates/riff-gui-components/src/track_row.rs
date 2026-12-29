//! The track row: one anatomy every track listing shows — favorite, an
//! identity cell, truncating text columns, duration, missing marker, playing
//! marker — with the cells chosen by the listing that hosts it ([`RowMode`]):
//! the whole collection shows the art, all three names and the findings'
//! count, an album's own list shows the curator's number instead, a playlist
//! prefixes the position.
//!
//! The row is state-free: its display facts ([`TrackRowView`]), its mode, its
//! selection and playback facts and its intents all arrive as arguments, so
//! it names neither the app state nor the shell. The caller resolves the
//! row's facts (the list reads its warm window), and the builder reads them
//! inside every binding, beside the signals that move — so a recycled cell
//! re-resolves under its new row and a moved selection or playback repaints
//! without a structural rebuild (P0 corrections 12 and 21).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use nsh_core::Checked;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use riff_gui_theme::Palette;
use riff_gui_theme::icons::{Icon, bound_icon};
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;
use riff_persistence::messages::ComponentsKey;
use riff_persistence::messages::TextOrKey;
use riff_persistence::playlist::PlaylistId;
use riff_persistence::thumbnail::RequestedSize;
use riff_persistence::track::{Track, TrackId};

use super::cover;

/// One row's display facts, resolved by the caller.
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
    /// A track the store lists whose file is gone.
    pub missing: bool,
    /// A Track whose Library Path is not currently Available (offline volume,
    /// relocation pending, or conflict), painted as an Offline marker before
    /// any failed playback attempt. The caller resolves the availability and
    /// passes the flag; the row does not know what a Library Path is.
    pub offline: bool,
    /// How many fidelity findings are flagged on the track; zero paints
    /// nothing, and the count shows in the library listing alone. The
    /// caller resolves the findings and passes the count; the row does not
    /// know what a finding is.
    pub flags: usize,
    /// The row's first finding's kind word, localized by the caller — the
    /// accessible name repeats it and the library tail shows it beside the
    /// count; `None` (or empty) when the row carries no findings.
    pub finding_kind: Option<String>,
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
            title: render_text_or_key(track.metadata.display_title_or_key(&track.file_path)),
            artist: render_text_or_key(track.metadata.display_artist_or_key()),
            album: render_text_or_key(track.metadata.display_album_or_key()),
            track_number: track.metadata.track_number,
            duration: track.duration,
            favorite: track.favorite,
            file_path: display_path(&track.file_path),
            format: format_label(&track.file_path),
            // A row that resolved to a store row is present by definition;
            // the marker is a dangling entry's, and its caller sets it.
            missing: false,
            offline: false,
            // Findings are the flagged projection's facts, not the store
            // row's; the caller that serves them sets both.
            flags: 0,
            finding_kind: None,
        }
    }

    /// The blank row a listing's tail answers with while the count signal and
    /// the rows disagree for one frame, at `index`.
    #[must_use]
    pub fn blank(index: usize) -> Self {
        Self::unread(index, TrackId(String::new()), false)
    }

    /// A dangling playlist entry: its id is known, its columns are not, and
    /// the missing marker paints.
    #[must_use]
    pub fn missing(id: TrackId) -> Self {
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
            flags: 0,
            finding_kind: None,
        }
    }
}

/// Render a backend display value: user data verbatim, a key in the active
/// locale.
fn render_text_or_key(value: TextOrKey) -> String {
    match value {
        TextOrKey::Text(text) => text,
        TextOrKey::Key(key) => nsh_core::t!(key.as_str()),
    }
}

/// The path as a person reads it: Windows' verbatim prefixes (`\\?\` and
/// `\\?\UNC\`) are peeled off, because they are a filesystem detail, not
/// part of where the file lives.
#[must_use]
pub fn display_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.into_owned()
    }
}

/// The file's format: its upper-case extension, or empty when the path
/// carries none.
fn format_label(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_uppercase)
        .unwrap_or_default()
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

/// The row's intents: what a press, a double press, a heart toggle and a
/// right-click ask the host to do. The row reads no app state and calls no
/// menu; each callback is the caller's one durable write.
#[allow(clippy::struct_field_names)]
#[derive(Clone)]
pub struct RowActions {
    /// A press: select the row's track.
    pub on_select: Arc<dyn Fn(TrackId) + 'static>,
    /// A double press on a resolved row: select, then play.
    pub on_play: Arc<dyn Fn(TrackId) + 'static>,
    /// The heart: flip the track's favorite flag to the given value.
    pub on_favorite: Arc<dyn Fn(TrackId, bool) + 'static>,
    /// A right-click: open the track menu for the row at the page position,
    /// in `playlist` when the row is one of its entries.
    pub on_menu: RowMenu,
}

/// The right-click intent: the row's facts, the playlist it is an entry of
/// (when it is one) and the pointer position the menu opens at.
pub type RowMenu = Arc<dyn Fn(&TrackRowView, Option<PlaylistId>, Point<Points>) + 'static>;

/// The row's host facts: the palette, the selection the row compares itself
/// against, and the listing context it is drawn in.
#[derive(Clone)]
pub struct RowProps {
    pub palette: Signal<Palette>,
    /// The selected track; a row whose id equals it paints as selected.
    pub selection: Signal<Option<TrackId>>,
    /// The column set the listing's rows show.
    pub mode: RowMode,
    /// The playlist the row is an entry of, when it is one.
    pub playlist: Option<PlaylistId>,
    /// The cover box the row's identity cell asks its lookup for.
    pub cover_requested: RequestedSize,
}

/// One track row: band, favorite heart, the mode's identity cell (cover or
/// number), the mode's text columns, duration, the missing and playing
/// markers, the library listing's finding summary.
///
/// `playing` answers whether the track with this id is the player's current
/// one; `focused` answers whether the traversal cursor stands on the row at
/// this index; `lookup` answers a cover hit for an identity at the requested
/// size. None of them reads app state: each is the caller's binding.
#[allow(clippy::too_many_arguments)]
pub fn row_of(
    props: RowProps,
    facts: impl Fn() -> TrackRowView + Clone + 'static,
    playing: impl Fn(&TrackId) -> bool + Clone + 'static,
    focused: impl Fn(usize) -> bool + Clone + 'static,
    lookup: impl Fn(&str, RequestedSize) -> Option<ImageSrc> + Clone + 'static,
    actions: RowActions,
) -> impl IntoElement {
    let palette = props.palette;
    let selection = props.selection;
    let mode = props.mode;
    let playlist = props.playlist;
    let cover_requested = props.cover_requested;

    let selected = {
        let facts = facts.clone();
        move || selection.get().as_ref() == Some(&facts().id)
    };
    let selected_a11y = selected.clone();
    let row_playing = {
        let facts = facts.clone();
        let playing = playing.clone();
        move || playing(&facts().id)
    };
    let heart_facts = facts.clone();
    let press_facts = facts.clone();
    let menu_facts = facts.clone();
    let cover_facts = facts.clone();
    let number_facts = facts.clone();
    let path_facts = facts.clone();
    let format_facts = facts.clone();
    let missing_facts = facts.clone();
    let flags_facts = facts.clone();
    let row_focused = {
        let facts = facts.clone();
        move || focused(facts().index)
    };
    let title_facts = facts.clone();
    let artist_facts = facts.clone();
    let album_facts = facts.clone();
    let duration_facts = facts.clone();
    let playing_tint = row_playing.clone();
    let label_facts = facts.clone();
    let label_playing = row_playing.clone();
    let heart_actions = actions.clone();
    let press_actions = actions.clone();
    let menu_actions = actions;
    let lookup = Arc::new(lookup);
    let (on_press, on_context_menu) = row_events(
        press_facts,
        press_actions,
        menu_facts,
        menu_actions,
        playlist,
    );

    // Leading cells follow context: album list puts number where art sits, playlist puts number before art.
    let mut cells: Vec<AnyElement> = Vec::with_capacity(5);
    cells.push(favorite_cell(palette, heart_facts, heart_actions).into_element());
    if matches!(mode, RowMode::Album | RowMode::Playlist) {
        cells.push(number_cell(palette, mode, number_facts).into_element());
    }
    if mode != RowMode::Album && mode != RowMode::Duplicate {
        cells.push(
            cover_cell(palette, cover_facts, cover_requested, Arc::clone(&lookup)).into_element(),
        );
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
    cells.push(
        tail(
            palette,
            mode,
            row_playing,
            missing_facts,
            flags_facts,
            duration_facts,
        )
        .into_element(),
    );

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
        .on_press(on_press)
        .on_context_menu(on_context_menu)
        .children(cells);
    ringed_row(row, palette, row_focused)
}

/// The row's press and context-menu handlers, built outside [`row_of`] so
/// the row's own body stays within the length budget.
fn row_events(
    press_facts: impl Fn() -> TrackRowView + Clone + 'static,
    press_actions: RowActions,
    menu_facts: impl Fn() -> TrackRowView + Clone + 'static,
    menu_actions: RowActions,
    playlist: Option<PlaylistId>,
) -> (
    impl Fn(&PressEvent) + 'static,
    impl Fn(&ContextMenuEvent) + 'static,
) {
    (
        move |event: &PressEvent| {
            let row = press_facts();
            (press_actions.on_select)(row.id.clone());
            // The egui row's `double_clicked` arm: select, then play. A
            // dangling entry has no file to play.
            if event.clicks == 2 && !row.missing {
                (press_actions.on_play)(row.id);
            }
        },
        move |event: &ContextMenuEvent| {
            let row = menu_facts();
            (menu_actions.on_menu)(&row, playlist.clone(), event.page_position);
        },
    )
}

/// Wraps the row in its two rings: `tab_ring` reserves the rest border and
/// paints the native-focus state, and `ring_when` binds the cursor colour.
/// The order is not load-bearing — the Tab helper's rest colour is static
/// while the cursor colour is a bound part, and statics resolve before bound
/// parts, so the cursor colour wins either way; the `focus_visible` variant
/// still wins while a native Tab focus holds the row.
fn ringed_row(
    row: View,
    palette: Signal<Palette>,
    focused: impl Fn() -> bool + Clone + 'static,
) -> impl IntoElement {
    riff_gui_theme::ring::ring_when(
        riff_gui_theme::ring::tab_ring(row, palette),
        focused,
        palette,
    )
}

/// The row's art: the 32 px tile the library and playlist listings lead
/// with, where the tracks are not all one album's.
fn cover_cell(
    palette: Signal<Palette>,
    facts: impl Fn() -> TrackRowView + Clone + 'static,
    requested: RequestedSize,
    lookup: Arc<impl Fn(&str, RequestedSize) -> Option<ImageSrc> + Clone + 'static>,
) -> impl IntoElement {
    let lookup = Arc::try_unwrap(lookup).unwrap_or_else(|shared| (*shared).clone());
    view()
        .w(px(tokens::ROW_COVER))
        .h(px(tokens::ROW_COVER))
        .rounded(px(tokens::RADIUS_XS))
        .test_id("row-cover")
        .child(cover::tile(
            palette,
            move || facts().id.0.clone(),
            requested,
            lookup,
        ))
}

/// The row's sequence cell: the album's own track number in its track list,
/// the position in a playlist. Right-aligned and tabular, so the digits line
/// up down the column, and in the 12 px `Smoke` the durations read in.
fn number_cell(
    palette: Signal<Palette>,
    mode: RowMode,
    facts: impl Fn() -> TrackRowView + Clone + 'static,
) -> impl IntoElement {
    sequence_cell(palette, move || mode.number(&facts()))
}

/// The sequence cell's chrome — the fixed box, the right-aligned tabular
/// digits in the durations' 12 px `Smoke` — shared by every row that carries
/// a place in its listing, the dangling playlist entry included.
pub fn sequence_cell(
    palette: Signal<Palette>,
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
pub fn text_tooltip(
    palette: Signal<Palette>,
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
    palette: Signal<Palette>,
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
    composed_label_with(row, mode, playing, |key| nsh_core::t!(key.as_str()))
}

/// [`composed_label`] rendering state words through an explicit lookup.
fn composed_label_with(
    row: &TrackRowView,
    mode: RowMode,
    playing: bool,
    text: impl Fn(ComponentsKey) -> String,
) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(9);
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
    parts.push(super::time::duration(row.duration));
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
    if row.flags > 0 {
        let flags = row.flags;
        parts.push(match row.finding_kind.as_deref() {
            Some(kind) if !kind.is_empty() => format!("{kind} × {flags}"),
            _ => flags.to_string(),
        });
    }
    parts.join(", ")
}

/// The row's tail: the missing marker, the playing marker, the duration and —
/// in the library listing alone — the fidelity findings' count and kind word.
///
/// The playing marker's column is held open in every row, playing or not:
/// the marker is the row's statement about the player, and letting it eat
/// width out of the text columns would shift those columns under the one
/// row the eye is on. The missing marker keeps no room when it is absent —
/// neither width nor gap. The gaps are cells' own margins for the same
/// reason: the marker's slot must not pay a gap for a cell that draws
/// nothing.
///
/// The findings' summary reserves the duration's width only when the row has
/// findings, so an unflagged library row keeps the columns aligned with the
/// listing header, while a flagged track paints its count in `finding_ink`
/// and its first finding's kind word in `ink_2`, right-aligned. A duplicate,
/// album or playlist row builds no slot at all: the findings are the
/// collection's fact, and those listings carry none.
fn tail(
    palette: Signal<Palette>,
    mode: RowMode,
    playing: impl Fn() -> bool + Clone + 'static,
    missing: impl Fn() -> TrackRowView + Clone + 'static,
    flags: impl Fn() -> TrackRowView + Clone + 'static,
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
    let mut cells: Vec<AnyElement> = Vec::with_capacity(5);
    cells.push(
        view()
            .mr(marker_margin.clone())
            .child(
                when(
                    move || missing_marker_facts().missing,
                    move || missing_marker(palette).into_element(),
                )
                .otherwise(|| view().into_element()),
            )
            .into_element(),
    );
    cells.push(
        view()
            .mr(marker_margin)
            .child(
                when(
                    move || offline_marker_facts().offline,
                    move || offline_marker(palette).into_element(),
                )
                .otherwise(|| view().into_element()),
            )
            .into_element(),
    );
    if mode == RowMode::Library {
        cells.push(flags_cell(palette, flags));
    }
    cells.push(
        view()
            .w(px(tokens::ROW_MARK_W))
            .items_center()
            .justify_center()
            .mr(px(tokens::SPACE_SM))
            .test_id("row-playing-slot")
            .child(
                when(playing, move || now_playing_marker(palette).into_element())
                    .otherwise(|| view().into_element()),
            )
            .into_element(),
    );
    cells.push(
        text(move || super::time::duration(duration().duration))
            .w(px(tokens::ROW_DURATION_W))
            .text_right()
            .tabular_nums()
            .role_label()
            .text_color(move || palette.get().ink_3)
            .test_id("row-duration")
            .into_element(),
    );
    view().flex_row().items_center().children(cells)
}

/// The library listing's findings cell: the flagged track's count in
/// `finding_ink` and its first finding's kind word in `ink_2`, right-aligned
/// in the duration's reserved width (zero when the row has no findings).
fn flags_cell(
    palette: Signal<Palette>,
    flags: impl Fn() -> TrackRowView + Clone + 'static,
) -> AnyElement {
    let flags_width = flags.clone();
    let flags_slot = flags.clone();
    let flags_count = flags.clone();
    let flags_kind = flags.clone();
    let flags_kind_text = flags;
    view()
        .w(move || {
            px(if flags_width().flags > 0 {
                tokens::ROW_DURATION_W
            } else {
                0.0
            })
        })
        .flex_row()
        .items_center()
        .justify_end()
        .gap(px(tokens::SPACE_XS))
        .test_id("row-flags")
        .child(
            when(
                move || flags_slot().flags > 0,
                move || {
                    let flags_count = flags_count.clone();
                    text(move || flags_count().flags.to_string())
                        .role_label()
                        .tabular_nums()
                        .text_color(move || palette.get().finding_ink)
                        .test_id("row-flag-count")
                        .into_element()
                },
            )
            .otherwise(|| view().into_element()),
        )
        .child(
            when(
                move || {
                    flags_kind()
                        .finding_kind
                        .as_deref()
                        .is_some_and(|kind| !kind.is_empty())
                },
                move || {
                    let kind = flags_kind_text().finding_kind.unwrap_or_default();
                    text(move || kind.clone())
                        .role_label()
                        .truncate()
                        .text_color(move || palette.get().ink_2)
                        .test_id("row-flag-kind")
                        .into_element()
                },
            )
            .otherwise(|| view().into_element()),
        )
        .into_element()
}

/// The favorite cell: the heart the egui row carries in its leading cell —
/// the filled glyph and primary ink when the track IS a favorite, the
/// outline glyph and muted ink when not, and a press commits the flip
/// through the caller's one durable write.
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
    palette: Signal<Palette>,
    facts: impl Fn() -> TrackRowView + Clone + 'static,
    actions: RowActions,
) -> impl IntoElement {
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
            nsh_core::t!(
                if label_facts().favorite {
                    ComponentsKey::TrackFavorited
                } else {
                    ComponentsKey::TrackFavoriteLabel
                }
                .as_str()
            )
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
            let row = press_facts();
            (actions.on_favorite)(row.id, !row.favorite);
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
    riff_gui_theme::ring::tab_ring(heart, palette)
}

/// The missing marker: the egui playlist-entry row's `(missing)` suffix, as
/// its own muted label.
fn missing_marker(palette: Signal<Palette>) -> impl IntoElement {
    text(nsh_core::t!(ComponentsKey::TrackMissingMarker.as_str()))
        .role_label()
        .text_color(move || palette.get().ink_3)
        .test_id("row-missing")
}

/// The offline marker: a compact label naming why a Track cannot play right
/// now (its Library Path volume is not connected).
fn offline_marker(palette: Signal<Palette>) -> impl IntoElement {
    text(nsh_core::t!(ComponentsKey::TrackOfflineMarker.as_str()))
        .role_label()
        .text_color(move || palette.get().ink_3)
        .test_id("track-offline")
}

/// The playing marker: the glyph the egui row paints on the track currently
/// loaded in the player, brand-tinted like the egui row's label. Text, for
/// the same reason the cover placeholder is: a recycled cell rebuilds it on
/// every covers revision, and a re-mounted SVG painted the framework's
/// broken-image block in the live drive.
fn now_playing_marker(palette: Signal<Palette>) -> impl IntoElement {
    text("\u{25b6}")
        .text_size(px(tokens::PLACEHOLDER_GLYPH))
        .text_color(move || palette.get().brand_ink)
        .test_id("row-playing")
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
            flags: 0,
            finding_kind: None,
        }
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
        let lookup = |key: ComponentsKey| key.as_str().to_owned();
        assert_eq!(
            composed_label_with(&row, RowMode::Library, true, lookup),
            "A Track, An Artist, An Album, 3:21, components.track_row.favorite, components.track_row.playing"
        );
        row.missing = true;
        assert_eq!(
            composed_label_with(&row, RowMode::Library, false, lookup),
            "A Track, An Artist, An Album, 3:21, components.track_row.favorite, components.track_row.missing"
        );
        row.missing = false;
        row.offline = true;
        assert_eq!(
            composed_label_with(&row, RowMode::Library, false, lookup),
            "A Track, An Artist, An Album, 3:21, components.track_row.favorite, components.track_row.offline"
        );
        assert_eq!(
            composed_label_with(&TrackRowView::blank(0), RowMode::Library, false, lookup),
            "-"
        );
    }

    #[test]
    fn the_finding_summary_names_the_count_and_leaves_the_sequence_alone() {
        let mut row = view_at(0, None);
        row.flags = 3;
        row.finding_kind = Some("Clipped".to_owned());
        assert_eq!(
            RowMode::Library.number(&row),
            "",
            "the library listing builds no sequence cell, findings or not"
        );
        let lookup = |key: ComponentsKey| key.as_str().to_owned();
        assert_eq!(
            composed_label_with(&row, RowMode::Library, false, lookup),
            "A Track, An Artist, An Album, 3:21, Clipped × 3"
        );
        row.finding_kind = None;
        assert_eq!(
            composed_label_with(&row, RowMode::Library, false, lookup),
            "A Track, An Artist, An Album, 3:21, 3"
        );
        row.finding_kind = Some("Warped".to_owned());
        row.flags = 0;
        assert_eq!(
            composed_label_with(&row, RowMode::Library, false, lookup),
            "A Track, An Artist, An Album, 3:21",
            "a row with no findings paints no summary, kind or not"
        );
    }

    #[test]
    fn a_duplicate_row_names_the_path_and_format_instead_of_the_artist_and_album() {
        let row = view_at(0, None);
        assert_eq!(row.format, "WAV");
        assert_eq!(
            composed_label_with(&row, RowMode::Duplicate, false, |key| {
                key.as_str().to_owned()
            }),
            "A Track, /music/0.wav, WAV, 3:21"
        );
        assert_eq!(RowMode::Duplicate.number(&row), "");
    }

    #[test]
    fn display_path_peels_windows_verbatim_prefixes() {
        assert_eq!(
            display_path(Path::new(r"\\?\C:\Music\Neon\a.flac")),
            r"C:\Music\Neon\a.flac"
        );
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\server\share\a.flac")),
            r"\\server\share\a.flac"
        );
        assert_eq!(display_path(Path::new("/music/a.flac")), "/music/a.flac");
    }
}
