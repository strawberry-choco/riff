//! Keys for the Fidelity surfaces: the report pane's rows and definitions,
//! the visual parts' states and diagnostics, and the shared fact formatting.
//!
//! Dotted `fidelity.<area>.<item>`. Row labels that Properties spells
//! identically reuse their `shell.inspector.*` keys; counted values use
//! plural families.

key_enum! {
    /// Fidelity surface keys.
    pub enum FidelityKey {
        /// The removed-Track empty state's title.
        RemovedTitle => "fidelity.removed.title",
        /// The removed-Track empty state's hint.
        RemovedHint => "fidelity.removed.hint",

        /// The header's short visible Analyze label.
        ActionAnalyzeShort => "fidelity.action.analyze_short",

        /// The failed state's line when the analysis returned no facts.
        FailedNoFacts => "fidelity.failed.no_facts",

        /// The unanalyzed state's explanatory note.
        UnanalyzedNote => "fidelity.unanalyzed.note",

        /// The true peak row's label.
        RowTruePeak => "fidelity.row.true_peak",
        /// The loudness range row's label.
        RowLoudnessRange => "fidelity.row.loudness_range",
        /// The peak-to-loudness row's label.
        RowPeakToLoudness => "fidelity.row.peak_to_loudness",
        /// The clipping row's label.
        RowClipping => "fidelity.row.clipping",
        /// The effective bit depth row's label.
        RowEffectiveBitDepth => "fidelity.row.effective_bit_depth",
        /// The file size and duration row's label.
        RowFile => "fidelity.row.file",

        /// The Format row's definition.
        DefinitionFormat => "fidelity.definition.format",
        /// The Loudness row's definition.
        DefinitionLoudness => "fidelity.definition.loudness",
        /// The True peak row's definition.
        DefinitionTruePeak => "fidelity.definition.true_peak",
        /// The Loudness range row's definition.
        DefinitionLoudnessRange => "fidelity.definition.loudness_range",
        /// The Peak to loudness row's definition.
        DefinitionPeakToLoudness => "fidelity.definition.peak_to_loudness",
        /// The Clipping row's definition.
        DefinitionClipping => "fidelity.definition.clipping",
        /// The Bandwidth row's definition.
        DefinitionBandwidth => "fidelity.definition.bandwidth",
        /// The Effective bit depth row's definition.
        DefinitionEffectiveBitDepth => "fidelity.definition.effective_bit_depth",
        /// The Integrity row's definition.
        DefinitionIntegrity => "fidelity.definition.integrity",
        /// The File size and duration row's definition.
        DefinitionFile => "fidelity.definition.file",

        /// A loudness-range or peak-to-loudness value in LU.
        ValueLu => "fidelity.value.lu",
        /// A lossy bitrate value in kbps.
        ValueKbps => "fidelity.value.kbps",
        /// A bit depth value in bits.
        ValueBitDepth => "fidelity.value.bit_depth",
        /// A row whose measurement does not apply to this codec.
        ValueNotApplicable => "fidelity.value.not_applicable",

        /// A clipped-sample count; `count` is counted.
        @plural CountSamples => "fidelity.count.samples",
        /// A clipped-run count; `count` is counted.
        @plural CountRuns => "fidelity.count.runs",
        /// A channel count; `count` is counted.
        @plural CountChannels => "fidelity.count.channels",

        /// The one-channel word.
        ChannelsMono => "fidelity.channels.mono",
        /// The two-channel word.
        ChannelsStereo => "fidelity.channels.stereo",

        /// The FLAC codec's name.
        CodecFlac => "fidelity.codec.flac",
        /// The PCM codec's name.
        CodecPcm => "fidelity.codec.pcm",
        /// The ALAC codec's name.
        CodecAlac => "fidelity.codec.alac",
        /// The MP3 codec's name.
        CodecMp3 => "fidelity.codec.mp3",
        /// The AAC codec's name.
        CodecAac => "fidelity.codec.aac",
        /// The Vorbis codec's name.
        CodecVorbis => "fidelity.codec.vorbis",
        /// The Opus codec's name.
        CodecOpus => "fidelity.codec.opus",

        /// The Integrity outcome when the checksum verified.
        IntegrityVerified => "fidelity.integrity.verified",
        /// The Integrity outcome when the checksum mismatched.
        IntegrityMismatch => "fidelity.integrity.mismatch",
        /// The Integrity outcome when the container carries no checksum.
        IntegrityNoChecksum => "fidelity.integrity.no_checksum",

        /// The visual parts' loading line.
        VisualLoading => "fidelity.visual.loading",
        /// The visual parts' loading note.
        VisualLoadingNote => "fidelity.visual.loading_note",
        /// The visual parts' failure heading.
        VisualUnavailable => "fidelity.visual.unavailable",
        /// The spectrogram section's visible label.
        VisualSpectrogram => "fidelity.visual.spectrogram",
        /// The spectrogram image's accessible label; `max` and `duration`
        /// are formatted technical values.
        VisualSpectrogramAria => "fidelity.visual.spectrogram_aria",
        /// The level legend's word.
        VisualLevel => "fidelity.visual.level",
        /// The loudness distribution's visible label.
        VisualDistribution => "fidelity.visual.distribution",
        /// The loudness distribution's accessible label.
        VisualDistributionAria => "fidelity.visual.distribution_aria",
        /// The caption under the loudness distribution.
        VisualHistogramCaption => "fidelity.visual.histogram_caption",

        /// The analyzing state's line.
        StateAnalyzing => "fidelity.state.analyzing",
        /// The analyzing state's note.
        StateAnalyzingNote => "fidelity.state.analyzing_note",

        /// The findings block's line when no finding exists.
        FlagsNone => "fidelity.flags.none",

        /// The footer under every resolved Track report.
        FooterCopy => "fidelity.footer.copy",

        /// The inspector answered for a Track other than the one requested.
        ErrorDifferentTrack => "fidelity.error.different_track",
        /// The inspector returned a spectrogram with no cells.
        ErrorEmptySpectrogram => "fidelity.error.empty_spectrogram",
        /// The spectrogram grid exceeds the pane's bound; `width` and
        /// `height` are the returned grid's.
        ErrorGridBeyondBound => "fidelity.error.grid_beyond_bound",
        /// The grid's value count disagrees with its shape; `count`,
        /// `width` and `height` are the returned grid's.
        ErrorValueCount => "fidelity.error.value_count",
        /// The loudness histogram's bin count disagrees; `count` and
        /// `expected` are the two counts.
        ErrorHistogramBins => "fidelity.error.histogram_bins",
        /// The rendered frame would exceed its memory bound.
        ErrorFrameMemory => "fidelity.error.frame_memory",
    }
}
