//! Shared Fidelity presentation: the one row derivation every Fidelity
//! surface reads — the measured rows, the finding sentences and the flags
//! view — plus the fact formatting the Properties `FIDELITY` section and
//! the Fidelity pane both draw. Kept out of either screen so every surface
//! reads one rule.

use nsh_core::prelude::*;
use riff_backend::app::Finding;
use riff_backend::app::store::{
    AudioCodec, FidelityFacts, FidelityStatus, IntegrityOutcome, TrackFidelity,
};
use riff_backend::domain::messages::{CommonKey, FidelityKey, Key, LibraryKey, ShellKey};

use riff_gui_components::button::{self, Density, Weight};
use riff_gui_components::time;
use riff_gui_components::track_row::text_tooltip;
use riff_gui_model::i18n::{tr, tr_args, tr_plural};
use riff_gui_theme::Palette;
use riff_gui_theme::icons::{Icon, icon};
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

/// Whether a row reads as ordinary measurement copy or as finding evidence:
/// an evidence row paints the palette's finding ink with a leading alert
/// marker, so a flagged row is scannable without colour-only reliance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FindingState {
    /// An ordinary measured or state row.
    Clean,
    /// A row that carries finding evidence.
    Finding,
}

/// One Fidelity row: the muted label over a body value. `muted` marks a
/// state word or missing fact (painted `ink_3`); every fact reads `ink`.
/// `finding` marks a row that doubles as finding evidence: its value reads
/// the finding ink with a leading alert marker, its label `ink_2`. The
/// label is a translation key rendered in the active locale; the tooltip
/// carries the short definition or the full value. `id` is the row's
/// stable name, the seam a finding lifts its evidence onto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FidelityRowId {
    /// The codec, bit depth, bitrate, sample rate and channels line.
    Format,
    /// The integrated loudness line.
    Loudness,
    /// The true peak line.
    TruePeak,
    /// The loudness range line.
    LoudnessRange,
    /// The peak-to-loudness ratio line.
    PeakToLoudness,
    /// The clipped-samples line, lossless codecs only.
    Clipping,
    /// The measured bandwidth line.
    Bandwidth,
    /// The measured effective bit depth line.
    EffectiveBitDepth,
    /// The checksum/integrity state line.
    Integrity,
    /// The file size and length line.
    File,
    /// The cutoff stability share line.
    CutoffStability,
    /// The cutoff spread line.
    CutoffSpread,
    /// A failed analysis's single state line.
    Status,
}

/// One Fidelity row: the muted label over a body value. `muted` marks a
/// state word or missing fact (painted `ink_3`); every fact reads `ink`.
/// `finding` marks a row that doubles as finding evidence: its value reads
/// the finding ink with a leading alert marker, its label `ink_2`. The
/// label is a translation key rendered in the active locale; the tooltip
/// carries the short definition or the full value. `id` is the row's
/// stable name, the seam a finding lifts its evidence onto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FidelityRow {
    pub id: FidelityRowId,
    pub label: Key,
    pub value: String,
    pub muted: bool,
    pub tooltip: String,
    pub finding: FindingState,
}

/// The derived rows one surface's Fidelity section shows for one stored
/// Passport row: the painted rows, the row's findings for the flags block,
/// and the row's status so a caller can render its own failed or
/// unanalyzed state around them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FidelityRowModel {
    pub rows: Vec<FidelityRow>,
    pub flags: Vec<Finding>,
    pub status: FidelityStatus,
}

/// One finding rendered as one line: the evidence sentence, the detail
/// sentence where the finding's kind carries one, the rule line where a
/// provenance rule fired, and the alternative-cause note for the two
/// provenance findings a band-limited master can imitate.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FindingLine {
    pub sentence: String,
    pub detail: Option<String>,
    pub rule: Option<String>,
    pub note: Option<String>,
}

/// The findings view one surface's flags section shows for one stored
/// Passport row: nothing at all, the no-flags note, or one line per
/// finding.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FlagsView {
    /// A failed row: no flags block; the surface renders its failure state.
    None,
    /// A facts row with no finding: the no-flags note and, for narrow-band
    /// material, the abstention note derived from the facts.
    Clean {
        /// The abstention note, when the rules abstained instead of firing.
        abstention: Option<String>,
    },
    /// A facts row's findings, one line each.
    Findings(Vec<FindingLine>),
}

/// The test ids one surface's Fidelity rows carry.
#[derive(Clone, Copy)]
pub(crate) struct FidelityRowIds {
    pub row: &'static str,
    pub label: &'static str,
    pub value: &'static str,
    pub tooltip: &'static str,
}

/// One Fidelity row: muted label over the body value, truncating with the
/// full tooltip in the shared bubble. A state word or missing fact is
/// `ink_3`; a fact is `ink`; finding evidence reads the finding ink with a
/// leading alert marker and its label in `ink_2`.
pub(crate) fn row(
    palette: Signal<Palette>,
    row: FidelityRow,
    ids: FidelityRowIds,
) -> impl IntoElement {
    let FidelityRow {
        label,
        value,
        muted,
        tooltip,
        finding,
        ..
    } = row;
    let shown = value;
    let value_text = move || shown.clone();
    let value_color = move || {
        let palette = palette.get();
        match finding {
            FindingState::Clean if muted => palette.ink_3,
            FindingState::Clean => palette.ink,
            FindingState::Finding => palette.finding_ink,
        }
    };
    let value: AnyElement = match finding {
        FindingState::Clean => text(value_text)
            .role_body()
            .truncate()
            .text_color(value_color)
            .test_id(ids.value)
            .tooltip(text_tooltip(palette, ids.tooltip, tooltip).into_element())
            .into_element(),
        FindingState::Finding => view()
            .flex_row()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .child(view().w(px(tokens::ICON_MICRO)).flex_shrink_0().child(icon(
                Icon::TriangleAlert,
                tokens::ICON_MICRO,
                move || palette.get().finding_ink,
            )))
            .child(
                text(value_text)
                    .flex_1()
                    .min_w(px(0.0))
                    .role_body()
                    .truncate()
                    .text_color(value_color)
                    .test_id(ids.value)
                    .tooltip(text_tooltip(palette, ids.tooltip, tooltip).into_element()),
            )
            .into_element(),
    };
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .test_id(ids.row)
        .child(
            text(tr(label))
                .role_label()
                .text_color(move || {
                    let palette = palette.get();
                    match finding {
                        FindingState::Clean => palette.ink_3,
                        FindingState::Finding => palette.ink_2,
                    }
                })
                .test_id(ids.label),
        )
        .child(value)
}

/// The optional library-wide action a placeholder carries: the button's test
/// id and the closure it runs.
pub(crate) struct PlaceholderAction {
    /// The button's stable name, the seam a test presses.
    pub id: &'static str,
    /// What the button runs when pressed.
    pub on_start: Box<dyn Fn()>,
}

/// The no-selection placeholder: the audio-lines glyph over the `Select
/// track` title and the hint, centered in the surface, with an optional
/// library-wide action below them for the surfaces that offer one. `title_id`
/// names the title for tests.
pub(crate) fn placeholder(
    palette: Signal<Palette>,
    title_id: &'static str,
    action: Option<PlaceholderAction>,
) -> impl IntoElement {
    let action = action.map(|PlaceholderAction { id, on_start }| {
        button::text(
            palette,
            id,
            tr(LibraryKey::StartPass),
            tr(LibraryKey::StartPass),
            Weight::Secondary,
            Density::Dense,
            on_start,
        )
        .into_element()
    });
    view()
        .flex_1()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(tokens::SPACE_SM))
        .child(icon(Icon::AudioLines, tokens::ICON_INLINE, move || {
            palette.get().ink_3
        }))
        .child(
            text(tr(ShellKey::InspectorSelectTrack))
                .role_body()
                .text_center()
                .max_w(px(tokens::EMPTY_TEXT_MAX_W))
                .text_color(move || palette.get().ink_2)
                .test_id(title_id),
        )
        .child(
            text(tr(FidelityKey::PlaceholderHint))
                .role_label()
                .text_center()
                .max_w(px(tokens::EMPTY_TEXT_MAX_W))
                .text_color(move || palette.get().ink_3),
        )
        .children(action)
}

/// The one evidence sentence for a finding, in the active locale. The
/// sample rate converts truncation frame counts into `m:ss` durations; only
/// a facts-carrying row can hold a `Truncated` finding, so a zero rate
/// (nothing to convert against) reads as `0:00`.
pub(crate) fn finding_sentence(finding: &Finding, sample_rate_hz: u32) -> String {
    match finding {
        Finding::Clipped { samples, runs } => {
            let samples = tr_plural(FidelityKey::CountSamples, *samples, &[]);
            let runs = tr_plural(FidelityKey::CountRuns, *runs, &[]);
            tr_args(
                FidelityKey::FindingClipped,
                &[("samples", samples), ("runs", runs)],
            )
        }
        Finding::IntegrityMismatch => tr(FidelityKey::FindingIntegrityMismatch),
        Finding::Truncated {
            decoded_frames,
            expected_frames,
        } => tr_args(
            FidelityKey::FindingTruncated,
            &[
                ("decoded", duration_mmss(*decoded_frames, sample_rate_hz)),
                ("expected", duration_mmss(*expected_frames, sample_rate_hz)),
            ],
        ),
        Finding::PossibleTranscode {
            sources, cutoff_hz, ..
        } => match sources {
            riff_backend::app::fidelity::TranscodeSource::Deep => {
                tr(FidelityKey::FindingPossibleTranscodeDeep)
            }
            riff_backend::app::fidelity::TranscodeSource::SpectrumAndDeep => tr_args(
                FidelityKey::FindingPossibleTranscodeSpectrumAndDeep,
                &[(
                    "cutoff",
                    format!("{:.1}", cutoff_hz.unwrap_or_default() / 1000.0),
                )],
            ),
            riff_backend::app::fidelity::TranscodeSource::Spectrum => tr_args(
                FidelityKey::FindingPossibleTranscode,
                &[(
                    "cutoff",
                    format!("{:.1}", cutoff_hz.unwrap_or_default() / 1000.0),
                )],
            ),
        },
        Finding::PossibleMixedSources => tr(FidelityKey::FindingPossibleMixedSources),
        Finding::PossibleUpscale {
            bandwidth_hz,
            sample_rate,
        } => tr_args(
            FidelityKey::FindingPossibleUpscale,
            &[
                ("cutoff", format!("{:.1}", bandwidth_hz / 1000.0)),
                ("rate", (sample_rate / 1000).to_string()),
            ],
        ),
        Finding::PossibleNarrowBand { cutoff_hz, .. } => tr_args(
            FidelityKey::FindingPossibleNarrowBand,
            &[("cutoff", format!("{:.1}", cutoff_hz / 1000.0))],
        ),
        Finding::PossibleInflatedBitDepth {
            declared_bits,
            effective_bits,
        } => tr_args(
            FidelityKey::FindingPossibleInflatedBitDepth,
            &[
                ("declared", declared_bits.to_string()),
                ("effective", effective_bits.to_string()),
            ],
        ),
        Finding::Unreadable { reason } => tr_args(
            FidelityKey::FindingUnreadable,
            &[("reason", reason.clone())],
        ),
    }
}

/// The finding's second line where its kind carries one: the checksum
/// mismatch's consequence, the transcode rule's expected band, the upscale
/// rule's expectation, or the inflated bit depth's arithmetic. The sample
/// rate states the transcode detail's `rate` and `nyquist` — the finding
/// itself measures only the cutoff. Direct measurements (`Clipped`,
/// `Truncated`) and a failure (`Unreadable`) state their case in the
/// sentence alone.
pub(crate) fn finding_detail(finding: &Finding, sample_rate_hz: u32) -> Option<String> {
    match finding {
        Finding::IntegrityMismatch => Some(tr(FidelityKey::FindingIntegrityMismatchDetail)),
        Finding::PossibleTranscode { sources, .. } => Some(match sources {
            riff_backend::app::fidelity::TranscodeSource::Deep => {
                tr(FidelityKey::FindingPossibleTranscodeDeepDetail)
            }
            riff_backend::app::fidelity::TranscodeSource::SpectrumAndDeep => {
                tr(FidelityKey::FindingPossibleTranscodeSpectrumAndDeepDetail)
            }
            riff_backend::app::fidelity::TranscodeSource::Spectrum => tr_args(
                FidelityKey::FindingPossibleTranscodeDetail,
                &[
                    ("rate", (sample_rate_hz / 1000).to_string()),
                    (
                        "nyquist",
                        format!("{:.1}", f64::from(sample_rate_hz) / 2000.0),
                    ),
                ],
            ),
        }),
        Finding::PossibleMixedSources => Some(tr(FidelityKey::FindingPossibleMixedSourcesDetail)),
        Finding::PossibleUpscale { sample_rate, .. } => Some(tr_args(
            FidelityKey::FindingPossibleUpscaleDetail,
            &[("rate", (sample_rate / 1000).to_string())],
        )),
        Finding::PossibleNarrowBand { cutoff_hz, reason } => Some(match reason {
            riff_backend::app::fidelity::NarrowBandReason::AmbiguityBand => tr_args(
                FidelityKey::FindingPossibleNarrowBandAmbiguityDetail,
                &[("cutoff", format!("{:.1}", cutoff_hz / 1000.0))],
            ),
            riff_backend::app::fidelity::NarrowBandReason::NarrowedWithoutStableSteepWall => {
                tr_args(
                    FidelityKey::FindingPossibleNarrowBandNarrowedDetail,
                    &[("cutoff", format!("{:.1}", cutoff_hz / 1000.0))],
                )
            }
        }),
        Finding::PossibleInflatedBitDepth {
            declared_bits,
            effective_bits,
        } => Some(tr_args(
            FidelityKey::FindingPossibleInflatedBitDepthDetail,
            &[
                ("declared", declared_bits.to_string()),
                ("effective", effective_bits.to_string()),
            ],
        )),
        Finding::Clipped { .. } | Finding::Truncated { .. } | Finding::Unreadable { .. } => None,
    }
}

/// A frame count as an `m:ss` duration at the row's sample rate; a zero
/// rate (no facts to convert against) reads as `0:00`.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)] // frame counts fit f64 below 2^53; floor bounds total
fn duration_mmss(frames: u64, sample_rate_hz: u32) -> String {
    let seconds = if sample_rate_hz == 0 {
        0.0
    } else {
        frames as f64 / f64::from(sample_rate_hz)
    };
    let total = seconds.floor() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

/// The rows one stored Passport row paints: a failed row its single status
/// row with the stored reason as the tooltip, a Ready row all ten measured
/// rows, a Silent row the format, integrity and file rows. A Ready or
/// Silent row without facts (or a missing row upstream) derives nothing —
/// the caller renders its own unanalyzed state. On a facts row the
/// findings become the model's flags and lift their evidence rows to
/// [`FindingState::Finding`]: a clipping finding the Clipping row, an
/// integrity mismatch the Integrity row, a truncation the File row, a
/// transcode or upscale the Bandwidth row, an inflated bit depth the
/// `EffectiveBitDepth` row. The direct facts are marked too, findings or
/// not: clipped samples on a lossless codec and a checksum mismatch are
/// evidence even before a finding lands upstream. The File row reads the
/// Track's duration, never the inspection grid.
pub(crate) fn rows_for(
    row: &TrackFidelity,
    findings: &[Finding],
    track_duration: Option<std::time::Duration>,
) -> FidelityRowModel {
    let model = |rows: Vec<FidelityRow>, flags: Vec<Finding>| FidelityRowModel {
        rows,
        flags,
        status: row.status,
    };
    match (row.status, row.facts.as_ref()) {
        (FidelityStatus::Failed, _) => {
            let tooltip = row
                .error
                .clone()
                .filter(|reason| !reason.is_empty())
                .unwrap_or_else(|| tr(ShellKey::InspectorAnalysisFailed));
            model(
                vec![FidelityRow {
                    id: FidelityRowId::Status,
                    label: ShellKey::InspectorStatus.into(),
                    value: tr(ShellKey::InspectorCouldNotAnalyze),
                    muted: true,
                    tooltip,
                    finding: FindingState::Clean,
                }],
                Vec::new(),
            )
        }
        (FidelityStatus::Ready, Some(facts)) => {
            let mut rows = ready_rows(facts, row.source_len, track_duration);
            mark_findings(&mut rows, facts, findings);
            model(rows, findings.to_vec())
        }
        (FidelityStatus::Silent, Some(facts)) => {
            let mut rows = silent_rows(facts, row.source_len, track_duration);
            mark_findings(&mut rows, facts, findings);
            model(rows, findings.to_vec())
        }
        (FidelityStatus::Ready | FidelityStatus::Silent, None) => model(Vec::new(), Vec::new()),
    }
}

/// Lifts the evidence rows of one facts row to [`FindingState::Finding`]:
/// each finding to the row that measures it, and the direct facts
/// (`clipped_samples` on a lossless codec, an integrity mismatch) even
/// when no finding has landed upstream yet. `Unreadable` names no single
/// row, so it marks none.
fn mark_findings(rows: &mut [FidelityRow], facts: &FidelityFacts, findings: &[Finding]) {
    let mut finding_rows = |ids: &[FidelityRowId]| {
        for id in ids {
            if let Some(target) = rows.iter_mut().find(|row| row.id == *id) {
                target.finding = FindingState::Finding;
            }
        }
    };
    for finding in findings {
        match finding {
            Finding::Clipped { .. } => finding_rows(&[FidelityRowId::Clipping]),
            Finding::IntegrityMismatch => finding_rows(&[FidelityRowId::Integrity]),
            Finding::Truncated { .. } => finding_rows(&[FidelityRowId::File]),
            Finding::PossibleTranscode { .. }
            | Finding::PossibleUpscale { .. }
            | Finding::PossibleNarrowBand { .. } => {
                finding_rows(&[FidelityRowId::Bandwidth, FidelityRowId::CutoffStability]);
            }
            Finding::PossibleMixedSources => {
                finding_rows(&[FidelityRowId::Bandwidth]);
            }
            Finding::PossibleInflatedBitDepth { .. } => {
                finding_rows(&[FidelityRowId::EffectiveBitDepth]);
            }
            Finding::Unreadable { .. } => {}
        }
    }
    if facts.codec.is_lossless() && facts.clipped_samples > 0 {
        finding_rows(&[FidelityRowId::Clipping]);
    }
    if facts.integrity == IntegrityOutcome::Mismatch {
        finding_rows(&[FidelityRowId::Integrity]);
    }
}

/// The rule line for a provenance finding: the conditions the fired rule
/// requires, stated with the thresholds read from the rule constants, over
/// the values measured on this file. The dead-zone share is not a field of
/// [`Finding`], so it comes from the row's facts. Direct measurements and
/// the unreadable state carry no rule line.
pub(crate) fn finding_rule(finding: &Finding, facts: Option<&FidelityFacts>) -> Option<String> {
    let dead_zone_share = facts.and_then(|facts| facts.dead_zone_share);
    match finding {
        Finding::PossibleTranscode {
            sources,
            cutoff_hz,
            edge_db_per_octave,
        } => {
            match sources {
                riff_backend::app::fidelity::TranscodeSource::Deep => {
                    Some(tr(FidelityKey::FindingPossibleTranscodeDeepRule))
                }
                riff_backend::app::fidelity::TranscodeSource::SpectrumAndDeep => Some(
                    transcode_rule(*cutoff_hz, *edge_db_per_octave, dead_zone_share, true),
                ),
                riff_backend::app::fidelity::TranscodeSource::Spectrum
                    if edge_db_per_octave.is_none() =>
                {
                    Some(transcode_hole_rule(
                        *cutoff_hz,
                        dead_zone_share,
                        facts.and_then(|facts| facts.spectral_hole_density),
                    ))
                }
                riff_backend::app::fidelity::TranscodeSource::Spectrum => Some(transcode_rule(
                    *cutoff_hz,
                    *edge_db_per_octave,
                    dead_zone_share,
                    false,
                )),
            }
        }
        Finding::PossibleMixedSources => Some(tr(FidelityKey::FindingPossibleMixedSourcesRule)),
        Finding::PossibleUpscale {
            bandwidth_hz,
            sample_rate,
        } => Some(tr_args(
            FidelityKey::FindingPossibleUpscaleRule,
            &[
                (
                    "band_limit",
                    trimmed(riff_backend::app::fidelity::UPSCALE_MAX_BANDWIDTH_HZ / 1000.0),
                ),
                (
                    "nyquist_share",
                    percent(riff_backend::app::fidelity::UPSCALE_MAX_BANDWIDTH_FRACTION_OF_NYQUIST),
                ),
                (
                    "share_limit",
                    percent(riff_backend::app::fidelity::UPSCALE_MIN_DEAD_ZONE_SHARE),
                ),
                ("bandwidth", format!("{:.1}", bandwidth_hz / 1000.0)),
                ("rate", (sample_rate / 1000).to_string()),
                (
                    "share",
                    dead_zone_share.map_or_else(|| tr(ShellKey::InspectorNotMeasured), percent),
                ),
            ],
        )),
        Finding::PossibleInflatedBitDepth {
            declared_bits,
            effective_bits,
        } => {
            let baseline = riff_backend::app::fidelity::INFLATED_BASELINE_BITS.to_string();
            Some(tr_args(
                FidelityKey::FindingPossibleInflatedBitDepthRule,
                &[
                    ("baseline", baseline),
                    ("declared", declared_bits.to_string()),
                    ("effective", effective_bits.to_string()),
                ],
            ))
        }
        Finding::PossibleNarrowBand { cutoff_hz, reason } => {
            Some(narrow_band_rule(*cutoff_hz, *reason))
        }
        Finding::Clipped { .. }
        | Finding::IntegrityMismatch
        | Finding::Truncated { .. }
        | Finding::Unreadable { .. } => None,
    }
}

/// The `PossibleTranscode` rule line over the measured cutoff and the row's
/// dead-zone share. When the deep verification also fired (`deep`), the
/// spectrum-and-deep sentence is used; otherwise the spectrum-only sentence.
fn transcode_rule(
    cutoff_hz: Option<f64>,
    edge_db_per_octave: Option<f64>,
    dead_zone_share: Option<f64>,
    deep: bool,
) -> String {
    let cutoff = format!("{:.1}", cutoff_hz.unwrap_or_default() / 1000.0);
    let share = dead_zone_share.map_or_else(|| tr(ShellKey::InspectorNotMeasured), percent);
    let cutoff_limit = trimmed(riff_backend::app::fidelity::TRANSCODE_CUTOFF_HZ / 1000.0);
    let edge_limit = trimmed(riff_backend::app::fidelity::TRANSCODE_MIN_EDGE_DB_PER_OCTAVE);
    let share_limit = percent(riff_backend::app::fidelity::TRANSCODE_MIN_DEAD_ZONE_SHARE);
    let edge = format!("{:.1}", edge_db_per_octave.unwrap_or_default());
    if deep {
        tr_args(
            FidelityKey::FindingPossibleTranscodeSpectrumAndDeepRule,
            &[
                ("cutoff_limit", cutoff_limit),
                ("edge_limit", edge_limit),
                ("share_limit", share_limit),
                ("cutoff", cutoff),
                ("edge", edge),
                ("share", share),
            ],
        )
    } else {
        tr_args(
            FidelityKey::FindingPossibleTranscodeRule,
            &[
                ("cutoff_limit", cutoff_limit),
                ("edge_limit", edge_limit),
                ("share_limit", share_limit),
                ("cutoff", cutoff),
                ("edge", edge),
                ("share", share),
            ],
        )
    }
}

/// The `PossibleTranscode` rule line when the spectrum rule fired through
/// the spectral-hole alternate route (no steep measured edge): the hole
/// density threshold and the measured cutoff, dead-zone share and hole
/// density, instead of a fabricated edge value.
fn transcode_hole_rule(
    cutoff_hz: Option<f64>,
    dead_zone_share: Option<f64>,
    hole_density: Option<f64>,
) -> String {
    let cutoff = format!("{:.1}", cutoff_hz.unwrap_or_default() / 1000.0);
    let share = dead_zone_share.map_or_else(|| tr(ShellKey::InspectorNotMeasured), percent);
    let holes = hole_density.map_or_else(|| tr(ShellKey::InspectorNotMeasured), percent);
    tr_args(
        FidelityKey::FindingPossibleTranscodeHoleRule,
        &[
            (
                "cutoff_limit",
                trimmed(riff_backend::app::fidelity::TRANSCODE_CUTOFF_HZ / 1000.0),
            ),
            (
                "hole_limit",
                percent(riff_backend::app::fidelity::TRANSCODE_MIN_HOLE_DENSITY),
            ),
            (
                "share_limit",
                percent(riff_backend::app::fidelity::TRANSCODE_MIN_DEAD_ZONE_SHARE),
            ),
            ("cutoff", cutoff),
            ("share", share),
            ("holes", holes),
        ],
    )
}

/// The `PossibleNarrowBand` rule line: the ambiguity band's edges or the
/// narrowed-without-wall conditions, over the measured cutoff.
fn narrow_band_rule(
    cutoff_hz: f64,
    reason: riff_backend::app::fidelity::NarrowBandReason,
) -> String {
    let cutoff = format!("{:.1}", cutoff_hz / 1000.0);
    match reason {
        riff_backend::app::fidelity::NarrowBandReason::AmbiguityBand => tr_args(
            FidelityKey::FindingPossibleNarrowBandAmbiguityRule,
            &[
                (
                    "low",
                    trimmed(riff_backend::app::fidelity::TRANSCODE_CUTOFF_HZ / 1000.0),
                ),
                (
                    "high",
                    trimmed(riff_backend::app::fidelity::NARROW_BAND_AMBIGUITY_TOP_HZ / 1000.0),
                ),
                ("cutoff", cutoff),
            ],
        ),
        riff_backend::app::fidelity::NarrowBandReason::NarrowedWithoutStableSteepWall => tr_args(
            FidelityKey::FindingPossibleNarrowBandNarrowedRule,
            &[
                (
                    "cutoff_limit",
                    trimmed(riff_backend::app::fidelity::TRANSCODE_CUTOFF_HZ / 1000.0),
                ),
                (
                    "floor_limit",
                    trimmed(riff_backend::app::fidelity::NARROW_BAND_FLOOR_HZ / 1000.0),
                ),
                (
                    "edge_limit",
                    trimmed(riff_backend::app::fidelity::TRANSCODE_MIN_EDGE_DB_PER_OCTAVE),
                ),
                (
                    "share_limit",
                    percent(riff_backend::app::fidelity::TRANSCODE_MIN_DEAD_ZONE_SHARE),
                ),
                ("cutoff", cutoff),
            ],
        ),
    }
}

/// The alternative-cause note for the two provenance findings a genuinely
/// band-limited master can imitate. No other finding kind carries it.
pub(crate) fn finding_note(finding: &Finding) -> Option<String> {
    match finding {
        Finding::PossibleTranscode { .. }
        | Finding::PossibleUpscale { .. }
        | Finding::PossibleNarrowBand { .. }
        | Finding::PossibleMixedSources => Some(tr(FidelityKey::FindingBandLimitedNote)),
        Finding::Clipped { .. }
        | Finding::IntegrityMismatch
        | Finding::Truncated { .. }
        | Finding::PossibleInflatedBitDepth { .. }
        | Finding::Unreadable { .. } => None,
    }
}

/// The abstention note a clean facts row derives from the rules: a lossless
/// Track at or above the transcode minimum sample rate whose bandwidth sits
/// below the narrow-band floor says nothing was decided rather than guessing.
/// It is never a Finding and never a mask bit.
pub(crate) fn abstention_note(
    status: FidelityStatus,
    facts: Option<&FidelityFacts>,
) -> Option<String> {
    let facts = facts?;
    let input = riff_backend::app::fidelity::FindingInput {
        status,
        facts: Some(facts),
        error: None,
        deep_outcome: None,
    };
    match riff_backend::app::fidelity::abstention(&input)? {
        riff_backend::app::fidelity::Abstention::NarrowBand { bandwidth_hz } => Some(tr_args(
            FidelityKey::FindingNarrowBandAbstention,
            &[("bandwidth", format!("{:.1}", bandwidth_hz / 1000.0))],
        )),
    }
}

/// A value formatted to one decimal with a whole number's `.0` trimmed.
fn trimmed(value: f64) -> String {
    let shown = format!("{value:.1}");
    shown
        .strip_suffix(".0")
        .map_or(shown.clone(), str::to_owned)
}

/// A share formatted as a whole-number percentage.
fn percent(share: f64) -> String {
    format!("{:.0}%", share * 100.0)
}

/// The findings view one stored Passport row's flags section shows: nothing
/// for a failed row (the surface renders its failure state), the no-flags
/// note for a facts row without findings, or one line per finding with the
/// shared sentence, detail, rule and note formatters.
pub(crate) fn flags_for(
    status: FidelityStatus,
    findings: &[Finding],
    facts: Option<&FidelityFacts>,
) -> FlagsView {
    let sample_rate_hz = facts.map_or(0, |facts| facts.sample_rate);
    match status {
        FidelityStatus::Failed => FlagsView::None,
        FidelityStatus::Ready | FidelityStatus::Silent if findings.is_empty() => FlagsView::Clean {
            abstention: abstention_note(status, facts),
        },
        FidelityStatus::Ready | FidelityStatus::Silent => FlagsView::Findings(
            findings
                .iter()
                .map(|finding| FindingLine {
                    sentence: finding_sentence(finding, sample_rate_hz),
                    detail: finding_detail(finding, sample_rate_hz),
                    rule: finding_rule(finding, facts),
                    note: finding_note(finding),
                })
                .collect(),
        ),
    }
}

fn ready_rows(
    facts: &FidelityFacts,
    source_len: u64,
    track_duration: Option<std::time::Duration>,
) -> Vec<FidelityRow> {
    vec![
        format_row(facts),
        loudness_row(facts),
        true_peak_row(facts),
        loudness_range_row(facts),
        peak_to_loudness_row(facts),
        clipping_row(facts),
        bandwidth_row(facts),
        cutoff_stability_row(facts),
        cutoff_spread_row(facts),
        effective_bit_depth_row(facts),
        integrity_row(facts),
        file_row(source_len, track_duration),
    ]
}

fn silent_rows(
    facts: &FidelityFacts,
    source_len: u64,
    track_duration: Option<std::time::Duration>,
) -> Vec<FidelityRow> {
    vec![
        format_row(facts),
        integrity_row(facts),
        file_row(source_len, track_duration),
    ]
}

fn format_row(facts: &FidelityFacts) -> FidelityRow {
    let value = format_facts(facts);
    FidelityRow {
        id: FidelityRowId::Format,
        label: ShellKey::InspectorFormat.into(),
        value,
        muted: false,
        tooltip: tr(FidelityKey::DefinitionFormat),
        finding: FindingState::Clean,
    }
}

fn loudness_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        FidelityRowId::Loudness,
        ShellKey::InspectorLoudness.into(),
        facts
            .loudness_lufs
            .map(|value| tr_args(ShellKey::InspectorLufs, &[("value", format!("{value:.1}"))])),
        tr(FidelityKey::DefinitionLoudness),
    )
}

fn true_peak_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        FidelityRowId::TruePeak,
        FidelityKey::RowTruePeak.into(),
        facts
            .true_peak_dbtp
            .map(|value| tr_args(ShellKey::InspectorDbtp, &[("value", format!("{value:.1}"))])),
        tr(FidelityKey::DefinitionTruePeak),
    )
}

fn loudness_range_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        FidelityRowId::LoudnessRange,
        FidelityKey::RowLoudnessRange.into(),
        facts
            .loudness_range_lu
            .map(|value| tr_args(FidelityKey::ValueLu, &[("value", format!("{value:.1}"))])),
        tr(FidelityKey::DefinitionLoudnessRange),
    )
}

fn peak_to_loudness_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        FidelityRowId::PeakToLoudness,
        FidelityKey::RowPeakToLoudness.into(),
        facts
            .plr_lu
            .map(|value| tr_args(FidelityKey::ValueLu, &[("value", format!("{value:.1}"))])),
        tr(FidelityKey::DefinitionPeakToLoudness),
    )
}

fn clipping_row(facts: &FidelityFacts) -> FidelityRow {
    let tooltip = tr(FidelityKey::DefinitionClipping);
    if !facts.codec.is_lossless() {
        return FidelityRow {
            id: FidelityRowId::Clipping,
            label: FidelityKey::RowClipping.into(),
            value: tr(FidelityKey::ValueNotApplicable),
            muted: true,
            tooltip,
            finding: FindingState::Clean,
        };
    }
    let samples = tr_plural(FidelityKey::CountSamples, facts.clipped_samples, &[]);
    let runs = tr_plural(FidelityKey::CountRuns, facts.clipped_runs, &[]);
    FidelityRow {
        id: FidelityRowId::Clipping,
        label: FidelityKey::RowClipping.into(),
        value: format!("{samples}, {runs}"),
        muted: false,
        tooltip,
        finding: FindingState::Clean,
    }
}

fn bandwidth_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        FidelityRowId::Bandwidth,
        ShellKey::InspectorBandwidth.into(),
        facts.bandwidth_hz.map(|hz| {
            tr_args(
                ShellKey::InspectorKhz,
                &[("value", format!("{:.1}", hz / 1000.0))],
            )
        }),
        tr(FidelityKey::DefinitionBandwidth),
    )
}

fn cutoff_stability_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        FidelityRowId::CutoffStability,
        FidelityKey::RowCutoffStability.into(),
        facts.cutoff_stability_share.map(|share| {
            tr_args(
                FidelityKey::ValuePercent,
                &[("value", format!("{:.0}", share * 100.0))],
            )
        }),
        tr(FidelityKey::DefinitionCutoffStability),
    )
}

fn cutoff_spread_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        FidelityRowId::CutoffSpread,
        FidelityKey::RowCutoffSpread.into(),
        facts
            .cutoff_spread_khz
            .map(|spread| tr_args(ShellKey::InspectorKhz, &[("value", format!("{spread:.1}"))])),
        tr(FidelityKey::DefinitionCutoffSpread),
    )
}

fn effective_bit_depth_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        FidelityRowId::EffectiveBitDepth,
        FidelityKey::RowEffectiveBitDepth.into(),
        facts
            .effective_bit_depth
            .map(|bits| tr_args(FidelityKey::ValueBitDepth, &[("bits", bits.to_string())])),
        tr(FidelityKey::DefinitionEffectiveBitDepth),
    )
}

fn integrity_row(facts: &FidelityFacts) -> FidelityRow {
    let (value, muted) = integrity_words(facts.integrity);
    FidelityRow {
        id: FidelityRowId::Integrity,
        label: ShellKey::InspectorIntegrity.into(),
        value: tr(value),
        muted,
        tooltip: tr(FidelityKey::DefinitionIntegrity),
        finding: if facts.integrity == IntegrityOutcome::Mismatch {
            FindingState::Finding
        } else {
            FindingState::Clean
        },
    }
}

fn file_row(source_len: u64, track_duration: Option<std::time::Duration>) -> FidelityRow {
    let size = format_bytes(source_len);
    let length = track_duration.map_or_else(
        || tr(ShellKey::InspectorNotMeasured),
        |track_duration| time::total(track_duration.as_secs_f32()),
    );
    FidelityRow {
        id: FidelityRowId::File,
        label: FidelityKey::RowFile.into(),
        value: format!("{size} \u{b7} {length}"),
        muted: false,
        tooltip: tr(FidelityKey::DefinitionFile),
        finding: FindingState::Clean,
    }
}

fn measured_row(
    id: FidelityRowId,
    label: Key,
    value: Option<String>,
    definition: String,
) -> FidelityRow {
    match value {
        Some(value) => FidelityRow {
            id,
            label,
            value,
            muted: false,
            tooltip: definition,
            finding: FindingState::Clean,
        },
        None => FidelityRow {
            id,
            label,
            value: tr(ShellKey::InspectorNotMeasured),
            muted: true,
            tooltip: definition,
            finding: FindingState::Clean,
        },
    }
}

/// A byte count as a compact human-readable size.
fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    const GIB: u64 = MIB * 1024;
    if bytes >= GIB {
        return scaled_bytes(bytes, GIB, CommonKey::Gigabytes);
    }
    if bytes >= MIB {
        return scaled_bytes(bytes, MIB, CommonKey::Megabytes);
    }
    if bytes >= KIB {
        return scaled_bytes(bytes, KIB, CommonKey::Kilobytes);
    }
    tr_plural(CommonKey::Bytes, bytes, &[])
}

fn scaled_bytes(bytes: u64, unit: u64, key: CommonKey) -> String {
    let whole = bytes / unit;
    let tenth = (bytes % unit) * 10 / unit;
    tr_args(key, &[("value", format!("{whole}.{tenth}"))])
}

/// A Passport's format line: codec, declared bit depth when present, lossy
/// bitrate when present, sample rate, and channels, omitting absent parts.
pub(crate) fn format_facts(facts: &FidelityFacts) -> String {
    let mut parts = Vec::with_capacity(4);
    parts.push(codec_word(&facts.codec));
    if let Some(bits) = facts.bit_depth {
        parts.push(tr_args(
            FidelityKey::ValueBitDepth,
            &[("bits", bits.to_string())],
        ));
    }
    if !facts.codec.is_lossless()
        && let Some(bps) = facts.bitrate_bps
    {
        parts.push(format_bitrate(bps));
    }
    if facts.sample_rate > 0 {
        parts.push(format_sample_rate(facts.sample_rate));
    }
    if facts.channels > 0 {
        parts.push(channel_word(facts.channels));
    }
    parts.join(" \u{b7} ")
}

/// A codec's displayed name. The known codecs map to keys (whose text is the
/// product name in every locale); an unknown codec's name is the file's own
/// data and shows verbatim.
fn codec_word(codec: &AudioCodec) -> String {
    match codec {
        AudioCodec::Flac => tr(FidelityKey::CodecFlac),
        AudioCodec::Pcm => tr(FidelityKey::CodecPcm),
        AudioCodec::Alac => tr(FidelityKey::CodecAlac),
        AudioCodec::Mp3 => tr(FidelityKey::CodecMp3),
        AudioCodec::Aac => tr(FidelityKey::CodecAac),
        AudioCodec::Vorbis => tr(FidelityKey::CodecVorbis),
        AudioCodec::Opus => tr(FidelityKey::CodecOpus),
        AudioCodec::Other { name, .. } => name.clone(),
    }
}

fn format_bitrate(bps: u64) -> String {
    let kbps = bps / 1000;
    let remainder = bps % 1000;
    if remainder == 0 {
        tr_args(FidelityKey::ValueKbps, &[("kbps", kbps.to_string())])
    } else {
        let tenths = (remainder + 50) / 100;
        if tenths == 10 {
            tr_args(FidelityKey::ValueKbps, &[("kbps", (kbps + 1).to_string())])
        } else {
            tr_args(
                FidelityKey::ValueKbps,
                &[("kbps", format!("{kbps}.{tenths}"))],
            )
        }
    }
}

pub(crate) fn format_sample_rate(rate: u32) -> String {
    if rate.is_multiple_of(1000) {
        tr_args(
            ShellKey::InspectorKhz,
            &[("value", (rate / 1000).to_string())],
        )
    } else {
        tr_args(
            ShellKey::InspectorKhz,
            &[("value", format!("{:.1}", f64::from(rate) / 1000.0))],
        )
    }
}

pub(crate) fn channel_word(channels: u16) -> String {
    match channels {
        1 => tr(FidelityKey::ChannelsMono),
        2 => tr(FidelityKey::ChannelsStereo),
        channels => tr_plural(FidelityKey::CountChannels, u64::from(channels), &[]),
    }
}

/// The Integrity row's wording and muted state, shared by the Properties
/// readout and the Fidelity pane so both surfaces say the same words.
pub(crate) fn integrity_words(outcome: IntegrityOutcome) -> (Key, bool) {
    match outcome {
        IntegrityOutcome::Verified => (FidelityKey::IntegrityVerified.into(), false),
        IntegrityOutcome::Mismatch => (FidelityKey::IntegrityMismatch.into(), false),
        IntegrityOutcome::NoChecksum => (FidelityKey::IntegrityNoChecksum.into(), false),
        IntegrityOutcome::NotApplicable => (FidelityKey::ValueNotApplicable.into(), true),
    }
}
