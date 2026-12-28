//! The Flagged Tracks tool tab: the read-only listing of every analyzed
//! Track that carries a Finding or a failed analysis, beside its left pane's
//! library-wide `Fidelity pass` controls.
//!
//! The shape is the Duplicates screen's: a controller pane over the shared
//! virtual Track rows, the rows read through the read seam's bounded-window
//! projection
//! ([`riff_backend::app::views::SessionViews::flagged_window`]) in the
//! store's canonical path order, a `FlaggedView` signal the pump and the
//! screen's own refresh effect both serve, and empty states chosen from
//! the coverage. What it deliberately does not have: every destructive
//! surface. The view offers
//! no delete, rename, move or tag action — the rows' Track menu is the
//! app's normal one — and no score, badge or severity colour anywhere:
//! findings are facts, so the header and the empty states are ink and
//! muted ink only.

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::fidelity_pass::FidelityCommand;
use riff_backend::app::store::FidelityCoverage;
use riff_backend::domain::messages::{LibraryKey, ModelKey};

use crate::bridge::UiModel;
use crate::bridge::rows::{row_of, track_row_of};
use crate::bridge::state::UiState;
use crate::components::loading;
use crate::i18n::{tr, tr_args, tr_plural};
use crate::screens::settings::{action_row, primary_row, section, status_line, toggle_row};
use crate::shell::Focus;
use riff_gui_nsh_components::empty_state;
use riff_gui_nsh_components::track_row::{RowMode, TrackRowView};
use riff_gui_nsh_theme::icons::Icon;
use riff_gui_nsh_theme::tokens;
use riff_gui_nsh_theme::type_roles::TypeRole;

/// The coverage's analyzed total: `ready + silent`, the header line's own
/// reading — a failed Track counts in `failed`, its own total, and never
/// here. The header line and the empty states share this one derivation.
fn analyzed(coverage: &FidelityCoverage) -> usize {
    coverage.ready + coverage.silent
}

/// The coverage line: the four counts as separate totals, thousands grouped
/// with commas — `3 flagged · 1,204 analyzed · 3 failed · 43 not analyzed`.
/// Flagged is its own total, never "flagged of analyzed": a failed Track
/// counts in both `flagged` and `failed`, and `analyzed` is `ready +
/// silent`, so no two of these numbers imply each other.
#[must_use]
pub fn coverage_line(coverage: &FidelityCoverage) -> String {
    let flagged = flagged_fragment(coverage.flagged);
    let analyzed = analyzed_fragment(analyzed(coverage));
    let failed = failed_fragment(coverage.failed);
    let not_analyzed = not_analyzed_fragment(coverage.unanalyzed);
    tr_args(
        LibraryKey::CoverageFlaggedLine,
        &[
            ("flagged", flagged),
            ("analyzed", analyzed),
            ("failed", failed),
            ("not_analyzed", not_analyzed),
        ],
    )
}

/// A grouped `%{value}` count rendered through a plural family.
fn counted_fragment(key: LibraryKey, count: usize) -> String {
    let value = format_count(count);
    tr_plural(key, count as u64, &[("value", value)])
}

fn flagged_fragment(count: usize) -> String {
    counted_fragment(LibraryKey::CoverageFlagged, count)
}

fn analyzed_fragment(count: usize) -> String {
    counted_fragment(LibraryKey::CoverageAnalyzed, count)
}

fn failed_fragment(count: usize) -> String {
    counted_fragment(LibraryKey::CoverageFailed, count)
}

fn not_analyzed_fragment(count: usize) -> String {
    counted_fragment(LibraryKey::CoverageNotAnalyzed, count)
}

/// The Fidelity pass coverage line: `No tracks in the library` when empty,
/// otherwise analyzed (`ready + silent`) of total with failed and flagged
/// counts beside it. A failed Track counts in both numbers: its analysis
/// failed and the pass flagged it.
fn fidelity_coverage_line(coverage: &FidelityCoverage) -> String {
    if coverage.total == 0 {
        return tr(LibraryKey::NoTracksInLibrary);
    }
    tr_args(
        LibraryKey::CoverageFidelityLine,
        &[
            ("analyzed", format_count(coverage.ready + coverage.silent)),
            ("total", format_count(coverage.total)),
            ("failed", failed_fragment(coverage.failed)),
            ("flagged", flagged_fragment(coverage.flagged)),
        ],
    )
}

/// Group a count's digits in thousands with commas.
pub(crate) fn format_count(value: usize) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// The Flagged Tracks left pane: the library-wide Fidelity pass's status and
/// run controls moved out of Settings, so starting, cancelling and watching
/// a pass sits beside the list it fills.
pub(crate) fn pane(model: Stored<UiModel>, state: UiState, _focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    crate::shell::sidebar::pane_shell(
        palette,
        "flagged-pane",
        scroll()
            .flex_1()
            .flex_col()
            .gap(px(tokens::SPACE_LG))
            .test_id("left-pane-rows")
            .child(dynamic(move || {
                view()
                    .w_full()
                    .test_id("flagged-fidelity")
                    .child(fidelity_pass_card(model, state))
                    .into_element()
            })),
    )
}

/// The library-wide Fidelity Pass: what it measures, how much of the Library
/// is measured, and its run controls. Moved from Settings → Advanced to the
/// Flagged Tracks pane; the inner test ids stay stable for the pass itself.
#[allow(
    clippy::too_many_lines,
    reason = "one card builder holds the coverage, toggles and pass controls"
)]
fn fidelity_pass_card(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let coverage = move || {
        let _ = state.fidelity_revision.get();
        let _ = state.library_revision.get();
        model.with(|m| m.rt.session_views.fidelity_coverage())
    };
    let fidelity_prefs = move || {
        let _ = state.settings.get();
        model.with(|m| m.rt.library.lock_or_recover().fidelity_prefs)
    };
    let progress = move || {
        let (done, total) = state.fidelity_progress.get();
        if total == 0 {
            String::new()
        } else {
            format!("{done}/{total}")
        }
    };
    let running = move || {
        let _ = state.fidelity_progress.get();
        model.with(|m| m.rt.fidelity.is_running())
    };
    section(
        state,
        "settings-advanced-fidelity",
        LibraryKey::FidelityPassTitle,
        [
            view()
                .py(px(tokens::SPACE_SM))
                .child(
                    text(tr(LibraryKey::FidelityPassBlurb))
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .into_element(),
            dynamic(move || {
                let line = fidelity_coverage_line(&coverage());
                text(line)
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("settings-fidelity-coverage")
                    .into_element()
            })
            .into_element(),
            toggle_row(
                state,
                "settings-fidelity-after-scan",
                LibraryKey::AnalyzeAfterScan,
                LibraryKey::AnalyzeAfterScanDetail,
                move || fidelity_prefs().analyze_after_scan,
                move |on| {
                    model.with(|m| {
                        m.rt.library
                            .lock_or_recover()
                            .fidelity_prefs
                            .analyze_after_scan = on;
                    });
                },
            )
            .into_element(),
            toggle_row(
                state,
                "settings-fidelity-force",
                LibraryKey::ReanalyzeTracks,
                LibraryKey::ReanalyzeTracksDetail,
                move || state.fidelity_force.get(),
                move |on| state.fidelity_force.set(on),
            )
            .into_element(),
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(tokens::SPACE_MD))
                .py(px(tokens::SPACE_SM))
                .child(action_row(
                    state,
                    "settings-fidelity-start",
                    LibraryKey::StartPass,
                    move || start_fidelity_pass(model, state),
                ))
                .child(action_row(
                    state,
                    "settings-fidelity-cancel",
                    LibraryKey::CancelPass,
                    move || model.with(|m| m.rt.fidelity.cancel()),
                ))
                .child(
                    text(progress)
                        .role_label()
                        .text_color(move || palette.get().ink_3)
                        .test_id("settings-fidelity-progress"),
                )
                .children(running().then(|| {
                    text(tr(LibraryKey::Running))
                        .role_label()
                        .text_color(move || palette.get().brand_ink)
                }))
                .into_element(),
            dynamic(move || {
                let Some(status) = state.fidelity_status.get() else {
                    return view().into_element();
                };
                view()
                    .pb(px(tokens::SPACE_SM))
                    .child(status_line(
                        palette,
                        Some(status),
                        "settings-fidelity-status",
                    ))
                    .into_element()
            })
            .into_element(),
        ],
    )
    .into_element()
}

/// Submit a library-wide Fidelity pass with the session-only force switch.
fn start_fidelity_pass(model: Stored<UiModel>, state: UiState) {
    let force = state.fidelity_force.get_untracked();
    model.with(|m| {
        m.rt.fidelity.submit(FidelityCommand::LibraryWide { force });
    });
}

/// The stage: the coverage header over the listing, beside the inspector.
/// The screen's own refresh effect rides the two generation signals and the
/// pump's revision bump — opening, a tab return, a committed Passport batch
/// and a Library mutation each re-read the header through the same cached
/// coverage read the pump serves, and the equality absorbs the no-op
/// re-serves.
pub fn screen(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    let list = element_ref();
    let viewport_height = signal(0.0_f32);
    crate::shell::reveal_focused_row(
        focus,
        list,
        || 0,
        move || state.flagged.get().coverage.flagged,
    );
    {
        effect(move || {
            let _ = state.library_revision.get();
            let _ = state.fidelity_revision.get();
            let _ = state.flagged_revision.get();
            let view = model.with(|m| crate::model::refresh_flagged_view(&mut m.rt.session_views));
            if state.flagged.get_untracked() != view {
                state.flagged.set(view);
            }
        });
    }
    let revision = state.flagged_revision;
    let empty = loading::or_empty(
        palette,
        viewport_height,
        move || {
            let view = state.flagged.get();
            !view.loaded && !view.read_failed
        },
        move || {
            if state.flagged.get().read_failed {
                read_error_block(palette).into_element()
            } else {
                empty_block(model, state)
            }
        },
    );
    let listing = nsh_core::element::list(
        move || {
            let _ = revision.get();
            state.flagged.get().coverage.flagged
        },
        move |at| {
            // The index is read INSIDE the bindings (P0 correction 12): a
            // cell's row must follow the cell, not the build's copy. The
            // revision rides the copied handle beside the read (a read
            // inside the borrow subscribes nothing), so a pump or effect
            // refresh re-resolves every visible row — the clamp when rows
            // leave is the count dropping, and a row past it answers blank
            // for one frame.
            let index = at.index();
            let revision = revision;
            let facts = move || {
                let _ = revision.get();
                let track = model.with(|m| m.rt.session_views.flagged_window(index));
                track.map_or_else(
                    || TrackRowView::blank(index),
                    |track| track_row_of(model, &track, index),
                )
            };
            row_of(model, state, RowMode::Library, 0, facts, focus, None)
        },
    )
    .estimated_item_size(px(tokens::ROW_H))
    .flex_1()
    .element_ref(&list)
    .test_id("flagged-tracks")
    .on_layout(move |bounds: &Bounds<Points>| {
        viewport_height.set(bounds.size.height.0);
    })
    .empty(empty);
    let header = view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .pb(px(tokens::SPACE_SM))
        .child(
            text(tr(ModelKey::TabFlagged))
                .role_headline()
                .text_color(move || palette.get().ink)
                .test_id("flagged-title"),
        )
        .child(
            text(move || coverage_line(&state.flagged.get().coverage))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("flagged-coverage"),
        );
    // The stage shell with the header strip above the listing, under this
    // screen's own stage id (the track stages share `library-stage`; the
    // Duplicates stage carries its own the same way).
    let column = view()
        .flex_1()
        .flex_col()
        .p(px(tokens::SPACE_LG))
        .child(header)
        .child(listing);
    crate::screens::library::browse::stage_frame(palette, "flagged-stage", column)
}

/// The loaded empty state: what the coverage says the space is. An empty
/// Library is the standard empty-Library copy; nothing analyzed never
/// claims a clean result; a clean result names the part not analyzed. A
/// flagged count with no rows on screen is a failed read's degrade — the
/// last good page stays, so no state is invented for it.
fn empty_block(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let projection = state.flagged.get();
    let coverage = projection.coverage;
    if state.sidebar.get().tracks == 0 {
        // The standard empty-Library state — the flat stage's own copy,
        // first-run action pair included: the Flagged Tracks tab opens the
        // same state the All Tracks listing shows.
        return crate::screens::library::search::empty_state_for_with_action_glyph(
            palette,
            Icon::ListMusic,
            move || state.search.get(),
            (
                LibraryKey::NoTracksYet,
                crate::screens::library::ADD_FOLDER_HINT,
            ),
            (
                LibraryKey::NoMatchingTracks,
                LibraryKey::NothingInLibraryMatches,
            ),
            move || crate::screens::library::empty_actions(model, state),
        )
        .into_element();
    }
    if analyzed(&coverage) == 0 {
        // Nothing analyzed yet: do not claim there are no flags. The pass
        // controls live in this tab's pane; the action is the same submit.
        return empty_state::state_with_action(
            palette,
            tr(LibraryKey::NothingAnalyzedYet),
            || tr(LibraryKey::RunFidelityPassHint),
            move || {
                primary_row(
                    state,
                    "flagged-start-pass",
                    LibraryKey::StartPass,
                    move || {
                        start_fidelity_pass(model, state);
                    },
                )
                .into_element()
            },
        )
        .into_element();
    }
    if coverage.flagged == 0 {
        let hint = if coverage.unanalyzed > 0 {
            LibraryKey::NoFlagsFoundUnanalyzedHint
        } else {
            LibraryKey::NoFlagsFoundHint
        };
        return empty_state::state_with_glyph(
            palette,
            Icon::TriangleAlert,
            tr(LibraryKey::NoFlaggedTracks),
            move || tr(hint),
        )
        .into_element();
    }
    // Rows are expected but none are in hand: the read behind the count
    // failed and the projection kept its last good window. The header
    // already says what the coverage is; the listing answers nothing here.
    view().into_element()
}

/// The read-error state: the coverage read failed and nothing was ever
/// cached, so the listing has no page to keep and the header no facts. A
/// muted-ink block in the empty slot with no control of its own; the next
/// read that answers clears it.
fn read_error_block(palette: Signal<riff_gui_nsh_theme::Palette>) -> impl IntoElement {
    view()
        .flex_1()
        .flex_col()
        .test_id("flagged-read-error")
        .child(empty_state::state_with_glyph(
            palette,
            Icon::TriangleAlert,
            tr(LibraryKey::FlaggedReadErrorTitle),
            || tr(LibraryKey::FlaggedReadErrorHint),
        ))
}
