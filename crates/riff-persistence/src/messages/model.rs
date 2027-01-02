//! Keys for the view vocabulary: tool-tab names, tag fields, library-path
//! status wording, Settings page names, appearance choices, smart-list names
//! and the matchable-field and metadata fallback words.
//!
//! Dotted `model.<area>.<item>`.

key_enum! {
    /// Model and view-vocabulary keys.
    pub enum ModelKey {
        /// The Library tool tab.
        TabLibrary => "model.tab.library",
        /// The Smart Lists tool tab.
        TabSmartLists => "model.tab.smart_lists",
        /// The Playlists tool tab.
        TabPlaylists => "model.tab.playlists",
        /// The Duplicates tool tab.
        TabDuplicates => "model.tab.duplicates",
        /// The Flagged Tracks tool tab.
        TabFlagged => "model.tab.flagged",
        /// The Settings tool tab.
        TabSettings => "model.tab.settings",
        /// The Properties right tool tab.
        TabProperties => "model.tab.properties",
        /// The Fidelity right tool tab.
        TabFidelity => "model.tab.fidelity",

        /// The tag editor's Title field.
        TagTitle => "model.tag.title",
        /// The tag editor's Artist field.
        TagArtist => "model.tag.artist",
        /// The tag editor's Album field.
        TagAlbum => "model.tag.album",
        /// The tag editor's Album artist field.
        TagAlbumArtist => "model.tag.album_artist",
        /// The tag editor's Genre field.
        TagGenre => "model.tag.genre",
        /// The tag editor's Year field.
        TagYear => "model.tag.year",
        /// The tag editor's Track number field.
        TagTrackNumber => "model.tag.track_number",
        /// The tag editor's Track gain field.
        TagTrackGain => "model.tag.track_gain",
        /// The tag editor's Track peak field.
        TagTrackPeak => "model.tag.track_peak",
        /// The tag editor's Album gain field.
        TagAlbumGain => "model.tag.album_gain",
        /// The tag editor's Album peak field.
        TagAlbumPeak => "model.tag.album_peak",
        /// The album draft field placeholder when tracks disagree.
        TagDifferent => "model.tag.placeholder_different",
        /// The tag field placeholder when the value is unset.
        TagNone => "model.tag.placeholder_none",

        /// The library readiness line when no scan has reported.
        StatusRegistered => "model.status.registered",
        /// The inline readiness phrase for a registered library.
        StatusRegisteredInline => "model.status.registered_inline",
        /// The readiness line while a scan counts files; `count` is counted.
        @plural StatusScanning => "model.status.scanning",
        /// The inline readiness phrase while a scan counts files; `count` is
        /// counted.
        @plural StatusScanningInline => "model.status.scanning_inline",
        /// The readiness line after a scan counted tracks; `count` is counted.
        @plural StatusScanned => "model.status.scanned",
        /// The inline readiness phrase after a scan counted tracks; `count` is
        /// counted.
        @plural StatusScannedInline => "model.status.scanned_inline",
        /// The readiness line for an unavailable folder.
        StatusUnavailable => "model.status.unavailable",
        /// The inline readiness phrase for an unavailable folder.
        StatusUnavailableInline => "model.status.unavailable_inline",
        /// The readiness line for a disconnected library.
        StatusOffline => "model.status.offline",
        /// The inline readiness phrase for a disconnected library.
        StatusOfflineInline => "model.status.offline_inline",
        /// The readiness line for a relocation candidate path.
        StatusPendingRelocation => "model.status.pending_relocation",
        /// The inline readiness phrase for a relocation candidate path.
        StatusPendingRelocationInline => "model.status.pending_relocation_inline",
        /// The inline readiness phrase for a path conflict.
        StatusConflictInline => "model.status.conflict_inline",
        /// The readiness line for a failed library path.
        StatusFailed => "model.status.failed",
        /// The inline readiness phrase for a failed library path.
        StatusFailedInline => "model.status.failed_inline",

        /// The path policy word for case-insensitive matching.
        PolicyCaseInsensitive => "model.policy.case_insensitive",
        /// The path policy word for case-sensitive matching.
        PolicyCaseSensitive => "model.policy.case_sensitive",
        /// The path policy word for Unicode normalization.
        PolicyUnicodeNormalizing => "model.policy.unicode_normalizing",
        /// The path policy word for byte-exact Unicode.
        PolicyByteExactUnicode => "model.policy.byte_exact_unicode",

        /// The last-seen line when no stamp exists.
        PathNeverSeen => "model.path.never_seen",
        /// The last-seen line with a relative age argument.
        PathLastSeen => "model.path.last_seen",
        /// The display label of a local library path.
        PathKindLocal => "model.path.kind_local",
        /// The display label of a removable library path.
        PathKindRemovable => "model.path.kind_removable",
        /// The display label of a network library path.
        PathKindNetwork => "model.path.kind_network",

        /// The human words of the stable volume identifier identity source.
        IdentitySourceStableVolumeId => "model.identity_source.stable_volume_id",
        /// The human words of the removable-volume label identity source.
        IdentitySourceRemovableLabel => "model.identity_source.removable_label",
        /// The human words of the collection marker identity source.
        IdentitySourceCollectionMarker => "model.identity_source.collection_marker",
        /// The human words of the configured network identity source.
        IdentitySourceNetworkIdentity => "model.identity_source.network_identity",
        /// The human words of the path-only identity source.
        IdentitySourceLocalPath => "model.identity_source.local_path",

        /// A volume identity line: the source in human words and its raw
        /// value; `source` and `value` are arguments.
        IdentityWithValue => "model.identity.with_value",
        /// A volume identity line with no value set; `source` is an argument.
        IdentityNotSet => "model.identity.not_set",
        /// The Observed identity line when no volume is mounted.
        IdentityObservedNone => "model.identity.observed_none",

        /// The Diagnostics verdict for an available Library Path.
        VerdictAvailable => "model.verdict.available",
        /// The Diagnostics verdict for an unavailable Library Path.
        VerdictUnavailable => "model.verdict.unavailable",
        /// The Diagnostics verdict for a Library Path whose mount holds
        /// another volume.
        VerdictConflict => "model.verdict.conflict",
        /// The Diagnostics verdict for a moved volume; `path` is the
        /// candidate mount path.
        VerdictRelocationPending => "model.verdict.relocation_pending",

        /// The Settings page label Library.
        SettingsPageLibrary => "model.settings_page.library",
        /// The Settings page label Playback.
        SettingsPagePlayback => "model.settings_page.playback",
        /// The Settings page label Appearance.
        SettingsPageAppearance => "model.settings_page.appearance",
        /// The Settings page label Language.
        SettingsPageLanguage => "model.settings_page.language",
        /// The Settings page label Advanced.
        SettingsPageAdvanced => "model.settings_page.advanced",
        /// The Settings page label About.
        SettingsPageAbout => "model.settings_page.about",

        /// The appearance choice Dark.
        AppearanceDark => "model.appearance.dark",
        /// The appearance choice Light.
        AppearanceLight => "model.appearance.light",
        /// The appearance choice System.
        AppearanceSystem => "model.appearance.system",
        /// The appearance choice Dark high contrast.
        AppearanceDarkHighContrast => "model.appearance.dark_high_contrast",
        /// The appearance choice Light high contrast.
        AppearanceLightHighContrast => "model.appearance.light_high_contrast",

        /// The refusal when a playlist name is empty.
        EnterPlaylistName => "model.name.enter_playlist",
        /// The refusal when a smart-list name is empty.
        EnterListName => "model.name.enter_list",
        /// The refusal when a built-in smart-list name is taken; `name` is
        /// the localized built-in list name.
        NameBuiltinConflict => "model.name.builtin_conflict",

        /// The built-in smart list Favorites.
        SmartListFavorites => "model.smart_list.favorites",
        /// The built-in smart list Recently Added.
        SmartListRecentlyAdded => "model.smart_list.recently_added",
        /// The built-in smart list Most Played.
        SmartListMostPlayed => "model.smart_list.most_played",
        /// The built-in smart list Recently Played.
        SmartListRecentlyPlayed => "model.smart_list.recently_played",
        /// The built-in smart list Never Played.
        SmartListNeverPlayed => "model.smart_list.never_played",
        /// The built-in smart list Lost Gems.
        SmartListLostGems => "model.smart_list.lost_gems",

        /// The matchable field Genre.
        FieldGenre => "model.field.genre",
        /// The matchable field Artist.
        FieldArtist => "model.field.artist",
        /// The matchable field Album Artist.
        FieldAlbumArtist => "model.field.album_artist",
        /// The matchable field Album.
        FieldAlbum => "model.field.album",
        /// The matchable field Title.
        FieldTitle => "model.field.title",
        /// The matchable field Composer.
        FieldComposer => "model.field.composer",
        /// The matchable field Comment.
        FieldComment => "model.field.comment",
        /// The matchable field Year.
        FieldYear => "model.field.year",
        /// The matchable field Duration.
        FieldDuration => "model.field.duration",
        /// The matchable field Plays.
        FieldPlays => "model.field.plays",
        /// The matchable field Last played.
        FieldLastPlayed => "model.field.last_played",
        /// The matchable field Date added.
        FieldDateAdded => "model.field.date_added",
        /// The matchable field Favorite.
        FieldFavorite => "model.field.favorite",
        /// The matchable field Sample rate.
        FieldSampleRate => "model.field.sample_rate",
        /// The matchable field Channels.
        FieldChannels => "model.field.channels",
        /// The matchable field Lossless.
        FieldLossless => "model.field.lossless",
        /// The matchable field Content lossless.
        FieldContentLossless => "model.field.content_lossless",
        /// The catalog row for a field with no answer.
        FieldUnanswered => "model.field.unanswered",

        /// The fallback title when a track has neither title nor file stem.
        MetadataUnknown => "model.metadata.unknown",
        /// The fallback artist for a track with no artist tag.
        MetadataUnknownArtist => "model.metadata.unknown_artist",
        /// The fallback album for a track with no album tag.
        MetadataUnknownAlbum => "model.metadata.unknown_album",
    }
}
