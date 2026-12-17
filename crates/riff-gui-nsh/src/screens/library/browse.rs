//! The browse stage: the side-by-side columns the Library sections open
//! (Artists → albums → tracks; Albums → tracks; Genres → artists → albums →
//! tracks) and the Tracks column every one of them can end at. The egui
//! crate's `ui/app/browser_pane.rs` and `column_plan` are the behavior
//! contract — the stage plan over the drill-down path, the entity rows'
//! facts, the selection writes, and the backend's matching rules under a
//! query — rendered here as one flex row of fixed-width columns whose last
//! column absorbs the remainder.
//!
//! Two row shapes, one discipline. Entity listings read one batched answer
//! per stage build (the pump's read, generation-cached; a stage rebuild
//! re-reads it) and never touch the store per row. Track listings render
//! through the same warm-row-window seam as the flat list
//! ([`super::list`]): the window's refill indexes the stage's display copy
//! the pump read — no per-row store reads either way.

use std::sync::Arc;

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::{BrowseMode, BrowserSelection, LibrarySection};
use riff_backend::domain::TrackId;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::components::cover;
use crate::components::loading;
use crate::model::{EntityView, StageKind, StageRows, stage_plan_parts};
use crate::screens::library::list::{self, Listing, remember_position, restore_position};
use crate::screens::library::search;
use crate::shell::{Focus, Slot};
use crate::theme::icons::Icon;
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

/// The single-list stage's shell: the listing beside the inspector — the
/// flat stage's shape, the Folders stage's and the smart-list stages'. The
/// browse sections compose their own columns in [`stage`].
pub(crate) fn stage_shell(
    model: Stored<UiModel>,
    state: UiState,
    listing: impl IntoElement,
) -> impl IntoElement {
    stage_shell_with_header(model, state, None, listing)
}

/// The same shell with a header strip above the listing: the track stages
/// pass their sort bar here, so the control sits on the listing's own 12 px
/// gutter rather than inside the virtual list it heads.
pub(crate) fn stage_shell_with_header(
    model: Stored<UiModel>,
    state: UiState,
    header: Option<AnyElement>,
    listing: impl IntoElement,
) -> impl IntoElement {
    let column = view().flex_1().flex_col().p(px(tokens::SPACE_LG));
    let column = match header {
        Some(header) => column.child(header),
        None => column,
    };
    stage_frame(model, state, "library-stage", column.child(listing))
}

/// The stage frame: a listing beside the inspector. Every Library stage that
/// shows a track row mounts through this, so the editor its context menu
/// opens has a parent on every one of them.
pub(crate) fn stage_frame(
    model: Stored<UiModel>,
    state: UiState,
    test_id: &'static str,
    listing: impl IntoElement,
) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_1()
        .flex_row()
        .test_id(test_id)
        .bg(move || palette.get().surface_row)
        .child(listing)
        .child(crate::screens::inspector::panel(model, state))
}

/// The browse stage: one column per entry of the section's plan, left to
/// right, beside the inspector. The plan is the same pure
/// [`stage_plan_parts`] the pump reads, so the columns and their row batches
/// cannot disagree. Columns are keyed by [`StageKind`], so a parent column
/// keeps its nodes and native scroll while a deeper selection replaces only
/// the column it changes.
pub fn stage(
    model: Stored<UiModel>,
    state: UiState,
    section: LibrarySection,
    list: ElementRef,
    focus: Focus,
) -> impl IntoElement {
    let nav = state.nav;
    stage_frame(
        model,
        state,
        "library-stage",
        each(
            move || stage_plan_parts(BrowseMode::Library, section, &nav.get().browser_path),
            StageKind::clone,
            move |stage: ReadSignal<StageKind>, index: ReadSignal<usize>| {
                column(model, state, section, stage.get(), index, list, focus)
            },
        ),
    )
}

/// One list column: every column starts from the preferred `COLUMN_WIDTH`
/// basis and shrinks with the stage; the last grows into the remainder. A
/// hairline separates it from its neighbour. No horizontal scrolling.
fn column(
    model: Stored<UiModel>,
    state: UiState,
    section: LibrarySection,
    kind: StageKind,
    index: ReadSignal<usize>,
    list: ElementRef,
    focus: Focus,
) -> AnyElement {
    let palette = state.palette;
    let nav = state.nav;
    let track_column = matches!(kind, StageKind::Tracks { .. });
    let is_last = move || {
        index.get() + 1
            == stage_plan_parts(BrowseMode::Library, section, &nav.get().browser_path).len()
    };
    let listing = match &kind {
        StageKind::Tracks { .. } => list::track_listing(
            model,
            state,
            list,
            focus,
            index.get(),
            list::TrackListingSpec {
                kind: Listing::Album,
                stage_id: kind.clone(),
                plain: ("No tracks here yet", "This selection has nothing to show."),
                filtered: ("No matching tracks", "Nothing in this view matches"),
                test_id: "entity-track-list",
                empty_action: false,
                glyph: Icon::Disc,
            },
        )
        .into_element(),
        _ => entity_listing(model, state, kind.clone(), index, focus).into_element(),
    };
    // Each column reveals its own focused row. The Tracks column's ref is
    // the shell's (its window's scroll memory rides it); the entity columns
    // keep theirs in their own listing.
    if track_column {
        let reveal_kind = kind.clone();
        crate::shell::reveal_focused_row(
            focus,
            list,
            move || index.get(),
            move || state.stage_row_count(&reveal_kind),
        );
    }
    // Every column heads with its own order control: a track column with the
    // four-way track menu, an entity column with the A–Z toggle that flips
    // its group's direction (the section roots' or the drill columns').
    let header = match &kind {
        StageKind::Tracks { .. } => Some(
            crate::components::sort_header::track_header(model, state, Listing::Album.row_mode())
                .into_element(),
        ),
        entity if entity.is_entity_listing() => {
            let rows_kind = kind.clone();
            let total = move || state.stage_row_count(&rows_kind);
            Some(
                crate::components::sort_header::entity_sort_bar(model, state, kind.clone(), total)
                    .into_element(),
            )
        }
        _ => None,
    };
    let body = view().flex_1().flex_col().p(px(tokens::SPACE_LG));
    let body = match header {
        Some(header) => body.child(header),
        None => body,
    };
    view()
        .flex_col()
        .min_w(px(0.0))
        .flex_shrink(1.0)
        .basis(px(tokens::COLUMN_WIDTH))
        .flex_grow(move || if is_last() { 1.0_f32 } else { 0.0_f32 })
        .overflow_hidden()
        .border_r(move || {
            if is_last() {
                px(0.0)
            } else {
                px(tokens::BORDER_HAIRLINE)
            }
        })
        .border_color(move || palette.get().line)
        .test_id(column_test_id(&kind))
        .child(body.child(listing))
        .into_element()
}

/// The stable test id one column carries, named by the listing it shows.
fn column_test_id(kind: &StageKind) -> &'static str {
    match kind {
        StageKind::Flat => "column-flat",
        StageKind::Tracks { .. } => "column-tracks",
        StageKind::ArtistsRoot => "column-artists",
        StageKind::ArtistAlbums { .. } => "column-artist-albums",
        StageKind::AlbumsRoot => "column-albums",
        StageKind::GenresRoot => "column-genres",
        StageKind::GenreArtists { .. } => "column-genre-artists",
        StageKind::GenreArtistAlbums { .. } => "column-genre-artist-albums",
        StageKind::Folders => "column-folders",
    }
}

/// The entity listing: the virtual list over the column's batched rows, its
/// query-aware empty state, the handler above, and the column's own reveal
/// of the traversal cursor's row. `column` is the plan index the column is
/// drawn at, so the ring and reveal name the same slot the shell steps.
fn entity_listing(
    model: Stored<UiModel>,
    state: UiState,
    kind: StageKind,
    column: ReadSignal<usize>,
    focus: Focus,
) -> impl IntoElement {
    let palette = state.palette;
    let viewport_height = signal(0.0_f32);
    let restore_armed = stored(true);
    // The last range the list reported as viewable. A direction flip re-reads
    // the rows behind the same indices, so no new report arrives and the
    // covers would stay placeholders; the effect below re-asks over this range
    // whenever the columns move.
    let shown = stored((0_usize, 0_usize));
    let list = element_ref();
    let memory_stage = kind.clone();
    let covers_kind = kind.clone();
    let effect_kind = kind.clone();
    let remembers_scroll = kind.remembers_scroll();
    let rows_signal = state.columns;
    let rows_for = {
        let kind = kind.clone();
        move || stage_rows(rows_signal, &kind)
    };
    let count_kind = kind.clone();
    let count_rows = move || state.stage_row_count(&count_kind);
    let reveal_kind = kind.clone();
    let reveal = list;
    // The cursor's row scrolls this column into view — this column only:
    // every other column's effect sees the slot's column differ and stands
    // down.
    crate::shell::reveal_focused_row(
        focus,
        reveal,
        move || column.get(),
        move || state.stage_row_count(&reveal_kind),
    );
    let (plain, filtered) = entity_copy(&kind);
    let glyph = entity_glyph(&kind);
    let root_listing = kind.is_root_listing();
    let empty_kind = kind.clone();
    let empty = loading::or_empty(
        palette,
        viewport_height,
        move || !state.stage_loaded(&empty_kind),
        move || {
            if root_listing {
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
    effect(move || {
        // Subscribes the column batches; a sort flip writes them.
        let _ = state.columns.get();
        want_entity_covers(model, &state, &effect_kind, shown.get());
    });
    virtual_list(count_rows, move |at| {
        let rows = rows_for.clone();
        let kind = kind.clone();
        let facts = move || rows().get(at.index()).cloned();
        entity_row(model, state, kind, column.get(), at.index(), facts, focus)
    })
    .estimated_item_size(px(tokens::ROW_H))
    .flex_1()
    .element_ref(&list)
    .test_id("entity-list")
    .on_layout(move |bounds: &Bounds<Points>| {
        viewport_height.set(bounds.size.height.0);
    })
    .on_viewable_items_change(move |items: &ViewableItems| {
        if let Some(viewable) = items.viewable {
            shown.replace(viewable);
            if remembers_scroll {
                restore_position(model, &state, &memory_stage, list, restore_armed);
                remember_position(model, &state, &memory_stage, viewable.0);
            }
            want_entity_covers(model, &state, &covers_kind, viewable);
        }
    })
    .empty(empty)
}

/// One stage's rows out of the pump's per-column batches. A stage whose
/// read has not landed yet is absent here; callers gate the empty slot on
/// [`UiState::stage_loaded`] so it paints the loading block instead.
pub(crate) fn stage_rows(
    columns: Signal<Arc<[StageRows]>>,
    stage: &StageKind,
) -> Arc<[EntityView]> {
    columns
        .get()
        .iter()
        .find(|column| &column.stage == stage)
        .map_or_else(
            || Arc::<[EntityView]>::from([]),
            |column| column.rows.clone(),
        )
}

/// The covers the entity rows in `viewable` (widened ahead of the viewport,
/// the track window's discipline) ask for, through each row's own cover
/// track. A track id IS its file path (the store's identity), so the ask
/// carries the id's own path. Repeats are the decision half's set lookups.
/// The artists root's rows carry no cover track — their first-track
/// identity resolves here for the rows the report serves, and in the row
/// view's own binding, through the seam's per-artist cache.
fn want_entity_covers(
    model: Stored<UiModel>,
    state: &UiState,
    kind: &StageKind,
    viewable: (usize, usize),
) {
    let rows = stage_rows(state.columns, kind);
    let len = rows.len();
    if len == 0 {
        return;
    }
    // The viewport's own range, unwidened: the artist rows' cover
    // identities resolve per row here (the first-track read is per
    // artist), so a track-window-sized lookahead would spend hundreds of
    // identity reads per report on a big library — the egui root asked for
    // its visible rows only, and so does this.
    let first = viewable.0;
    let last = viewable.1.min(len - 1);
    model.with(|m| {
        for at in first..=last {
            let Some(row) = rows.get(at) else { continue };
            let Some(track_id) = row_cover_track(m, kind, row) else {
                continue;
            };
            m.covers.want_track(
                m.rt.covers.as_ref(),
                track_id.clone(),
                std::path::PathBuf::from(track_id.0.as_str()),
                crate::bridge::covers::COVER_THUMB,
            );
        }
    });
}

/// The track whose cover a row shows: the row's own where the stage build
/// carried one, the artist's first track where the row is an artists-root
/// row (resolved at serve time, not build time — the build stays cheap on
/// a big library). Runs under the caller's stored borrow.
fn row_cover_track(model: &mut UiModel, kind: &StageKind, row: &EntityView) -> Option<TrackId> {
    row.cover_track.clone().or_else(|| match kind {
        StageKind::ArtistsRoot => model.rt.session_views.artist_first_track(&row.key),
        _ => None,
    })
}

/// One entity row: the egui `browser_row`'s anatomy — the cover tile (or
/// its placeholder), the label over the muted detail line, the selection
/// band while the drill-down path names it, the hover wash. A press writes
/// the selection at the row's own depth (the egui
/// `apply_entity_selection`), clearing the track selection with it —
/// `LibrarySession::select_at`'s mutual-exclusion rule, mirrored to the
/// selection signal the same way the nav mirror rides the path.
#[allow(clippy::too_many_lines)]
fn entity_row(
    model: Stored<UiModel>,
    state: UiState,
    kind: StageKind,
    column: usize,
    row: usize,
    facts: impl Fn() -> Option<EntityView> + Clone + 'static,
    focus: Focus,
) -> impl IntoElement {
    let palette = state.palette;
    let nav = state.nav;
    let focused = move || focus.is(Slot::Stage { column, row });
    let selected = {
        let facts = facts.clone();
        let kind = kind.clone();
        move || {
            facts().is_some_and(|row| {
                selection_at(&kind, &row.key).is_some_and(|(level, selection)| {
                    nav.get().browser_path.get(level) == Some(&selection)
                })
            })
        }
    };
    let selected_a11y = selected.clone();
    let hover_selected = selected.clone();
    let press_facts = facts.clone();
    let press_kind = kind.clone();
    let menu_facts = facts.clone();
    let menu_kind = kind.clone();
    let cover_facts = facts.clone();
    let cover_kind = kind.clone();
    let label_facts = facts.clone();
    let detail_facts = facts;
    let row = view()
        .h(px(tokens::ROW_H))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_SM))
        .rounded(px(tokens::RADIUS_SM))
        .test_id("entity-row")
        .label({
            let label_facts = label_facts.clone();
            move || label_facts().map_or_else(String::new, |row| row.label)
        })
        .accessibility_state(move || AccessibilityState {
            selected: selected_a11y(),
            ..AccessibilityState::default()
        })
        .bg(move || {
            if selected() {
                palette.get().surface_3
            } else {
                transparent_black()
            }
        })
        .hover_wash()
        .hover(|s| {
            let selected = hover_selected.clone();
            s.bg(move || {
                if selected() {
                    palette.get().surface_3
                } else {
                    palette.get().row_hover
                }
            })
        })
        .on_press(move || {
            if let Some((level, selection)) =
                press_facts().and_then(|row| selection_at(&press_kind, &row.key))
            {
                select_entity(model, level, selection);
            }
        })
        .on_context_menu(move |event: &ContextMenuEvent| {
            if let Some(row) = menu_facts()
                && let Some(target) = collection_target(&menu_kind, &row.key)
            {
                if let Some((level, selection)) = selection_at(&menu_kind, &row.key) {
                    select_entity(model, level, selection);
                }
                crate::menus::collection::open_collection_menu(model, target, event.page_position);
            }
        })
        .child(
            view()
                .w(px(tokens::ROW_COVER))
                .h(px(tokens::ROW_COVER))
                .rounded(px(tokens::RADIUS_XS))
                .test_id("entity-cover")
                .child(cover::tile(
                    model,
                    state,
                    move || {
                        cover_facts()
                            .and_then(|row| model.with(|m| row_cover_track(m, &cover_kind, &row)))
                            .map_or_else(String::new, |id| id.0)
                    },
                    crate::bridge::covers::COVER_THUMB,
                )),
        )
        .child(
            view()
                .flex_1()
                .flex_col()
                .child(
                    text(move || label_facts().map_or_else(String::new, |row| row.label))
                        .role_body()
                        .truncate()
                        .text_color(move || palette.get().ink)
                        .test_id("entity-label"),
                )
                .child(
                    text(move || detail_facts().map_or_else(String::new, |row| row.detail))
                        .role_label()
                        .truncate()
                        .text_color(move || palette.get().ink_3)
                        .test_id("entity-detail"),
                ),
        );
    crate::shell::tab_ring(crate::shell::ring_when(row, focused, palette), palette)
}

/// One selection: the egui frame's write set for an entity row, applied
/// through the library guard, mirrored to the nav signal (path included —
/// the stage table and the row highlights read it) and to the selection
/// signal outside the borrow. `select_at` clears the track selection: the
/// two selections are mutually exclusive, and the signal follows the
/// session the same way the row presses' mirror does. The press opens the
/// inspector above the narrow threshold; below it the Details control or
/// Ctrl+I opens the panel.
pub fn select_entity(model: Stored<UiModel>, level: usize, selection: BrowserSelection) {
    let nav_signal = model.with(|m| m.state.nav);
    let selection_signal = model.with(|m| m.state.selection);
    let inspector_open = model.with(|m| m.state.inspector_open);
    let inspector_narrow = model.with(|m| m.state.inspector_narrow);
    let mut nav = nav_signal.get();
    nav = model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library.select_at(level, selection);
        crate::model::mirror_view_fields(&library, &mut nav);
        nav
    });
    nav_signal.set(nav);
    selection_signal.set(None);
    if !inspector_narrow.get_untracked() {
        inspector_open.set(true);
    }
}

/// The selection a row's key denotes, at the depth its stage renders: the
/// egui `entity_row`'s classification, keyed off the stage instead of a
/// `(section, level)` pair. An album key carries the `artist\u{1f}title`
/// separator — the store's album identity joined — so the row a click
/// selects and the selection the session stores are the same bytes.
#[must_use]
pub(crate) fn selection_at(stage: &StageKind, key: &str) -> Option<(usize, BrowserSelection)> {
    match stage {
        StageKind::ArtistsRoot => Some((0, BrowserSelection::Artist(key.to_owned()))),
        StageKind::AlbumsRoot => {
            let (artist, title) = split_album_key(key)?;
            Some((0, BrowserSelection::Album { artist, title }))
        }
        StageKind::GenresRoot => Some((0, BrowserSelection::Genre(key.to_owned()))),
        StageKind::ArtistAlbums { .. } => {
            let (artist, title) = split_album_key(key)?;
            Some((1, BrowserSelection::Album { artist, title }))
        }
        StageKind::GenreArtists { .. } => Some((1, BrowserSelection::Artist(key.to_owned()))),
        StageKind::GenreArtistAlbums { .. } => {
            let (artist, title) = split_album_key(key)?;
            Some((2, BrowserSelection::Album { artist, title }))
        }
        StageKind::Flat | StageKind::Tracks { .. } | StageKind::Folders => None,
    }
}

/// The store's album identity, joined in the row key, split back apart.
#[must_use]
fn split_album_key(key: &str) -> Option<(String, String)> {
    let (artist, title) = key.split_once('\u{1f}')?;
    Some((artist.to_owned(), title.to_owned()))
}

/// The collection a row's context menu acts on, keyed off the stage: the
/// entity the row denotes, resolved to a track batch at dispatch time.
#[must_use]
fn collection_target(stage: &StageKind, key: &str) -> Option<crate::menus::CollectionTarget> {
    use crate::menus::CollectionTarget;
    match stage {
        StageKind::ArtistsRoot => Some(CollectionTarget::Artist(key.to_owned())),
        StageKind::AlbumsRoot | StageKind::ArtistAlbums { .. } => {
            let (artist, title) = split_album_key(key)?;
            Some(CollectionTarget::Album { artist, title })
        }
        StageKind::GenresRoot => Some(CollectionTarget::Genre(key.to_owned())),
        StageKind::GenreArtists { genre } => Some(CollectionTarget::GenreArtist {
            artist: key.to_owned(),
            genre: genre.clone(),
        }),
        StageKind::GenreArtistAlbums { genre, .. } => {
            let (artist, title) = split_album_key(key)?;
            Some(CollectionTarget::GenreAlbum {
                artist,
                title,
                genre: genre.clone(),
            })
        }
        StageKind::Flat | StageKind::Tracks { .. } | StageKind::Folders => None,
    }
}

/// The surface's own glyph on its empty state: Albums a disc, Artists the
/// music mark, and every other entity stage the music mark too, because a
/// genre or a drill-down is still a slice of the collection.
fn entity_glyph(stage: &StageKind) -> Icon {
    match stage {
        StageKind::AlbumsRoot => Icon::Disc,
        StageKind::ArtistsRoot
        | StageKind::GenresRoot
        | StageKind::ArtistAlbums { .. }
        | StageKind::GenreArtists { .. }
        | StageKind::GenreArtistAlbums { .. }
        | StageKind::Flat
        | StageKind::Tracks { .. }
        | StageKind::Folders => Icon::Music,
    }
}

/// The stage's empty copy: the egui columns' wording, the plain pair for a
/// library that holds none of the entity, the filtered pair for a needle
/// that matched nothing. Every entity stage honors the needle, the Genres
/// root and its drills through the genre-scoped hit reads, so a filtered
/// pair answers there too.
fn entity_copy(stage: &StageKind) -> ((&'static str, &'static str), (&'static str, &'static str)) {
    match stage {
        StageKind::ArtistsRoot => (
            ("No artists yet", super::ADD_FOLDER_HINT),
            ("No matching artists", "Nothing in your library matches"),
        ),
        StageKind::AlbumsRoot | StageKind::ArtistAlbums { .. } => (
            ("No albums yet", super::ADD_FOLDER_HINT),
            ("No matching albums", "Nothing in your library matches"),
        ),
        StageKind::GenresRoot => (
            (
                "No genres yet",
                "Genres come from your tracks' tags, and every track needs a folder.",
            ),
            ("No matching genres", "Nothing in your library matches"),
        ),
        StageKind::GenreArtists { .. } => (
            (
                "No artists in this genre",
                "This genre has no artists in your library.",
            ),
            ("No matching artists", "Nothing in this genre matches"),
        ),
        StageKind::GenreArtistAlbums { .. } => (
            (
                "No albums in this genre",
                "This artist has no albums carrying this genre.",
            ),
            ("No matching albums", "Nothing in this genre matches"),
        ),
        StageKind::Flat | StageKind::Tracks { .. } | StageKind::Folders => (
            ("Nothing here yet", "This selection has nothing to show."),
            ("Nothing here yet", "This selection has nothing to show."),
        ),
    }
}
