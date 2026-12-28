//! The app-side half of the sort header: the order write, the A–Z toggle write
//! and the builder that turns the app's state into the components crate's
//! props.
//!
//! The header itself lives in `riff_gui_nsh_components::sort_header` and
//! reads no app state; everything here that needs the bridge, the shell or the
//! menu stays on this side of the edge.

use std::sync::Arc;

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::TrackSort;
use riff_gui_nsh_components::sort_header::{EntitySortProps, SortHeaderActions, SortHeaderProps};
use riff_gui_nsh_components::track_row::RowMode;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::model::StageKind;

/// The app's track listing header: the components crate's header with the
/// app's state resolved into its props. `mode` is the column set the
/// listing's rows show.
pub fn track_header(model: Stored<UiModel>, state: UiState, mode: RowMode) -> impl IntoElement {
    riff_gui_nsh_components::sort_header::track_header(
        SortHeaderProps {
            palette: state.palette,
            sort: state.track_sort,
            mode,
        },
        SortHeaderActions {
            on_sort: Arc::new(move |sort: TrackSort| set_sort(model, sort)),
        },
    )
}

/// The app's entity column bar: the components crate's A–Z toggle with the
/// app's state resolved into its props. `kind` is the stage the column is
/// drawn in; `total` answers the column's row count.
pub fn entity_sort_bar(
    model: Stored<UiModel>,
    state: UiState,
    kind: StageKind,
    total: impl Fn() -> usize + Clone + 'static,
) -> impl IntoElement {
    let root = kind.is_root_listing();
    riff_gui_nsh_components::sort_header::entity_sort_bar(
        EntitySortProps {
            palette: state.palette,
            desc: state.entity_desc,
            root,
        },
        total,
        Arc::new(move || toggle_entity_sort(model, root)),
    )
}

/// Write the order into the Library session. The pump's next tick compares
/// it to the value it last served, retargets the listing (the window
/// re-stamps, so the scroll memory's fingerprint moves with it) and mirrors
/// it to the signal the control reads. Mutates no store, so it needs no
/// revision bump of its own.
pub(crate) fn set_sort(model: Stored<UiModel>, sort: TrackSort) {
    model.with(|m| {
        m.rt.library.lock_or_recover().track_sort = sort;
    });
}

/// Flip one entity group's A–Z direction in the Library session: the section
/// roots' or the drill columns'.
fn toggle_entity_sort(model: Stored<UiModel>, root: bool) {
    model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        if root {
            library.browser_sort_desc = !library.browser_sort_desc;
        } else {
            library.drill_sort_desc = !library.drill_sort_desc;
        }
    });
}
