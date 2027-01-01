//! Keys for the shell chrome: the shortcut reference, title bar, sidebar,
//! player bar, toasts, tool rails, focus anchor and the Properties inspector.
//!
//! Dotted `shell.<area>.<item>`.

key_enum! {
    /// Shell chrome keys.
    pub enum ShellKey {
        /// The keyboard-shortcut reference's title and the title-bar button's
        /// accessible name.
        ShortcutsTitle => "shell.shortcuts.title",
        /// The shortcut sheet's accessible close label.
        ShortcutsClose => "shell.shortcuts.close",
        /// The shortcut sheet's visible Close button.
        ShortcutsCloseButton => "shell.shortcuts.close_button",
        /// The shortcut sheet's macOS Command caveat.
        ShortcutsMacNote => "shell.shortcuts.mac_note",
        /// A shortcut row's accessible label; `keys` and `action` are
        /// arguments.
        ShortcutsRowAria => "shell.shortcuts.row_aria",
        /// The shortcut sheet group heading Global.
        ShortcutsGroupGlobal => "shell.shortcuts.group.global",
        /// The shortcut sheet group heading Transport.
        ShortcutsGroupTransport => "shell.shortcuts.group.transport",
        /// The shortcut sheet group heading Navigation.
        ShortcutsGroupNavigation => "shell.shortcuts.group.navigation",
        /// The shortcut sheet group heading Lists.
        ShortcutsGroupLists => "shell.shortcuts.group.lists",
        /// The shortcut sheet group heading Queue.
        ShortcutsGroupQueue => "shell.shortcuts.group.queue",
        /// The shortcut sheet group heading Forms.
        ShortcutsGroupForms => "shell.shortcuts.group.forms",

        /// The shared action label Previous track.
        ActionPreviousTrack => "shell.action.previous_track",
        /// The shared action label Next track.
        ActionNextTrack => "shell.action.next_track",
        /// The shared action label Stop.
        ActionStop => "shell.action.stop",
        /// The shared action label Pause.
        ActionPause => "shell.action.pause",
        /// The shared action label Play.
        ActionPlay => "shell.action.play",
        /// The shared action label Shuffle play.
        ActionShufflePlay => "shell.action.shuffle_play",
        /// The shared action label Toggle shuffle.
        ActionToggleShuffle => "shell.action.toggle_shuffle",
        /// The shared action label Cycle repeat mode.
        ActionCycleRepeat => "shell.action.cycle_repeat",
        /// The shared action label Mute.
        ActionMute => "shell.action.mute",
        /// The shared action label Open queue.
        ActionOpenQueue => "shell.action.open_queue",
        /// The shared action label Exit expanded player.
        ActionExitExpanded => "shell.action.exit_expanded",
        /// The shared action label Expand player.
        ActionExpand => "shell.action.expand",
        /// The judge-free seek slider's accessible label.
        ActionSeek => "shell.action.seek",
        /// The volume slider's accessible label.
        ActionVolume => "shell.action.volume",
        /// The shortcut action Open keyboard shortcuts.
        ActionOpenShortcuts => "shell.action.open_shortcuts",

        /// The shortcut action Play the focused track.
        ShortcutPlayFocused => "shell.shortcuts.action.play_focused",
        /// The shortcut action Play the focused track next.
        ShortcutPlayFocusedNext => "shell.shortcuts.action.play_focused_next",
        /// The shortcut action Add the focused track to the queue.
        ShortcutAddFocusedToQueue => "shell.shortcuts.action.add_focused_to_queue",
        /// The shortcut action Remove the focused playlist entry or Up Next row.
        ShortcutRemoveFocusedEntry => "shell.shortcuts.action.remove_focused_entry",
        /// The shortcut action Show or hide Properties.
        ShortcutToggleProperties => "shell.shortcuts.action.toggle_properties",
        /// The shortcut action Play the focused upcoming track now.
        ShortcutPlayFocusedUpcoming => "shell.shortcuts.action.play_focused_upcoming",
        /// The shortcut action Activate the Library tab and focus search.
        ShortcutFocusSearch => "shell.shortcuts.action.focus_search",
        /// The shortcut action Dismiss the topmost layer.
        ShortcutDismissLayer => "shell.shortcuts.action.dismiss_layer",
        /// The shortcut action Open Up Next and focus the queue.
        ShortcutOpenUpNext => "shell.shortcuts.action.open_up_next",
        /// The shortcut action Show or hide the left pane.
        ShortcutToggleLeftPane => "shell.shortcuts.action.toggle_left_pane",
        /// The shortcut action Move to the next control.
        ShortcutNextControl => "shell.shortcuts.action.next_control",
        /// The shortcut action Move to the previous control.
        ShortcutPreviousControl => "shell.shortcuts.action.previous_control",
        /// The shortcut action Play or pause when no control holds the cursor.
        ShortcutPlayPauseIdle => "shell.shortcuts.action.play_pause_idle",
        /// The shortcut action Seek back 5 seconds.
        ShortcutSeekBack => "shell.shortcuts.action.seek_back",
        /// The shortcut action Seek forward 5 seconds.
        ShortcutSeekForward => "shell.shortcuts.action.seek_forward",
        /// The shortcut action Volume up 5%.
        ShortcutVolumeUp => "shell.shortcuts.action.volume_up",
        /// The shortcut action Volume down 5%.
        ShortcutVolumeDown => "shell.shortcuts.action.volume_down",
        /// The shortcut action Mute or unmute.
        ShortcutMuteUnmute => "shell.shortcuts.action.mute_unmute",
        /// The shortcut action Move the cursor up.
        ShortcutCursorUp => "shell.shortcuts.action.cursor_up",
        /// The shortcut action Move the cursor down.
        ShortcutCursorDown => "shell.shortcuts.action.cursor_down",
        /// The shortcut action Move left.
        ShortcutMoveLeft => "shell.shortcuts.action.move_left",
        /// The shortcut action Move right.
        ShortcutMoveRight => "shell.shortcuts.action.move_right",
        /// The shortcut action Activate the focused control or row.
        ShortcutActivateControl => "shell.shortcuts.action.activate_control",
        /// The shortcut action Favorite the focused track.
        ShortcutFavoriteTrack => "shell.shortcuts.action.favorite_track",
        /// The shortcut action Open the focused row's menu.
        ShortcutRowMenu => "shell.shortcuts.action.row_menu",
        /// The shortcut action Move the focused entry or rail tab up.
        ShortcutMoveEntryUp => "shell.shortcuts.action.move_entry_up",
        /// The shortcut action Move the focused entry or rail tab down.
        ShortcutMoveEntryDown => "shell.shortcuts.action.move_entry_down",
        /// The shortcut action Remove the focused upcoming row.
        ShortcutRemoveUpcoming => "shell.shortcuts.action.remove_upcoming",
        /// The shortcut action Reach the contextual Clear upcoming control.
        ShortcutReachClearUpcoming => "shell.shortcuts.action.reach_clear_upcoming",
        /// The shortcut action Move between fields, sliders and controls.
        ShortcutMoveControls => "shell.shortcuts.action.move_controls",
        /// The shortcut action Press the focused switch, choice or button.
        ShortcutPressControl => "shell.shortcuts.action.press_control",
        /// The shortcut action Commit a smart-list editor value.
        ShortcutCommitValue => "shell.shortcuts.action.commit_value",
        /// The shortcut action Cancel the tag edit or editor.
        ShortcutCancelEdit => "shell.shortcuts.action.cancel_edit",

        /// The title bar search field's placeholder.
        TitleBarSearchPlaceholder => "shell.title_bar.search_placeholder",
        /// The title bar search field's accessible label.
        TitleBarSearchLabel => "shell.title_bar.search_label",
        /// The title bar's clear-search control label.
        TitleBarClearSearch => "shell.title_bar.clear_search",

        /// The Settings pane tablist's accessible label.
        SidebarSettingsPages => "shell.sidebar.settings_pages",
        /// The Library pane tablist's accessible label.
        SidebarLibraryRows => "shell.sidebar.library_rows",
        /// The Smart Lists pane tablist's accessible label.
        SidebarSmartListsRows => "shell.sidebar.smart_lists_rows",
        /// The Playlists pane tablist's accessible label.
        SidebarPlaylistsRows => "shell.sidebar.playlists_rows",
        /// The Playlists pane heading.
        SidebarPlaylistsHeading => "shell.sidebar.playlists_heading",
        /// The new-playlist control's label.
        SidebarNewPlaylist => "shell.sidebar.new_playlist",
        /// The playlist name field's label and placeholder.
        SidebarPlaylistName => "shell.sidebar.playlist_name",
        /// The create-playlist control's label.
        SidebarCreatePlaylist => "shell.sidebar.create_playlist",
        /// The create-row Create action.
        SidebarCreate => "shell.sidebar.create",
        /// The create-row Cancel action.
        SidebarCancel => "shell.sidebar.cancel",
        /// The Smart Lists pane heading.
        SidebarSmartListsHeading => "shell.sidebar.smart_lists_heading",
        /// The new-smart-list control's label.
        SidebarNewSmartList => "shell.sidebar.new_smart_list",
        /// The custom smart-list menu Edit action.
        SidebarMenuEdit => "shell.sidebar.menu.edit",
        /// The custom smart-list menu Duplicate action.
        SidebarMenuDuplicate => "shell.sidebar.menu.duplicate",
        /// The custom smart-list menu Rename action.
        SidebarMenuRename => "shell.sidebar.menu.rename",
        /// The custom smart-list menu Delete action.
        SidebarMenuDelete => "shell.sidebar.menu.delete",
        /// The Library row All Tracks.
        SidebarLibraryAllTracks => "shell.sidebar.library.all_tracks",
        /// The Library row Artists.
        SidebarLibraryArtists => "shell.sidebar.library.artists",
        /// The Library row Albums.
        SidebarLibraryAlbums => "shell.sidebar.library.albums",
        /// The Library row Genres.
        SidebarLibraryGenres => "shell.sidebar.library.genres",
        /// The Library row Folders.
        SidebarLibraryFolders => "shell.sidebar.library.folders",

        /// The player bar's idle title line.
        PlayerNothingPlaying => "shell.player.nothing_playing",
        /// The player bar's idle hint line.
        PlayerIdleHint => "shell.player.idle_hint",

        /// The toast dismiss control's label.
        ToastsDismiss => "shell.toasts.dismiss",
        /// The toast severity word Success.
        ToastsSeveritySuccess => "shell.toasts.severity.success",
        /// The toast severity word Info.
        ToastsSeverityInfo => "shell.toasts.severity.info",
        /// The toast severity word Warning.
        ToastsSeverityWarning => "shell.toasts.severity.warning",
        /// The toast severity word Error.
        ToastsSeverityError => "shell.toasts.severity.error",

        /// The left tool rail tablist's accessible label.
        ToolTabsLibraryTools => "shell.tool_tabs.library_tools",
        /// The keyboard-focus anchor's accessible label.
        LayoutKeyboardFocus => "shell.layout.keyboard_focus",

        /// The Properties header kind TRACK.
        InspectorKindTrack => "shell.inspector.kind.track",
        /// The Properties header kind ALBUM.
        InspectorKindAlbum => "shell.inspector.kind.album",
        /// The Properties header kind ARTIST.
        InspectorKindArtist => "shell.inspector.kind.artist",
        /// The Properties header kind GENRE.
        InspectorKindGenre => "shell.inspector.kind.genre",
        /// The Properties pane's empty header.
        InspectorProperties => "shell.inspector.properties",
        /// The right tool rail's tablist label.
        InspectorRightTools => "shell.inspector.right_tools",
        /// The Properties pane's close control label.
        InspectorCloseProperties => "shell.inspector.close_properties",
        /// The Properties cover's accessible label: pressing it opens the
        /// enlarged cover popup.
        InspectorCoverOpen => "shell.inspector.cover_open",
        /// The enlarged cover popup's title.
        CoverPopupTitle => "shell.cover.title",
        /// The enlarged cover popup's accessible close label.
        CoverPopupClose => "shell.cover.close",
        /// The enlarged cover popup's visible Close button.
        CoverPopupCloseButton => "shell.cover.close_button",
        /// The Fidelity pane's close control label.
        InspectorCloseFidelity => "shell.inspector.close_fidelity",
        /// The Properties pane's selection placeholder.
        InspectorSelectTrack => "shell.inspector.select_track",
        /// The Properties tag section heading.
        InspectorTags => "shell.inspector.tags",
        /// The Properties edit-tags control label.
        InspectorEditTags => "shell.inspector.edit_tags",
        /// The Properties Fidelity section heading.
        InspectorFidelity => "shell.inspector.fidelity",
        /// The Properties details section heading.
        InspectorDetails => "shell.inspector.details",
        /// A mixed tag row's line; `tracks` is the counted track word.
        InspectorMixedAcross => "shell.inspector.mixed_across",
        /// A tag row's missing value.
        InspectorNoValue => "shell.inspector.no_value",
        /// The tooltip tail after capped distinct values; `count` is counted.
        @plural InspectorAndMore => "shell.inspector.and_more",

        /// The failed-analysis row label Status.
        InspectorStatus => "shell.inspector.status",
        /// The fallback failure reason when the store carries none.
        InspectorAnalysisFailed => "shell.inspector.analysis_failed",
        /// The failed-analysis row value.
        InspectorCouldNotAnalyze => "shell.inspector.could_not_analyze",
        /// The Flags row label.
        InspectorFlags => "shell.inspector.flags",
        /// The Flags row value when no findings exist.
        InspectorFlagsNone => "shell.inspector.flags_none",
        /// The unanalyzed format line's trailing phrase.
        InspectorNotAnalyzedInline => "shell.inspector.not_analyzed_inline",
        /// The unanalyzed format line when no facts exist.
        InspectorNotAnalyzed => "shell.inspector.not_analyzed",
        /// The Format row label.
        InspectorFormat => "shell.inspector.format",
        /// The Loudness row label.
        InspectorLoudness => "shell.inspector.loudness",
        /// The Dynamics row label.
        InspectorDynamics => "shell.inspector.dynamics",
        /// The Bandwidth row label.
        InspectorBandwidth => "shell.inspector.bandwidth",
        /// The Integrity row label.
        InspectorIntegrity => "shell.inspector.integrity",
        /// A measured row's missing-fact value.
        InspectorNotMeasured => "shell.inspector.not_measured",
        /// The clean-spectrum provenance caveat.
        InspectorNoFlagsNote => "shell.inspector.no_flags_note",
        /// The Flags row value when several findings exist; `count` is counted.
        @plural InspectorFlagsCount => "shell.inspector.flags_count",
        /// A loudness value in LUFS.
        InspectorLufs => "shell.inspector.lufs",
        /// A true-peak value in dBTP.
        InspectorDbtp => "shell.inspector.dbtp",
        /// A loudness range value in LU.
        InspectorLra => "shell.inspector.lra",
        /// A peak-to-loudness value in LU.
        InspectorPlr => "shell.inspector.plr",
        /// A bandwidth value in kHz.
        InspectorKhz => "shell.inspector.khz",
        /// The track details row label Plays.
        InspectorDetailPlays => "shell.inspector.detail.plays",
        /// The track details row label Last played.
        InspectorDetailLastPlayed => "shell.inspector.detail.last_played",
        /// The details row label Path.
        InspectorDetailPath => "shell.inspector.detail.path",
        /// The album details row label Artist.
        InspectorDetailArtist => "shell.inspector.detail.artist",
        /// The details row label Tracks.
        InspectorDetailTracks => "shell.inspector.detail.tracks",
        /// The artist details row label Albums.
        InspectorDetailAlbums => "shell.inspector.detail.albums",
        /// The Last played line for a stamp less than a minute old.
        InspectorLastPlayedJustNow => "shell.inspector.last_played.just_now",
        /// The compact Last played line in minutes; `count` is counted.
        @plural InspectorLastPlayedMinutes => "shell.inspector.last_played.minutes",
        /// The compact Last played line in hours; `count` is counted.
        @plural InspectorLastPlayedHours => "shell.inspector.last_played.hours",
        /// The compact Last played line in days; `count` is counted.
        @plural InspectorLastPlayedDays => "shell.inspector.last_played.days",
    }
}
