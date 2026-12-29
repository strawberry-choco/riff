//! Keys for the native context menus, the tray and the platform layer's
//! copy: picker outcomes, notifications and the folder-added counts.
//!
//! Dotted `menus.<area>.<item>`.

key_enum! {
    /// Menu and platform keys.
    pub enum MenusKey {
        /// The collection and track menu's Play item.
        ItemPlay => "menus.item.play",
        /// The collection and track menu's Play Next item.
        ItemPlayNext => "menus.item.play_next",
        /// The collection and track menu's Add to Queue item.
        ItemAddToQueue => "menus.item.add_to_queue",
        /// The collection menu's Shuffle item.
        ItemShuffle => "menus.item.shuffle",
        /// The track menu's Add to Playlist submenu.
        ItemAddToPlaylist => "menus.item.add_to_playlist",
        /// The track menu's favorite flip when the track is favorited.
        ItemRemoveFromFavorites => "menus.item.remove_from_favorites",
        /// The track menu's favorite flip when it is not.
        ItemAddToFavorites => "menus.item.add_to_favorites",
        /// The track menu's Edit Tags item.
        ItemEditTags => "menus.item.edit_tags",
        /// The track menu's targeted `ReplayGain` item.
        ItemMeasureReplayGain => "menus.item.measure_replaygain",
        /// The track menu's targeted Fidelity analysis item.
        ItemAnalyzeFidelity => "menus.item.analyze_fidelity",
        /// The track menu's Inspect Fidelity item.
        ItemInspectFidelity => "menus.item.inspect_fidelity",
        /// The track menu's Reveal in folder item.
        ItemRevealInFolder => "menus.item.reveal_in_folder",
        /// The playlist entry menu's Move Up item.
        ItemMoveUp => "menus.item.move_up",
        /// The playlist entry menu's Move Down item.
        ItemMoveDown => "menus.item.move_down",
        /// The playlist entry menu's Remove from Playlist item.
        ItemRemoveFromPlaylist => "menus.item.remove_from_playlist",
        /// The queue row menu's Play now item.
        ItemPlayNow => "menus.item.play_now",
        /// The queue row menu's lowercase Play next item.
        ItemPlayNextQueue => "menus.item.play_next_queue",
        /// The queue row menu's Remove from queue item.
        ItemRemoveFromQueue => "menus.item.remove_from_queue",
        /// The Add-to-Playlist submenu's disabled line when no playlist exists.
        ItemNoPlaylistsYet => "menus.item.no_playlists_yet",

        /// The tray's Show item; the brand name stays.
        TrayShow => "menus.tray.show",
        /// The tray's Play/Pause item.
        TrayPlayPause => "menus.tray.play_pause",
        /// The tray's Next item.
        TrayNext => "menus.tray.next",
        /// The tray's Previous item.
        TrayPrevious => "menus.tray.previous",
        /// The tray's Quit item.
        TrayQuit => "menus.tray.quit",

        /// The favorite-flip failure toast's title.
        ToastFavoriteTitle => "menus.toast.favorite_title",
        /// The favorite-flip failure toast's body; `detail` is opaque
        /// third-party text.
        ToastFavoriteBody => "menus.toast.favorite_body",
        /// The playlist-mutation failure toast's title.
        ToastPlaylistTitle => "menus.toast.playlist_title",
        /// The playlist-mutation failure toast's body; `detail` is opaque
        /// third-party text.
        ToastPlaylistBody => "menus.toast.playlist_body",

        /// The folder-accepted toast's title.
        ToastFolderAddedTitle => "menus.toast.folder_added_title",
        /// The folder-accepted toast's body; `path` is the accepted root.
        ToastFolderAddedBody => "menus.toast.folder_added_body",
        /// The folder-refusal toast's title.
        ToastFolderNotAddedTitle => "menus.toast.folder_not_added_title",
        /// The picker failure toast's title.
        ToastPickerFailedTitle => "menus.toast.picker_failed_title",
        /// The picker failure toast's body; `error` is opaque third-party
        /// text.
        ToastPickerFailedBody => "menus.toast.picker_failed_body",
        /// The reveal failure toast's title.
        ToastRevealFailedTitle => "menus.toast.reveal_failed_title",
        /// The reveal failure toast's body; `detail` is opaque platform
        /// text.
        ToastRevealFailedBody => "menus.toast.reveal_failed_body",
        /// The Trash success toast's title.
        ToastTrashTitle => "menus.toast.trash_title",
        /// The Trash success toast's body; `count` is counted.
        @plural ToastTrashBody => "menus.toast.trash_body",
        /// The Trash failure toast's title.
        ToastTrashFailedTitle => "menus.toast.trash_failed_title",
        /// The Trash failure toast's body; `detail` is opaque platform text.
        ToastTrashFailedBody => "menus.toast.trash_failed_body",
        /// The duplicate-ignore failure toast's title.
        ToastDuplicateIgnoreFailedTitle => "menus.toast.duplicate_ignore_failed_title",
        /// The duplicate-ignore failure toast's body; `detail` is opaque
        /// store text.
        ToastDuplicateIgnoreFailedBody => "menus.toast.duplicate_ignore_failed_body",
        /// The file dialog's title.
        DialogAddFolders => "menus.dialog.add_folders",

        /// The Settings status line after one folder registered; `count` is
        /// counted.
        @plural StatusFoldersAdded => "menus.status.folders_added",
        /// The refusal when the path does not exist; `path` is the typed
        /// candidate.
        RefusalMissingPath => "menus.refusal.missing_path",
        /// The refusal when the candidate is not a directory; `path` is the
        /// typed candidate.
        RefusalNotDirectory => "menus.refusal.not_directory",
    }
}
