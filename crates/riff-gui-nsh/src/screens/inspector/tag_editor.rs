//! The inline tag editor: the eleven editable values the egui
//! `ui/app/tag_editor.rs` edits — title, artist, album, album artist,
//! genre, year, track number and the four `ReplayGain` facts — with the album
//! aggregate's `(different)` and `(none)` display. The selection decides the
//! scope: a track session saves that one track, an album session saves the
//! changed fields to every track in the album, both over `rt.tag_edits`.
//!
//! The draft lives in the bridge signals; the form mounts once per edit
//! session (a `when` on the editor slot), so typing never rebuilds the
//! fields. Outcomes are polled on an interval and paired with the file each
//! request named, so a failure reads as `<path>: <reason>`.

use std::path::PathBuf;

use nsh_base::input;
use nsh_core::prelude::*;
use riff_backend::app::tag_edit_service::{TagEditOutcome, TagEditRequest};
use riff_backend::app::traits::{ReplayGainTags, TagEdit};
use riff_backend::domain::{Track, TrackId};

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::model::{TAG_FIELDS, TagDraft, TagEditTarget, reads};
use crate::theme::icons::{Icon, icon};
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

/// How often the mounted editor asks the tag-edit service for outcomes.
const POLL: std::time::Duration = std::time::Duration::from_millis(150);

/// Open the editor on `target`: a track session selects the track, an album
/// session leaves the selection where it is. The editor slot is raised last,
/// because mounting the form reads the draft once: every signal the form
/// seeds its fields from must already be the session's.
pub fn begin(model: Stored<UiModel>, target: TagEditTarget) {
    let state = model.with(|m| m.signals());
    if state.tag_edit.get().as_ref() == Some(&target) {
        // The open session owns the draft and the mounted inputs. Raising the
        // slot again does not remount them, so resetting the draft here would
        // leave the fields showing values the save no longer holds.
        return;
    }
    let draft = match &target {
        TagEditTarget::Track(id) => {
            crate::components::track_row::select_track(model, id.clone());
            model.with(|m| {
                reads::selected_track(&mut m.rt.session_views, id)
                    .map_or_else(TagDraft::default, |track| TagDraft::of_track(&track))
            })
        }
        TagEditTarget::Album { artist, title } => model.with(|m| {
            TagDraft::of_album(&reads::album_tracks(&mut m.rt.session_views, artist, title))
        }),
    };
    state.tag_draft.set(draft);
    state.tag_status.set(None);
    state.tag_pending.set(Vec::new());
    state.tag_saved.set(0);
    state.tag_failures.set(Vec::new());
    state.tag_saving.set(false);
    state.tag_edit.set(Some(target));
}

/// Close the editor without saving.
pub fn cancel(model: Stored<UiModel>) {
    model.with(|m| m.state.tag_edit).set(None);
}

/// The mounted editor's poller: pairs each finished outcome with the file
/// its request named and settles the status when none are left. Installed
/// once by the inspector's mount; idle ticks cost one signal read.
pub fn install(model: Stored<UiModel>, state: UiState) {
    set_interval(POLL, move || {
        if !state.tag_saving.get() {
            return;
        }
        let mut pending = state.tag_pending.get();
        let mut saved = state.tag_saved.get();
        let mut failures = state.tag_failures.get();
        let mut moved = false;
        while let Some(outcome) = model.with(|m| m.rt.tag_edits.poll()) {
            let path = if pending.is_empty() {
                None
            } else {
                Some(pending.remove(0))
            };
            match outcome {
                TagEditOutcome::Saved => saved += 1,
                TagEditOutcome::Failed { reason } => {
                    failures.push(format!("{}: {reason}", path_label(path.as_ref())));
                }
            }
            moved = true;
        }
        if !moved {
            return;
        }
        state.tag_pending.set(pending.clone());
        state.tag_saved.set(saved);
        state.tag_failures.set(failures.clone());
        if pending.is_empty() {
            state.tag_saving.set(false);
            state.tag_status.set(Some(status_line(saved, &failures)));
            if failures.is_empty() {
                state.tag_edit.set(None);
            }
        }
    });
}

fn path_label(path: Option<&PathBuf>) -> String {
    path.map_or_else(
        || "Unknown file".to_owned(),
        |path| path.display().to_string(),
    )
}

fn status_line(saved: usize, failures: &[String]) -> String {
    if failures.is_empty() {
        return match saved {
            1 => "Saved".to_owned(),
            n => format!("Saved {n} tracks"),
        };
    }
    format!(
        "Saved {saved}, {} failed: {}",
        failures.len(),
        failures.join("; ")
    )
}

/// The form: the eleven fields, one Save scoped by the session's target,
/// Cancel, and the status line. Mounted once per edit session, so the save
/// button is labelled from the target it was opened with.
#[allow(clippy::too_many_lines)]
pub fn form(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let draft = state.tag_draft.get();
    let (save_label, save_a11y, save_id) = match state.tag_edit.get() {
        Some(TagEditTarget::Album { .. }) => (
            "Save album",
            "Save tags for the whole album",
            "tag-save-album",
        ),
        _ => ("Save track", "Save tags for this track", "tag-save-track"),
    };
    // The first field takes the keyboard focus with the session, so a
    // listener starts typing at the top of the form. The ref attaches with
    // the commit that mounts the form, so the focus waits one answer, the
    // popup lifecycle's own timing.
    let first = element_ref();
    let focused = stored(false);
    let focus_first = first;
    let mut fields = view().flex_col().gap(px(tokens::SPACE_SM));
    for (index, label) in TAG_FIELDS.iter().enumerate() {
        let value = signal(draft.field(index).to_owned());
        let write = value;
        let draft_signal = state.tag_draft;
        let placeholder = draft.placeholder(index);
        let input = input()
            .value(value)
            .on_change(move |text: &str| {
                write.set(text.to_owned());
                draft_signal.update(|draft| draft.set_field(index, text.to_owned()));
            })
            .placeholder(placeholder)
            .test_id(&format!("tag-field-{index}"))
            .label(*label)
            .role_body()
            .p(px(tokens::SPACE_SM))
            .rounded(px(tokens::RADIUS_SM))
            .bg(move || palette.get().surface_2)
            .text_color(move || palette.get().ink);
        let input = if index == 0 {
            input
                .element_ref(&first)
                .on_layout(move |_: &Bounds<Points>| {
                    if !focused.replace(true) {
                        focus_first.focus();
                    }
                })
        } else {
            input
        }
        .focus_visible(move |s| {
            s.border(px(tokens::BORDER_HAIRLINE))
                .border_color(move || palette.get().focus_ring)
        });
        fields = fields.child(
            view()
                .flex_col()
                .gap(px(tokens::SPACE_XS))
                .child(
                    text(*label)
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .child(input),
        );
    }
    view()
        .flex_col()
        .gap(px(tokens::SPACE_LG))
        .test_id("tag-editor")
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .child(
                    text("EDIT TAGS")
                        .flex_1()
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .child(
                    view()
                        .on_press(move || cancel(model))
                        .test_id("tag-cancel")
                        .label("Cancel tag edit")
                        .p(px(tokens::SPACE_SM))
                        .rounded(px(tokens::RADIUS_FULL))
                        .hover_wash()
                        .hover(|s| s.bg(move || palette.get().row_hover))
                        .focus_visible(move |s| {
                            s.border(px(tokens::BORDER_HAIRLINE))
                                .border_color(move || palette.get().focus_ring)
                        })
                        .child(icon(Icon::Close, tokens::ICON_INLINE, move || {
                            palette.get().ink_2
                        })),
                ),
        )
        .child(fields)
        .child(
            view()
                .on_press(move || save(model, state))
                .test_id(save_id)
                .label(save_a11y)
                .px(px(tokens::SPACE_MD))
                .py(px(tokens::SPACE_XS))
                .rounded(px(tokens::RADIUS_SM))
                .bg(move || palette.get().brand_primary)
                .focus_visible(move |s| {
                    s.border(px(tokens::BORDER_HAIRLINE))
                        .border_color(move || palette.get().focus_ring)
                })
                .child(
                    text(save_label)
                        .role_label()
                        .text_color(move || palette.get().on_brand),
                ),
        )
        .child(dynamic(move || {
            let Some(status) = state.tag_status.get() else {
                return view().into_element();
            };
            text(move || status.clone())
                .role_label()
                .text_color(move || palette.get().ink_2)
                .test_id("tag-status")
                .into_element()
        }))
}

/// Save the session's target: the dirty fields against the aggregate
/// baseline go to every track the target names.
fn save(model: Stored<UiModel>, state: UiState) {
    let Some(target) = state.tag_edit.get() else {
        return;
    };
    let draft = state.tag_draft.get();
    let tracks: Vec<Track> = model.with(|m| match &target {
        TagEditTarget::Track(id) => reads::selected_track(&mut m.rt.session_views, id)
            .into_iter()
            .collect(),
        TagEditTarget::Album { artist, title } => {
            reads::album_tracks(&mut m.rt.session_views, artist, title)
                .iter()
                .cloned()
                .collect()
        }
    });
    if tracks.is_empty() {
        let message = match &target {
            TagEditTarget::Track(_) => "Track is no longer in the library",
            TagEditTarget::Album { .. } => "Album is no longer in the library",
        };
        state.tag_status.set(Some(message.to_owned()));
        return;
    }
    let baseline = TagDraft::of_album(&tracks);
    let (edit, replaygain) = draft.changed_from(&baseline);
    if edit.is_empty() && replaygain.is_empty() {
        let message = if draft == baseline {
            "No changes"
        } else {
            "Enter a value to save"
        };
        state.tag_status.set(Some(message.to_owned()));
        return;
    }
    let requests: Vec<(TrackId, PathBuf, TagEdit, ReplayGainTags)> = tracks
        .into_iter()
        .map(|track| (track.id, track.file_path, edit.clone(), replaygain))
        .collect();
    submit(model, state, requests);
}

fn submit(
    model: Stored<UiModel>,
    state: UiState,
    requests: Vec<(TrackId, PathBuf, TagEdit, ReplayGainTags)>,
) {
    let pending: Vec<PathBuf> = requests
        .iter()
        .map(|(_, path, _, _)| path.clone())
        .collect();
    let count = requests.len();
    model.with(|m| {
        for (id, path, edit, replaygain) in requests {
            m.rt.tag_edits.submit(TagEditRequest {
                track_id: id,
                path,
                edit,
                replaygain,
            });
        }
    });
    state.tag_pending.set(pending);
    state.tag_saved.set(0);
    state.tag_failures.set(Vec::new());
    state.tag_saving.set(true);
    state.tag_status.set(Some(format!("Saving {count}...")));
}
