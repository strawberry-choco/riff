//! Keys for the shared frontend components: loading, sort headers and track
//! rows.
//!
//! Dotted `components.<area>.<item>`.

key_enum! {
    /// Shared component keys.
    pub enum ComponentsKey {
        /// The loading block's accessible label.
        LoadingLabel => "components.loading.label",
        /// The loading block's visible word.
        LoadingText => "components.loading.text",

        /// The sort menu row for track number ascending.
        SortTrackNumberAsc => "components.sort.track_number_asc",
        /// The sort menu row for track number descending.
        SortTrackNumberDesc => "components.sort.track_number_desc",
        /// The sort menu row for title ascending.
        SortTitleAsc => "components.sort.title_asc",
        /// The sort menu row for title descending.
        SortTitleDesc => "components.sort.title_desc",
        /// The sort menu row for artist ascending.
        SortArtistAsc => "components.sort.artist_asc",
        /// The sort menu row for artist descending.
        SortArtistDesc => "components.sort.artist_desc",
        /// The sort menu row for album ascending.
        SortAlbumAsc => "components.sort.album_asc",
        /// The sort menu row for album descending.
        SortAlbumDesc => "components.sort.album_desc",
        /// The sort menu row for time ascending.
        SortDurationAsc => "components.sort.time_asc",
        /// The sort menu row for time descending.
        SortDurationDesc => "components.sort.time_desc",
        /// The file order's short label ascending.
        SortFileOrderAsc => "components.sort.file_order_asc",
        /// The file order's short label descending.
        SortFileOrderDesc => "components.sort.file_order_desc",
        /// The entity sort direction A–Z.
        SortDirectionAz => "components.sort.direction_az",
        /// The entity sort direction Z–A.
        SortDirectionZa => "components.sort.direction_za",
        /// The entity sort tooltip for sorting A to Z.
        SortTooltipAz => "components.sort.tooltip_sort_az",
        /// The entity sort tooltip for sorting Z to A.
        SortTooltipZa => "components.sort.tooltip_sort_za",
        /// The sequence column header `#`.
        SortColumnNumber => "components.sort.column_number",
        /// The title column header.
        SortColumnTitle => "components.sort.column_title",
        /// The artist column header.
        SortColumnArtist => "components.sort.column_artist",
        /// The album column header.
        SortColumnAlbum => "components.sort.column_album",
        /// The time column header.
        SortColumnTime => "components.sort.column_time",
        /// The track-number field name in the sort aria label.
        SortFieldTrackNumber => "components.sort.field_track_number",
        /// The title field name in the sort aria label.
        SortFieldTitle => "components.sort.field_title",
        /// The artist field name in the sort aria label.
        SortFieldArtist => "components.sort.field_artist",
        /// The album field name in the sort aria label.
        SortFieldAlbum => "components.sort.field_album",
        /// The time field name in the sort aria label.
        SortFieldTime => "components.sort.field_time",
        /// The sort control's aria label naming the standing order.
        SortAriaNow => "components.sort.aria_now",
        /// The column target's aria label.
        SortAriaBy => "components.sort.aria_by",

        /// The track row's favorite state fragment.
        TrackFavorite => "components.track_row.favorite",
        /// The track row's playing state fragment.
        TrackPlaying => "components.track_row.playing",
        /// The track row's missing state fragment.
        TrackMissing => "components.track_row.missing",
        /// The track row's offline state fragment.
        TrackOffline => "components.track_row.offline",
        /// The favorite control's label when the track is favorited.
        TrackFavorited => "components.track_row.favorited",
        /// The favorite control's label when the track is not favorited.
        TrackFavoriteLabel => "components.track_row.favorite_label",
        /// The missing marker after a playlist entry.
        TrackMissingMarker => "components.track_row.missing_marker",
        /// The offline marker on a track row.
        TrackOfflineMarker => "components.track_row.offline_marker",
    }
}
