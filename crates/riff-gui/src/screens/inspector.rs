//! Properties: the 300 px shell-level readout pane and the right tool rail
//! (Properties and Fidelity) that toggles it. Both tabs share the pane and
//! its folded state; the pane starts folded, sits in flow beside the stage
//! on every screen, and is opened by its rail tabs or Ctrl+I. Selection
//! updates an open pane in place and never opens or closes it. The Fidelity
//! tab dispatches to [`crate::screens::fidelity`]'s pane.
//!
//! The readout follows the selection the way the egui crate's
//! `resolve_inspector` did, which is the contract `ui/selection.rs` and
//! `ui/app/selection_pane.rs` set. The selected track wins when a track row
//! was pressed in any listing. Otherwise the deepest entity of the browser's
//! drill-down path (`album > artist > genre`) is read out, each kind with its
//! cover, title, secondary line, tag section and detail rows.
//!
//! Supported stages show the readout or inline tag editor; unsupported
//! stages (Settings, Now Playing and the Smart Playlist editor) and a
//! selection-less pane show only the centered `Select track` placeholder. A
//! fixed-height header names the readout's kind (or `PROPERTIES`) and carries
//! the close control. Folding the pane cancels an open tag edit, matching the
//! panel's established close behaviour.
//!
//! One readout shape for all four kinds. The panel's anatomy is stated once
//! ([`readout_view`]) and each kind fills facts, so an entity readout cannot
//! drift from the track readout's layout. That shared shape is what this port
//! dropped when it resolved the track selection alone.
//!
//! A READOUT, not a control surface: it reports nothing, dispatches
//! nothing. Its one outward effect is the cover request, which rides an
//! effect on the selection, a handler context rather than a render binding,
//! so the cache's sets stay out of the render path. The tag section's pencil
//! is the Inline Tag Editor's door; the selection kind decides the scope it
//! opens, the pressed track or the selected album.
//!
//! Pressing the readout's cover opens [`cover_popup`], an enlarged copy of
//! the same art in the shared shell sheet seam's modal card; Escape, its
//! Close control, the platform's modal dismissal or a vanished cover closes
//! it without folding the pane.

use nsh_core::prelude::*;
use riff_backend::app::fidelity_pass::FidelityCommand;
use riff_backend::app::state::{BrowserSelection, ViewMode};
use riff_backend::app::views::{SessionViews, TrackFidelityRead};
use riff_backend::domain::messages::{CommonKey, Key, ShellKey};
use riff_backend::domain::{Track, TrackId};
use std::time::SystemTime;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::screens::fidelity_shared::{
    self, FidelityRow, FidelityRowId, FidelityRowIds, FindingState, FlagsView, channel_word,
    flags_for, format_sample_rate, rows_for,
};
use crate::shell::{Focus, Slot};
use riff_gui_model::i18n::{tr, tr_args, tr_plural};
use riff_gui_model::{
    LeftTab, RightTab, TAG_FIELDS, TagDraft, TagEditTarget, album_word, render_text_or_key,
    track_word,
};
use riff_gui_theme::icons::{Icon, icon};
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::ring::{ring_when, tab_ring};
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

pub mod tag_editor;

/// What the panel reads out: the selection, resolved to the facts the panel
/// paints. The header names the kind, so the readout can never introduce
/// itself as an Album it is not.
#[derive(Debug, Clone)]
struct Readout {
    kind: ReadoutKind,
    title: String,
    subtitle: String,
    /// The selection's cover identity: the track's own, the album's first
    /// track, the artist's first album's first track. `None` paints the
    /// placeholder well (a genre carries no art of its own).
    art: Option<TrackId>,
    /// The tag section's rows; empty for the kinds that carry no tags.
    tags: Vec<TagRow>,
    /// The Fidelity section's Track and rows; present on a Track readout
    /// only.
    fidelity: Option<FidelityReadout>,
    /// The detail rows: label over value.
    details: Vec<(Key, String)>,
    /// The target the tag section's pencil opens the editor on: the track on
    /// a track readout, the album on an album readout. `None` on the kinds
    /// that carry no tags of their own.
    edit: Option<TagEditTarget>,
}

/// Which of the four selections a readout shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadoutKind {
    Track,
    Album,
    Artist,
    Genre,
}

impl ReadoutKind {
    /// The header's word, in the section-label spelling the panel's own
    /// `TAGS` and `DETAILS` labels use.
    fn label(self) -> ShellKey {
        match self {
            Self::Track => ShellKey::InspectorKindTrack,
            Self::Album => ShellKey::InspectorKindAlbum,
            Self::Artist => ShellKey::InspectorKindArtist,
            Self::Genre => ShellKey::InspectorKindGenre,
        }
    }
}

/// One tag row's display state. The `Tag Aggregation` rule as a value, so a
/// row cannot show one state's word in another's ink.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TagValue {
    /// Every track carries this value.
    Text(String),
    /// The album's tracks disagree. The row states the album's own scope —
    /// `Mixed across 7 tracks` — and its tooltip names the values the tracks
    /// carry, because `(different)` answered neither "from what?" nor
    /// "which?".
    Different {
        /// The tracks the readout aggregated: the count the row states.
        tracks: usize,
        /// What they carry, distinct, in track order, each written as a
        /// single track's readout writes it (`(none)` for a track without
        /// one).
        values: Vec<String>,
    },
    /// No track carries the field (muted).
    Missing,
}

impl TagValue {
    /// The row's line: the value itself, or the state's own words.
    fn text(&self) -> String {
        match self {
            Self::Text(value) => value.clone(),
            Self::Different { tracks, .. } => tr_args(
                ShellKey::InspectorMixedAcross,
                &[("tracks", track_word(*tracks))],
            ),
            Self::Missing => tr(ShellKey::InspectorNoValue),
        }
    }

    /// [`Self::text`] in an explicit locale from the compiled dictionaries.
    ///
    /// A test seam: unit tests have no engine environment for the ambient
    /// locale.
    #[cfg(test)]
    fn text_in(&self, locale: &str) -> String {
        match self {
            Self::Text(value) => value.clone(),
            Self::Different { tracks, .. } => riff_gui_model::i18n::tr_in(
                locale,
                ShellKey::InspectorMixedAcross,
                &[(
                    "tracks",
                    riff_gui_model::i18n::tr_plural_in(
                        locale,
                        CommonKey::TrackCount,
                        *tracks as u64,
                        &[],
                    ),
                )],
            ),
            Self::Missing => riff_gui_model::i18n::tr_in(locale, ShellKey::InspectorNoValue, &[]),
        }
    }

    /// The tooltip's line, for the one state a row cannot state within its
    /// own width: the values the album's tracks carry. `None` for the states
    /// that need no gloss — a value is itself, and `(none)` is the absence
    /// of one.
    fn detail(&self) -> Option<String> {
        self.detail_with(|count| tr_plural(ShellKey::InspectorAndMore, count, &[]))
    }

    /// [`Self::detail`] rendering the count tail through an explicit lookup.
    fn detail_with(&self, more: impl Fn(u64) -> String) -> Option<String> {
        let Self::Different { values, .. } = self else {
            return None;
        };
        let mut shown = values
            .iter()
            .take(DETAIL_VALUES)
            .map(String::as_str)
            .collect::<Vec<_>>();
        let rest = values.len().saturating_sub(DETAIL_VALUES);
        let tail;
        if rest > 0 {
            tail = more(rest as u64);
            shown.push(&tail);
        }
        Some(shown.join(" \u{b7} "))
    }

    /// [`Self::detail`] in an explicit locale, for unit tests.
    #[cfg(test)]
    fn detail_in(&self, locale: &str) -> Option<String> {
        self.detail_with(|count| {
            riff_gui_model::i18n::tr_plural_in(locale, ShellKey::InspectorAndMore, count, &[])
        })
    }
}

/// How many distinct values a mixed field's tooltip names before it counts
/// the rest. A gloss, not a dump: four values is two wrapped lines of the
/// bubble, which is as tall as a hint on a readout should get.
const DETAIL_VALUES: usize = 4;

/// The pressable Fidelity block's readout: the Track the explicit open
/// targets and the section's rows.
#[derive(Debug, Clone)]
struct FidelityReadout {
    track_id: TrackId,
    rows: Vec<FidelityRow>,
}

/// One row of the tag section: the field's label and its display state.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TagRow {
    label: Key,
    value: TagValue,
}

/// The Properties pane: a 300 px in-flow column mounted by the shell on
/// every screen, beside the stage and left of the right tool rail. The pane
/// folds to nothing when closed; its content is the readout or inline tag
/// editor on supported views, and the centered `Select track` placeholder
/// everywhere else.
pub fn panel(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    request_cover_on_selection(model, state);
    close_editor_on_selection_move(model, state);
    dynamic(move || {
        if !state.properties_open.get() {
            return view().into_element();
        }
        match state.right_tab.get() {
            RightTab::Properties => column(model, state).into_element(),
            RightTab::Fidelity => crate::screens::fidelity::pane(model, state).into_element(),
        }
    })
}

/// The right tool rail: a 40 px strip holding the Properties and Fidelity
/// tabs in their fixed order, with no reordering. Every tab shows its rotated
/// label, mirrored from the left rail: the title reads top-to-bottom with
/// its glyph above it. The active tab wears the raised band whether the pane
/// is open or folded, and the inactive tab stays quiet.
pub(crate) fn rail(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    let mut rail = view()
        .w(px(tokens::TOOL_RAIL_W))
        .flex_col()
        .items_center()
        .py(px(tokens::TOOL_RAIL_PAD_Y))
        .gap(px(tokens::TOOL_TAB_GAP))
        .bg(move || palette.get().surface)
        .border_l(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .test_id("right-rail")
        .role(AccessibilityRole::Tablist)
        .label(tr(ShellKey::InspectorRightTools));
    for (at, tab) in RightTab::ALL.into_iter().enumerate() {
        rail = rail.child(dynamic(move || {
            right_rail_tab(model, state, focus, at, tab).into_element()
        }));
    }
    rail
}

/// One right-rail tab: the shared tool-tab anatomy mirrored from the left
/// rail — title reading top-to-bottom with its glyph above it, the raised
/// band on the active tab, the quiet inactive tab — and the shared focus
/// ring on its traversal slot.
fn right_rail_tab(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    at: usize,
    tab: RightTab,
) -> impl IntoElement {
    let palette = state.palette;
    let active = state.right_tab.get() == tab;
    let element = view()
        .group()
        .on_press(move || activate_right_tab(model, state, tab))
        .test_id(tab.test_id())
        .label(tr(tab.label()))
        .role(AccessibilityRole::Tab)
        .accessibility_state(move || AccessibilityState {
            selected: state.right_tab.get() == tab,
            ..AccessibilityState::default()
        })
        .w(px(tokens::TOOL_TAB_W))
        .rounded(px(tokens::RADIUS_SM))
        .hover_wash()
        .hover(move |s| {
            s.bg(move || {
                if state.right_tab.get() == tab {
                    palette.get().surface_3
                } else {
                    palette.get().row_hover
                }
            })
        });
    let element = crate::shell::tool_tabs::tool_tab_face(
        element,
        palette,
        crate::shell::tool_tabs::RailSide::Right,
        tab.icon(),
        tr(tab.label()),
        move || active,
        || tokens::TOOL_TAB_PAD_Y,
    );
    let element = if tab == RightTab::Fidelity {
        element.relative().child(dynamic(move || {
            let _ = state.fidelity_revision.get();
            let selected_flagged = state.selection.get().is_some_and(|id| {
                model.with(|m| {
                    m.rt.session_views
                        .track_fidelity(&id)
                        .is_some_and(|read| !read.findings.is_empty())
                })
            });
            if selected_flagged {
                return view()
                    .absolute()
                    .top(px(tokens::SPACE_XS))
                    .right(px(tokens::SPACE_XS))
                    .w(px(tokens::FIDELITY_RAIL_DOT_D))
                    .h(px(tokens::FIDELITY_RAIL_DOT_D))
                    .rounded(px(tokens::RADIUS_FULL))
                    .bg(move || palette.get().finding_ink)
                    .test_id("rail-fidelity-flag-dot")
                    .into_element();
            }
            view().into_element()
        }))
    } else {
        element
    };
    tab_ring(
        ring_when(element, move || focus.is(Slot::RightRail(at)), palette),
        palette,
    )
}

/// A right-rail tab's press, or Enter/Space on the focused tab. The active
/// tab toggles the shared right pane; an inactive tab becomes active,
/// switches the pane's content and opens the pane if it was folded. Neither
/// changes the left tab, stage or selection, and the rail never reorders.
pub(crate) fn activate_right_tab(model: Stored<UiModel>, state: UiState, tab: RightTab) {
    if state.right_tab.get_untracked() == tab {
        toggle(model, state);
        return;
    }
    let leaving_fidelity = state.right_tab.get_untracked() == RightTab::Fidelity;
    state.right_tab.set(tab);
    if !state.properties_open.get_untracked() {
        state.properties_open.set(true);
    }
    if leaving_fidelity {
        crate::bridge::fidelity::drop_visuals(model, state);
    }
    crate::shell::tool_tabs::persist_layout(model, state);
}

/// Enter/Space on a traversal-focused right-rail tab: the same rules as the
/// press.
pub(crate) fn activate_at(model: Stored<UiModel>, state: UiState, at: usize) {
    if let Some(tab) = RightTab::ALL.get(at).copied() {
        activate_right_tab(model, state, tab);
    }
}

/// Toggle the shared right pane without changing the active right tab, the
/// left tab, the stage or the selection. Closing cancels an open tag edit
/// (the pane's existing fold behaviour).
pub(crate) fn toggle(model: Stored<UiModel>, state: UiState) {
    if state.properties_open.get_untracked() {
        close(model, state);
    } else {
        state.properties_open.set(true);
        crate::shell::tool_tabs::persist_layout(model, state);
    }
}

/// Ctrl+I names Properties: with Properties active it toggles the right
/// pane; with Fidelity active it activates Properties and opens the pane.
pub(crate) fn toggle_properties(model: Stored<UiModel>, state: UiState) {
    if state.right_tab.get_untracked() == RightTab::Properties {
        toggle(model, state);
        return;
    }
    state.right_tab.set(RightTab::Properties);
    state.properties_open.set(true);
    crate::bridge::fidelity::drop_visuals(model, state);
    crate::shell::tool_tabs::persist_layout(model, state);
}

/// Open Properties when it is folded or another tab is active, persisting
/// the layout through the frame-end Preferences diff. Used by the explicit
/// Edit Tags request, which must have the Properties pane visible to mount
/// its editor in.
pub(crate) fn open(model: Stored<UiModel>, state: UiState) {
    let showing_properties = state.right_tab.get_untracked() == RightTab::Properties;
    let open = state.properties_open.get_untracked();
    if !showing_properties || !open {
        if !showing_properties {
            crate::bridge::fidelity::drop_visuals(model, state);
        }
        state.right_tab.set(RightTab::Properties);
        state.properties_open.set(true);
        crate::shell::tool_tabs::persist_layout(model, state);
    }
}

/// Whether the current stage supports right-pane content: Library listings
/// (including Folders), Playlists, Smart Lists and the Duplicate Tracks
/// stage. Settings, Now Playing and the Smart Playlist editor always show
/// their placeholder.
pub(crate) fn supports_right_pane(state: UiState) -> bool {
    supports_right_pane_state(
        state.smart_editing.get(),
        state.nav.get().view_mode,
        state.left_tab.get(),
    )
}

/// [`supports_right_pane`]'s rule over untracked reads, for the pump's
/// per-tick reconciliation (a pump tick subscribes to nothing).
pub(crate) fn supports_right_pane_untracked(state: UiState) -> bool {
    supports_right_pane_state(
        state.smart_editing.get_untracked(),
        state.nav.get_untracked().view_mode,
        state.left_tab.get_untracked(),
    )
}

fn supports_right_pane_state(smart_editing: bool, view_mode: ViewMode, left_tab: LeftTab) -> bool {
    !smart_editing && view_mode == ViewMode::Library && left_tab != LeftTab::Settings
}

/// The column: the header strip over the scrolling readout. The body keeps
/// its `when` over the tag editor's slot, so a readout re-query never
/// remounts an open draft's fields.
fn column(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .w(px(tokens::INSPECTOR_WIDTH))
        .flex_col()
        .border_l(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .bg(move || palette.get().surface)
        .test_id("inspector")
        .child(header(model, state))
        .child(
            view().flex_1().flex_col().test_id("inspector-body").child(
                when(
                    move || state.tag_edit.get().is_some(),
                    move || {
                        dynamic(move || {
                            let session = state.tag_session.get();
                            untracked(move || {
                                scroll()
                                    .key(format!("tag-session-{session}"))
                                    .flex_1()
                                    .flex_col()
                                    .p(px(tokens::SPACE_LG))
                                    .gap(px(tokens::SPACE_LG))
                                    .child(tag_editor::form(model, state).into_element())
                                    .into_element()
                            })
                        })
                    },
                )
                .otherwise(move || {
                    dynamic(move || {
                        let supported = supports_right_pane(state);
                        if supported && let Some(readout) = resolve(model, state) {
                            return scroll()
                                .flex_1()
                                .flex_col()
                                .p(px(tokens::SPACE_LG))
                                .gap(px(tokens::SPACE_LG))
                                .child(readout_view(model, state, readout))
                                .into_element();
                        }
                        placeholder(model, state).into_element()
                    })
                }),
            ),
        )
        .child(
            when(
                move || state.tag_edit.get().is_some(),
                move || tag_editor::footer(model, state).into_element(),
            )
            .otherwise(|| view().into_element()),
        )
}

/// The header: the selection's kind at the left when a supported readout is
/// showing, otherwise `PROPERTIES`; the pane's close is always at the right.
/// Height is fixed so readout and placeholder never shift the body.
fn header(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let kind = dynamic(move || {
        let label = if supports_right_pane(state) {
            resolve(model, state).map_or(ShellKey::InspectorProperties, |readout| {
                readout.kind.label()
            })
        } else {
            ShellKey::InspectorProperties
        };
        text(tr(label))
            .flex_1()
            .role_label()
            .text_color(move || palette.get().ink_3)
            .test_id("inspector-kind")
            .into_element()
    });
    right_pane_header(
        model,
        state,
        "inspector-header",
        kind,
        "inspector-close",
        ShellKey::InspectorCloseProperties,
    )
}

/// The fixed-height right-pane header shared by Properties and Fidelity: the
/// muted kind label at the left and the pane's close control at the right.
/// The height matches so switching tabs never shifts the body.
pub(crate) fn right_pane_header(
    model: Stored<UiModel>,
    state: UiState,
    test_id: &'static str,
    kind: impl IntoElement,
    close_test_id: &'static str,
    close_label: ShellKey,
) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .px(px(tokens::SPACE_LG))
        .h(px(tokens::PROPERTIES_HEADER_H))
        .test_id(test_id)
        .child(kind)
        .child(right_pane_close(model, state, close_test_id, close_label))
}

/// The right-pane header's close: 24 px square around the 14 px glyph.
fn right_pane_close(
    model: Stored<UiModel>,
    state: UiState,
    test_id: &'static str,
    label: ShellKey,
) -> impl IntoElement {
    let palette = state.palette;
    tab_ring(
        view()
            .on_press(move || close(model, state))
            .test_id(test_id)
            .label(tr(label))
            .w(px(tokens::INSPECTOR_CLOSE))
            .h(px(tokens::INSPECTOR_CLOSE))
            .items_center()
            .justify_center()
            .rounded(px(tokens::RADIUS_SM))
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover))
            .child(icon(Icon::Close, tokens::ICON_INLINE, move || {
                palette.get().ink_3
            })),
        palette,
    )
}

/// Close: fold the right pane and persist the fold. Shared by both tabs'
/// headers. The selection stays where it is; an open tag draft cancels with
/// the panel, because hiding the form would leave a draft no surface can
/// reach.
pub(crate) fn close(model: Stored<UiModel>, state: UiState) {
    tag_editor::cancel(model);
    if state.properties_open.get_untracked() {
        state.properties_open.set(false);
        crate::bridge::fidelity::drop_visuals(model, state);
        crate::shell::tool_tabs::persist_layout(model, state);
    }
}

/// Layer 7's right-pane arm: Escape folds the active right pane only when
/// it shows a readout (Properties) or a report (Fidelity). The tag editor
/// cancels at the inline edit layer first; a placeholder-only pane is not
/// dismissed by Escape — its tab or Ctrl+I folds it.
pub(crate) fn dismiss_escape(model: Stored<UiModel>, state: UiState) -> bool {
    if state.tag_edit.get_untracked().is_some() {
        return false;
    }
    if !state.properties_open.get_untracked() {
        return false;
    }
    let shows_content = match state.right_tab.get_untracked() {
        RightTab::Properties => supports_right_pane(state) && resolve(model, state).is_some(),
        RightTab::Fidelity => crate::screens::fidelity::shows_report(model, state),
    };
    if !shows_content {
        return false;
    }
    close(model, state);
    true
}

/// The editor follows the selection: picking another row closes the open
/// draft, the egui reconciliation's rule. The live readout answers for both
/// kinds, so a nav path move closes an album session and a row press closes a
/// track session. A draft that holds typed corrections does not close: the
/// move raises the discard ask and leaves the editor mounted, because losing
/// the corrections silently is the one outcome the guard exists to prevent.
fn close_editor_on_selection_move(model: Stored<UiModel>, state: UiState) {
    effect(move || {
        let Some(editing) = state.tag_edit.get() else {
            return;
        };
        if resolve(model, state)
            .and_then(|readout| readout.edit)
            .as_ref()
            != Some(&editing)
        {
            // Untracked reads keep the effect on the selection alone: typing
            // after Keep editing must not re-arm the ask on its own.
            let draft = state.tag_draft.get_untracked();
            let baseline = state.tag_baseline.get_untracked();
            if tag_editor::draft_is_dirty(&draft, &baseline) {
                if !state.tag_confirm_discard.get_untracked() {
                    // One ask at a time: a band already showing (an Edit Tags
                    // target swap) keeps its pending target across the move.
                    state.tag_pending_target.set(None);
                    state.tag_confirm_discard.set(true);
                }
            } else {
                state.tag_confirm_discard.set(false);
                state.tag_pending_target.set(None);
                state.tag_edit.set(None);
            }
        }
    });
}

/// The placeholder body: the shared no-selection placeholder with the
/// library-wide Fidelity start-pass action.
fn placeholder(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    fidelity_shared::placeholder(
        state.palette,
        "inspector-placeholder",
        Some(fidelity_shared::PlaceholderAction {
            id: "inspector-placeholder-start",
            on_start: Box::new(move || start_fidelity_pass(model, state)),
        }),
    )
}

/// Submit a library-wide Fidelity pass with the session-only force switch.
fn start_fidelity_pass(model: Stored<UiModel>, state: UiState) {
    let force = state.fidelity_force.get_untracked();
    model.with(|m| {
        m.rt.fidelity.submit(FidelityCommand::LibraryWide { force });
    });
}

/// The live selection resolved through the read seam, at dispatch time. A
/// `dynamic` block runs on the engine thread, and its reads ride the model's
/// stored borrow, so the signal reads stay outside the borrow. A read inside
/// `with` subscribes nothing, and the block would never re-run.
///
/// The rule is the egui `resolve_inspector`'s. The selected track wins when a
/// single press in any track listing sets it. Otherwise the deepest entry of
/// the drill-down path answers, because `LibrarySession::select_at` clears the
/// track selection, so the two never compete. A stale selection, where the
/// store dropped the track, the album or the genre, answers `None`. The panel
/// shows its empty state rather than a readout of facts the Library no longer
/// carries.
fn resolve(model: Stored<UiModel>, state: UiState) -> Option<Readout> {
    let selection = state.selection.get();
    let nav = state.nav.get();
    let _ = state.list_revision.get();
    let _ = state.library_revision.get();
    let _ = state.fidelity_revision.get();
    model.with(|m| {
        let views = &mut m.rt.session_views;
        if let Some(id) = selection
            && let Some(track) = views.selected_track(&id)
        {
            let fidelity = views.track_fidelity(&track.id);
            return Some(track_readout(&track, fidelity));
        }
        match nav.browser_path.last()? {
            BrowserSelection::Album { artist, title } => album_readout(views, artist, title),
            BrowserSelection::Artist(name) => artist_readout(views, name),
            BrowserSelection::Genre(genre) => genre_readout(views, genre),
        }
    })
}

/// The readout's body: art, title, secondary line, tag section, details. One
/// anatomy for every kind, in the egui panel's boundary order.
fn readout_view(model: Stored<UiModel>, state: UiState, readout: Readout) -> impl IntoElement {
    let palette = state.palette;
    let Readout {
        kind: _,
        title,
        subtitle,
        art,
        tags,
        fidelity,
        details,
        edit,
    } = readout;
    let show_tags = !tags.is_empty() || edit.is_some();
    // Reading the covers revision keeps the press affordance in step with
    // the tile's pixels: an artless tile shows its well and opens nothing,
    // and an arrival that fills the tile arms the popup.
    let _ = state.covers.get();
    let has_cover = art.as_ref().is_some_and(|id| {
        let key = riff_gui_model::cover_cache_key(&id.0, riff_gui_model::COVER_CARD);
        model.with(|m| m.cover_views.get(&key).is_some())
    });
    let art_block = view()
        .w(px(tokens::INSPECTOR_COVER))
        .test_id("inspector-cover")
        .child(riff_gui_components::cover::tile_natural(
            state.palette,
            move || art.clone().map_or_else(String::new, |id| id.0),
            riff_gui_model::COVER_CARD,
            crate::bridge::covers::cover_lookup(model, state.covers),
        ));
    let cover: AnyElement = if has_cover {
        tab_ring(
            view()
                .on_press(move || open_cover_popup(model, state))
                .test_id("inspector-cover-open")
                .label(tr(ShellKey::InspectorCoverOpen))
                .rounded(px(tokens::RADIUS_XS))
                .hover_wash()
                .hover(move |s| s.bg(move || palette.get().row_hover))
                .child(art_block),
            palette,
        )
        .into_element()
    } else {
        art_block.into_element()
    };
    let mut body = view()
        .flex_col()
        .gap(px(tokens::SPACE_LG))
        .child(cover)
        .child(
            text(move || title.clone())
                .role_headline()
                .test_id("inspector-title"),
        )
        .child(
            text(move || subtitle.clone())
                .role_body()
                .text_color(move || palette.get().ink_2)
                .test_id("inspector-subtitle"),
        );
    if show_tags {
        body = body.child(tag_section(model, state, edit, tags));
    }
    if let Some(fidelity) = fidelity {
        body = body.child(fidelity_section(model, state, fidelity));
    }
    body.child(details_view(palette, details))
}

/// The tag section: the metadata fields' values as the readout's tracks carry
/// them (an album's rows aggregate over its tracks), plus the Edit control the
/// inline editor opens from.
fn tag_section(
    model: Stored<UiModel>,
    state: UiState,
    edit: Option<TagEditTarget>,
    rows: Vec<TagRow>,
) -> impl IntoElement {
    let palette = state.palette;
    let editable = edit.is_some();
    view()
        .flex_col()
        .gap(px(tokens::SPACE_MD))
        .test_id("inspector-tags")
        .child(
            view()
                .flex_row()
                .items_center()
                .child(
                    text(tr(ShellKey::InspectorTags))
                        .flex_1()
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .child(
                    when(
                        move || editable,
                        move || edit_control(model, state, edit.clone()).into_element(),
                    )
                    .otherwise(|| view().into_element()),
                ),
        )
        .children(rows.into_iter().map(move |row| tag_row(palette, row)))
}

/// The pencil the Inline Tag Editor opens from. A Tab stop: the shared
/// reserved-border ring paints on focus-visible, so the stop is visible and
/// focus never shifts the geometry.
fn edit_control(
    model: Stored<UiModel>,
    state: UiState,
    edit: Option<TagEditTarget>,
) -> impl IntoElement {
    let palette = state.palette;
    riff_gui_theme::ring::tab_ring(
        view()
            .on_press(move || {
                if let Some(target) = edit.clone() {
                    tag_editor::begin(model, target);
                }
            })
            .test_id("tag-edit-open")
            .label(tr(ShellKey::InspectorEditTags))
            .p(px(tokens::SPACE_XS))
            .rounded(px(tokens::RADIUS_SM))
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover))
            .child(icon(Icon::Pencil, tokens::ICON_INLINE, move || {
                palette.get().ink_2
            })),
        palette,
    )
}

/// One tag row: the field's muted label over its line. A value the tracks
/// share is `ink`; a state — mixed or missing — is `ink_3`, because neither
/// carries a value to read and neither may spend the lamp: amber means
/// live, and a fact about the library is not live (the One Lamp Rule).
///
/// A mixed row is also a tooltip's trigger: the row can only say that the
/// album's tracks disagree, so the bubble says what they disagree with.
fn tag_row(palette: Signal<riff_gui_theme::Palette>, row: TagRow) -> impl IntoElement {
    let TagRow { label, value } = row;
    let line = value.text();
    let detail = value.detail();
    let muted = !matches!(&value, TagValue::Text(_));
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .child(
            text(tr(label))
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .child(
            text(move || line.clone())
                .role_body()
                .text_color(move || {
                    let palette = palette.get();
                    if muted { palette.ink_3 } else { palette.ink }
                })
                .test_id("inspector-tag"),
        )
        .when_some(detail, move |row, detail| {
            row.tooltip(bubble(palette, "inspector-tag-detail", detail).into_element())
        })
}

/// The bubble a tooltip raises when a row cannot hold what it reads: the
/// values an album's tracks disagree on, or a detail value longer than the
/// row's line. A surface riff draws is flat — a `Lamp Wash` panel with a
/// hairline edge and no shadow — and it wraps at [`tokens::TOOLTIP_MAX_W`]
/// rather than stretching the inspector.
pub(crate) fn bubble(
    palette: Signal<riff_gui_theme::Palette>,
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
            text(move || value.clone())
                .role_label()
                .text_color(move || palette.get().ink_2),
        )
}

/// The Fidelity section: the measured rows, a failed analysis's status, or
/// the unanalyzed scanned facts, under the muted `FIDELITY` header. Present
/// on a Track readout only, between `TAGS` and `DETAILS`. A pressable block
/// with the shared focus ring: it selects that Track, activates the Fidelity
/// right tab, unfolds the pane and lets the explicit-open seam analyze only
/// when no current Passport exists.
fn fidelity_section(
    model: Stored<UiModel>,
    state: UiState,
    fidelity: FidelityReadout,
) -> impl IntoElement {
    let palette = state.palette;
    let FidelityReadout { track_id, rows } = fidelity;
    tab_ring(
        view()
            .flex_col()
            .gap(px(tokens::SPACE_MD))
            .rounded(px(tokens::RADIUS_SM))
            .on_press(move || {
                crate::screens::fidelity::inspect_track(model, state, track_id.clone());
            })
            .test_id("inspector-fidelity")
            .label(tr(ShellKey::InspectorFidelity))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(tokens::SPACE_XS))
                    .child(
                        text(tr(ShellKey::InspectorFidelity))
                            .flex_1()
                            .role_label()
                            .text_color(move || palette.get().ink_3),
                    )
                    .child(
                        view()
                            .flex_shrink_0()
                            .test_id("inspector-fidelity-chevron")
                            .child(icon(Icon::ChevronRight, tokens::ICON_MICRO, move || {
                                palette.get().ink_3
                            })),
                    ),
            )
            .children(
                rows.into_iter()
                    .map(move |row| fidelity_shared::row(palette, row, INSPECTOR_ROW_IDS)),
            ),
        palette,
    )
}

/// The test ids the Properties Fidelity rows carry.
const INSPECTOR_ROW_IDS: FidelityRowIds = FidelityRowIds {
    row: "inspector-fidelity-row",
    label: "inspector-fidelity-label",
    value: "inspector-fidelity-value",
    tooltip: "inspector-fidelity-tooltip",
};

/// The Fidelity section's rows for one Track, from the current Passport when
/// the read seam supplies one and from the scanned Track facts otherwise.
/// The rows, labels, values, tooltips and flags all come from the shared
/// derivation, so the Properties wording cannot drift from the Fidelity
/// pane's.
fn fidelity_rows(read: Option<TrackFidelityRead>, track: &Track) -> Vec<FidelityRow> {
    let Some(TrackFidelityRead { row, findings }) = read else {
        return unanalyzed_rows(track);
    };
    let model = rows_for(&row, &findings, track.duration);
    if model.rows.is_empty() {
        return unanalyzed_rows(track);
    }
    let mut rows: Vec<FidelityRow> = model
        .rows
        .into_iter()
        .filter(|row| {
            matches!(
                row.id,
                FidelityRowId::Format
                    | FidelityRowId::Loudness
                    | FidelityRowId::TruePeak
                    | FidelityRowId::Bandwidth
                    | FidelityRowId::Integrity
                    | FidelityRowId::Status
            )
        })
        .collect();
    if let Some(row) = flags_row(flags_for(row.status, &findings, row.facts.as_ref())) {
        rows.push(row);
    }
    rows
}

/// The `Flags` row from the shared flags view: the no-flags note, or the
/// findings as evidence with the first sentence as the value and every
/// sentence, led by the count when there are several, in the tooltip.
fn flags_row(view: FlagsView) -> Option<FidelityRow> {
    match view {
        FlagsView::None => None,
        FlagsView::Clean => Some(FidelityRow {
            id: FidelityRowId::Status,
            label: ShellKey::InspectorFlags.into(),
            value: tr(ShellKey::InspectorFlagsNone),
            muted: false,
            tooltip: tr(ShellKey::InspectorNoFlagsNote),
            finding: FindingState::Clean,
        }),
        FlagsView::Findings(lines) => {
            // Each finding reads one line for its value — the sentence and,
            // where the kind carries one, its detail — while the tooltip
            // stacks the rule line and the alternative-cause note below it
            // on their own lines.
            let entries: Vec<(String, String)> = lines
                .into_iter()
                .map(|line| {
                    let head = match line.detail {
                        Some(detail) => format!("{} {detail}", line.sentence),
                        None => line.sentence,
                    };
                    let mut parts = vec![head.clone()];
                    parts.extend(line.rule);
                    parts.extend(line.note);
                    (head, parts.join("\n"))
                })
                .collect();
            let first = entries
                .first()
                .map(|(head, _)| head.clone())
                .unwrap_or_default();
            let tooltip = if let [(_, single)] = entries.as_slice() {
                single.clone()
            } else {
                format!(
                    "{}\n{}",
                    tr_plural(ShellKey::InspectorFlagsCount, entries.len() as u64, &[]),
                    entries
                        .iter()
                        .map(|(_, full)| full.clone())
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            };
            Some(FidelityRow {
                id: FidelityRowId::Status,
                label: ShellKey::InspectorFlags.into(),
                value: first,
                muted: false,
                tooltip,
                finding: FindingState::Finding,
            })
        }
    }
}

/// An unanalyzed Track's scanned format facts, or `Not analyzed` when the
/// scan recorded neither sample rate nor channels. Never a zero or a dash.
fn unanalyzed_rows(track: &Track) -> Vec<FidelityRow> {
    let mut parts = Vec::new();
    if let Some(rate) = track.sample_rate.filter(|rate| *rate > 0) {
        parts.push(format_sample_rate(rate));
    }
    if let Some(channels) = track.channels.filter(|channels| *channels > 0) {
        parts.push(channel_word(channels));
    }
    let known = !parts.is_empty();
    if known {
        parts.push(tr(ShellKey::InspectorNotAnalyzedInline));
    }
    let value = if known {
        parts.join(" \u{b7} ")
    } else {
        tr(ShellKey::InspectorNotAnalyzed)
    };
    vec![FidelityRow {
        id: FidelityRowId::Format,
        label: ShellKey::InspectorFormat.into(),
        value: value.clone(),
        muted: !known,
        tooltip: value,
        finding: FindingState::Clean,
    }]
}

/// The details list: the readout's own rows under the muted `DETAILS` header.
fn details_view(
    palette: Signal<riff_gui_theme::Palette>,
    rows: Vec<(Key, String)>,
) -> impl IntoElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_MD))
        .test_id("inspector-details")
        .child(
            text(tr(ShellKey::InspectorDetails))
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .children(rows.into_iter().map(move |row| detail_row(palette, row)))
}

/// One detail row: the muted label over the value. The value truncates, and
/// the row's tooltip raises the full value, so nothing the readout carries
/// is hidden behind the ellipsis (a long Path is the common case).
fn detail_row(palette: Signal<riff_gui_theme::Palette>, row: (Key, String)) -> impl IntoElement {
    let (label, value) = row;
    let tooltip_value = value.clone();
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .child(
            text(tr(label))
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .child(
            text(move || value.clone())
                .role_body()
                .truncate()
                .text_color(move || palette.get().ink)
                .test_id("inspector-detail")
                .tooltip(bubble(palette, "inspector-detail-tooltip", tooltip_value).into_element()),
        )
}

/// The track readout: the track's own values, the compact shape the egui
/// `track_inspector` served. The tag block runs through [`TagDraft`], the
/// same field order the editor spells, and carries the five fields the cover
/// does not already headline (Title and Artist stay out: they are the cover's
/// headline and subtitle, and repeating them here would read the same fact
/// twice).
fn track_readout(track: &Track, fidelity: Option<TrackFidelityRead>) -> Readout {
    let draft = TagDraft::of_track(track);
    let field = |index: usize| {
        let value = draft.field(index);
        if value.is_empty() {
            None
        } else {
            Some(value.to_owned())
        }
    };
    Readout {
        kind: ReadoutKind::Track,
        title: render_text_or_key(track.metadata.display_title_or_key(&track.file_path)),
        subtitle: render_text_or_key(track.metadata.display_artist_or_key()),
        art: Some(track.id.clone()),
        tags: vec![
            tag_field(TAG_FIELDS[2], field(2)),
            tag_field(TAG_FIELDS[3], field(3)),
            tag_field(TAG_FIELDS[4], field(4)),
            tag_field(TAG_FIELDS[5], field(5)),
            tag_field(TAG_FIELDS[6], field(6)),
        ],
        fidelity: Some(FidelityReadout {
            track_id: track.id.clone(),
            rows: fidelity_rows(fidelity, track),
        }),
        details: vec![
            (
                ShellKey::InspectorDetailPlays.into(),
                track.play_count.to_string(),
            ),
            (
                ShellKey::InspectorDetailLastPlayed.into(),
                last_played_line(track.last_played),
            ),
            (
                ShellKey::InspectorDetailPath.into(),
                riff_gui_model::display_path(&track.file_path),
            ),
        ],
        edit: Some(TagEditTarget::Track(track.id.clone())),
    }
}

/// The album readout: cover, title, the `artist · year` line, the tag section
/// aggregated over every track, and the details the egui `album_inspector`
/// resolved (artist, track count and total time, plays, last played, folder).
fn album_readout(views: &mut SessionViews, artist: &str, title: &str) -> Option<Readout> {
    let tracks = views.album_tracks(artist, title);
    if tracks.is_empty() {
        return None;
    }
    let year = views
        .artist_albums(artist)
        .iter()
        .find(|album| album.title == title)
        .and_then(|album| album.year);
    let count = tracks.len();
    let tracks_line = album_duration(&tracks).map_or_else(
        || count.to_string(),
        |total| {
            format!(
                "{count} \u{b7} {}",
                riff_gui_components::time::total(total.as_secs_f32())
            )
        },
    );
    Some(Readout {
        kind: ReadoutKind::Album,
        title: title.to_owned(),
        subtitle: year.map_or_else(
            || artist.to_owned(),
            |year| format!("{artist} \u{b7} {year}"),
        ),
        art: tracks.first().map(|track| track.id.clone()),
        tags: album_tag_rows(&tracks),
        fidelity: None,
        details: vec![
            (ShellKey::InspectorDetailArtist.into(), artist.to_owned()),
            (ShellKey::InspectorDetailTracks.into(), tracks_line),
            (
                ShellKey::InspectorDetailPlays.into(),
                tracks
                    .iter()
                    .map(|track| track.play_count)
                    .sum::<u32>()
                    .to_string(),
            ),
            (
                ShellKey::InspectorDetailLastPlayed.into(),
                last_played_line(tracks.iter().filter_map(|track| track.last_played).max()),
            ),
            (
                ShellKey::InspectorDetailPath.into(),
                tracks.first().map_or_else(String::new, |track| {
                    track
                        .file_path
                        .parent()
                        .map_or_else(String::new, riff_gui_model::display_path)
                }),
            ),
        ],
        edit: Some(TagEditTarget::Album {
            artist: artist.to_owned(),
            title: title.to_owned(),
        }),
    })
}

/// The artist readout: name, album count, the first album's first track as
/// its cover, and the two counts the egui `artist_inspector` carried. An
/// artist carries no tags, which belong to tracks and albums.
fn artist_readout(views: &mut SessionViews, name: &str) -> Option<Readout> {
    let albums = views.artist_albums(name);
    if albums.is_empty() {
        return None;
    }
    let count = albums.len();
    let tracks: usize = albums.iter().map(|album| album.tracks.len()).sum();
    Some(Readout {
        kind: ReadoutKind::Artist,
        title: name.to_owned(),
        subtitle: album_word(count),
        art: albums
            .first()
            .and_then(|album| album.tracks.first().cloned()),
        tags: Vec::new(),
        fidelity: None,
        details: vec![
            (ShellKey::InspectorDetailAlbums.into(), album_word(count)),
            (ShellKey::InspectorDetailTracks.into(), tracks.to_string()),
        ],
        edit: None,
    })
}

/// The genre readout: name and track count, the egui `genre_inspector`'s
/// facts. A genre has no cover and no tags.
fn genre_readout(views: &mut SessionViews, genre: &str) -> Option<Readout> {
    let tracks = views
        .genres()
        .iter()
        .find(|row| row.genre == genre)
        .map(|row| row.tracks)?;
    Some(Readout {
        kind: ReadoutKind::Genre,
        title: genre.to_owned(),
        subtitle: track_word(tracks),
        art: None,
        tags: Vec::new(),
        fidelity: None,
        details: vec![(ShellKey::InspectorDetailTracks.into(), tracks.to_string())],
        edit: None,
    })
}

/// The album's tag rows: each field aggregated over every track of the album
/// through the one aggregation the editor's draft also uses ([`TagDraft`]),
/// then ordered as the editor spells them but narrowed to the seven the
/// readout shows (the gains and peaks stay editor-only). A field the tracks
/// disagree on keeps the per-track drafts too, because the aggregate blanks
/// the value and the row's tooltip has to name what replaced it. The first
/// five keep the panel's original order — the first mixed-title row after
/// Title is the row the tag_section-equivalent tooltip test drives from.
fn album_tag_rows(tracks: &[Track]) -> Vec<TagRow> {
    let draft = TagDraft::of_album(tracks);
    let per_track: Vec<TagDraft> = tracks.iter().map(TagDraft::of_track).collect();
    let missing = tr(ShellKey::InspectorNoValue);
    (0..7)
        .map(|index| TagRow {
            label: TAG_FIELDS[index].into(),
            value: if draft.different[index] {
                TagValue::Different {
                    tracks: tracks.len(),
                    values: distinct_values(&per_track, index, &missing),
                }
            } else if draft.field(index).is_empty() {
                TagValue::Missing
            } else {
                TagValue::Text(draft.field(index).to_owned())
            },
        })
        .collect()
}

/// The distinct values the album's tracks hold for `index`, in track order,
/// each written as that track's own readout writes it — `missing` for a
/// track that carries none. Distinctness is over the written form, so a
/// field half the album leaves empty lists that empty as a value of its own.
fn distinct_values(drafts: &[TagDraft], index: usize, missing: &str) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    for draft in drafts {
        let field = draft.field(index);
        let written = if field.is_empty() { missing } else { field };
        if !values.iter().any(|held| held == written) {
            values.push(written.to_owned());
        }
    }
    values
}

/// One tag row from a single track's field: the value, or the missing state.
fn tag_field(label: impl Into<Key>, value: Option<String>) -> TagRow {
    TagRow {
        label: label.into(),
        value: value.map_or(TagValue::Missing, TagValue::Text),
    }
}

/// The album's known durations, summed; `None` when no track carries one (the
/// count then reads alone, without a `·` total).
fn album_duration(tracks: &[Track]) -> Option<std::time::Duration> {
    tracks
        .iter()
        .filter_map(|track| track.duration)
        .reduce(|a, b| a + b)
}

/// The `Last played` line: never, or the ago-words the egui footer stamps
/// carry (the same granularity, not the same seconds).
fn last_played_line(last_played: Option<SystemTime>) -> String {
    last_played_line_with(last_played, tr, |key, count| tr_plural(key, count, &[]))
}

/// [`last_played_line`] rendering its words through explicit lookups.
fn last_played_line_with(
    last_played: Option<SystemTime>,
    text: impl Fn(Key) -> String,
    counted: impl Fn(Key, u64) -> String,
) -> String {
    let never = || text(CommonKey::AgeNever.into());
    match last_played {
        None => never(),
        Some(at) => match at.elapsed() {
            Ok(ago) if ago.as_secs() < 60 => text(ShellKey::InspectorLastPlayedJustNow.into()),
            Ok(ago) if ago.as_secs() < 3600 => counted(
                ShellKey::InspectorLastPlayedMinutes.into(),
                ago.as_secs() / 60,
            ),
            Ok(ago) if ago.as_secs() < 86400 => counted(
                ShellKey::InspectorLastPlayedHours.into(),
                ago.as_secs() / 3600,
            ),
            Ok(ago) => counted(
                ShellKey::InspectorLastPlayedDays.into(),
                ago.as_secs() / 86400,
            ),
            Err(_) => never(),
        },
    }
}

/// [`last_played_line`] in an explicit locale, for unit tests without a
/// reactive runtime.
#[cfg(test)]
fn last_played_line_in(locale: &str, last_played: Option<SystemTime>) -> String {
    last_played_line_with(
        last_played,
        |key| riff_gui_model::i18n::tr_in(locale, key, &[]),
        |key, count| riff_gui_model::i18n::tr_plural_in(locale, key, count, &[]),
    )
}

/// Ask the View half for the readout's card-box cover when the selection
/// moves, and again when the covers revision moves, because an eviction can
/// drop the card the panel is showing. The egui panel asked and resolved every
/// frame. Here the effect's re-runs are the frame, and the want call is
/// idempotent per `(identity, box)`, so the repeats are set lookups. An
/// effect, not a render binding, because the request mutates the decision
/// half's sets and a handler context is where mutation belongs.
fn request_cover_on_selection(model: Stored<UiModel>, state: UiState) {
    effect(move || {
        let _ = state.covers.get();
        let Some(id) = resolve(model, state).and_then(|readout| readout.art) else {
            return;
        };
        // A track id IS its file path (the store's identity), so the ask
        // carries the id's own path, the entity rows' rule.
        model.with(|m| {
            m.covers.want_track(
                m.rt.covers.as_ref(),
                id.clone(),
                std::path::PathBuf::from(id.0.as_str()),
                riff_gui_model::COVER_CARD,
            );
        });
    });
}

/// Whether the enlarged cover popup covers the app. Written only by
/// [`open_cover_popup`] and [`dismiss_cover_popup`]: the Properties cover's
/// press, the Escape layer and the dialog's own cancel all go through those
/// two.
pub(crate) fn is_cover_open(state: UiState) -> bool {
    state.cover_popup.get_untracked()
}

/// Open the enlarged cover popup for the Properties readout's current cover.
/// The one-sheet rule refuses while another sheet covers the app, and nothing
/// opens when the pane is not showing Properties with a resolved cover.
pub(crate) fn open_cover_popup(model: Stored<UiModel>, state: UiState) {
    if state.cover_popup.get_untracked()
        || crate::shell::sheet::is_open(state)
        || crate::shell::license_sheet::is_open(state)
        || crate::screens::fidelity::is_spectrogram_open(state)
    {
        return;
    }
    let showing = state.properties_open.get_untracked()
        && state.right_tab.get_untracked() == RightTab::Properties
        && supports_right_pane_untracked(state);
    if !showing
        || resolve(model, state)
            .and_then(|readout| readout.art)
            .is_none()
    {
        return;
    }
    crate::shell::sheet_seam::open(state.cover_popup, state.cover_popup_focus);
}

/// Close the popup; true when it was open, so the Escape dispatcher knows
/// whether this layer consumed the key.
pub(crate) fn dismiss_cover_popup(state: UiState) -> bool {
    crate::shell::sheet_seam::dismiss(state.cover_popup)
}

/// The enlarged cover popup, mounted once by the shell beside the other
/// sheets. It shares their seam — the `dialog()` modal, the focus clock on
/// Close, Escape's `on_cancel` and the reduced-motion switch — and shows the
/// Properties readout's cover at the hero box.
pub(crate) fn cover_popup(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    // The popup follows the Properties readout: folding the pane, leaving
    // Properties or a vanished cover closes it rather than stranding an
    // empty modal over the app. While it shows, the hero box is requested so
    // the enlarged pixels replace the 160 px card copy.
    effect(move || {
        if !state.cover_popup.get() {
            return;
        }
        let showing = state.properties_open.get()
            && state.right_tab.get() == RightTab::Properties
            && supports_right_pane(state);
        let art = if showing {
            resolve(model, state).and_then(|readout| readout.art)
        } else {
            None
        };
        let Some(id) = art else {
            dismiss_cover_popup(state);
            return;
        };
        let _ = state.covers.get();
        // A track id IS its file path (the store's identity), so the ask
        // carries the id's own path.
        model.with(|m| {
            m.covers.want_track(
                m.rt.covers.as_ref(),
                id.clone(),
                std::path::PathBuf::from(id.0.as_str()),
                riff_gui_model::COVER_HERO,
            );
        });
    });
    crate::shell::sheet_seam::mount(
        state.cover_popup,
        state.cover_popup_focus,
        state.palette,
        crate::shell::sheet_seam::Mount {
            id: "cover-popup",
            card_id: "cover-popup-card",
            body_id: "cover-popup-body",
            close_id: "cover-popup-close",
            label: || tr(ShellKey::CoverPopupTitle),
            close_label: || tr(ShellKey::CoverPopupClose),
            close_text: || tr(ShellKey::CoverPopupCloseButton),
            note: None,
            width: tokens::COVER_POPUP_W,
            height: tokens::COVER_POPUP_H,
        },
        move |palette| cover_popup_body(model, state, palette),
    )
}

/// The popup's body: the Properties readout's cover at the hero box, scaled
/// to its natural aspect ratio, or nothing while the effect above closes a
/// vanished cover.
fn cover_popup_body(
    model: Stored<UiModel>,
    state: UiState,
    palette: Signal<riff_gui_theme::Palette>,
) -> Vec<AnyElement> {
    let _ = state.covers.get();
    let Some(art) = resolve(model, state).and_then(|readout| readout.art) else {
        return Vec::new();
    };
    let identity = art.0;
    vec![
        view()
            .w_full()
            .items_center()
            .justify_center()
            .child(
                view()
                    .w(px(tokens::COVER_POPUP_IMAGE))
                    .rounded(px(tokens::RADIUS_MD))
                    .overflow_hidden()
                    .test_id("cover-popup-image")
                    .child(riff_gui_components::cover::tile_natural(
                        palette,
                        move || identity.clone(),
                        riff_gui_model::COVER_HERO,
                        crate::bridge::covers::cover_lookup(model, state.covers),
                    )),
            )
            .into_element(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_played_line_reads_ago_words_and_never() {
        assert_eq!(last_played_line_in("en", None), "Never");
        assert_eq!(
            last_played_line_in(
                "en",
                Some(SystemTime::now() - std::time::Duration::from_secs(90))
            ),
            "1m ago"
        );
        assert_eq!(
            last_played_line_in(
                "pl",
                Some(SystemTime::now() - std::time::Duration::from_secs(90))
            ),
            "1 minutę temu"
        );
    }

    #[test]
    fn the_tag_states_read_their_own_words() {
        assert_eq!(
            TagValue::Text("Ambient".to_owned()).text_in("en"),
            "Ambient"
        );
        assert_eq!(
            TagValue::Different {
                tracks: 7,
                values: Vec::new()
            }
            .text_in("en"),
            "Mixed across 7 tracks"
        );
        assert_eq!(TagValue::Missing.text_in("en"), "(none)");
    }

    /// A mixed row carries the album's count; its tooltip names the values
    /// the tracks hold, capped, and the states that do carry a value stay
    /// silent.
    #[test]
    fn a_mixed_row_glosses_its_values_and_the_other_states_have_none() {
        let mixed = TagValue::Different {
            tracks: 3,
            values: vec!["Ambient".to_owned(), "(none)".to_owned()],
        };
        assert_eq!(
            mixed.detail_in("en").as_deref(),
            Some("Ambient \u{b7} (none)")
        );
        assert_eq!(TagValue::Text("Ambient".to_owned()).detail_in("en"), None);
        assert_eq!(TagValue::Missing.detail_in("en"), None);
        assert_eq!(TagValue::Missing.text_in("pl"), "(brak)");
        assert_eq!(
            mixed.detail_in("pl").as_deref(),
            Some("Ambient \u{b7} (none)")
        );

        let long = TagValue::Different {
            tracks: 6,
            values: ["a", "b", "c", "d", "e", "f"].map(str::to_owned).to_vec(),
        };
        assert_eq!(
            long.detail_in("en").as_deref(),
            Some("a \u{b7} b \u{b7} c \u{b7} d \u{b7} and 2 more")
        );
        assert_eq!(
            long.detail_in("pl").as_deref(),
            Some("a \u{b7} b \u{b7} c \u{b7} d \u{b7} i jeszcze 2 więcej")
        );
    }

    /// The distinct list keeps track order and drops repeats: two tracks
    /// sharing a genre and a third without one reads as both facts.
    #[test]
    fn the_album_rows_list_each_distinct_value_once() {
        let tracks = [
            tag_track("Neon One", Some("Ambient")),
            tag_track("Neon Two", Some("Ambient")),
            tag_track("Neon Three", None),
        ];
        let drafts: Vec<TagDraft> = tracks.iter().map(TagDraft::of_track).collect();
        assert_eq!(
            distinct_values(&drafts, 4, "(none)"),
            vec!["Ambient".to_owned(), "(none)".to_owned()]
        );
        assert_eq!(
            distinct_values(&drafts, 0, "(none)"),
            vec![
                "Neon One".to_owned(),
                "Neon Two".to_owned(),
                "Neon Three".to_owned()
            ]
        );
    }

    fn tag_track(title: &str, genre: Option<&str>) -> Track {
        Track::fresh_scan(
            TrackId(format!("/music/{title}.wav")),
            std::path::PathBuf::from(format!("/music/{title}.wav")),
            riff_backend::domain::TrackMetadata {
                title: Some(title.to_owned()),
                genre: genre.map(str::to_owned),
                ..riff_backend::domain::TrackMetadata::default()
            },
            None,
            None,
            None,
            None,
        )
    }
}
