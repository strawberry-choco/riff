//! Keys for the Library screens, the playback screens, Duplicate Tracks and
//! the tag editor.
//!
//! Dotted `library.<area>.<item>`.

key_enum! {
    /// Library, playlist, queue, Now Playing, Duplicate Tracks and tag editor
    /// keys.
    pub enum LibraryKey {
        /// The shared empty-library hint: how to get tracks.
        EmptyAddFolderHint => "library.empty.add_folder_hint",
        /// The filtered empty state's hint template; `hint` and `query` are
        /// the surface's own hint and the search needle.
        EmptyFilteredHint => "library.empty.filtered_hint",
        /// The empty All Tracks title.
        NoTracksYet => "library.empty.no_tracks",
        /// The empty album or playlist track column title.
        NoTracksHereYet => "library.empty.no_tracks_here",
        /// The filtered track listing title.
        NoMatchingTracks => "library.empty.no_matching_tracks",
        /// The filtered Library hint.
        NothingInLibraryMatches => "library.empty.nothing_in_library_matches",
        /// The filtered album-track column hint.
        NothingInViewMatches => "library.empty.nothing_in_view_matches",
        /// The filtered genre-scoped column hint.
        NothingInGenreMatches => "library.empty.nothing_in_genre_matches",
        /// The generic empty-selection hint.
        SelectionNothingToShow => "library.empty.selection_nothing",
        /// The generic empty-selection title.
        NothingHereYet => "library.empty.nothing_here_yet",
        /// The empty Artists root title.
        NoArtistsYet => "library.empty.no_artists",
        /// The filtered artists title.
        NoMatchingArtists => "library.empty.no_matching_artists",
        /// The empty Albums root title.
        NoAlbumsYet => "library.empty.no_albums",
        /// The filtered albums title.
        NoMatchingAlbums => "library.empty.no_matching_albums",
        /// The empty Genres root title.
        NoGenresYet => "library.empty.no_genres",
        /// The empty Genres root hint.
        GenresEmptyHint => "library.empty.genres_hint",
        /// The filtered genres title.
        NoMatchingGenres => "library.empty.no_matching_genres",
        /// The empty genre's artists title.
        NoArtistsInGenre => "library.empty.no_artists_in_genre",
        /// The empty genre's artists hint.
        GenreNoArtistsHint => "library.empty.genre_no_artists_hint",
        /// The empty genre-artist's albums title.
        NoAlbumsInGenre => "library.empty.no_albums_in_genre",
        /// The empty genre-artist's albums hint.
        GenreArtistNoAlbumsHint => "library.empty.genre_artist_no_albums_hint",
        /// The empty Folders tree title.
        NoFoldersYet => "library.empty.no_folders",
        /// The Duplicates empty state's no-folders title.
        NoFoldersInLibrary => "library.empty.no_folders_in_library",
        /// The Duplicates empty state's no-folders hint.
        NoFoldersInLibraryHint => "library.empty.no_folders_in_library_hint",

        /// The first-run Add music folder button.
        AddMusicFolder => "library.action.add_music_folder",
        /// The first-run Open Library settings button.
        OpenLibrarySettings => "library.action.open_library_settings",
        /// The Duplicates no-folders Open Settings button.
        OpenSettings => "library.action.open_settings",

        /// The Flagged coverage line template; all four facts are rendered
        /// counted fragments.
        CoverageFlaggedLine => "library.coverage.flagged_line",
        /// A counted `flagged` coverage fragment; `value` is the grouped
        /// number.
        @plural CoverageFlagged => "library.coverage.flagged",
        /// A counted `analyzed` coverage fragment; `value` is the grouped
        /// number.
        @plural CoverageAnalyzed => "library.coverage.analyzed",
        /// A counted `failed` coverage fragment; `value` is the grouped
        /// number.
        @plural CoverageFailed => "library.coverage.failed",
        /// A counted `not analyzed` coverage fragment; `value` is the
        /// grouped number.
        @plural CoverageNotAnalyzed => "library.coverage.not_analyzed",
        /// The Fidelity pass coverage line template; `analyzed` and `total`
        /// are numbers, `failed` and `flagged` are counted fragments.
        CoverageFidelityLine => "library.coverage.fidelity_line",
        /// The Flagged empty-library coverage line.
        NoTracksInLibrary => "library.coverage.no_tracks_in_library",

        /// The Flagged pane's Fidelity pass card heading.
        FidelityPassTitle => "library.flagged.pass_title",
        /// The Fidelity pass card's explanation.
        FidelityPassBlurb => "library.flagged.pass_blurb",
        /// The Analyze after every scan toggle label.
        AnalyzeAfterScan => "library.flagged.analyze_after_scan",
        /// The Analyze after every scan toggle detail.
        AnalyzeAfterScanDetail => "library.flagged.analyze_after_scan_detail",
        /// The Re-analyze analyzed tracks toggle label.
        ReanalyzeTracks => "library.flagged.reanalyze_tracks",
        /// The Re-analyze analyzed tracks toggle detail.
        ReanalyzeTracksDetail => "library.flagged.reanalyze_tracks_detail",
        /// The Start pass action.
        StartPass => "library.flagged.start_pass",
        /// The Cancel pass action.
        CancelPass => "library.flagged.cancel_pass",
        /// The running indicator beside a pass's progress.
        Running => "library.flagged.running",
        /// The Flagged empty state title when nothing was analyzed.
        NothingAnalyzedYet => "library.flagged.nothing_analyzed_title",
        /// The Flagged empty state hint when nothing was analyzed.
        RunFidelityPassHint => "library.flagged.nothing_analyzed_hint",
        /// The Flagged empty state title when a clean pass found no flags.
        NoFlaggedTracks => "library.flagged.no_flags_title",
        /// The clean-pass hint when every track was analyzed.
        NoFlagsFoundHint => "library.flagged.no_flags_hint",
        /// The clean-pass hint when some tracks are not analyzed yet.
        NoFlagsFoundUnanalyzedHint => "library.flagged.no_flags_unanalyzed_hint",
        /// The Flagged read-error block title.
        FlaggedReadErrorTitle => "library.flagged.read_error_title",
        /// The Flagged read-error block hint.
        FlaggedReadErrorHint => "library.flagged.read_error_hint",

        /// The Duplicates pass action when no analysis ran yet.
        FindDuplicates => "library.duplicates.find",
        /// The scoped Duplicates pass action when no analysis ran yet.
        FindDuplicatesScoped => "library.duplicates.find_scoped",
        /// The Duplicates pass action when analysis is incomplete.
        AnalyzeRemaining => "library.duplicates.analyze_remaining",
        /// The scoped Duplicates pass action when analysis is incomplete.
        AnalyzeRemainingScoped => "library.duplicates.analyze_remaining_scoped",
        /// The Duplicates pass action when coverage is complete.
        RecheckDuplicates => "library.duplicates.recheck",
        /// The complete-coverage re-check confirmation question.
        RecheckConfirm => "library.duplicates.recheck_confirm",
        /// The re-check confirmation's action.
        RecheckAction => "library.duplicates.recheck_action",
        /// The Duplicates coverage line template; every fact is a counted
        /// fragment or number.
        CoverageDuplicateLine => "library.duplicates.coverage_line",
        /// A counted `pending` coverage fragment.
        @plural DuplicatePendingCount => "library.duplicates.pending",
        /// The plain-language evidence line for one verified group.
        @plural DuplicateEvidence => "library.duplicates.evidence_same_recording",
        /// The matcher confidence and overlap tooltip template.
        MatchEvidence => "library.duplicates.evidence",
        /// The Duplicate groups listbox label.
        DuplicateGroups => "library.duplicates.groups",
        /// The fallback Duplicate group row label.
        DuplicateGroup => "library.duplicates.group",
        /// The Duplicate group row's composed accessible label.
        DuplicateGroupLabel => "library.duplicates.group_label",
        /// The Track count shown on a duplicate group row.
        @plural DuplicateTrackCount => "library.duplicates.track_count",
        /// The All folders scope choice.
        AllFolders => "library.duplicates.all_folders",
        /// The Duplicates scope selector's accessible label.
        Scope => "library.duplicates.scope",
        /// A scope item's label with its stored Track count.
        DuplicateScopeOption => "library.duplicates.scope_option",
        /// The Duplicates search field's placeholder.
        DuplicateSearchPlaceholder => "library.duplicates.search_placeholder",
        /// The Duplicates sort control's accessible label.
        DuplicateSort => "library.duplicates.sort",
        /// The path sort option.
        DuplicateSortPath => "library.duplicates.sort_path",
        /// The Track-count sort option.
        DuplicateSortTracks => "library.duplicates.sort_tracks",
        /// The wasted-space sort option.
        DuplicateSortWasted => "library.duplicates.sort_wasted",
        /// The confidence sort option.
        DuplicateSortConfidence => "library.duplicates.sort_confidence",
        /// The unfiltered group count.
        @plural DuplicateGroupCount => "library.duplicates.group_count",
        /// The filtered group count; `shown` and `total` are numbers.
        DuplicateGroupCountFiltered => "library.duplicates.group_count_filtered",
        /// A group row's facts line; formats, folders and size are fragments.
        DuplicateGroupFacts => "library.duplicates.group_facts",
        /// A counted folder-count fragment.
        @plural DuplicateFolderCount => "library.duplicates.folder_count",
        /// The show-ignored toggle.
        DuplicateShowIgnored => "library.duplicates.show_ignored",
        /// The hide-ignored toggle.
        DuplicateHideIgnored => "library.duplicates.hide_ignored",
        /// The ignored tag on a restored group row.
        DuplicateIgnoredTag => "library.duplicates.ignored",
        /// The per-copy Keep control.
        DuplicateKeepThisCopy => "library.duplicates.keep_this_copy",
        /// The per-copy Keeping state.
        DuplicateKeeping => "library.duplicates.keeping",
        /// The move-to-Trash action.
        DuplicateMoveToTrash => "library.duplicates.move_to_trash",
        /// The keep-and-trash confirmation question; `keep` is a file name
        /// and `count` is counted.
        @plural DuplicateTrashConfirm => "library.duplicates.trash_confirm",
        /// The checked-copies trash confirmation; `count` is counted.
        @plural DuplicateTrashCheckedConfirm => "library.duplicates.trash_checked_confirm",
        /// The checked-copy count.
        @plural DuplicateCheckedCount => "library.duplicates.checked_count",
        /// The move-checked-to-Trash action.
        DuplicateMoveChecked => "library.duplicates.move_checked",
        /// The clear-checked action.
        DuplicateClearChecked => "library.duplicates.clear_checked",
        /// The select-one-copy checkbox's accessible label; `title` is the
        /// copy's display title.
        DuplicateSelectCopy => "library.duplicates.select_copy",
        /// The ignore-group action.
        DuplicateIgnoreGroup => "library.duplicates.ignore_group",
        /// The ignored-group status sentence.
        DuplicateIgnoredNotice => "library.duplicates.ignored_notice",
        /// The undo action.
        DuplicateUndo => "library.duplicates.undo",
        /// The restore-ignored-group action.
        DuplicateRestoreGroup => "library.duplicates.restore_group",
        /// The failed-read stage title; `count` is counted.
        @plural DuplicateFailedTitle => "library.duplicates.failed_title",
        /// The failed-read stage hint.
        DuplicateFailedHint => "library.duplicates.failed_hint",
        /// The retry-failed action.
        DuplicateRetryFailed => "library.duplicates.retry_failed",
        /// One failed row's label; `path` and `reason` are listed.
        DuplicateFailedRow => "library.duplicates.failed_row",
        /// The fallback reason when the adapter stored none.
        DuplicateFailedNoReason => "library.duplicates.failed_no_reason",
        /// The back-to-groups control.
        DuplicateBackToGroups => "library.duplicates.back_to_groups",
        /// The filtered-empty title; `query` is the search needle.
        DuplicateNoSearchMatch => "library.duplicates.no_search_match",
        /// The filtered-empty hint.
        DuplicateNoSearchMatchHint => "library.duplicates.no_search_hint",
        /// The clear-search action.
        DuplicateClearSearch => "library.duplicates.clear_search",
        /// The Fingerprinting phase label.
        DuplicatePhaseFingerprinting => "library.duplicates.phase_fingerprinting",
        /// The Matching phase label.
        DuplicatePhaseMatching => "library.duplicates.phase_matching",
        /// The pass progress count; `done` and `total` are numbers.
        DuplicatePassProgress => "library.duplicates.pass_progress",
        /// The Duplicates stage title when no group is selected.
        NoGroupSelected => "library.duplicates.no_group_selected_title",
        /// The Duplicates stage hint when no group is selected.
        NoGroupSelectedHint => "library.duplicates.no_group_selected_hint",
        /// The Duplicates empty state title before any analysis.
        NoDuplicatesCheckedYet => "library.duplicates.no_analysis_title",
        /// The Duplicates empty state hint before any analysis.
        NoDuplicatesCheckedHint => "library.duplicates.no_analysis_hint",
        /// The Duplicates empty state title for a folder scope.
        NoDuplicatesInFolder => "library.duplicates.no_folder_duplicates_title",
        /// The Duplicates empty state hint for a folder scope.
        NoDuplicatesInFolderHint => "library.duplicates.no_folder_duplicates_hint",
        /// The Duplicates partial-analysis empty state title.
        NoDuplicatesInAnalyzedTracks => "library.duplicates.partial_title",
        /// The Duplicates partial-analysis hint; `count` is counted.
        @plural PendingAnalysisTracks => "library.duplicates.pending_analysis",
        /// The Duplicates complete empty state title.
        NoDuplicatesFound => "library.duplicates.none_title",
        /// The complete-analysis hint for unique tracks; `count` is counted.
        @plural AllAnalyzedUnique => "library.duplicates.all_unique",
        /// The complete-analysis hint with failures; `count` is the analyzed
        /// tracks and `failed` is a counted fragment.
        @plural AllAnalyzedUniqueFailed => "library.duplicates.all_unique_failed",
        /// A counted failed-analysis fragment.
        @plural FailedAnalysisCount => "library.duplicates.failed_analysis",

        /// The Playlists empty stage hint.
        NoPlaylistsHint => "library.playlist.no_playlists_hint",
        /// The playlist header Play button's accessible label.
        PlayPlaylist => "library.playlist.play_aria",
        /// The playlist header Shuffle button's accessible label.
        ShufflePlaylist => "library.playlist.shuffle_aria",
        /// The Rename playlist action.
        RenamePlaylist => "library.playlist.rename",
        /// The Delete playlist action.
        DeletePlaylist => "library.playlist.delete",
        /// The rename band's Save button's accessible label.
        SaveName => "library.playlist.save_name",
        /// The save button text.
        Save => "library.playlist.save",
        /// The delete confirmation question.
        DeletePlaylistConfirm => "library.playlist.delete_confirm",
        /// The delete band's cancel button's accessible label.
        KeepPlaylist => "library.playlist.keep",
        /// The Playlist not found empty state title.
        PlaylistNotFound => "library.playlist.not_found",
        /// The Playlist not found empty state hint.
        PlaylistNotFoundHint => "library.playlist.not_found_hint",
        /// The empty playlist stage title.
        PlaylistEmptyTitle => "library.playlist.empty_title",
        /// The empty playlist stage hint.
        PlaylistEmptyHint => "library.playlist.empty_hint",
        /// The empty playlist's Browse All Tracks action.
        BrowseAllTracks => "library.playlist.browse_all",
        /// The dangling playlist row's remove action label.
        RemoveFromPlaylist => "library.playlist.remove",
        /// The rename refusal when the playlist left the store.
        PlaylistNoLongerExists => "library.playlist.no_longer_exists",
        /// The reorder failure sentence; `detail` is opaque store text.
        ReorderFailed => "library.playlist.reorder_failed",

        /// The Up Next heading with an empty queue.
        UpNext => "library.queue.up_next",
        /// The Up Next heading while a track plays; `count` is counted.
        @plural UpNextUpcoming => "library.queue.upcoming",
        /// The Up Next heading for a parked queue; `count` is counted.
        @plural UpNextQueued => "library.queue.queued",
        /// The Clear upcoming heading control.
        ClearUpcoming => "library.queue.clear_upcoming",
        /// The Clear queue heading control.
        ClearQueue => "library.queue.clear_queue",
        /// The Clear upcoming confirmation question; `count` is counted.
        @plural ClearUpcomingConfirm => "library.queue.clear_upcoming_confirm",
        /// The Clear queue confirmation question.
        ClearQueueConfirm => "library.queue.clear_queue_confirm",
        /// The Clear confirmation button.
        Clear => "library.queue.clear",
        /// The empty queue title.
        QueueEmptyTitle => "library.queue.empty_title",
        /// The empty queue hint.
        QueueEmptyHint => "library.queue.empty_hint",
        /// The honest remaining queue footer; `count` is counted.
        @plural MoreCount => "library.queue.more",
        /// The pinned current row's position readout.
        Now => "library.queue.now",
        /// The upcoming row's accessible gesture description.
        QueueRowAria => "library.queue.row_aria",

        /// The Now Playing header.
        NowPlayingTitle => "library.now_playing.title",
        /// The Now Playing close control's accessible label.
        CloseNowPlaying => "library.now_playing.close",
        /// The Now Playing empty state hint.
        NothingPlayingHint => "library.now_playing.empty_hint",
        /// The Now Playing meta line's track-number field; `number` is the
        /// track number.
        TrackNumber => "library.now_playing.track_number",

        /// The tag editor's header.
        TagEditTitle => "library.tag_editor.title",
        /// The Cancel button's accessible label in the tag editor.
        CancelTagEdit => "library.tag_editor.cancel",
        /// The track session's save button text.
        SaveTrack => "library.tag_editor.save_track",
        /// The track session's save button accessible label.
        SaveTrackAria => "library.tag_editor.save_track_aria",
        /// The album session's save button text.
        SaveAlbum => "library.tag_editor.save_album",
        /// The album session's save button accessible label.
        SaveAlbumAria => "library.tag_editor.save_album_aria",
        /// The discard-band question.
        DiscardChangesQuestion => "library.tag_editor.discard_question",
        /// The discard button's accessible label.
        DiscardChangesAria => "library.tag_editor.discard_aria",
        /// The discard button text.
        DiscardChanges => "library.tag_editor.discard",
        /// The keep-editing button text and accessible label.
        KeepEditing => "library.tag_editor.keep_editing",
        /// The measurements disclosure's open label.
        HideMeasurements => "library.tag_editor.hide_measurements",
        /// The measurements disclosure's closed label.
        ShowMeasurements => "library.tag_editor.show_measurements",
        /// The measurements disclosure's heading.
        Measurements => "library.tag_editor.measurements",
        /// The album tag edit's target-missing status.
        AlbumNoLongerInLibrary => "library.tag_editor.album_no_longer",
        /// The save status when nothing changed.
        NoChanges => "library.tag_editor.no_changes",
        /// The save status when a blank field left nothing to save.
        EnterValueToSave => "library.tag_editor.enter_value",
    }
}
