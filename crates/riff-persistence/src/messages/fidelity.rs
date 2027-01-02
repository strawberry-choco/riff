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
        /// The failed analysis' Retry action.
        ActionRetry => "fidelity.action.retry",

        /// The failed state's line when the analysis returned no facts.
        FailedNoFacts => "fidelity.failed.no_facts",

        /// The unanalyzed state's explanatory note.
        UnanalyzedNote => "fidelity.unanalyzed.note",

        /// The report pane's hint before a Track is selected.
        PlaceholderHint => "fidelity.placeholder.hint",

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
        /// The cutoff stability row's label.
        RowCutoffStability => "fidelity.row.cutoff_stability",
        /// The cutoff spread row's label.
        RowCutoffSpread => "fidelity.row.cutoff_spread",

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
        /// The cutoff stability row's definition.
        DefinitionCutoffStability => "fidelity.definition.cutoff_stability",
        /// The cutoff spread row's definition.
        DefinitionCutoffSpread => "fidelity.definition.cutoff_spread",

        /// A loudness-range or peak-to-loudness value in LU.
        ValueLu => "fidelity.value.lu",
        /// A lossy bitrate value in kbps.
        ValueKbps => "fidelity.value.kbps",
        /// A bit depth value in bits.
        ValueBitDepth => "fidelity.value.bit_depth",
        /// A share value formatted as a percentage.
        ValuePercent => "fidelity.value.percent",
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
        /// The pane chart's accessible label: pressing it opens the
        /// enlarged spectrogram popup.
        VisualSpectrogramOpen => "fidelity.visual.spectrogram_open",
        /// The enlarged spectrogram popup's accessible close label.
        VisualSpectrogramClose => "fidelity.visual.spectrogram_close",
        /// The enlarged spectrogram popup's visible Close button.
        VisualSpectrogramCloseButton => "fidelity.visual.spectrogram_close_button",
        /// The spectrogram legend's accessible label and tooltip: the ramp's
        /// dBFS range.
        VisualLegendAria => "fidelity.visual.legend_aria",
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

        /// The summary band's disclosure trigger: `Why these flags?`.
        SummaryWhyFlags => "fidelity.summary.why_flags",

        /// The measurements disclosure row's title.
        MeasurementsTitle => "fidelity.measurements.title",
        /// The measurements disclosure row's counted value: the number of
        /// measured values behind the disclosure.
        @plural MeasurementsValues => "fidelity.measurements.values",
        /// The first measurement group's title: the format, integrity and
        /// file rows.
        MeasurementsFile => "fidelity.measurements.file",
        /// The second measurement group's title: the acoustic rows.
        MeasurementsAudio => "fidelity.measurements.audio",
        /// The measurements disclosure row's calibration tooltip.
        MeasurementsCalibration => "fidelity.measurements.calibration",

        /// The clipped finding's line; `samples` and `runs` are the
        /// clipping counts.
        FindingClipped => "fidelity.finding.clipped",
        /// The checksum-mismatch finding's line.
        FindingIntegrityMismatch => "fidelity.finding.integrity_mismatch",
        /// The checksum-mismatch finding's detail line.
        FindingIntegrityMismatchDetail => "fidelity.finding.integrity_mismatch_detail",
        /// The truncated finding's line; `decoded` and `expected` are the
        /// decoded and expected durations.
        FindingTruncated => "fidelity.finding.truncated",
        /// The possible-transcode finding's line; `cutoff` is a formatted
        /// frequency.
        FindingPossibleTranscode => "fidelity.finding.possible_transcode",
        /// The possible-transcode finding's detail line; `rate`, `cutoff`
        /// and `nyquist` are formatted frequencies.
        FindingPossibleTranscodeDetail => "fidelity.finding.possible_transcode_detail",
        /// The possible-upscale finding's line; `cutoff` and `rate` are
        /// formatted frequencies.
        FindingPossibleUpscale => "fidelity.finding.possible_upscale",
        /// The possible-upscale finding's detail line; `rate` is a
        /// formatted frequency.
        FindingPossibleUpscaleDetail => "fidelity.finding.possible_upscale_detail",
        /// The inflated-bit-depth finding's line; `declared` and
        /// `effective` are bit depths.
        FindingPossibleInflatedBitDepth => "fidelity.finding.possible_inflated_bit_depth",
        /// The inflated-bit-depth finding's detail line; `declared` and
        /// `effective` are bit depths.
        FindingPossibleInflatedBitDepthDetail => "fidelity.finding.possible_inflated_bit_depth_detail",
        /// The possible-narrow-band finding's line; `cutoff` is a formatted
        /// frequency.
        FindingPossibleNarrowBand => "fidelity.finding.possible_narrow_band",
        /// The possible-transcode finding's line when the deep verification
        /// produced it (the spectrum rule did not): names the deep scan as
        /// the evidence.
        FindingPossibleTranscodeDeep => "fidelity.finding.possible_transcode_deep",
        /// The possible-transcode finding's detail line when the deep
        /// verification produced it.
        FindingPossibleTranscodeDeepDetail => "fidelity.finding.possible_transcode_deep_detail",
        /// The possible-transcode finding's rule line when the deep
        /// verification produced it.
        FindingPossibleTranscodeDeepRule => "fidelity.finding.possible_transcode_deep_rule",
        /// The possible-transcode finding's line when both the spectrum rule
        /// and the deep verification produced it; `cutoff` is a formatted
        /// frequency.
        FindingPossibleTranscodeSpectrumAndDeep => "fidelity.finding.possible_transcode_spectrum_and_deep",
        /// The possible-transcode finding's detail line when both the
        /// spectrum rule and the deep verification produced it.
        FindingPossibleTranscodeSpectrumAndDeepDetail => "fidelity.finding.possible_transcode_spectrum_and_deep_detail",
        /// The possible-transcode finding's rule line when both the spectrum
        /// rule and the deep verification produced it; `cutoff_limit`,
        /// `edge_limit`, `share_limit`, `cutoff`, `edge` and `share` are the
        /// rule's thresholds and the spectrum measurements.
        FindingPossibleTranscodeSpectrumAndDeepRule => "fidelity.finding.possible_transcode_spectrum_and_deep_rule",
        /// The possible-mixed-sources finding's line.
        FindingPossibleMixedSources => "fidelity.finding.possible_mixed_sources",
        /// The possible-mixed-sources finding's detail line.
        FindingPossibleMixedSourcesDetail => "fidelity.finding.possible_mixed_sources_detail",
        /// The possible-mixed-sources finding's rule line.
        FindingPossibleMixedSourcesRule => "fidelity.finding.possible_mixed_sources_rule",
        /// The possible-narrow-band finding's detail line for the ambiguity
        /// band; `cutoff` is a formatted frequency.
        FindingPossibleNarrowBandAmbiguityDetail => "fidelity.finding.possible_narrow_band_ambiguity_detail",
        /// The possible-narrow-band finding's detail line for a narrowed
        /// spectrum without a steep, stable wall; `cutoff` is a formatted
        /// frequency.
        FindingPossibleNarrowBandNarrowedDetail => "fidelity.finding.possible_narrow_band_narrowed_detail",
        /// The possible-narrow-band rule line for the ambiguity band.
        FindingPossibleNarrowBandAmbiguityRule => "fidelity.finding.possible_narrow_band_ambiguity_rule",
        /// The possible-narrow-band rule line for a narrowed spectrum.
        FindingPossibleNarrowBandNarrowedRule => "fidelity.finding.possible_narrow_band_narrowed_rule",
        /// The possible-transcode rule line: the rule's thresholds and the
        /// measured cutoff, edge steepness and dead-zone share.
        FindingPossibleTranscodeRule => "fidelity.finding.possible_transcode_rule",
        /// The possible-transcode rule line when the spectrum rule fired
        /// through the spectral-hole alternate route (no steep measured
        /// edge): the rule's thresholds and the measured cutoff, dead-zone
        /// share and hole density.
        FindingPossibleTranscodeHoleRule => "fidelity.finding.possible_transcode_hole_rule",
        /// The possible-upscale rule line: the rule's thresholds and the
        /// measured bandwidth, sample rate and dead-zone share.
        FindingPossibleUpscaleRule => "fidelity.finding.possible_upscale_rule",
        /// The inflated-bit-depth rule line: the baseline bit depth and the
        /// measured declared and effective bit depths.
        FindingPossibleInflatedBitDepthRule => "fidelity.finding.possible_inflated_bit_depth_rule",
        /// The alternative-cause note under a possible-transcode or
        /// possible-upscale finding: a band-limited master can look the same.
        FindingBandLimitedNote => "fidelity.finding.band_limited_note",
        /// The unreadable finding's line; `reason` is the failure text.
        FindingUnreadable => "fidelity.finding.unreadable",
        /// The abstention note for a narrow-band recording below the floor;
        /// `bandwidth` is a formatted frequency.
        FindingNarrowBandAbstention => "fidelity.finding.narrow_band_abstention",

        /// The flagged list's clipped finding kind word.
        FindingKindClipped => "fidelity.finding.kind.clipped",
        /// The flagged list's checksum-mismatch finding kind word.
        FindingKindIntegrityMismatch => "fidelity.finding.kind.integrity_mismatch",
        /// The flagged list's truncated finding kind word.
        FindingKindTruncated => "fidelity.finding.kind.truncated",
        /// The flagged list's possible-transcode finding kind word.
        FindingKindPossibleTranscode => "fidelity.finding.kind.possible_transcode",
        /// The flagged list's possible-upscale finding kind word.
        FindingKindPossibleUpscale => "fidelity.finding.kind.possible_upscale",
        /// The flagged list's inflated-bit-depth finding kind word.
        FindingKindPossibleInflatedBitDepth => "fidelity.finding.kind.possible_inflated_bit_depth",
        /// The flagged list's possible-narrow-band finding kind word.
        FindingKindPossibleNarrowBand => "fidelity.finding.kind.possible_narrow_band",
        /// The flagged list's possible-mixed-sources finding kind word.
        FindingKindPossibleMixedSources => "fidelity.finding.kind.possible_mixed_sources",
        /// The flagged list's unreadable finding kind word.
        FindingKindUnreadable => "fidelity.finding.kind.unreadable",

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
