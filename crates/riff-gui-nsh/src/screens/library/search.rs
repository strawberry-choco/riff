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

use crate::bridge::UiModel;

/// One keystroke in the field: the session write and the signal mirror,
/// outside the borrow. The pump's next tick retargets the listing (the
/// window re-stamps, drops its rows and bumps the revision) — the
/// `set_sort` seam, now answering for the search needle too.
pub fn query_input(model: Stored<UiModel>, text: &str) {
    let search = model.with(|m| m.state.search);
    model.with(|m| {
        text.clone_into(&mut m.rt.library.lock_or_recover().search_query);
    });
    search.set(text.to_owned());
}

/// Escape while the field is focused: the query clears (the full list
/// restores through the same retarget a keystroke takes) and the field
/// blurs. The field's own visible text stays until typed over — a
/// controlled value reset does not rewrite a native control the user
/// edited (the framework last pushed the empty initial, the native edit
/// happened outside its diff), the windowed drive's one open gap,
/// recorded in the trail.
pub fn escape(model: Stored<UiModel>, search: ElementRef) {
    query_input(model, "");
    search.blur();
}

/// The empty state a listing shows, query-aware: the stage's own copy when
/// no needle stands, the filtered copy (the query in the hint) when one
/// does. The egui columns' empty copies ported; both branches are the
/// shared empty block, this helper choosing the words alone.
pub fn empty_state_for(
    palette: Signal<crate::theme::Palette>,
    query: impl Fn() -> String + Clone + 'static,
    plain: (&'static str, &'static str),
    filtered: (&'static str, &'static str),
) -> impl IntoElement {
    empty_state_choice(palette, query, plain, filtered, || None)
}

/// [`empty_state_for`] with the plain branch's one action. The filtered
/// branch stays actionless: a query that matched nothing is not the
/// empty-library state, and adding a folder would not answer it.
pub fn empty_state_for_with_action(
    palette: Signal<crate::theme::Palette>,
    query: impl Fn() -> String + Clone + 'static,
    plain: (&'static str, &'static str),
    filtered: (&'static str, &'static str),
    action: impl Fn() -> AnyElement + 'static,
) -> impl IntoElement {
    empty_state_choice(palette, query, plain, filtered, move || Some(action()))
}

fn empty_state_choice(
    palette: Signal<crate::theme::Palette>,
    query: impl Fn() -> String + Clone + 'static,
    plain: (&'static str, &'static str),
    filtered: (&'static str, &'static str),
    action: impl Fn() -> Option<AnyElement> + 'static,
) -> impl IntoElement {
    let is_plain = {
        let query = query.clone();
        move || query().is_empty()
    };
    when(is_plain, move || {
        crate::components::empty_state::state_with_optional_action(
            palette,
            plain.0,
            move || plain.1.to_owned(),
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
            crate::components::empty_state::state(palette, filtered_title, move || {
                format!("{} '{}'.", filtered_hint, query())
            })
            .into_element()
        }
    })
}
