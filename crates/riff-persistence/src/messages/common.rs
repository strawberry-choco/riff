//! Keys shared across the frontend's outcomes, notices and status lines.
//!
//! Dotted `common.<area>.<item>`. Ticket 03 adds the error keys here; ticket
//! 04 replaces the counted templates (marked below) with plural families.

key_enum! {
    /// Common keys: source titles, notices, scan/analysis outcomes and
    /// their status lines.
    pub enum CommonKey {
        /// The playback notice source title.
        SourcePlayback => "common.source.playback",
        /// The scan notice source title.
        SourceScan => "common.source.scan",
        /// The tag-edit notice source title.
        SourceTagEdit => "common.source.tag_edit",
        /// The library notice source title.
        SourceLibrary => "common.source.library",
        /// The settings notice source title.
        SourceSettings => "common.source.settings",
        /// The system notice source title.
        SourceSystem => "common.source.system",
        /// The `ReplayGain` notice source title.
        SourceReplayGain => "common.source.replaygain",
        /// The fingerprint notice source title.
        SourceFingerprint => "common.source.fingerprint",
        /// A language's name in its own dictionary, for the Language picker.
        LanguageName => "common.language.name",

        /// A playback failure sentence; `detail` is opaque third-party text.
        PlaybackError => "common.notice.playback_error",
        /// A failed play-history commit; `detail` is opaque third-party text.
        PlaybackHistoryFailed => "common.notice.playback_history_failed",
        /// A placeholder-only body for text that is entirely opaque detail.
        DetailOnly => "common.notice.detail_only",

        /// A metadata read failure; `detail` is opaque third-party text.
        MetadataReadError => "common.error.metadata_read",
        /// A metadata write failure; `detail` is opaque third-party text.
        MetadataWriteError => "common.error.metadata_write",
        /// A cover load failure; `detail` is opaque third-party text.
        CoverLoadError => "common.error.cover_load",
        /// A loudness measurement failure; `detail` is opaque third-party text.
        LoudnessError => "common.error.loudness",
        /// A Fidelity analysis failure; `detail` is opaque third-party text.
        FidelityError => "common.error.fidelity",
        /// A fingerprint failure; `detail` is opaque third-party text.
        FingerprintError => "common.error.fingerprint",
        /// A filesystem IO failure; `detail` is opaque third-party text.
        IoError => "common.error.io",
        /// A decoder failure; `detail` is opaque third-party text.
        DecodeError => "common.error.decode",
        /// An audio output failure; `detail` is opaque third-party text.
        AudioOutputError => "common.error.audio_output",
        /// A track lookup that found nothing; `detail` names the track.
        TrackNotFound => "common.error.track_not_found",
        /// A store operation failure; `detail` is opaque third-party text.
        InvalidOperation => "common.error.invalid_operation",
        /// A tag edit whose track left the Library before the save landed.
        TrackNoLongerInLibrary => "common.error.track_no_longer_in_library",

        /// The scan-complete toast title.
        ScanCompleteTitle => "common.scan.complete_title",
        /// The scan-complete toast body; `count` tracks were found at `path`.
        @plural ScanCompleteBody => "common.scan.complete_body",
        /// The scan-failed toast title.
        ScanFailedTitle => "common.scan.failed_title",
        /// The scan-failed toast body; `reason` is opaque detail.
        ScanFailedBody => "common.scan.failed_body",

        /// The clear-analysis failure line; `detail` is opaque third-party text.
        AnalysisClearFailed => "common.analysis.clear_failed",
        /// The clear-analysis line when the folder held nothing to clear.
        AnalysisNothingToClear => "common.analysis.nothing_to_clear",
        /// The clear-analysis success line; `tracks` and `bytes` are rendered
        /// plural fragments.
        AnalysisCleared => "common.analysis.cleared",
        /// The clear-analysis toast title.
        AnalysisClearedTitle => "common.analysis.cleared_title",

        /// The thumbnail-cache toast title.
        ThumbnailCacheClearedTitle => "common.cache.cleared_title",
        /// The thumbnail-cache success line.
        ThumbnailCacheCleared => "common.cache.cleared",
        /// The thumbnail-cache failure line; `detail` is opaque third-party text.
        ThumbnailCacheClearFailed => "common.cache.clear_failed",

        /// The `ReplayGain` pass toast title.
        ReplayGainCompleteTitle => "common.replaygain.complete_title",
        /// The `ReplayGain` pass toast body; `analyzed` and `skipped` are
        /// rendered plural fragments.
        ReplayGainCompleteBody => "common.replaygain.complete_body",
        /// The `ReplayGain` pass status line; all three facts are rendered
        /// plural fragments.
        ReplayGainPassStatus => "common.replaygain.pass_status",

        /// The Fidelity pass toast title.
        FidelityCompleteTitle => "common.fidelity.complete_title",
        /// The Fidelity pass toast body; `analyzed` and `failed` are rendered
        /// plural fragments.
        FidelityCompleteBody => "common.fidelity.complete_body",
        /// The Fidelity pass status line; all three facts are rendered plural
        /// fragments.
        FidelityPassStatus => "common.fidelity.pass_status",
        /// The deep verification phase's status line; `analyzed`, `skipped`
        /// and `failed` are rendered plural fragments.
        FidelityDeepPassStatus => "common.fidelity.deep_pass_status",

        /// The fingerprint pass toast title.
        FingerprintCompleteTitle => "common.fingerprint.complete_title",
        /// The fingerprint pass toast body; every count is a rendered plural
        /// fragment.
        FingerprintCompleteBody => "common.fingerprint.complete_body",
        /// The fingerprint pass status line; the counts are rendered plural
        /// fragments.
        FingerprintPassStatus => "common.fingerprint.pass_status",
        /// The fingerprint pass's pending-match suffix; `count` is counted.
        @plural FingerprintPendingMatch => "common.fingerprint.pending_match",

        /// The tag-save success toast title.
        TagsSavedTitle => "common.tags.saved_title",
        /// The tag-save failure toast title.
        TagsNotSavedTitle => "common.tags.not_saved_title",
        /// The settled tag status line for one saved track.
        TagsSavedStatus => "common.tags.saved_status",
        /// The settled tag status line for several saved tracks; `count` is
        /// counted.
        @plural TagsSavedTracks => "common.tags.saved_tracks",
        /// The tag status line with failures; `saved` and `failed` are rendered
        /// plural fragments, `failures` is opaque detail.
        TagsSavedFailed => "common.tags.saved_failed",
        /// The tag-save progress line; `done` and `total` are plain arguments
        /// around the counted `total`.
        @plural TagsSaving => "common.tags.saving",
        /// The tag editor's submit progress line; `count` is counted.
        @plural TagsSavingCount => "common.tags.saving_count",
        /// A failed tag outcome whose request named no path.
        TagsUnknownFile => "common.tags.unknown_file",

        /// The " (cancelled)" status suffix.
        CancelledSuffix => "common.status.cancelled_suffix",
        /// The ": %{detail}" suffix appended to a failed status line.
        DetailSuffix => "common.status.detail_suffix",

        /// A track count: `%{count} track` in the singular, plural otherwise.
        @plural TrackCount => "common.count.track",
        /// An album count: `%{count} album` in the singular, plural otherwise.
        @plural AlbumCount => "common.count.album",
        /// A file count: `%{count} file` in the singular, plural otherwise.
        @plural FileCount => "common.count.file",

        /// A byte count in megabytes; `value` carries the formatted number.
        Megabytes => "common.bytes.megabytes",
        /// A byte count in kilobytes; `value` carries the formatted number.
        Kilobytes => "common.bytes.kilobytes",
        /// A byte count below a kibibyte; `count` is counted.
        @plural Bytes => "common.bytes.bytes",

        /// `%{count} analyzed` as a toast fragment.
        @plural AnalyzedCount => "common.count.analyzed",
        /// `%{count} skipped` as a toast fragment.
        @plural SkippedCount => "common.count.skipped",
        /// `%{count} failed` as a toast fragment.
        @plural FailedCount => "common.count.failed",
        /// `%{count} ready` as a toast fragment.
        @plural ReadyCount => "common.count.ready",
        /// `%{count} too short` as a toast fragment.
        @plural TooShortCount => "common.count.too_short",
        /// `%{count} unreadable` as a toast fragment.
        @plural UnreadableCount => "common.count.unreadable",
        /// `Saved %{count}` as a toast fragment.
        @plural SavedCount => "common.count.saved",
        /// `analyzed %{count}` as a pass-status fragment.
        @plural AnalyzedBefore => "common.fragment.analyzed",
        /// `skipped %{count}` as a pass-status fragment.
        @plural SkippedBefore => "common.fragment.skipped",
        /// `failed %{count}` as a pass-status fragment.
        @plural FailedBefore => "common.fragment.failed",
        /// `measured %{count}` as a pass-status fragment.
        @plural MeasuredBefore => "common.fragment.measured",

        /// The relative-age line for a stamp less than a minute old.
        AgeJustNow => "common.age.just_now",
        /// The relative-age line for a missing stamp.
        AgeNever => "common.age.never",
        /// Minutes ago; `count` is counted.
        @plural AgeMinutes => "common.age.minutes",
        /// Hours ago; `count` is counted.
        @plural AgeHours => "common.age.hours",
        /// Days ago; `count` is counted.
        @plural AgeDays => "common.age.days",

        /// The relocation preview's missing-files line; `count` is counted.
        @plural MissingFiles => "common.relocation.missing_files",
        /// The relocation preview's pending line while the worker runs.
        RelocationPreviewPending => "common.relocation.preview_pending",
        /// The relocation commit's pending line while the worker runs.
        RelocationConfirmPending => "common.relocation.confirm_pending",
        /// The relocation success status line; `label` and `path` name the
        /// move.
        Relocated => "common.relocation.relocated",
        /// A forgotten Library Path's Settings status line; `label` names the
        /// record.
        PathForgotten => "common.path.forgotten",
        /// A byte count in gigabytes; `value` carries the formatted number.
        Gigabytes => "common.bytes.gigabytes",
    }
}
