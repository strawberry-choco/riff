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
use crate::model::{TAG_FIELDS, TagDraft, TagEditTarget, display_path, reads};
use crate::theme::Palette;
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
    // Editing tags is an explicit request for the editor's surface, so it
    // reopens the inspector even at the narrow width where a row press stays
    // closed. Without this a menu's Edit Tags would write a draft no visible
    // panel could reach.
    state.inspector_open.set(true);
    let open = state.tag_edit.get();
    if open.as_ref() == Some(&target) {
        // The open session owns the draft and the mounted inputs. Raising the
        // slot again does not remount them, so resetting the draft here would
        // leave the fields showing values the save no longer holds.
        return;
    }
    if open.is_some() {
        // A different target replaces the draft, and the form rebuild reads
        // that draft once. A dirty draft would vanish in the swap, so the ask
        // holds the target until Discard answers.
        let draft = state.tag_draft.get_untracked();
        let baseline = state.tag_baseline.get_untracked();
        if draft_is_dirty(&draft, &baseline) {
            state.tag_pending_target.set(Some(target));
            state.tag_confirm_discard.set(true);
            return;
        }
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
    state.tag_baseline.set(draft.clone());
    state.tag_draft.set(draft);
    state.tag_status.set(None);
    state.tag_pending.set(Vec::new());
    state.tag_saved.set(0);
    state.tag_failures.set(Vec::new());
    state.tag_saving.set(false);
    state.tag_measurements.set(false);
    state.tag_confirm_discard.set(false);
    state.tag_pending_target.set(None);
    state.tag_edit.set(Some(target));
}

/// Close the editor without saving.
pub fn cancel(model: Stored<UiModel>) {
    let state = model.with(|m| m.signals());
    state.tag_confirm_discard.set(false);
    state.tag_pending_target.set(None);
    state.tag_edit.set(None);
}

/// The mounted editor's poller: pairs each finished outcome with the file
/// its request named and settles the status when none are left. A settled
/// save leaves the form mounted with its status line, so the outcome the
/// user just asked for stays on screen; Cancel or a selection move closes
/// it. Installed once by the inspector's mount; idle ticks cost one signal
/// read.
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
                // The draft's values now sit in the files, so they are the
                // session's baseline: a later selection move has nothing to
                // ask about, and an ask already on screen is moot.
                state.tag_baseline.set(state.tag_draft.get_untracked());
                state.tag_confirm_discard.set(false);
                state.tag_pending_target.set(None);
            }
        }
    });
}

fn path_label(path: Option<&PathBuf>) -> String {
    path.map_or_else(|| "Unknown file".to_owned(), |path| display_path(path))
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

/// The scrolling half of the form: the heading and the fields a collector
/// edits daily. The four `ReplayGain` fields sit behind their disclosure, so
/// an edit session opens on the six tag values plus the track number.
pub fn fields(_model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let draft = state.tag_draft.get();
    // The first field takes the keyboard focus with the session, so a
    // listener starts typing at the top of the form. The ref attaches with
    // the commit that mounts the form, so the focus waits one answer, the
    // popup lifecycle's own timing.
    let first = element_ref();
    let focused = stored(false);
    let mut list = view().flex_col().gap(px(tokens::SPACE_SM));
    for index in 0..=6 {
        let focus = (index == 0).then_some((first, focused));
        list = list.child(field(
            state,
            palette,
            index,
            draft.field(index).to_owned(),
            draft.placeholder(index),
            focus,
        ));
    }
    list = list.child(measurements_toggle(state, palette)).child(when(
        move || state.tag_measurements.get(),
        move || {
            let draft = state.tag_draft.get_untracked();
            let mut measurements = view().flex_col().gap(px(tokens::SPACE_SM));
            for index in 7..TAG_FIELDS.len() {
                measurements = measurements.child(field(
                    state,
                    palette,
                    index,
                    draft.field(index).to_owned(),
                    draft.placeholder(index),
                    None,
                ));
            }
            measurements.into_element()
        },
    ));
    view()
        .flex_col()
        .gap(px(tokens::SPACE_LG))
        .test_id("tag-editor")
        .child(
            text("EDIT TAGS")
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .child(list)
}

/// The pinned half: Cancel, one Save scoped by the session's target, and the
/// status line. Outside the scrolling body, so the action that commits an
/// edit never depends on how far the fields scroll.
pub fn footer(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let (save_label, save_a11y, save_id) = match state.tag_edit.get() {
        Some(TagEditTarget::Album { .. }) => (
            "Save album",
            "Save tags for the whole album",
            "tag-save-album",
        ),
        _ => ("Save track", "Save tags for this track", "tag-save-track"),
    };
    let cancel_button = crate::shell::tab_ring(
        view()
            .on_press(move || cancel(model))
            .test_id("tag-cancel")
            .label("Cancel tag edit")
            .flex_row()
            .items_center()
            .justify_center()
            .px(px(tokens::SPACE_MD))
            .py(px(tokens::SPACE_XS))
            .rounded(px(tokens::RADIUS_SM))
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover))
            .child(
                text("Cancel")
                    .role_label()
                    .text_color(move || palette.get().ink_2),
            ),
        palette,
    );
    let save_button = crate::shell::tab_ring(
        view()
            .on_press(move || save(model, state))
            .test_id(save_id)
            .label(save_a11y)
            .px(px(tokens::SPACE_MD))
            .py(px(tokens::SPACE_XS))
            .rounded(px(tokens::RADIUS_SM))
            .bg(move || palette.get().brand_primary)
            .child(
                text(save_label)
                    .role_label()
                    .text_color(move || palette.get().on_brand),
            ),
        palette,
    );
    view()
        .flex_col()
        .gap(px(tokens::SPACE_SM))
        .p(px(tokens::SPACE_LG))
        .border_t(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .child(dynamic(move || discard_band(model, state)))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .child(cancel_button)
                .child(save_button),
        )
        .child(dynamic(move || {
            let Some(status) = state.tag_status.get() else {
                return view().into_element();
            };
            text(move || status.clone())
                .role_label()
                .text_color(move || {
                    if state.tag_failures.get().is_empty() {
                        palette.get().ink_2
                    } else {
                        palette.get().error
                    }
                })
                .test_id("tag-status")
                .into_element()
        }))
}

/// Whether the draft holds an edit a selection move or a target swap would
/// throw away: any of the eleven field strings differs from the session's
/// baseline. The `different` marks are excluded on purpose — `set_field`
/// clears one on every change, so comparing the whole `TagDraft` would treat
/// a field the user merely touched back to its value as an edit.
pub(crate) fn draft_is_dirty(draft: &TagDraft, baseline: &TagDraft) -> bool {
    (0..TAG_FIELDS.len()).any(|index| draft.field(index) != baseline.field(index))
}

/// The unsaved guard: a selection move with a dirty draft asks before the
/// close that would throw the typed corrections away. Neither control writes
/// a file; Discard is the same close Cancel takes, Keep editing leaves the
/// draft and the mounted fields exactly as they are.
fn discard_band(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    if !state.tag_confirm_discard.get() {
        return view().into_element();
    }
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .test_id("tag-discard-band")
        .child(
            text("Discard unsaved tag changes?")
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .child(band_button(
                    palette,
                    "tag-discard",
                    "Discard unsaved tag changes",
                    "Discard changes",
                    move || {
                        let pending = state.tag_pending_target.get_untracked();
                        cancel(model);
                        if let Some(target) = pending {
                            begin(model, target);
                        }
                    },
                ))
                .child(band_button(
                    palette,
                    "tag-keep-editing",
                    "Keep editing",
                    "Keep editing",
                    move || {
                        state.tag_confirm_discard.set(false);
                        state.tag_pending_target.set(None);
                    },
                )),
        )
        .into_element()
}

/// One of the ask's two controls, the footer's small button shape without a
/// fill: no choice here is the primary action of the session.
fn band_button(
    palette: Signal<Palette>,
    test_id: &'static str,
    label: &'static str,
    text_label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    crate::shell::tab_ring(
        view()
            .on_press(on_press)
            .test_id(test_id)
            .label(label)
            .flex_row()
            .items_center()
            .justify_center()
            .px(px(tokens::SPACE_MD))
            .py(px(tokens::SPACE_XS))
            .rounded(px(tokens::RADIUS_SM))
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover))
            .child(
                text(text_label)
                    .role_label()
                    .text_color(move || palette.get().ink_2),
            ),
        palette,
    )
}

/// One labelled field. The signal holds the typed value, so a disclosure
/// toggle rebuilds only the fields it owns.
fn field(
    state: UiState,
    palette: Signal<Palette>,
    index: usize,
    value: String,
    placeholder: &'static str,
    focus: Option<(ElementRef, Stored<bool>)>,
) -> impl IntoElement {
    let value = signal(value);
    let write = value;
    let draft_signal = state.tag_draft;
    let input = input()
        .value(value)
        .on_change(move |text: &str| {
            write.set(text.to_owned());
            draft_signal.update(|draft| draft.set_field(index, text.to_owned()));
        })
        .placeholder(placeholder)
        .test_id(&format!("tag-field-{index}"))
        .label(TAG_FIELDS[index])
        .role_body()
        .p(px(tokens::SPACE_SM))
        .rounded(px(tokens::RADIUS_SM))
        .bg(move || palette.get().surface_2)
        .text_color(move || palette.get().ink);
    let input = if let Some((element, focused)) = focus {
        input
            .element_ref(&element)
            .on_layout(move |_: &Bounds<Points>| {
                if !focused.replace(true) {
                    element.focus();
                }
            })
    } else {
        input
    };
    let input = crate::shell::tab_ring(input, palette);
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .child(
            text(TAG_FIELDS[index])
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .child(input)
}

/// The measurement fields' disclosure: one row between the daily tags and the
/// `ReplayGain` values, closed on every new session.
fn measurements_toggle(state: UiState, palette: Signal<Palette>) -> impl IntoElement {
    let expanded = move || state.tag_measurements.get();
    let button = view()
        .on_press(move || state.tag_measurements.update(|open| *open = !*open))
        .test_id("tag-measurements-toggle")
        .label(move || {
            if expanded() {
                "Hide measurements"
            } else {
                "Show measurements"
            }
        })
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .px(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().row_hover))
        .child(dynamic(move || {
            let glyph = if expanded() {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            icon(glyph, tokens::ICON_INLINE, move || palette.get().ink_3).into_element()
        }))
        .child(
            text("Measurements")
                .role_label()
                .text_color(move || palette.get().ink_3),
        );
    crate::shell::tab_ring(button, palette)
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
