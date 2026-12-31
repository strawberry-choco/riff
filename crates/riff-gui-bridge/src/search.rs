//! The Library search's signal-level write: the session query and its render
//! mirror.
//!
//! They live in the bridge because they are functions over the signal bundle
//! the pump owns: the shell reaches for the clear on every navigation that
//! leaves the filtered listing, and the search field's own handler reaches
//! for the write. The retarget that follows a non-empty needle stays in the
//! View surface — it asks the shell's discard guard and names the surfaces.

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;

use crate::UiModel;
use crate::state::UiState;

/// Write the query onto the session and its render mirror. The caller owns
/// the retarget that follows a non-empty needle.
pub fn set_query(model: Stored<UiModel>, state: UiState, text: &str) {
    let search = state.search;
    model.with(|m| {
        text.clone_into(&mut m.rt.library.lock_or_recover().search_query);
    });
    search.set(text.to_owned());
}

/// Clear the search from a navigation that leaves the filtered listing: the
/// session query through [`set_query`], and — only when the render mirror
/// actually held a needle — the epoch bump that remounts the visible field
/// empty. An empty mirror bumps nothing, so a plain row press does not
/// remount the titlebar for no reason.
pub fn clear(model: Stored<UiModel>, state: UiState) {
    let was_searching = !state.search.get_untracked().is_empty();
    set_query(model, state, "");
    if was_searching {
        state
            .search_epoch
            .update(|epoch| *epoch = epoch.wrapping_add(1));
    }
}
