//! Shared Fidelity presentation helpers: the measured-row shape and the fact
//! formatting the Properties `FIDELITY` section and the Fidelity pane both
//! draw. Kept out of either screen so both surfaces read one rule.

use nsh_core::prelude::*;
use riff_backend::app::store::{AudioCodec, FidelityFacts, IntegrityOutcome};
use riff_backend::domain::messages::{FidelityKey, Key, ShellKey};

use crate::i18n::{tr, tr_args, tr_plural};
use riff_gui_nsh_components::track_row::text_tooltip;
use riff_gui_nsh_theme::Palette;
use riff_gui_nsh_theme::tokens;
use riff_gui_nsh_theme::type_roles::TypeRole;

/// One Fidelity row: the muted label over a body value. `muted` marks a state
/// word or missing fact (painted `ink_3`); every fact reads `ink`. The label
/// is a translation key rendered in the active locale; the tooltip carries
/// the short definition or the full value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FidelityRow {
    pub label: Key,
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
            text(tr(label))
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
