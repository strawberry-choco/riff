use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::messages::{Key, ModelKey, TextOrKey};

/// Unique identifier for a track in the library.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrackId(pub String);

/// The sort mode of a track listing — the Tracks column, All Tracks, a user
/// playlist, or a smart list. The default is each listing's canonical order:
/// track-number ascending within an album, playlist order for a playlist,
/// path order for the flat list. `TrackSort::as_sort_key` feeds the Scroll
/// Memory's content fingerprint, so the discriminants are part of its
/// contract: a new order appends, it never renumbers the ones before it.
///
/// It lives in the shared contract crate because the frontend's sort header
/// names it without an edge to the backend, and the backend re-exports it at
/// its historical `riff_backend::app::state` path.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TrackSort {
    /// The listing's canonical order, ascending.
    #[default]
    NumberAsc = 0,
    /// The canonical order reversed.
    NumberDesc = 1,
    /// Title A–Z (case-insensitive; ties keep the canonical order).
    TitleAsc = 2,
    /// Title Z–A (case-insensitive; ties keep the canonical order).
    TitleDesc = 3,
    /// Artist A–Z (case-insensitive; ties keep the canonical order).
    ArtistAsc = 4,
    /// Artist Z–A (case-insensitive; ties keep the canonical order).
    ArtistDesc = 5,
    /// Album A–Z (case-insensitive; ties keep the canonical order).
    AlbumAsc = 6,
    /// Album Z–A (case-insensitive; ties keep the canonical order).
    AlbumDesc = 7,
    /// Length, shortest first; unknown lengths lead (they sort as zero).
    DurationAsc = 8,
    /// Length, longest first; unknown lengths trail.
    DurationDesc = 9,
}

impl TrackSort {
    /// The Scroll Memory fingerprint key for this mode: two listings render
    /// the same content identity only when this value matches, so a sort
    /// change resets the remembered scroll instead of restoring a stale
    /// offset.
    #[must_use]
    pub fn as_sort_key(self) -> u8 {
        self as u8
    }
}

impl TrackId {
    pub fn from_path(path: &Path) -> Self {
        TrackId(path.to_string_lossy().to_string())
    }
}

/// A track in the music library.
#[derive(Debug, Clone)]
pub struct Track {
    pub id: TrackId,
    pub file_path: PathBuf,
    pub metadata: TrackMetadata,
    pub duration: Option<Duration>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    /// How many times this track has finished playing. Persisted in the
    /// Application Store's tracks table; incremented when playback reaches
    /// `TrackEnded`.
    pub play_count: u32,
    /// When this track last finished playing (`None` = never played).
    pub last_played: Option<SystemTime>,
    /// When this track was first added to the library. Set once at scan time
    /// and never refreshed — it drives the "Recently Added" smart playlist.
    /// Deliberately NOT the filesystem mtime, which changes on tag edits.
    pub date_added: Option<SystemTime>,
    /// Whether the listener marked this Track as a favorite. Persisted in
    /// the Application Store's tracks table; set and cleared through the
    /// store's favorite setter. A user fact, not scan data: rescans and tag
    /// edits preserve it, and removing the Track from the Library removes
    /// the flag with the row — favorites never dangle.
    pub favorite: bool,
    /// The track's precomputed lowercase search blob — the same value the
    /// Application Store derives into its `search_text` column at write
    /// time (`title artist album album_artist`, lowercased). Surfaced on
    /// every read so view-side filtering matches against the stored column
    /// without re-formatting per frame. Empty for freshly scanned (not yet
    /// committed) tracks; the store recomputes it on write.
    pub search_text: String,
}

impl Track {
    /// Build the freshly scanned [`Track`] shape: the facts a scan produces —
    /// the identity, the file path, the metadata, and the optional audio
    /// format (`duration`, `sample_rate`, `channels`) — with the four
    /// user-dependent fields fixed to the values a brand-new Track always
    /// has: no finished plays, never played, not a favorite, and an empty
    /// search blob (the store derives `search_text` from metadata at write
    /// time, so a freshly scanned Track carries none yet).
    ///
    /// The first-add instant is a caller-supplied value, not a clock read:
    /// "stamp first-add once, at scan time" is the scan site's policy, so the
    /// stored entity stays free of a wall clock and a test can pass a fixed
    /// instant or none.
    #[must_use]
    pub fn fresh_scan(
        id: TrackId,
        file_path: PathBuf,
        metadata: TrackMetadata,
        duration: Option<Duration>,
        sample_rate: Option<u32>,
        channels: Option<u16>,
        date_added: Option<SystemTime>,
    ) -> Self {
        Self {
            id,
            file_path,
            metadata,
            duration,
            sample_rate,
            channels,
            play_count: 0,
            last_played: None,
            date_added,
            favorite: false,
            search_text: String::new(),
        }
    }
}

/// The six auto-generated, read-only smart playlists (REQ-ML-009). Each is
/// computed on demand from local library metadata, the favorite flags, and
/// play history — purely offline, no network access, and never persisted as
/// its own entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SmartPlaylistKind {
    Favorites,
    RecentlyAdded,
    MostPlayed,
    RecentlyPlayed,
    NeverPlayed,
    LostGems,
}

impl SmartPlaylistKind {
    /// Every smart playlist in stable display order, for the UI to enumerate.
    pub const ALL: [SmartPlaylistKind; 6] = [
        SmartPlaylistKind::Favorites,
        SmartPlaylistKind::RecentlyAdded,
        SmartPlaylistKind::MostPlayed,
        SmartPlaylistKind::RecentlyPlayed,
        SmartPlaylistKind::NeverPlayed,
        SmartPlaylistKind::LostGems,
    ];

    /// Human-readable name shown in the library explorer.
    pub fn display_name(self) -> &'static str {
        match self {
            SmartPlaylistKind::Favorites => "Favorites",
            SmartPlaylistKind::RecentlyAdded => "Recently Added",
            SmartPlaylistKind::MostPlayed => "Most Played",
            SmartPlaylistKind::RecentlyPlayed => "Recently Played",
            SmartPlaylistKind::NeverPlayed => "Never Played",
            SmartPlaylistKind::LostGems => "Lost Gems",
        }
    }

    /// The translation key for the list's display name.
    ///
    /// The frontend renders this in the active locale; [`Self::display_name`]
    /// stays the English word for logs and the store's name rule.
    pub const fn display_name_key(self) -> Key {
        Key::Model(match self {
            SmartPlaylistKind::Favorites => ModelKey::SmartListFavorites,
            SmartPlaylistKind::RecentlyAdded => ModelKey::SmartListRecentlyAdded,
            SmartPlaylistKind::MostPlayed => ModelKey::SmartListMostPlayed,
            SmartPlaylistKind::RecentlyPlayed => ModelKey::SmartListRecentlyPlayed,
            SmartPlaylistKind::NeverPlayed => ModelKey::SmartListNeverPlayed,
            SmartPlaylistKind::LostGems => ModelKey::SmartListLostGems,
        })
    }
}

/// Metadata fields are read once and then skipped by the scan's freshness
/// filter, so a tag added to [`TrackMetadata`] would never reach a library
/// indexed before it existed. Bump this whenever the shape of stored
/// metadata moves forward: an Application Store recording a lower version
/// re-reads every known Track on its next completed scan, once, and the scan
/// stamps the version back up. The four `ReplayGain` facts are the
/// exception: a rescan never refreshes them, so a new analysis column is
/// backfilled by measurement, not by this re-read.
///
/// The number describes the metadata shape and the columns that hold it, not
/// any user preference, so it lives beside the struct it versions rather than
/// with Settings.
pub const METADATA_VERSION: u32 = 2;

/// Metadata extracted from an audio file.
///
/// Note: derives `PartialEq` but not `Eq` — the `ReplayGain` fields are
/// `f32`, which has no total equality.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub genre: Option<String>,
    pub year: Option<u32>,
    pub composer: Option<String>,
    pub comment: Option<String>,
    /// `ReplayGain` track gain in dB (e.g. `-6.54`). A stored analysis fact,
    /// imported from the `REPLAYGAIN_TRACK_GAIN` tag when the Track is first
    /// cataloged; `None` while unmeasured.
    pub replaygain_track_gain: Option<f32>,
    /// `ReplayGain` track peak as a linear ratio (0..1). A stored analysis
    /// fact, imported from the `REPLAYGAIN_TRACK_PEAK` tag at first catalog.
    /// Used to cap applied gain so amplified samples cannot clip.
    pub replaygain_track_peak: Option<f32>,
    /// `ReplayGain` album gain in dB (e.g. `-7.12`). A stored analysis fact,
    /// imported from the `REPLAYGAIN_ALBUM_GAIN` tag at first catalog; `None`
    /// while unmeasured.
    ///
    /// Every Track of an Album carries the same value: the album pair is one
    /// fact about the Album, stored beside each of its members.
    pub replaygain_album_gain: Option<f32>,
    /// `ReplayGain` album peak as a linear ratio (0..1). A stored analysis
    /// fact, imported from the `REPLAYGAIN_ALBUM_PEAK` tag at first catalog.
    /// The peak counterpart of [`TrackMetadata::replaygain_album_gain`]:
    /// caps the album gain the same way the track peak caps the track gain.
    pub replaygain_album_peak: Option<f32>,
}

impl TrackMetadata {
    pub fn display_title(&self, fallback_path: &Path) -> String {
        self.title.clone().unwrap_or_else(|| {
            fallback_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown")
                .replace('_', " ")
        })
    }

    pub fn display_artist(&self) -> String {
        self.artist
            .clone()
            .unwrap_or_else(|| "Unknown Artist".to_string())
    }

    pub fn display_album(&self) -> Cow<'_, str> {
        match &self.album {
            Some(album) => Cow::Borrowed(album),
            None => Cow::Borrowed("Unknown Album"),
        }
    }

    pub fn display_album_artist(&self) -> Cow<'_, str> {
        match &self.album_artist {
            Some(album_artist) => Cow::Borrowed(album_artist),
            None => Cow::Owned(self.display_artist()),
        }
    }

    /// The display title as user data, or the keyed fallback when neither a
    /// title tag nor a readable file stem exists.
    ///
    /// The frontend renders the key in the active locale; `display_title`
    /// stays the English fallback for sorting and logs.
    pub fn display_title_or_key(&self, fallback_path: &Path) -> TextOrKey {
        if let Some(title) = &self.title {
            return TextOrKey::Text(title.clone());
        }
        match fallback_path.file_stem().and_then(|stem| stem.to_str()) {
            Some(stem) => TextOrKey::Text(stem.replace('_', " ")),
            None => TextOrKey::Key(Key::Model(ModelKey::MetadataUnknown)),
        }
    }

    /// The display artist as user data, or the keyed `Unknown Artist`
    /// fallback when the artist tag is absent.
    pub fn display_artist_or_key(&self) -> TextOrKey {
        self.artist.clone().map_or(
            TextOrKey::Key(Key::Model(ModelKey::MetadataUnknownArtist)),
            TextOrKey::Text,
        )
    }

    /// The display album as user data, or the keyed `Unknown Album` fallback
    /// when the album tag is absent.
    pub fn display_album_or_key(&self) -> TextOrKey {
        self.album.clone().map_or(
            TextOrKey::Key(Key::Model(ModelKey::MetadataUnknownAlbum)),
            TextOrKey::Text,
        )
    }

    /// The display album artist as user data, or the keyed fallback the
    /// artist uses when both tags are absent.
    pub fn display_album_artist_or_key(&self) -> TextOrKey {
        self.album_artist
            .clone()
            .map_or_else(|| self.display_artist_or_key(), TextOrKey::Text)
    }

    /// The lowercased `title artist album album_artist` blob the store
    /// derives into its `search_text` column. Built with an exact-capacity
    /// buffer; the separator layout (three spaces, always present) matches
    /// the former `format!` byte-for-byte so stored and recomputed values
    /// agree.
    pub fn search_text(&self) -> String {
        let title = self.title.as_deref().unwrap_or("");
        let artist = self.artist.as_deref().unwrap_or("");
        let album = self.album.as_deref().unwrap_or("");
        let album_artist = self.album_artist.as_deref().unwrap_or("");
        let mut text = String::with_capacity(
            title.len() + artist.len() + album.len() + album_artist.len() + 3,
        );
        text.push_str(title);
        text.push(' ');
        text.push_str(artist);
        text.push(' ');
        text.push_str(album);
        text.push(' ');
        text.push_str(album_artist);
        text.to_lowercase()
    }
}

/// An album in the music library (aggregate of tracks).
#[derive(Debug, Clone)]
pub struct Album {
    pub title: String,
    pub artist: String,
    pub tracks: Vec<TrackId>,
    pub year: Option<u32>,
    pub genre: Option<String>,
}

/// An artist in the music library.
#[derive(Debug, Clone)]
pub struct Artist {
    pub name: String,
    pub albums: Vec<String>,
}

/// One aggregated genre row of the genre read model: the genre name as
/// tagged on tracks, plus how many stored tracks carry it. Tracks without a
/// genre (missing or empty) aggregate into nothing — there is no row for
/// them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenreCount {
    pub genre: String,
    pub tracks: usize,
}

/// Cover art source for a track. Embedded art shares its bytes behind an
/// `Arc`, so handing the source between threads (reader → cover service →
/// loader) bumps a refcount instead of copying megapixel payloads.
#[derive(Debug, Clone)]
pub enum CoverSource {
    Embedded(Arc<Vec<u8>>),
    Filesystem(PathBuf),
    None,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fresh-scan shape is pinned at its one seam: the four
    /// user-dependent fields hold a freshly scanned Track's values, and the
    /// caller-supplied facts round-trip unchanged.
    #[test]
    fn fresh_scan_fixes_the_user_dependent_fields_and_round_trips_its_facts() {
        let id = TrackId::from_path(Path::new("/music/a.flac"));
        let metadata = TrackMetadata {
            title: Some("A Title".to_string()),
            artist: Some("An Artist".to_string()),
            ..TrackMetadata::default()
        };
        let first_add = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let duration = Duration::from_mins(3);

        let track = Track::fresh_scan(
            id.clone(),
            PathBuf::from("/music/a.flac"),
            metadata.clone(),
            Some(duration),
            Some(44_100),
            Some(2),
            Some(first_add),
        );

        // The four user-dependent fields a scan zeroes: no finished plays,
        // never played, not a favorite, and no search blob yet.
        assert_eq!(track.play_count, 0);
        assert_eq!(track.last_played, None);
        assert!(!track.favorite);
        assert_eq!(track.search_text, "");

        // Every caller-supplied fact round-trips.
        assert_eq!(track.id, id);
        assert_eq!(track.file_path, PathBuf::from("/music/a.flac"));
        assert_eq!(track.metadata, metadata);
        assert_eq!(track.duration, Some(duration));
        assert_eq!(track.sample_rate, Some(44_100));
        assert_eq!(track.channels, Some(2));
        assert_eq!(track.date_added, Some(first_add));
    }

    #[test]
    fn keyed_display_values_use_keys_for_the_missing_fallbacks() {
        let empty = TrackMetadata::default();
        assert_eq!(
            empty.display_title_or_key(Path::new("/music/a_b.flac")),
            TextOrKey::Text("a b".to_owned())
        );
        assert_eq!(
            empty.display_title_or_key(Path::new("/")),
            TextOrKey::Key(Key::Model(ModelKey::MetadataUnknown))
        );
        assert_eq!(
            empty.display_artist_or_key(),
            TextOrKey::Key(Key::Model(ModelKey::MetadataUnknownArtist))
        );
        assert_eq!(
            empty.display_album_or_key(),
            TextOrKey::Key(Key::Model(ModelKey::MetadataUnknownAlbum))
        );
        assert_eq!(
            empty.display_album_artist_or_key(),
            TextOrKey::Key(Key::Model(ModelKey::MetadataUnknownArtist))
        );

        let filled = TrackMetadata {
            title: Some("Neon".to_owned()),
            artist: Some("Mara".to_owned()),
            album: Some("Night".to_owned()),
            album_artist: Some("Mara & Co".to_owned()),
            ..TrackMetadata::default()
        };
        assert_eq!(
            filled.display_title_or_key(Path::new("/music/a_b.flac")),
            TextOrKey::Text("Neon".to_owned())
        );
        assert_eq!(
            filled.display_artist_or_key(),
            TextOrKey::Text("Mara".to_owned())
        );
        assert_eq!(
            filled.display_album_or_key(),
            TextOrKey::Text("Night".to_owned())
        );
        assert_eq!(
            filled.display_album_artist_or_key(),
            TextOrKey::Text("Mara & Co".to_owned())
        );
    }

    #[test]
    fn smart_list_display_keys_match_each_builtin_name() {
        assert_eq!(
            SmartPlaylistKind::Favorites.display_name_key(),
            Key::Model(ModelKey::SmartListFavorites)
        );
        assert_eq!(
            SmartPlaylistKind::RecentlyAdded.display_name_key(),
            Key::Model(ModelKey::SmartListRecentlyAdded)
        );
        assert_eq!(
            SmartPlaylistKind::MostPlayed.display_name_key(),
            Key::Model(ModelKey::SmartListMostPlayed)
        );
        assert_eq!(
            SmartPlaylistKind::RecentlyPlayed.display_name_key(),
            Key::Model(ModelKey::SmartListRecentlyPlayed)
        );
        assert_eq!(
            SmartPlaylistKind::NeverPlayed.display_name_key(),
            Key::Model(ModelKey::SmartListNeverPlayed)
        );
        assert_eq!(
            SmartPlaylistKind::LostGems.display_name_key(),
            Key::Model(ModelKey::SmartListLostGems)
        );
    }
}
