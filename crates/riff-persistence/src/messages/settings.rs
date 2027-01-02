//! Keys for the Settings screen pages, dotted `settings.<page>.<item>`.
//!
//! Ticket 05 adds the rest of the Settings pages' keys; the About page is the
//! first converted screen.

key_enum! {
    /// Settings screen keys.
    pub enum SettingsKey {
        /// The About page's "This build" card heading.
        AboutThisBuild => "settings.about.this_build",
        /// The About page's version row label.
        AboutVersion => "settings.about.version",
        /// The About page's license row label.
        AboutLicense => "settings.about.license",
        /// The license name shown and linked on the About page.
        AboutLicenseName => "settings.about.license_name",
        /// The accessible label for the license link.
        AboutOpenLicense => "settings.about.open_license",
        /// The license sheet's title and accessible name.
        AboutLicenses => "settings.about.licenses",
        /// The license sheet's Close control accessible name.
        AboutLicensesClose => "settings.about.licenses_close",
        /// The license sheet's Close control visible text.
        AboutLicensesCloseButton => "settings.about.licenses_close_button",
        /// The license sheet's chromaprint-next section heading.
        AboutChromaprintNext => "settings.about.chromaprint_next",
        /// The license sheet's Apache-2.0 link label.
        AboutApacheLicenseLink => "settings.about.apache_license_link",
        /// The license sheet's MIT link label.
        AboutMitLicenseLink => "settings.about.mit_license_link",
        /// The license sheet's LGPL-2.1 link label.
        AboutLgplLicenseLink => "settings.about.lgpl_license_link",
        /// The About page's bundled-components card heading.
        AboutBundled => "settings.about.bundled",
        /// The About page's "Help" card heading.
        AboutHelp => "settings.about.help",
        /// The About page's keyboard-shortcuts action label.
        AboutKeyboardShortcuts => "settings.about.keyboard_shortcuts",
        /// The hint under the keyboard-shortcuts action.
        AboutShortcutsHint => "settings.about.shortcuts_hint",
        /// The About page's "Privacy" card heading.
        AboutPrivacy => "settings.about.privacy",
        /// The About page's offline statement.
        AboutOffline => "settings.about.offline",
        /// The About page's local-first statement.
        AboutLocalFirst => "settings.about.local_first",
        /// The About page's Updates card heading.
        AboutUpdates => "settings.about.updates",
        /// The About page's Check for updates action label.
        AboutCheckUpdate => "settings.about.check_update",
        /// The About page's in-flight update check status.
        AboutChecking => "settings.about.checking",
        /// The About page's Download update action label.
        AboutDownloadUpdate => "settings.about.download_update",
        /// The About page's download row explanation.
        AboutDownloadHint => "settings.about.download_hint",
        /// The About page's up-to-date status; `version` is the current build.
        AboutUpToDate => "settings.about.up_to_date",
        /// The About page's update-available status; `version` is the newer
        /// release.
        AboutUpdateAvailable => "settings.about.update_available",
        /// The About page's status when the update check fails.
        AboutCheckUnavailable => "settings.about.check_unavailable",
        /// The About page's Links card heading.
        AboutLinks => "settings.about.links",
        /// The About page's homepage link label.
        AboutHomepage => "settings.about.homepage",
        /// The About page's repository link label.
        AboutRepository => "settings.about.repository",

        /// The Library page's one-line blurb under its title.
        BlurbLibrary => "settings.blurb.library",
        /// The Playback page's one-line blurb under its title.
        BlurbPlayback => "settings.blurb.playback",
        /// The Appearance page's one-line blurb under its title.
        BlurbAppearance => "settings.blurb.appearance",
        /// The Language page's one-line blurb under its title.
        BlurbLanguage => "settings.blurb.language",
        /// The Advanced page's one-line blurb under its title.
        BlurbAdvanced => "settings.blurb.advanced",
        /// The About page's one-line blurb under its title.
        BlurbAbout => "settings.blurb.about",

        /// The Playback page's `ReplayGain` card heading and switch label.
        PlaybackReplayGain => "settings.playback.replaygain",
        /// The Playback page's `ReplayGain` explanation.
        PlaybackReplayGainDetail => "settings.playback.replaygain_detail",
        /// The `ReplayGain` mode choice row label.
        PlaybackMode => "settings.playback.mode",
        /// The `ReplayGain` Track mode choice.
        PlaybackModeTrack => "settings.playback.mode_track",
        /// The `ReplayGain` Album mode choice.
        PlaybackModeAlbum => "settings.playback.mode_album",

        /// The Appearance page's Theme card heading.
        AppearanceTheme => "settings.appearance.theme",
        /// The Appearance page's Motion card heading.
        AppearanceMotion => "settings.appearance.motion",
        /// The Reduce motion switch label.
        AppearanceReduceMotion => "settings.appearance.reduce_motion",
        /// The Reduce motion switch explanation.
        AppearanceReduceMotionDetail => "settings.appearance.reduce_motion_detail",

        /// The Language page's language card heading.
        LanguageSection => "settings.language.section",
        /// The Language page's follow-system radio row label.
        LanguageFollowSystem => "settings.language.follow_system",

        /// The Advanced page's Interface card heading.
        AdvancedInterface => "settings.advanced.interface",
        /// The Advanced mode switch label.
        AdvancedMode => "settings.advanced.mode",
        /// The Advanced mode switch explanation.
        AdvancedModeDetail => "settings.advanced.mode_detail",
        /// The System notifications switch label.
        AdvancedNotifications => "settings.advanced.notifications",
        /// The System notifications switch explanation.
        AdvancedNotificationsDetail => "settings.advanced.notifications_detail",
        /// The Quit on close switch label.
        AdvancedQuitOnClose => "settings.advanced.quit_on_close",
        /// The Quit on close switch explanation.
        AdvancedQuitOnCloseDetail => "settings.advanced.quit_on_close_detail",
        /// The Advanced page's Thumbnail cache card heading.
        AdvancedCache => "settings.advanced.cache",
        /// The Cached cover thumbnails row label.
        AdvancedCacheRow => "settings.advanced.cache_row",
        /// The thumbnail cache explanation.
        AdvancedCacheDetail => "settings.advanced.cache_detail",
        /// The Clear cache action.
        AdvancedClearCache => "settings.advanced.clear_cache",
        /// The Advanced page's `ReplayGain` pass card heading.
        AdvancedPass => "settings.advanced.pass",
        /// The `ReplayGain` pass card explanation.
        AdvancedPassBlurb => "settings.advanced.pass_blurb",
        /// The Track values switch label.
        AdvancedPassTrackValues => "settings.advanced.pass_track_values",
        /// The Track values switch explanation.
        AdvancedPassTrackValuesDetail => "settings.advanced.pass_track_values_detail",
        /// The Album values switch label.
        AdvancedPassAlbumValues => "settings.advanced.pass_album_values",
        /// The Album values switch explanation.
        AdvancedPassAlbumValuesDetail => "settings.advanced.pass_album_values_detail",
        /// The re-measure switch label.
        AdvancedPassForce => "settings.advanced.pass_force",
        /// The re-measure switch explanation.
        AdvancedPassForceDetail => "settings.advanced.pass_force_detail",
        /// The pass-start refusal when neither value set is chosen.
        AdvancedPassPickValues => "settings.advanced.pass_pick_values",

        /// The Advanced page's Fidelity pass settings card heading.
        AdvancedFidelity => "settings.advanced.fidelity",
        /// The Analyze after every scan toggle label.
        AdvancedFidelityAfterScan => "settings.advanced.fidelity_after_scan",
        /// The Analyze after every scan toggle detail.
        AdvancedFidelityAfterScanDetail => "settings.advanced.fidelity_after_scan_detail",
        /// The Deep lossless verification toggle label.
        AdvancedFidelityDeepVerify => "settings.advanced.fidelity_deep_verify",
        /// The Deep lossless verification toggle detail (approximate cost
        /// and background/overnight guidance).
        AdvancedFidelityDeepVerifyDetail => "settings.advanced.fidelity_deep_verify_detail",

        /// The Re-analyze analyzed tracks toggle label.
        AdvancedFidelityForce => "settings.advanced.fidelity_force",
        /// The Re-analyze analyzed tracks toggle detail.
        AdvancedFidelityForceDetail => "settings.advanced.fidelity_force_detail",

        /// The Background load card heading.
        LibraryLoadProfile => "settings.library.load_profile",
        /// The Background load card explanation.
        LibraryLoadProfileDetail => "settings.library.load_profile_detail",
        /// The Light Background load option.
        LibraryLoadLight => "settings.library.load_light",
        /// The Balanced Background load option.
        LibraryLoadBalanced => "settings.library.load_balanced",
        /// The High Background load option.
        LibraryLoadHigh => "settings.library.load_high",
        /// The Full Background load option.
        LibraryLoadFull => "settings.library.load_full",
        /// The Library page's Library data card heading.
        LibraryLibraryData => "settings.library.library_data",
        /// The Rescan all folders row label.
        LibraryRescanAllLabel => "settings.library.rescan_all_label",
        /// The Rescan all folders row explanation.
        LibraryRescanAllDetail => "settings.library.rescan_all_detail",
        /// The Rescan all action.
        LibraryRescanAllAction => "settings.library.rescan_all_action",
        /// The Clear the library row label.
        LibraryClearLibraryLabel => "settings.library.clear_library_label",
        /// The Clear the library row explanation.
        LibraryClearLibraryDetail => "settings.library.clear_library_detail",
        /// The Clear library action.
        LibraryClearLibraryAction => "settings.library.clear_library_action",
        /// The Duplicate detection card heading.
        LibraryDuplicates => "settings.library.duplicates",
        /// The Folder path input label.
        LibraryFolderPath => "settings.library.folder_path",
        /// The placeholder the Add folder field shows before any folder is set.
        LibraryAddPathPlaceholder => "settings.library.add_path_placeholder",
        /// The Add folder action.
        LibraryAddFolder => "settings.library.add_folder",
        /// The Browse action.
        LibraryBrowse => "settings.library.browse",
        /// The placeholder the network identity field shows before any path is typed.
        LibraryNetworkPathPlaceholder => "settings.library.network_path_placeholder",
        /// The empty Library Paths list line.
        LibraryNoFolders => "settings.library.no_folders",
        /// The Forgotten subsection heading.
        LibraryForgotten => "settings.library.forgotten",
        /// The Forgotten subsection help line.
        LibraryForgottenHelp => "settings.library.forgotten_help",
        /// The Rescan action on a Library Path row.
        LibraryRescan => "settings.library.rescan",
        /// The Clear analysis data action.
        LibraryClearAnalysis => "settings.library.clear_analysis",
        /// The Forget action.
        LibraryForget => "settings.library.forget",
        /// The Locate action.
        LibraryLocate => "settings.library.locate",
        /// The Diagnostics action.
        LibraryDiagnostics => "settings.library.diagnostics",
        /// The Remove action.
        LibraryRemove => "settings.library.remove",
        /// A readiness line with a failed watcher; `status` and `reason` are
        /// arguments.
        LibraryWatchFailed => "settings.library.watch_failed",
        /// The Watch row label.
        LibraryWatch => "settings.library.watch",
        /// The Watch switch label.
        LibraryWatchForChanges => "settings.library.watch_for_changes",
        /// The Path Type row label.
        LibraryPathType => "settings.library.path_type",
        /// The advisory Path Type suggestion; `suggested` is a rendered Path
        /// Type label.
        LibrarySuggested => "settings.library.suggested",
        /// The Path Type segment's accessible label; `kind` is a rendered
        /// Path Type label.
        LibraryPathTypeAria => "settings.library.path_type_aria",
        /// The Diagnostics block heading; `label` names the Library Path.
        LibraryDiagnosticsHeading => "settings.library.diagnostics_heading",
        /// The Close diagnostics action.
        LibraryCloseDiagnostics => "settings.library.close_diagnostics",
        /// The Diagnostics Registered identity row label.
        LibraryDiagnosticsRegistered => "settings.library.diagnostics_registered",
        /// The Diagnostics Observed identity row label.
        LibraryDiagnosticsObserved => "settings.library.diagnostics_observed",
        /// The Diagnostics technical-details disclosure label.
        LibraryDiagnosticsTechnicalDetails => "settings.library.diagnostics_technical_details",
        /// The Diagnostics technical-details path-key line; `key` is the
        /// normalized path key.
        LibraryDiagnosticsPathKey => "settings.library.diagnostics_path_key",
        /// The Diagnostics technical-details policy line; `policy` is the
        /// rendered policy phrase.
        LibraryDiagnosticsPolicy => "settings.library.diagnostics_policy",
        /// The Diagnostics action that opens the relocation preview.
        LibraryOpenRelocationPreview => "settings.library.open_relocation_preview",
        /// The relocation preview path-policy line.
        LibraryPathPolicy => "settings.library.path_policy",
        /// The Network identity input label.
        LibraryNetworkIdentity => "settings.library.network_identity",
        /// The Save identity action.
        LibrarySaveIdentity => "settings.library.save_identity",
        /// The Clear action.
        LibraryClear => "settings.library.clear",
        /// The Collection marker switch label and row label.
        LibraryCollectionMarker => "settings.library.collection_marker",
        /// The Collection marker explanation for removable volumes.
        LibraryMarkerHelp => "settings.library.marker_help",
        /// The Collection marker unavailable note for other path kinds.
        LibraryMarkerUnavailable => "settings.library.marker_unavailable",
        /// The status after saving a network identity.
        LibrarySavedNetworkIdentity => "settings.library.saved_network_identity",
        /// The status after clearing a network identity.
        LibraryClearedNetworkIdentity => "settings.library.cleared_network_identity",
        /// The status after enabling the collection marker.
        LibraryMarkerEnabled => "settings.library.marker_enabled",
        /// The status after disabling the collection marker.
        LibraryMarkerDisabled => "settings.library.marker_disabled",
        /// The Locate folder picker's title; `label` names the Library Path.
        LibraryLocateHeading => "settings.library.locate_heading",
        /// The Confirm relocation control's label and text.
        LibraryConfirmRelocation => "settings.library.confirm_relocation",
        /// The relocation disabled reason while the worker runs.
        LibraryRelocationInProgress => "settings.library.relocation_in_progress",
        /// The relocation disabled reason while collisions block confirmation.
        LibraryResolveCollisions => "settings.library.resolve_collisions",
        /// The relocation preview heading; `label` names the Library Path.
        LibraryRelocationPreview => "settings.library.relocation_preview",
        /// The relocation preview old-root line.
        LibraryOldRoot => "settings.library.old_root",
        /// The relocation preview new-root line.
        LibraryNewRoot => "settings.library.new_root",
        /// The relocation preview volume-identity line.
        LibraryVolumeIdentity => "settings.library.volume_identity",
        /// The Confirm-disabled line; `reason` is the blocking reason.
        LibraryConfirmDisabled => "settings.library.confirm_disabled",
        /// The Relocation-failed line; `error` is the rendered error.
        LibraryRelocationFailed => "settings.library.relocation_failed",
        /// The relocation preview affected-track count label.
        LibraryRelocationCountTracks => "settings.library.relocation_count_tracks",
        /// The relocation preview playlist-entry count label.
        LibraryRelocationCountPlaylistEntries => "settings.library.relocation_count_playlist_entries",
        /// The relocation preview fingerprint count label.
        LibraryRelocationCountFingerprints => "settings.library.relocation_count_fingerprints",
        /// The relocation preview fidelity count label.
        LibraryRelocationCountFidelity => "settings.library.relocation_count_fidelity",
        /// The relocation preview duplicate-edge count label.
        LibraryRelocationCountDuplicateEdges => "settings.library.relocation_count_duplicate_edges",
        /// The relocation preview collisions heading.
        LibraryRelocationCollisions => "settings.library.relocation_collisions",
        /// The status after cancelling a relocation preview.
        LibraryRelocationCanceled => "settings.library.relocation_canceled",
        /// The Scans in progress row label.
        LibraryCancelScans => "settings.library.cancel_scans",
        /// The Scans in progress row explanation.
        LibraryCancelScansDetail => "settings.library.cancel_scans_detail",
        /// The Cancel scans action.
        LibraryCancelScansAction => "settings.library.cancel_scans_action",
        /// The Last scan row label.
        LibraryLastScan => "settings.library.last_scan",
        /// The Clear Library confirmation question.
        LibraryClearConfirm => "settings.library.clear_confirm",
        /// The typed-path refusal when the folder path is empty.
        LibraryEnterFolderPath => "settings.library.enter_folder_path",
        /// The Forget outcome status; `label` names the Library Path.
        LibraryForgotStatus => "settings.library.forgot_status",
        /// The Remove outcome status; `label` names the Library Path.
        LibraryRemovedStatus => "settings.library.removed_status",
        /// The Locate success status; `label` and `path` are arguments.
        LibraryLocatedStatus => "settings.library.located_status",
        /// The Locate re-enable status; `label` and `path` are arguments.
        LibraryReenabledStatus => "settings.library.reenabled_status",
        /// The Locate mismatch status; `path` and `label` are arguments.
        LibraryIdentityMismatchStatus => "settings.library.identity_mismatch_status",
        /// The Clear Library success status; `tracks` is the counted track
        /// fragment.
        LibraryClearedStatus => "settings.library.cleared_status",
        /// The relocation collision for an occupied destination.
        LibraryCollisionDestinationExists => "settings.library.collision.destination_exists",
        /// The relocation collision for two sources mapping to one destination.
        LibraryCollisionDuplicateDestination => "settings.library.collision.duplicate_destination",
        /// The relocation collision for overlapping roots; `detail` stays the
        /// Store's overlap description.
        LibraryCollisionRootOverlap => "settings.library.collision.root_overlap",
        /// The relocation collision for policy-reinterpreted spellings.
        LibraryCollisionPolicyReinterpretation => "settings.library.collision.policy_reinterpretation",
        /// A Library Path configuration failure: no active record matched.
        LibraryErrorPathNotActive => "settings.library.error.path_not_active",
        /// A Library Path configuration failure: network-only action.
        LibraryErrorNotNetwork => "settings.library.error.not_network",
        /// A Library Path configuration failure: removable-only action.
        LibraryErrorNotRemovable => "settings.library.error.not_removable",
        /// A Library Path configuration failure: no stable volume identity.
        LibraryErrorNoStableIdentity => "settings.library.error.no_stable_identity",
        /// A Library Path configuration failure: the mounted volume mismatched.
        LibraryErrorIdentityMismatch => "settings.library.error.identity_mismatch",
        /// A Library Path configuration failure: the volume is not mounted.
        LibraryErrorNotMounted => "settings.library.error.not_mounted",
        /// The collection-marker write failure; `detail` is opaque OS text.
        LibraryErrorMarkerWrite => "settings.library.error.marker_write",
        /// A relocation preview failure; `label` and `detail` are arguments.
        LibraryRelocationErrorPreviewFailed => "settings.library.error.relocation_preview_failed",
        /// A relocation refusal because the Library Path is no longer active.
        LibraryRelocationErrorNotActive => "settings.library.error.relocation_not_active",
        /// A relocation refusal because no volume is mounted at the candidate.
        LibraryRelocationErrorNoObservedVolume => "settings.library.error.relocation_no_observed_volume",
        /// A relocation refusal because the volume does not match the record.
        LibraryRelocationErrorVolumeMismatch => "settings.library.error.relocation_volume_mismatch",
        /// A relocation refusal because collisions block confirmation.
        LibraryRelocationErrorNotConfirmable => "settings.library.error.relocation_not_confirmable",
    }
}
