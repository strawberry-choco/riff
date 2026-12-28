//! The Ctrl+K search flow: the titlebar field is already mounted (N4); this
//! module owns what the field's edits mean. A keystroke writes the Library
//! session's `search_query` — the backend's matching rules take it from
//! there, each stage's reads scope themselves — and mirrors it to the
//! [`UiState::search`](crate::bridge::state::UiState::search) signal the
//! render bindings subscribe to (the sidebar's `apply` shape: a search
//! write mutates no store, so the pump cannot carry it; the pump reads the
//! session directly and retargets the listing, and the row window's reset
//! is announced through the list revision). Escape restores the full list
//! and surrenders the field, the egui text field's `dismiss_on_escape`
//! contract; while the field holds the keyboard focus the framework's
//! `When::Auto` bindings give way to it, so Space types a space exactly
//! where the egui app gated Space on `!wants_keyboard_input`.

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::ViewMode;

use riff_backend::domain::messages::LibraryKey;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::i18n::{tr, tr_args};
use crate::model::LeftTab;
use riff_gui_nsh_theme::icons::Icon;

/// A plain/filtered empty-state pair: the title and hint keys a listing shows
/// when it has no needle and when the needle matched nothing.
pub(crate) type CopyPair = (LibraryKey, LibraryKey);

/// One keystroke in the field: the session write and the signal mirror,
/// outside the borrow. The pump's next tick retargets the listing (the
/// window re-stamps, drops its rows and bumps the revision) — the
/// `set_sort` seam, now answering for the search needle too.
///
/// A non-empty keystroke also retargets the view: search may never filter a
/// listing the listener cannot see (Now Playing, Settings, an opened
/// playlist), so the first character lands the Library listing the query
/// answers, through the same [`retarget`] Ctrl+K takes. The needle itself
/// is kept — moving the view is not clearing the query.
pub fn query_input(model: Stored<UiModel>, text: &str) {
    let state = model.with(|m| m.signals());
    let search = state.search;
    model.with(|m| {
        text.clone_into(&mut m.rt.library.lock_or_recover().search_query);
    });
    search.set(text.to_owned());
    if !text.is_empty() {
        retarget(model, state);
    }
}

/// Clear the search from a navigation that leaves the filtered listing: the
/// session query through [`query_input`], and — only when the render mirror
/// actually held a needle — the epoch bump that remounts the visible field
/// empty. An empty mirror bumps nothing, so a plain row press does not
/// remount the titlebar for no reason.
pub(crate) fn clear(model: Stored<UiModel>, state: UiState) {
    let was_searching = !state.search.get_untracked().is_empty();
    query_input(model, "");
    if was_searching {
        state
            .search_epoch
            .update(|epoch| *epoch = epoch.wrapping_add(1));
    }
}

/// The one search retarget, shared by Ctrl+K and the first non-empty
/// keystroke: when the stage is not already the Library listing the query
/// filters (another View, an opened list, the smart editor), the Library
/// view in Library browse mode takes the stage, the drill-down path resets
/// and no list stays open (the session and the nav signal move together).
/// The query is not cleared — the listener is usually typing it.
///
/// A visible Library listing (the flat list, a browse drill, the folder
/// tree) is left exactly as it is: the query filters what the listener can
/// see, and a retarget there would throw away the drill they are reading.
/// That early return stands ahead of the discard guards: landing nothing
/// changes nothing, so an open tag editor in Properties stays untouched and
/// never raises a false discard band.
///
/// A dirty smart-list draft is not thrown away: the retarget opens the
/// editor's discard band instead and reports that it did not land, so the
/// caller knows the editor still owns the stage.
///
/// Returns whether the Library listing owns the stage when the call
/// returns.
pub(crate) fn retarget(model: Stored<UiModel>, state: UiState) -> bool {
    if state.left_tab.get_untracked() == LeftTab::Library
        && !state.smart_editing.get_untracked()
        && state.nav.get_untracked().view_mode == ViewMode::Library
        && state.nav.get_untracked().open.is_none()
    {
        return true;
    }
    // Dirty drafts route through the existing discard guards: the switch
    // does not land until the listener answers the band.
    if crate::shell::tool_tabs::guard_dirty_drafts(state) {
        return false;
    }
    if state.smart_editing.get_untracked() {
        crate::screens::smart_playlists::editor::close(state);
    }
    let nav_signal = state.nav;
    let mut nav = nav_signal.get_untracked();
    if state.left_tab.get_untracked() == LeftTab::Library
        && nav.view_mode == ViewMode::Library
        && nav.open.is_none()
    {
        return true;
    }
    // The Library tab becomes active without touching the pane's folded
    // state: Ctrl+K and typing only land the filtered listing.
    nav = model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        crate::shell::sidebar::land_on_library(&mut library, true);
        m.open = None;
        nav.open = None;
        crate::model::mirror_view_fields(&library, &mut nav);
        nav
    });
    let memory = crate::model::LibraryMemory::of(&nav);
    nav_signal.set(nav);
    let previous = state.left_tab.get_untracked();
    let switched = previous != LeftTab::Library;
    if previous == LeftTab::Settings {
        crate::screens::settings::entered(state);
    }
    state.left_tab.set(LeftTab::Library);
    state.library_memory.set(memory);
    if switched {
        crate::shell::tool_tabs::persist_layout(model, state);
    }
    true
}

/// Escape's search layer: the query clears (the full list restores through
/// the same retarget a keystroke takes) and the field blurs. The visible
/// field text is the dispatcher's remount (the search epoch), not this
/// function: a native field the user edited does not reliably take a
/// controlled reset. The dispatcher calls this same path for every Escape;
/// the field's dead `on_key_down` hook is gone.
pub fn escape(model: Stored<UiModel>, search: ElementRef) {
    query_input(model, "");
    search.blur();
}

/// The empty state a listing shows, query-aware: the stage's own copy when
/// no needle stands, the filtered copy (the query in the hint) when one
/// does. The egui columns' empty copies ported; both branches are the
/// shared empty block, this helper choosing the words alone.
pub fn empty_state_for(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    query: impl Fn() -> String + Clone + 'static,
    plain: CopyPair,
    filtered: CopyPair,
) -> impl IntoElement {
    empty_state_choice(palette, Icon::Music, query, plain, filtered, || None)
}

/// [`empty_state_for`] with the surface's own glyph on the plain branch.
/// The filtered branch always wears the search mark: a needle that matched
/// nothing is a search result, not the surface's own emptiness.
pub fn empty_state_for_with_glyph(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    glyph: Icon,
    query: impl Fn() -> String + Clone + 'static,
    plain: CopyPair,
    filtered: CopyPair,
) -> impl IntoElement {
    empty_state_choice(palette, glyph, query, plain, filtered, || None)
}

/// [`empty_state_for`] with the plain branch's one action. The filtered
/// branch stays actionless: a query that matched nothing is not the
/// empty-library state, and adding a folder would not answer it.
pub fn empty_state_for_with_action(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    query: impl Fn() -> String + Clone + 'static,
    plain: CopyPair,
    filtered: CopyPair,
    action: impl Fn() -> AnyElement + 'static,
) -> impl IntoElement {
    empty_state_choice(palette, Icon::Music, query, plain, filtered, move || {
        Some(action())
    })
}

/// [`empty_state_for_with_glyph`] with the plain branch's action pair.
pub fn empty_state_for_with_action_glyph(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    glyph: Icon,
    query: impl Fn() -> String + Clone + 'static,
    plain: CopyPair,
    filtered: CopyPair,
    action: impl Fn() -> AnyElement + 'static,
) -> impl IntoElement {
    empty_state_choice(palette, glyph, query, plain, filtered, move || {
        Some(action())
    })
}

fn empty_state_choice(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    glyph: Icon,
    query: impl Fn() -> String + Clone + 'static,
    plain: CopyPair,
    filtered: CopyPair,
    action: impl Fn() -> Option<AnyElement> + 'static,
) -> impl IntoElement {
    let is_plain = {
        let query = query.clone();
        move || query().is_empty()
    };
    when(is_plain, move || {
        riff_gui_nsh_components::empty_state::state_with_optional_action(
            palette,
            glyph,
            tr(plain.0),
            move || tr(plain.1),
            action(),
        )
        .into_element()
    })
    .otherwise({
        let query = query.clone();
        move || {
            let query = query.clone();
            let filtered_title = filtered.0;
            let filtered_hint = filtered.1;
            riff_gui_nsh_components::empty_state::state_with_glyph(
                palette,
                Icon::Search,
                tr(filtered_title),
                move || {
                    tr_args(
                        LibraryKey::EmptyFilteredHint,
                        &[("hint", tr(filtered_hint)), ("query", query())],
                    )
                },
            )
            .into_element()
        }
    })
}
