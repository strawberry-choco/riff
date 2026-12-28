//! The inline tag editor: the eleven editable values the egui
//! `ui/app/tag_editor.rs` edits — title, artist, album, album artist,
//! genre, year, track number and the four `ReplayGain` facts — with the album
//! aggregate's `(different)` and `(none)` display. The selection decides the
//! scope: a track session saves that one track, an album session saves the
//! changed fields to every track in the album, both over `rt.tag_edits`.
//!
//! The draft lives in the bridge signals; the form mounts once per edit
//! session (a `when` on the editor slot), so typing never rebuilds the
//! fields. The pump drains the outcomes in submission order and pairs each
//! with the file its request named, so a failure reads as
//! `<path>: <reason>` even after the inspector closes.

use std::path::PathBuf;

use nsh_base::input;
use nsh_core::prelude::*;
use riff_backend::app::tag_edit_service::TagEditRequest;
use riff_backend::app::traits::{ReplayGainTags, TagEdit};
use riff_backend::domain::messages::{CommonKey, LibraryKey, ShellKey};
use riff_backend::domain::{Track, TrackId};

use crate::bridge::UiModel;
use crate::bridge::pump::TagBatch;
use crate::bridge::state::UiState;
use crate::i18n::{tr, tr_plural};
use crate::model::{TAG_FIELDS, TagDraft, TagEditTarget};
use riff_gui_nsh_components::button::{self, Density, Weight};
use riff_gui_nsh_theme::Palette;
use riff_gui_nsh_theme::icons::{Icon, icon};
use riff_gui_nsh_theme::motion::MotionWash;
use riff_gui_nsh_theme::tokens;
use riff_gui_nsh_theme::type_roles::TypeRole;

/// Open the editor on `target`: a track session selects the track, an album
/// session leaves the selection where it is. The editor slot is raised last,
/// because mounting the form reads the draft once: every signal the form
/// seeds its fields from must already be the session's.
pub fn begin(model: Stored<UiModel>, target: TagEditTarget) {
    let state = model.with(|m| m.signals());
    // Editing tags is an explicit request for the editor's surface, so it
    // opens the Properties pane when folded. Without this a menu's Edit Tags
    // would write a draft no visible panel could reach.
    crate::screens::inspector::open(model, state);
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
    state
        .tag_session
        .update(|session| *session = session.wrapping_add(1));
    let draft = match &target {
        TagEditTarget::Track(id) => {
            crate::components::track_row::select_track(model, id.clone());
            model.with(|m| {
                m.rt.session_views
                    .selected_track(id)
                    .map_or_else(TagDraft::default, |track| TagDraft::of_track(&track))
            })
        }
        TagEditTarget::Album { artist, title } => {
            model.with(|m| TagDraft::of_album(&m.rt.session_views.album_tracks(artist, title)))
        }
    };
    state.tag_baseline.set(draft.clone());
    state.tag_draft.set(draft);
    state.tag_status.set(None);
    state.tag_edit.set(Some(target));
}

/// Close the editor without saving. The in-flight batch is not cleared: the
/// pump owns it, and a save that settles after the panel closes must still
/// report.
pub fn cancel(model: Stored<UiModel>) {
    let state = model.with(|m| m.signals());
    state.tag_confirm_discard.set(false);
    state.tag_pending_target.set(None);
    state.tag_edit.set(None);
}

/// The form: the eleven fields, one Save scoped by the session's target,
/// Cancel, and the status line. Mounted once per edit session, so the save
/// button is labelled from the target it was opened with.
#[allow(clippy::too_many_lines)]
pub fn form(_model: Stored<UiModel>, state: UiState) -> impl IntoElement {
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
            tr(draft.placeholder(index)),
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
                    tr(draft.placeholder(index)),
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
            text(tr(LibraryKey::TagEditTitle))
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
    let cancel_button = button::text(
        palette,
        "tag-cancel",
        tr(LibraryKey::CancelTagEdit),
        tr(ShellKey::SidebarCancel),
        Weight::Secondary,
        Density::Compact,
        move || cancel(model),
    );
    let save_button = dynamic(move || {
        let (save_label, save_a11y, save_id) = match state.tag_edit.get() {
            Some(TagEditTarget::Album { .. }) => (
                LibraryKey::SaveAlbum,
                LibraryKey::SaveAlbumAria,
                "tag-save-album",
            ),
            _ => (
                LibraryKey::SaveTrack,
                LibraryKey::SaveTrackAria,
                "tag-save-track",
            ),
        };
        button::text(
            palette,
            save_id,
            tr(save_a11y),
            tr(save_label),
            Weight::Primary,
            Density::Compact,
            move || save(model, state),
        )
    });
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
                .text_color(move || palette.get().ink_2)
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
            text(tr(LibraryKey::DiscardChangesQuestion))
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .child(button::text(
                    palette,
                    "tag-discard",
                    tr(LibraryKey::DiscardChangesAria),
                    tr(LibraryKey::DiscardChanges),
                    Weight::Secondary,
                    Density::Compact,
                    move || {
                        let pending = state.tag_pending_target.get_untracked();
                        cancel(model);
                        if let Some(target) = pending {
                            begin(model, target);
                        }
                    },
                ))
                .child(button::text(
                    palette,
                    "tag-keep-editing",
                    tr(LibraryKey::KeepEditing),
                    tr(LibraryKey::KeepEditing),
                    Weight::Secondary,
                    Density::Compact,
                    move || {
                        state.tag_confirm_discard.set(false);
                        state.tag_pending_target.set(None);
                    },
                )),
        )
        .into_element()
}

/// One labelled field. The signal holds the typed value, so a disclosure
/// toggle rebuilds only the fields it owns.
fn field(
    state: UiState,
    palette: Signal<Palette>,
    index: usize,
    value: String,
    placeholder: String,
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
        .label(tr(TAG_FIELDS[index]))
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
    let input = riff_gui_nsh_theme::ring::tab_ring(input, palette);
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .child(
            text(tr(TAG_FIELDS[index]))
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
                tr(LibraryKey::HideMeasurements)
            } else {
                tr(LibraryKey::ShowMeasurements)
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
            text(tr(LibraryKey::Measurements))
                .role_label()
                .text_color(move || palette.get().ink_3),
        );
    riff_gui_nsh_theme::ring::tab_ring(button, palette)
}

/// Save the session's target: the dirty fields against the aggregate
/// baseline go to every track the target names.
fn save(model: Stored<UiModel>, state: UiState) {
    let Some(target) = state.tag_edit.get() else {
        return;
    };
    let draft = state.tag_draft.get();
    let tracks: Vec<Track> = model.with(|m| match &target {
        TagEditTarget::Track(id) => m.rt.session_views.selected_track(id).into_iter().collect(),
        TagEditTarget::Album { artist, title } => {
            m.rt.session_views
                .album_tracks(artist, title)
                .iter()
                .cloned()
                .collect()
        }
    });
    if tracks.is_empty() {
        let message = match &target {
            TagEditTarget::Track(_) => tr(CommonKey::TrackNoLongerInLibrary),
            TagEditTarget::Album { .. } => tr(LibraryKey::AlbumNoLongerInLibrary),
        };
        state.tag_status.set(Some(message));
        return;
    }
    let baseline = TagDraft::of_album(&tracks);
    let (edit, replaygain) = draft.changed_from(&baseline);
    if edit.is_empty() && replaygain.is_empty() {
        let message = if draft == baseline {
            tr(LibraryKey::NoChanges)
        } else {
            tr(LibraryKey::EnterValueToSave)
        };
        state.tag_status.set(Some(message));
        return;
    }
    let requests: Vec<(TrackId, PathBuf, TagEdit, ReplayGainTags)> = tracks
        .into_iter()
        .map(|track| (track.id, track.file_path, edit.clone(), replaygain))
        .collect();
    submit(model, state, target, requests);
}

fn submit(
    model: Stored<UiModel>,
    state: UiState,
    target: TagEditTarget,
    requests: Vec<(TrackId, PathBuf, TagEdit, ReplayGainTags)>,
) {
    let pending: Vec<PathBuf> = requests
        .iter()
        .map(|(_, path, _, _)| path.clone())
        .collect();
    let count = requests.len();
    model.with(|m| {
        // Seed the batch in the same borrow that submits: the pump drains it
        // on its next tick, whether or not the editor is still mounted.
        m.pump.tag = TagBatch {
            pending,
            saved: 0,
            failures: Vec::new(),
            session: state.tag_session.get_untracked(),
            target: Some(target),
            total: count,
            reported: 0,
        };
        for (id, path, edit, replaygain) in requests {
            m.rt.tag_edits.submit(TagEditRequest {
                track_id: id,
                path,
                edit,
                replaygain,
            });
        }
    });
    state.tag_status.set(Some(tr_plural(
        CommonKey::TagsSavingCount,
        count as u64,
        &[],
    )));
}
