//! The Fingerprint Pass control shared by the Duplicates pane and the
//! Settings → Library card: the phase, the counted progress bar, the
//! coverage-dependent primary action, the complete-scope re-check
//! confirmation, and the settled status line. One component, one density,
//! one outcome story.

use nsh_core::prelude::*;
use riff_backend::app::fingerprint_pass::FingerprintPhase;
use riff_backend::app::fingerprint_service::FingerprintCommand;
use riff_backend::app::views::DuplicateCoverage;
use riff_backend::domain::messages::{Key, LibraryKey, ShellKey};
use std::path::PathBuf;

use crate::screens::library::flagged::format_count;
use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_components::button::{self, Density, Weight};
use riff_gui_model::i18n::{tr, tr_args, tr_plural};
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

/// The pass action's label for the current coverage and running state.
/// Running is Cancel; otherwise an untouched scope starts the pass, an
/// incomplete one finishes it, and a complete one re-checks it with the
/// confirmation band.
#[must_use]
fn pass_label(coverage: &DuplicateCoverage, running: bool) -> Key {
    if running {
        ShellKey::SidebarCancel.into()
    } else if coverage.is_untouched() {
        LibraryKey::FindDuplicates.into()
    } else if !coverage.is_complete() {
        LibraryKey::AnalyzeRemaining.into()
    } else {
        LibraryKey::RecheckDuplicates.into()
    }
}

/// The coverage line: fingerprinted of total Tracks, waiting work, and the
/// Tracks that could not be decoded.
#[must_use]
pub fn coverage_line(coverage: &DuplicateCoverage) -> String {
    let pending = tr_plural(
        LibraryKey::DuplicatePendingCount,
        coverage.pending() as u64,
        &[],
    );
    let failed = tr_plural(LibraryKey::FailedAnalysisCount, coverage.failed as u64, &[]);
    tr_args(
        LibraryKey::CoverageDuplicateLine,
        &[
            ("analyzed", format_count(coverage.analyzed)),
            ("total", format_count(coverage.total)),
            ("pending", pending),
            ("failed", failed),
        ],
    )
}

/// The phase label shown while the pass runs.
#[must_use]
pub fn phase_label(phase: FingerprintPhase) -> Key {
    match phase {
        FingerprintPhase::Fingerprinting => LibraryKey::DuplicatePhaseFingerprinting.into(),
        FingerprintPhase::Matching => LibraryKey::DuplicatePhaseMatching.into(),
    }
}

/// Queue one pass for `scope`; `retry_failed` re-decodes only the scope's
/// unreadable Tracks.
pub(crate) fn submit_pass(model: Stored<UiModel>, scope: Option<PathBuf>, retry_failed: bool) {
    let command = if scope.is_none() && !retry_failed {
        FingerprintCommand::RunPass
    } else {
        FingerprintCommand::RunPassScoped {
            scope,
            retry_failed,
        }
    };
    model.with(|m| m.rt.fingerprints.submit(command));
}

/// The phase, progress bar, counted readout and Cancel while a pass runs;
/// the primary action and its re-check confirmation while it does not; and
/// the settled status line in both states.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::cast_precision_loss
)]
pub(crate) fn pass_control(
    model: Stored<UiModel>,
    state: UiState,
    coverage: &DuplicateCoverage,
    pass_id: &'static str,
    cancel_id: &'static str,
    progress_id: &'static str,
    scope: Option<PathBuf>,
    confirm: Signal<bool>,
) -> impl IntoElement {
    let palette = state.palette;
    let running = state.fingerprint_running.get();
    let mut column = view().w_full().flex_col().gap(px(tokens::SPACE_XS));
    if running {
        let (done, total) = state.fingerprint_progress.get();
        let phase = state.fingerprint_phase.get();
        let fraction = if total == 0 {
            0.0
        } else {
            (done as f32 / total as f32).clamp(0.0, 1.0)
        };
        column = column
            .child(
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .child(
                        text(tr(phase_label(phase)))
                            .role_label()
                            .text_color(move || palette.get().ink_2)
                            .test_id("duplicate-pass-phase"),
                    )
                    .child(
                        text(tr_args(
                            LibraryKey::DuplicatePassProgress,
                            &[("done", format_count(done)), ("total", format_count(total))],
                        ))
                        .flex_1()
                        .text_right()
                        .role_label()
                        .tabular_nums()
                        .text_color(move || palette.get().ink_3)
                        .test_id(progress_id),
                    ),
            )
            .child(
                view()
                    .w_full()
                    .h(px(4.0))
                    .rounded(px(2.0))
                    .bg(move || palette.get().surface_3)
                    .child(
                        view()
                            .h_full()
                            .rounded(px(2.0))
                            .w(relative(fraction))
                            .bg(move || palette.get().brand_primary),
                    ),
            )
            .child(button::text(
                palette,
                cancel_id,
                tr(ShellKey::SidebarCancel),
                tr(ShellKey::SidebarCancel),
                Weight::Secondary,
                Density::Standard,
                move || model.with(|m| m.rt.fingerprints.cancel()),
            ));
    } else {
        let complete = coverage.is_complete();
        let untouched = coverage.is_untouched();
        let scoped = scope.is_some();
        let label = if complete && !untouched {
            tr(LibraryKey::RecheckDuplicates)
        } else if scoped {
            if untouched {
                tr(LibraryKey::FindDuplicatesScoped)
            } else {
                tr(LibraryKey::AnalyzeRemainingScoped)
            }
        } else {
            tr(pass_label(coverage, false))
        };
        let submit_scope = scope.clone();
        column = column.child(button::text(
            palette,
            pass_id,
            label.clone(),
            label,
            Weight::Primary,
            Density::Standard,
            move || {
                if complete && !untouched && !confirm.get_untracked() {
                    confirm.set(true);
                } else {
                    submit_pass(model, submit_scope.clone(), false);
                    confirm.set(false);
                }
            },
        ));
        if confirm.get() {
            let confirm_scope = scope.clone();
            column = column.child(
                view()
                    .w_full()
                    .flex_col()
                    .gap(px(tokens::SPACE_XS))
                    .p(px(tokens::SPACE_SM))
                    .rounded(px(tokens::RADIUS_SM))
                    .bg(move || palette.get().surface_2)
                    .test_id("duplicate-recheck-band")
                    .child(
                        text(tr(LibraryKey::RecheckConfirm))
                            .role_label()
                            .text_color(move || palette.get().ink_2),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(tokens::SPACE_SM))
                            .child(button::text(
                                palette,
                                "duplicate-recheck-confirm",
                                tr(LibraryKey::RecheckAction),
                                tr(LibraryKey::RecheckAction),
                                Weight::Primary,
                                Density::Dense,
                                move || {
                                    submit_pass(model, confirm_scope.clone(), false);
                                    confirm.set(false);
                                },
                            ))
                            .child(button::text(
                                palette,
                                "duplicate-recheck-cancel",
                                tr(ShellKey::SidebarCancel),
                                tr(ShellKey::SidebarCancel),
                                Weight::Secondary,
                                Density::Dense,
                                move || confirm.set(false),
                            )),
                    ),
            );
        }
    }
    if let Some(status) = state.fingerprint_status.get() {
        column = column.child(
            text(status)
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("duplicate-pass-status"),
        );
    }
    column
}
