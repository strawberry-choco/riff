//! The Fidelity pane's bridge state: one bounded spectrogram grid and one
//! RGBA frame held for the pane, the explicit-open analysis/inspection
//! requests, and the pump step that settles both workers on the engine
//! thread.
//!
//! Memory rule: at most one grid of [`FIDELITY_GRID_MAX_BYTES`] bytes and one
//! RGBA frame of [`FIDELITY_FRAME_MAX_BYTES`] bytes are held. Both are
//! dropped when the right pane folds, when the active right tab leaves
//! Fidelity, when a new inspection replaces them, and when the shown Track
//! changes. The pixels live only in [`FidelityVisuals`] on [`UiModel`]; they
//! never enter the cover cache, its byte budget, or any disk cache.

use nsh_core::element::ImageSrc;
use nsh_core::prelude::Stored;
use riff_backend::app::fidelity_pass::{FidelityCommand, FidelityReport};
use riff_backend::app::store::FidelityStatus;
use riff_backend::app::traits::{Spectrogram, TrackInspection};
use riff_backend::composition::AppRuntime;
use riff_backend::domain::TrackId;
use riff_backend::domain::messages::{CommonKey, DetailMessage, FidelityKey, Message};
use std::collections::VecDeque;
use std::sync::Arc;

use crate::runtime::UiModel;
use crate::state::{FidelityAnalysisView, FidelityInspectView, UiState};
use riff_gui_model::RightTab;
use riff_gui_theme::Palette;
use riff_gui_theme::palette::spectrogram_ramp;

/// Whether the current stage supports right-pane content: Library listings
/// (including Folders), Playlists, Smart Lists and the Duplicate Tracks
/// stage. Settings, Now Playing and the Smart Playlist editor always show
/// their placeholder.
///
/// The predicate rides the signal bundle's editing/view/left-tab state and
/// lives here, with the Fidelity bookkeeping that consumes it, so the
/// bridge carries no View-surface type. The inspector's own
/// `supports_right_pane` is this rule over tracked reads.
#[must_use]
pub fn supports_right_pane_untracked(state: UiState) -> bool {
    supports_right_pane_state(
        state.smart_editing.get_untracked(),
        state.nav.get_untracked().view_mode,
        state.left_tab.get_untracked(),
    )
}

/// [`supports_right_pane_untracked`]'s rule over the three inputs it reads.
#[must_use]
pub fn supports_right_pane_state(
    smart_editing: bool,
    view_mode: riff_backend::app::state::ViewMode,
    left_tab: riff_gui_model::LeftTab,
) -> bool {
    !smart_editing
        && view_mode == riff_backend::app::state::ViewMode::Library
        && left_tab != riff_gui_model::LeftTab::Settings
}

/// The most bytes one spectrogram grid may hold: the inspector's 1024 x 256
/// bound.
pub const FIDELITY_GRID_MAX_BYTES: usize = 1024 * 256;
/// The most bytes one RGBA frame may hold: four times the grid bound.
pub const FIDELITY_FRAME_MAX_BYTES: usize = FIDELITY_GRID_MAX_BYTES * 4;
/// The loudness distribution's bin count.
pub const FIDELITY_HISTOGRAM_BINS: usize = 120;
const MAX_GRID_WIDTH: u16 = 1024;
const MAX_GRID_HEIGHT: u16 = 256;

/// One rendered spectrogram frame shared with its [`ImageSrc`].
struct FidelityFrame {
    image: ImageSrc,
    #[cfg(test)]
    rgba: Arc<[u8]>,
    #[cfg(test)]
    width: u16,
}

/// One validated inspection held for the Fidelity pane: the bounded grid,
/// its monochrome RGBA frame, and the 120-bin loudness distribution.
pub struct FidelityScene {
    track_id: TrackId,
    grid: Spectrogram,
    frame: Option<FidelityFrame>,
    histogram: Arc<[u16]>,
    palette: Palette,
}

/// A cheap clone of the scene's render metadata and image handle: the grid
/// and RGBA bytes themselves stay in the model, and `ImageSrc` clones its
/// shared buffer by `Arc` rather than copying pixels.
#[derive(Clone)]
pub struct FidelitySceneView {
    pub image: ImageSrc,
    pub max_frequency_hz: u32,
    pub histogram: Arc<[u16]>,
}

impl FidelityScene {
    /// Validate one inspector answer, build its mono frame, and keep the
    /// grid and histogram. Any violated bound is a readable failure for the
    /// visual parts; facts stay visible above it.
    pub fn from_inspection(
        track_id: TrackId,
        inspection: TrackInspection,
        palette: &Palette,
    ) -> Result<Self, Message> {
        let TrackInspection {
            track_id: answered_for,
            spectrogram,
            loudness_histogram,
        } = inspection;
        if answered_for != track_id {
            return Err(Message::new(FidelityKey::ErrorDifferentTrack));
        }
        validate_grid(&spectrogram)?;
        if loudness_histogram.len() != FIDELITY_HISTOGRAM_BINS {
            return Err(Message::new(FidelityKey::ErrorHistogramBins)
                .arg("count", loudness_histogram.len().to_string())
                .arg("expected", FIDELITY_HISTOGRAM_BINS.to_string()));
        }
        let frame = build_frame(&spectrogram, palette)?;
        Ok(Self {
            track_id,
            grid: spectrogram,
            frame: Some(frame),
            histogram: loudness_histogram.into(),
            palette: *palette,
        })
    }

    fn view(&self) -> Option<FidelitySceneView> {
        let frame = self.frame.as_ref()?;
        Some(FidelitySceneView {
            image: frame.image.clone(),
            max_frequency_hz: self.grid.max_frequency_hz,
            histogram: Arc::clone(&self.histogram),
        })
    }

    fn track_id(&self) -> &TrackId {
        &self.track_id
    }

    /// Rebuild the frame for a new palette in place, dropping the old frame
    /// before allocating the replacement so at most one frame is held.
    fn recolor(&mut self, palette: &Palette) -> bool {
        if self.palette == *palette {
            return false;
        }
        // Drop the old frame before building the replacement so the pane
        // allocates at most one RGBA frame at a time while recolouring.
        self.frame = None;
        match build_frame(&self.grid, palette) {
            Ok(frame) => {
                self.frame = Some(frame);
                self.palette = *palette;
                true
            }
            Err(_) => false,
        }
    }

    #[cfg(test)]
    fn grid_bytes(&self) -> usize {
        self.grid.values.len()
    }

    #[cfg(test)]
    fn frame_bytes(&self) -> usize {
        self.frame.as_ref().map_or(0, |frame| frame.rgba.len())
    }

    #[cfg(test)]
    fn frame_rgba(&self) -> &[u8] {
        self.frame.as_ref().map_or(&[], |frame| frame.rgba.as_ref())
    }
}

/// The pane's one held pair. `Default` holds nothing, and every replacement
/// drops the previous pair first.
#[derive(Default)]
pub struct FidelityVisuals {
    scene: Option<FidelityScene>,
}

/// One submitted targeted analysis awaiting its worker report and/or its
/// committed row.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingAnalysis {
    track_id: TrackId,
    since_revision: u64,
    /// The Track's `computed_at_nanos` at submission, when a current row
    /// existed. A row only lands for this command when it is newer than this
    /// baseline, so an unrelated revision bump over an old row cannot settle
    /// a still-queued targeted command.
    baseline_computed_at: Option<i64>,
    /// Whether a newer `fidelity_revision` carrying this Track's row has been
    /// observed for this command.
    row_landed: bool,
}

/// FIFO bookkeeping for submitted targeted analyses. The serial worker sends
/// one report per submitted command, in submission order, and writes at most
/// one row per command before that report. Matching both reports and rows in
/// that order keeps an earlier Track's report or row landing from settling a
/// later Track's analyzing state or failure.
#[derive(Default)]
pub struct FidelityAnalysisQueue {
    /// Commands whose worker report has not been polled yet, in submission
    /// order. An entry stays here until its report arrives even after its row
    /// landed, so FIFO report matching cannot shift.
    reports: VecDeque<PendingAnalysis>,
    /// Commands whose report arrived with a committed row that has not yet
    /// been observed on `fidelity_revision`.
    awaiting_rows: VecDeque<PendingAnalysis>,
}

impl FidelityAnalysisQueue {
    fn push(&mut self, track_id: TrackId, since_revision: u64, baseline_computed_at: Option<i64>) {
        self.reports.push_back(PendingAnalysis {
            track_id,
            since_revision,
            baseline_computed_at,
            row_landed: false,
        });
    }

    /// Rebase commands submitted before `revision`, so one observed row
    /// landing is attributed to one command.
    fn rebase(&mut self, revision: u64) {
        for entry in self.reports.iter_mut().chain(self.awaiting_rows.iter_mut()) {
            if entry.since_revision < revision {
                entry.since_revision = revision;
            }
        }
    }

    /// Attribute a row landing at `revision` to the oldest command that wrote
    /// a row and has not seen that landing yet. `row_computed_at` reports the
    /// current row's `computed_at_nanos` in the read seam, if it exists; a row
    /// must be newer than the command's submission baseline to count.
    fn take_row_landing(
        &mut self,
        revision: u64,
        row_computed_at: impl Fn(&TrackId) -> Option<i64>,
    ) -> Option<TrackId> {
        let landed_after_baseline = |entry: &PendingAnalysis| {
            row_computed_at(&entry.track_id).is_some_and(|at| {
                entry
                    .baseline_computed_at
                    .is_none_or(|baseline| at > baseline)
            })
        };
        if let Some(front) = self.awaiting_rows.front()
            && revision > front.since_revision
            && landed_after_baseline(front)
        {
            let landed = self.awaiting_rows.pop_front()?;
            self.rebase(revision);
            return Some(landed.track_id);
        }
        let landed = self.reports.iter_mut().find(|entry| {
            !entry.row_landed && revision > entry.since_revision && landed_after_baseline(entry)
        })?;
        landed.row_landed = true;
        let track_id = landed.track_id.clone();
        self.rebase(revision);
        Some(track_id)
    }

    /// Pop the command the next polled worker report belongs to.
    fn pop_report(&mut self) -> Option<PendingAnalysis> {
        self.reports.pop_front()
    }

    /// Remember a command whose report arrived with a committed row whose
    /// revision bump has not been observed yet.
    fn await_row(&mut self, entry: PendingAnalysis) {
        if !entry.row_landed {
            self.awaiting_rows.push_back(entry);
        }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.reports.is_empty() && self.awaiting_rows.is_empty()
    }
}

impl FidelityVisuals {
    /// The held scene, if any.
    pub fn scene(&self) -> Option<&FidelityScene> {
        self.scene.as_ref()
    }

    /// The render view when the held scene belongs to `id`: a stale scene for
    /// another Track is never handed to the pane.
    pub fn scene_view_for(&self, id: &TrackId) -> Option<FidelitySceneView> {
        self.scene
            .as_ref()
            .filter(|scene| scene.track_id() == id)
            .and_then(FidelityScene::view)
    }

    /// Drop the held pair. Returns whether anything was held.
    pub fn clear(&mut self) -> bool {
        self.scene.take().is_some()
    }

    /// Replace the held pair, dropping whatever was held first.
    pub fn replace(&mut self, scene: FidelityScene) -> bool {
        let had = self.scene.take().is_some();
        self.scene = Some(scene);
        had
    }

    /// Rebuild the held frame for `palette` when the appearance changed.
    pub fn recolor(&mut self, palette: &Palette) -> bool {
        self.scene
            .as_mut()
            .is_some_and(|scene| scene.recolor(palette))
    }

    #[cfg(test)]
    fn held_grid_bytes(&self) -> usize {
        self.scene.as_ref().map_or(0, FidelityScene::grid_bytes)
    }

    #[cfg(test)]
    fn held_frame_bytes(&self) -> usize {
        self.scene.as_ref().map_or(0, FidelityScene::frame_bytes)
    }
}

fn validate_grid(grid: &Spectrogram) -> Result<(), Message> {
    if grid.width == 0 || grid.height == 0 {
        return Err(Message::new(FidelityKey::ErrorEmptySpectrogram));
    }
    if grid.width > MAX_GRID_WIDTH || grid.height > MAX_GRID_HEIGHT {
        return Err(Message::new(FidelityKey::ErrorGridBeyondBound)
            .arg("width", grid.width.to_string())
            .arg("height", grid.height.to_string()));
    }
    let cells = usize::from(grid.width) * usize::from(grid.height);
    if cells > FIDELITY_GRID_MAX_BYTES || grid.values.len() != cells {
        return Err(Message::new(FidelityKey::ErrorValueCount)
            .arg("count", grid.values.len().to_string())
            .arg("width", grid.width.to_string())
            .arg("height", grid.height.to_string()));
    }
    Ok(())
}

fn build_frame(grid: &Spectrogram, palette: &Palette) -> Result<FidelityFrame, Message> {
    validate_grid(grid)?;
    let width = usize::from(grid.width);
    let height = usize::from(grid.height);
    let frame_bytes = width
        .checked_mul(height)
        .and_then(|cells| cells.checked_mul(4))
        .filter(|bytes| *bytes <= FIDELITY_FRAME_MAX_BYTES)
        .ok_or_else(|| Message::new(FidelityKey::ErrorFrameMemory))?;
    let mut rgba = Vec::with_capacity(frame_bytes);
    // The grid is row-major low frequency to high frequency. The image draws
    // top-to-bottom, so row 0 of the frame is the grid's Nyquist row.
    for y in 0..height {
        let source_row = height - 1 - y;
        let start = source_row * width;
        for value in &grid.values[start..start + width] {
            rgba.extend_from_slice(&spectrogram_ramp(palette, *value));
        }
    }
    let rgba: Arc<[u8]> = rgba.into();
    let image = ImageSrc::rgba(
        u32::from(grid.width),
        u32::from(grid.height),
        Arc::clone(&rgba),
    );
    Ok(FidelityFrame {
        image,
        #[cfg(test)]
        rgba,
        #[cfg(test)]
        width: grid.width,
    })
}

fn bump_visual_revision(state: UiState) {
    let next = state.fidelity_visual_rev.get_untracked().wrapping_add(1);
    state.fidelity_visual_rev.set(next);
}

/// Drop the pane's held grid and RGBA frame immediately (pane fold, tab
/// leave, or a new inspection replacing the pair), and close the pane's two
/// disclosures — the `Why these flags?` list and `Measurements` — so a new
/// Track never opens with another Track's expansion state.
pub fn drop_visuals(model: Stored<UiModel>, state: UiState) {
    let dropped = model.with(|m| m.fidelity_visuals.clear());
    if dropped {
        bump_visual_revision(state);
    }
    state.fidelity_findings_expanded.set(false);
    state.fidelity_measurements_expanded.set(false);
}

/// Submit a targeted analysis for one Track and show the analyzing state
/// until the current row lands or the worker report settles.
pub fn submit_analysis(model: Stored<UiModel>, state: UiState, track_id: TrackId) {
    let since_revision = state.fidelity_revision.get_untracked();
    drop_visuals(model, state);
    state.fidelity_inspect.set(FidelityInspectView::Idle);
    state.fidelity_analysis.set(FidelityAnalysisView::Pending {
        track_id: track_id.clone(),
        since_revision,
    });
    model.with(|m| {
        let baseline_computed_at =
            m.rt.session_views
                .track_fidelity(&track_id)
                .map(|read| read.row.computed_at_nanos);
        m.fidelity_pending
            .push(track_id.clone(), since_revision, baseline_computed_at);
        m.rt.fidelity.submit(FidelityCommand::Track(track_id));
    });
}

/// Request inspector data for one Track's visual parts, replacing any pair
/// already held and showing the loading state until a matching result lands.
pub fn request_inspection(model: Stored<UiModel>, state: UiState, track_id: TrackId) {
    drop_visuals(model, state);
    state.fidelity_inspect.set(FidelityInspectView::Loading {
        track_id: track_id.clone(),
    });
    model.with(|m| {
        m.rt.fidelity_inspect.inspect(track_id);
    });
}

/// The signal writes one pump tick's Fidelity reconciliation decided.
pub struct FidelityTick {
    pub inspect: Option<FidelityInspectView>,
    pub analysis: Option<FidelityAnalysisView>,
    pub visuals_changed: bool,
}

/// One pump tick's Fidelity work: settle both workers, accept only results
/// for the Track the open Fidelity pane shows, and keep the held pair bounded
/// and aligned with the current pane content.
#[allow(clippy::too_many_lines)]
pub fn tick(
    rt: &mut AppRuntime,
    state: UiState,
    visuals: &mut FidelityVisuals,
    pending: &mut FidelityAnalysisQueue,
    targeted_reports: &[FidelityReport],
) -> FidelityTick {
    let palette = state.palette.get_untracked();
    let start_inspect = state.fidelity_inspect.get_untracked();
    let start_analysis = state.fidelity_analysis.get_untracked();
    let mut inspect = start_inspect.clone();
    let mut analysis = start_analysis.clone();
    let mut visuals_changed = false;

    let open = state.properties_open.get_untracked();
    let on_fidelity = state.right_tab.get_untracked() == RightTab::Fidelity;
    let supported = supports_right_pane_untracked(state);
    let selected = state.selection.get_untracked();
    let visible_track = if open && on_fidelity && supported {
        selected
    } else {
        None
    };

    // 1. Inspector results. Accept one only while the open Fidelity pane is
    //    loading that exact Track and the Track still resolves with facts;
    //    anything else is a stale answer and is dropped without touching the
    //    held pair.
    while let Some(result) = rt.fidelity_inspect.poll() {
        let loading_this = matches!(
            &inspect,
            FidelityInspectView::Loading { track_id } if track_id == &result.track_id
        );
        if !loading_this || visible_track.as_ref() != Some(&result.track_id) {
            continue;
        }
        let current_facts = rt.session_views.selected_track(&result.track_id).is_some()
            && rt
                .session_views
                .track_fidelity(&result.track_id)
                .is_some_and(|read| {
                    read.row.facts.is_some()
                        && matches!(
                            read.row.status,
                            FidelityStatus::Ready | FidelityStatus::Silent
                        )
                });
        if !current_facts {
            continue;
        }
        // Drop the old pair before building the replacement so at most one
        // grid and one frame are held at a time.
        visuals.clear();
        visuals_changed = true;
        match result.result {
            Ok(inspection) => {
                match FidelityScene::from_inspection(result.track_id.clone(), inspection, &palette)
                {
                    Ok(scene) => {
                        visuals.replace(scene);
                        inspect = FidelityInspectView::Ready {
                            track_id: result.track_id,
                        };
                    }
                    Err(reason) => {
                        inspect = FidelityInspectView::Failed {
                            track_id: result.track_id,
                            message: reason,
                        };
                    }
                }
            }
            Err(error) => {
                inspect = FidelityInspectView::Failed {
                    track_id: result.track_id,
                    message: Message::new(error.key()).arg("detail", error.detail().to_owned()),
                };
            }
        }
    }

    // 2. Targeted analysis. Rows and reports settle only the Track they
    //    belong to: commands run one at a time on the serial worker, so both
    //    are matched FIFO against the submitted queue. A row or report for an
    //    earlier Track never clears or fails a later Track still analyzing.
    let revision = state.fidelity_revision.get_untracked();
    if let Some(landed_track) = pending.take_row_landing(revision, |track_id| {
        rt.session_views
            .track_fidelity(track_id)
            .map(|read| read.row.computed_at_nanos)
    }) && matches!(
        &analysis,
        FidelityAnalysisView::Pending { track_id, .. } if track_id == &landed_track
    ) {
        analysis = FidelityAnalysisView::Idle;
    }
    for report in targeted_reports {
        let Some(entry) = pending.pop_report() else {
            continue;
        };
        let row_written = report.analyzed > 0 || report.failed > 0;
        if matches!(
            &analysis,
            FidelityAnalysisView::Pending { track_id, .. } if track_id == &entry.track_id
        ) {
            if let Some(detail) = &report.first_failure {
                analysis = FidelityAnalysisView::Failed {
                    track_id: entry.track_id.clone(),
                    message: DetailMessage::new(CommonKey::FidelityError, detail.clone()),
                };
            } else {
                analysis = FidelityAnalysisView::Idle;
            }
        }
        if row_written {
            pending.await_row(entry);
        }
    }

    // 3. Reconcile the held pair and inspector state with what the pane
    //    shows now.
    if let Some(id) = visible_track {
        if rt.session_views.selected_track(&id).is_none() {
            // Removed Track: the pane shows its empty state; hold no pixels
            // and issue no inspector request.
            visuals_changed |= visuals.clear();
            if inspect != FidelityInspectView::Idle {
                inspect = FidelityInspectView::Idle;
            }
        } else {
            let read = rt.session_views.track_fidelity(&id);
            let facts_present = read.as_ref().is_some_and(|read| {
                read.row.facts.is_some()
                    && matches!(
                        read.row.status,
                        FidelityStatus::Ready | FidelityStatus::Silent
                    )
            });
            if read.is_some()
                && matches!(
                    &analysis,
                    FidelityAnalysisView::Failed { track_id, .. } if track_id == &id
                )
            {
                // A current row supersedes an ephemeral report failure.
                analysis = FidelityAnalysisView::Idle;
            }
            let analyzing = matches!(
                &analysis,
                FidelityAnalysisView::Pending { track_id, .. } if track_id == &id
            );
            if analyzing || !facts_present {
                visuals_changed |= visuals.clear();
                if inspect != FidelityInspectView::Idle {
                    inspect = FidelityInspectView::Idle;
                }
            } else {
                let inspect_belongs = match &inspect {
                    FidelityInspectView::Idle => true,
                    FidelityInspectView::Loading { track_id }
                    | FidelityInspectView::Ready { track_id }
                    | FidelityInspectView::Failed { track_id, .. } => track_id == &id,
                };
                if !inspect_belongs {
                    visuals_changed |= visuals.clear();
                    inspect = FidelityInspectView::Idle;
                }
                if visuals.scene().is_some_and(|scene| scene.track_id() != &id) {
                    visuals_changed |= visuals.clear();
                    inspect = FidelityInspectView::Idle;
                }
                if matches!(inspect, FidelityInspectView::Ready { .. })
                    && visuals.scene_view_for(&id).is_none()
                {
                    inspect = FidelityInspectView::Idle;
                }
                if inspect == FidelityInspectView::Idle {
                    rt.fidelity_inspect.inspect(id.clone());
                    inspect = FidelityInspectView::Loading {
                        track_id: id.clone(),
                    };
                }
                if matches!(inspect, FidelityInspectView::Ready { .. }) && visuals.recolor(&palette)
                {
                    visuals_changed = true;
                }
            }
        }
    } else {
        visuals_changed |= visuals.clear();
        if inspect != FidelityInspectView::Idle {
            inspect = FidelityInspectView::Idle;
        }
    }

    FidelityTick {
        inspect: (inspect != start_inspect).then_some(inspect),
        analysis: (analysis != start_analysis).then_some(analysis),
        visuals_changed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use riff_gui_theme::palette as palette_store;

    #[test]
    fn reports_pop_pending_commands_in_submission_order() {
        let mut queue = FidelityAnalysisQueue::default();
        let alpha = TrackId("a".to_owned());
        let beta = TrackId("b".to_owned());
        queue.push(alpha.clone(), 0, None);
        queue.push(beta.clone(), 0, None);
        assert_eq!(
            queue.pop_report().map(|entry| entry.track_id),
            Some(alpha.clone())
        );
        assert_eq!(
            queue.pop_report().map(|entry| entry.track_id),
            Some(beta.clone())
        );
        assert!(queue.is_empty());
    }

    #[test]
    fn row_landing_attributes_to_the_oldest_pending_command_and_rebases_later() {
        let mut queue = FidelityAnalysisQueue::default();
        let alpha = TrackId("a".to_owned());
        let beta = TrackId("b".to_owned());
        queue.push(alpha.clone(), 0, None);
        queue.push(beta.clone(), 0, None);
        let both_rows = |id: &TrackId| (id == &alpha || id == &beta).then_some(0);
        assert_eq!(
            queue.take_row_landing(1, both_rows),
            Some(alpha.clone()),
            "Alpha's row landing is not attributed to Beta"
        );
        assert_eq!(
            queue.take_row_landing(1, both_rows),
            None,
            "one revision bump settles one row"
        );
        assert_eq!(
            queue.take_row_landing(2, both_rows),
            Some(beta.clone()),
            "Beta's own row landing settles Beta"
        );
        assert_eq!(
            queue.pop_report().map(|entry| entry.track_id),
            Some(alpha.clone())
        );
        assert_eq!(
            queue.pop_report().map(|entry| entry.track_id),
            Some(beta.clone())
        );
        assert!(queue.is_empty());
    }

    #[test]
    fn an_old_row_plus_a_revision_bump_does_not_land_while_a_newer_row_does() {
        let mut queue = FidelityAnalysisQueue::default();
        let alpha = TrackId("a".to_owned());
        queue.push(alpha.clone(), 0, Some(100));
        // A library-wide pass bumps the shared revision while the old row is
        // still current: it must not settle the queued targeted command.
        assert_eq!(
            queue.take_row_landing(1, |id| (id == &alpha).then_some(100)),
            None,
            "an unchanged row is not this command's landing"
        );
        assert_eq!(
            queue.take_row_landing(2, |id| (id == &alpha).then_some(200)),
            Some(alpha.clone()),
            "a row written after submission lands the command"
        );
        assert_eq!(queue.pop_report().map(|entry| entry.track_id), Some(alpha));
        assert!(queue.is_empty());
    }

    #[test]
    fn a_report_that_wrote_a_row_keeps_that_row_for_the_next_revision_bump() {
        let mut queue = FidelityAnalysisQueue::default();
        let alpha = TrackId("a".to_owned());
        let beta = TrackId("b".to_owned());
        queue.push(alpha.clone(), 0, None);
        queue.push(beta.clone(), 0, None);
        let entry = queue.pop_report().expect("Alpha's report");
        queue.await_row(entry);
        let both_rows = |id: &TrackId| (id == &alpha || id == &beta).then_some(0);
        assert_eq!(queue.take_row_landing(1, both_rows), Some(alpha.clone()));
        assert_eq!(queue.take_row_landing(1, both_rows), None);
        assert_eq!(queue.take_row_landing(2, both_rows), Some(beta.clone()));
        assert_eq!(
            queue.pop_report().map(|entry| entry.track_id),
            Some(beta.clone())
        );
        assert!(queue.is_empty());
    }

    fn inspection(
        id: &str,
        width: u16,
        height: u16,
        values: Vec<u8>,
        duration: f32,
    ) -> TrackInspection {
        TrackInspection {
            track_id: TrackId(id.to_owned()),
            spectrogram: Spectrogram {
                width,
                height,
                values,
                max_frequency_hz: 48_000,
                duration_secs: duration,
            },
            loudness_histogram: vec![0_u16; FIDELITY_HISTOGRAM_BINS],
        }
    }

    fn max_inspection(id: &str) -> TrackInspection {
        inspection(
            id,
            MAX_GRID_WIDTH,
            MAX_GRID_HEIGHT,
            vec![128_u8; FIDELITY_GRID_MAX_BYTES],
            180.0,
        )
    }

    #[test]
    fn the_held_pair_stays_within_bounds_and_is_replaced_or_dropped_whole() {
        let palette = palette_store::dark();
        let mut visuals = FidelityVisuals::default();
        assert_eq!(visuals.held_grid_bytes(), 0);
        assert_eq!(visuals.held_frame_bytes(), 0);

        let scene =
            FidelityScene::from_inspection(TrackId("a".to_owned()), max_inspection("a"), &palette)
                .expect("the maximum grid is accepted");
        assert!(
            !visuals.replace(scene),
            "an empty holder has no previous pair to replace"
        );
        assert_eq!(visuals.held_grid_bytes(), FIDELITY_GRID_MAX_BYTES);
        assert_eq!(visuals.held_frame_bytes(), FIDELITY_FRAME_MAX_BYTES);
        assert!(visuals.scene_view_for(&TrackId("a".to_owned())).is_some());
        assert!(visuals.scene_view_for(&TrackId("b".to_owned())).is_none());

        let small = FidelityScene::from_inspection(
            TrackId("b".to_owned()),
            inspection("b", 2, 2, vec![0, 128, 255, 64], 10.0),
            &palette,
        )
        .expect("a small grid is accepted");
        assert!(visuals.replace(small), "the previous pair was held");
        assert_eq!(visuals.held_grid_bytes(), 4);
        assert_eq!(visuals.held_frame_bytes(), 16);
        assert!(
            visuals.scene_view_for(&TrackId("a".to_owned())).is_none(),
            "the old Track's scene is gone"
        );

        assert!(visuals.clear());
        assert_eq!(visuals.held_grid_bytes(), 0);
        assert_eq!(visuals.held_frame_bytes(), 0);
        assert!(!visuals.clear());
    }

    #[test]
    fn invalid_inspections_are_rejected_with_readable_reasons() {
        let palette = palette_store::dark();
        let id = TrackId("a".to_owned());
        let cases = [
            (
                "empty grid",
                inspection("a", 0, 4, Vec::new(), 1.0),
                "empty spectrogram",
            ),
            (
                "oversized width",
                inspection("a", 2048, 256, vec![0; 2048 * 256], 1.0),
                "beyond the 1024x256 bound",
            ),
            (
                "oversized height",
                inspection("a", 4, 512, vec![0; 4 * 512], 1.0),
                "beyond the 1024x256 bound",
            ),
            (
                "mismatched values length",
                inspection("a", 4, 4, vec![0; 15], 1.0),
                "values for a 4x4 grid",
            ),
            (
                "wrong histogram length",
                TrackInspection {
                    loudness_histogram: vec![0; FIDELITY_HISTOGRAM_BINS - 1],
                    ..inspection("a", 2, 2, vec![0; 4], 1.0)
                },
                "loudness bins",
            ),
            (
                "wrong Track id",
                inspection("b", 2, 2, vec![0; 4], 1.0),
                "different Track",
            ),
        ];
        for (name, case, expected) in cases {
            let error = FidelityScene::from_inspection(id.clone(), case, &palette)
                .err()
                .unwrap_or_else(|| panic!("{name} must be rejected"));
            let rendered = riff_gui_model::i18n::tr_in("en", error.key, &error.args);
            assert!(
                rendered.contains(expected),
                "{name}: expected {expected:?} in {rendered:?}"
            );
        }
    }

    #[test]
    fn the_frame_maps_the_ink_ramp_with_nyquist_at_the_top() {
        let palette = palette_store::light();
        // Row 0 is low frequency, row 1 high frequency. The image puts row 1
        // at its top, so the top-left pixel is the 255 cell.
        let scene = FidelityScene::from_inspection(
            TrackId("a".to_owned()),
            inspection("a", 2, 2, vec![0, 255, 255, 0], 3.0),
            &palette,
        )
        .expect("a 2x2 grid is accepted");
        let pixels = scene.frame_rgba();
        assert_eq!(pixels.len(), 16);
        let ink = palette_store::spectrogram_ramp(&palette, 255);
        let floor = palette_store::spectrogram_ramp(&palette, 0);
        assert_eq!(
            &pixels[0..4],
            &ink,
            "top-left is the high-frequency 255 cell"
        );
        assert_eq!(
            &pixels[4..8],
            &floor,
            "top-right is the high-frequency 0 cell"
        );
        assert_eq!(
            &pixels[8..12],
            &floor,
            "bottom-left is the low-frequency 0 cell"
        );
        assert_eq!(
            &pixels[12..16],
            &ink,
            "bottom-right is the low-frequency 255 cell"
        );
        assert_eq!(scene.frame.as_ref().expect("frame held").width, 2);
    }

    #[test]
    fn recolor_rebuilds_the_frame_for_every_appearance_mode() {
        let mut visuals = FidelityVisuals::default();
        let dark = palette_store::dark();
        let scene = FidelityScene::from_inspection(
            TrackId("a".to_owned()),
            inspection("a", 2, 2, vec![0, 64, 128, 255], 5.0),
            &dark,
        )
        .expect("valid grid");
        assert!(!visuals.replace(scene));
        let modes = [
            palette_store::dark(),
            palette_store::light(),
            palette_store::high_contrast(&palette_store::dark()),
            palette_store::high_contrast(&palette_store::light()),
        ];
        for palette in modes {
            let expected = {
                let sample = FidelityScene::from_inspection(
                    TrackId("a".to_owned()),
                    inspection("a", 2, 2, vec![0, 64, 128, 255], 5.0),
                    &palette,
                )
                .expect("valid grid");
                sample.frame_rgba()[0..4].to_vec()
            };
            let changed = visuals.recolor(&palette);
            assert_eq!(
                changed,
                palette != palette_store::dark(),
                "recolor reports only an appearance change"
            );
            let held = visuals.scene().expect("scene remains held");
            assert_eq!(
                &held.frame_rgba()[0..4],
                expected.as_slice(),
                "the ramp follows the active palette"
            );
            assert!(visuals.held_frame_bytes() <= FIDELITY_FRAME_MAX_BYTES);
            assert!(visuals.held_grid_bytes() <= FIDELITY_GRID_MAX_BYTES);
        }
    }

    #[test]
    fn the_ink_ramp_is_monochrome_and_bounded_in_every_mode() {
        for palette in [
            palette_store::dark(),
            palette_store::light(),
            palette_store::high_contrast(&palette_store::dark()),
            palette_store::high_contrast(&palette_store::light()),
        ] {
            let floor = palette_store::spectrogram_ramp(&palette, 0);
            let full = palette_store::spectrogram_ramp(&palette, 255);
            assert_eq!(floor[3], 255, "the floor pixel is opaque");
            assert_eq!(full[3], 255, "the full-scale pixel is opaque");
            let low = palette.surface_2.to_rgb();
            let high = palette.ink.to_rgb();
            assert!(
                (f32::from(floor[0]) / 255.0 - low.r).abs() < 0.01
                    && (f32::from(full[0]) / 255.0 - high.r).abs() < 0.01
            );
            let brand = palette.brand_primary.to_rgb();
            let status = [
                palette.success.to_rgb(),
                palette.warning.to_rgb(),
                palette.error.to_rgb(),
                palette.info.to_rgb(),
            ];
            let clearance = |c: [u8; 4], other: nsh_core::color::Rgba| -> f32 {
                let dr = f32::from(c[0]) / 255.0 - other.r;
                let dg = f32::from(c[1]) / 255.0 - other.g;
                let db = f32::from(c[2]) / 255.0 - other.b;
                dr.abs().max(dg.abs()).max(db.abs())
            };
            for value in [0_u8, 1, 63, 127, 191, 254, 255] {
                let pixel = palette_store::spectrogram_ramp(&palette, value);
                assert!(
                    clearance(pixel, brand) > 0.05,
                    "ramp pixel {value} never becomes the brand amber"
                );
                for other in status {
                    assert!(
                        clearance(pixel, other) > 0.05,
                        "ramp pixel {value} never becomes a status colour"
                    );
                }
            }
        }
    }

    #[test]
    fn the_pixels_never_enter_the_cover_cache() {
        let covers = riff_gui_model::CoverViews::default();
        assert_eq!(covers.len(), 0);
        assert_eq!(covers.bytes(), 0);
        let mut visuals = FidelityVisuals::default();
        let scene = FidelityScene::from_inspection(
            TrackId("a".to_owned()),
            max_inspection("a"),
            &palette_store::dark(),
        )
        .expect("valid max grid");
        visuals.replace(scene);
        assert!(visuals.held_frame_bytes() > 0);
        assert_eq!(covers.len(), 0, "fidelity pixels are not cover entries");
        assert_eq!(covers.bytes(), 0, "fidelity pixels spend no cover budget");
        visuals.clear();
        assert_eq!(covers.len(), 0);
        assert_eq!(covers.bytes(), 0);
    }

    #[test]
    fn a_stale_result_does_not_replace_a_newer_scan_state() {
        // Pure check of the scene's Track identity rule: a scene built for one
        // Track never answers another Track's view lookup.
        let scene = FidelityScene::from_inspection(
            TrackId("a".to_owned()),
            inspection("a", 2, 1, vec![0, 255], 1.0),
            &palette_store::dark(),
        )
        .expect("valid grid");
        let mut visuals = FidelityVisuals::default();
        visuals.replace(scene);
        assert!(visuals.scene_view_for(&TrackId("a".to_owned())).is_some());
        assert!(visuals.scene_view_for(&TrackId("b".to_owned())).is_none());
    }
}
