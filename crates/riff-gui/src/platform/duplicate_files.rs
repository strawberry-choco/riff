//! Duplicate resolution's platform half: reveal one Track's file in the
//! system file manager, and move the selected copies to the platform Trash.
//! The store is updated only for the Tracks the platform actually trashed, so
//! a refused volume or missing file leaves the Library entry standing.

use nsh_core::prelude::*;
use riff_backend::app::events::NoticeSeverity;
use riff_backend::domain::TrackId;
use std::path::PathBuf;
use std::sync::Arc;

use riff_backend::domain::messages::MenusKey;
use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_model::i18n::{tr, tr_args, tr_plural};

/// Show one Track's file selected in the system file manager. A failure is
/// a warning toast; there is no other visible outcome to report.
pub fn reveal(state: UiState, path: PathBuf) {
    spawn(async move {
        if let Err(detail) = reveal_path(path).await {
            riff_gui_bridge::toasts::push(
                state,
                NoticeSeverity::Warning,
                tr(MenusKey::ToastRevealFailedTitle),
                tr_args(MenusKey::ToastRevealFailedBody, &[("detail", detail)]),
            );
        }
    });
}

/// Move `items` to the platform Trash, then remove exactly the succeeded
/// Tracks from the Library. The successful count and the per-file failures
/// are reported in separate toasts; a store failure after a successful Trash
/// says so rather than pretending the Library changed. After completion the
/// selection is exactly the ids the platform refused, so a partial failure
/// leaves the untrashed copies selected and a full success leaves nothing
/// selected.
pub fn trash_tracks(model: Stored<UiModel>, state: UiState, items: Vec<(TrackId, PathBuf)>) {
    if items.is_empty() {
        return;
    }
    // The confirmation band unmounts as soon as it arms the move, so the
    // task must outlive the button that started it.
    Owner::detached().run(|| {
        spawn(async move {
            let mut trashed: Vec<TrackId> = Vec::with_capacity(items.len());
            let mut failed_ids: Vec<TrackId> = Vec::new();
            let mut failures: Vec<String> = Vec::new();
            for (id, path) in items {
                match move_to_trash(path.clone()).await {
                    Ok(_) => trashed.push(id),
                    Err(detail) => {
                        failed_ids.push(id);
                        failures.push(format!("{}: {detail}", path.display()));
                    }
                }
            }
            if !trashed.is_empty() {
                let removed = model.with(|m| m.rt.library_mutations.remove_tracks(&trashed));
                match removed {
                    Ok(_) => riff_gui_bridge::toasts::push(
                        state,
                        NoticeSeverity::Success,
                        tr(MenusKey::ToastTrashTitle),
                        tr_plural(MenusKey::ToastTrashBody, trashed.len() as u64, &[]),
                    ),
                    Err(error) => riff_gui_bridge::toasts::push(
                        state,
                        NoticeSeverity::Error,
                        tr(MenusKey::ToastTrashFailedTitle),
                        tr_args(
                            MenusKey::ToastTrashFailedBody,
                            &[("detail", error.to_string())],
                        ),
                    ),
                }
            }
            state
                .duplicate_checked
                .set(Arc::<[TrackId]>::from(failed_ids));
            if !trashed.is_empty() {
                crate::screens::duplicate_tracks::refresh_projection(model, state);
            }
            if !failures.is_empty() {
                riff_gui_bridge::toasts::push(
                    state,
                    NoticeSeverity::Warning,
                    tr(MenusKey::ToastTrashFailedTitle),
                    tr_args(
                        MenusKey::ToastTrashFailedBody,
                        &[("detail", failures.join("; "))],
                    ),
                );
            }
        });
    });
}
