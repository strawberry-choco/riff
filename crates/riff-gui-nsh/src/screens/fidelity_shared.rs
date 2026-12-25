//! Shared Fidelity presentation helpers: the measured-row shape and the fact
//! formatting the Properties `FIDELITY` section and the Fidelity pane both
//! draw. Kept out of either screen so both surfaces read one rule.

use nsh_core::prelude::*;
use riff_backend::app::store::{AudioCodec, FidelityFacts, IntegrityOutcome};

use crate::components::track_row::text_tooltip;
use crate::theme::Palette;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

/// The exact no-certificate note under `No flags found` in the Fidelity pane
/// and in the Properties `Flags` row's tooltip. Evidence is never a clean
/// bill: a clean spectrum says nothing about the file's provenance.
pub(crate) const NO_FLAGS_NOTE: &str =
    "A clean spectrum is not a certificate of lossless provenance.";

/// One Fidelity row: the muted label over a body value. `muted` marks a state
/// word or missing fact (painted `ink_3`); every fact reads `ink`. The tooltip
/// carries the short definition or the full value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FidelityRow {
    pub label: &'static str,
    pub value: String,
    pub muted: bool,
    pub tooltip: String,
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
/// `ink_3`; a fact is `ink`.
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
    } = row;
    let shown = value;
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .test_id(ids.row)
        .child(
            text(label)
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id(ids.label),
        )
        .child(
            text(move || shown.clone())
                .role_body()
                .truncate()
                .text_color(move || {
                    let palette = palette.get();
                    if muted { palette.ink_3 } else { palette.ink }
                })
                .test_id(ids.value)
                .tooltip(text_tooltip(palette, ids.tooltip, tooltip).into_element()),
        )
}

/// A Passport's format line: codec, declared bit depth when present, lossy
/// bitrate when present, sample rate, and channels, omitting absent parts.
pub(crate) fn format_facts(facts: &FidelityFacts) -> String {
    let mut parts = Vec::with_capacity(4);
    parts.push(codec_label(&facts.codec).to_owned());
    if let Some(bits) = facts.bit_depth {
        parts.push(format!("{bits}-bit"));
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

fn codec_label(codec: &AudioCodec) -> &str {
    match codec {
        AudioCodec::Flac => "FLAC",
        AudioCodec::Pcm => "PCM",
        AudioCodec::Alac => "ALAC",
        AudioCodec::Mp3 => "MP3",
        AudioCodec::Aac => "AAC",
        AudioCodec::Vorbis => "Vorbis",
        AudioCodec::Opus => "Opus",
        AudioCodec::Other { name, .. } => name,
    }
}

fn format_bitrate(bps: u64) -> String {
    let kbps = bps / 1000;
    let remainder = bps % 1000;
    if remainder == 0 {
        format!("{kbps} kbps")
    } else {
        let tenths = (remainder + 50) / 100;
        if tenths == 10 {
            format!("{} kbps", kbps + 1)
        } else {
            format!("{kbps}.{tenths} kbps")
        }
    }
}

pub(crate) fn format_sample_rate(rate: u32) -> String {
    if rate.is_multiple_of(1000) {
        format!("{} kHz", rate / 1000)
    } else {
        format!("{:.1} kHz", f64::from(rate) / 1000.0)
    }
}

pub(crate) fn channel_word(channels: u16) -> String {
    match channels {
        1 => "mono".to_owned(),
        2 => "stereo".to_owned(),
        channels => format!("{channels} channels"),
    }
}

/// The Integrity row's wording and muted state, shared by the Properties
/// readout and the Fidelity pane so both surfaces say the same words.
pub(crate) fn integrity_words(outcome: IntegrityOutcome) -> (&'static str, bool) {
    match outcome {
        IntegrityOutcome::Verified => ("Checksum verified", false),
        IntegrityOutcome::Mismatch => ("Checksum mismatch", false),
        IntegrityOutcome::NoChecksum => ("No checksum", false),
        IntegrityOutcome::NotApplicable => ("Not applicable", true),
    }
}
