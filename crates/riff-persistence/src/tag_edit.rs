//! The Tag Edit vocabulary shared by the Store, the backend, and the frontend.
//!
//! An edit is a sparse map over the ten editable metadata fields, each in one
//! of three states: absent (leave the value alone), [`TagChange::Set`] (the
//! user's value), or [`TagChange::Clear`] (the user's explicit removal, which
//! survives rescans as a stored tombstone). The Store applies the edit to the
//! imported base tags and materializes the result into `tracks`.

use crate::track::TrackMetadata;

/// One of the ten editable metadata fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TagField {
    Title,
    Artist,
    Album,
    AlbumArtist,
    TrackNumber,
    DiscNumber,
    Genre,
    Year,
    Composer,
    Comment,
}

impl TagField {
    /// Every editable field, in the editor's field order.
    pub const ALL: [Self; 10] = [
        Self::Title,
        Self::Artist,
        Self::Album,
        Self::AlbumArtist,
        Self::TrackNumber,
        Self::DiscNumber,
        Self::Genre,
        Self::Year,
        Self::Composer,
        Self::Comment,
    ];

    /// The stable identifier stored in `track_tag_edits.field`.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Artist => "artist",
            Self::Album => "album",
            Self::AlbumArtist => "album_artist",
            Self::TrackNumber => "track_number",
            Self::DiscNumber => "disc_number",
            Self::Genre => "genre",
            Self::Year => "year",
            Self::Composer => "composer",
            Self::Comment => "comment",
        }
    }

    /// The inverse of [`Self::id`]; `None` for an identifier this build does
    /// not know.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.id() == id)
    }

    /// Whether the field carries a number rather than text.
    #[must_use]
    pub const fn is_numeric(self) -> bool {
        matches!(self, Self::TrackNumber | Self::DiscNumber | Self::Year)
    }

    /// The field's current value in `metadata`, when present.
    #[must_use]
    pub fn get(self, metadata: &TrackMetadata) -> Option<TagValue> {
        match self {
            Self::Title => metadata.title.clone().map(TagValue::Text),
            Self::Artist => metadata.artist.clone().map(TagValue::Text),
            Self::Album => metadata.album.clone().map(TagValue::Text),
            Self::AlbumArtist => metadata.album_artist.clone().map(TagValue::Text),
            Self::TrackNumber => metadata.track_number.map(TagValue::Number),
            Self::DiscNumber => metadata.disc_number.map(TagValue::Number),
            Self::Genre => metadata.genre.clone().map(TagValue::Text),
            Self::Year => metadata.year.map(TagValue::Number),
            Self::Composer => metadata.composer.clone().map(TagValue::Text),
            Self::Comment => metadata.comment.clone().map(TagValue::Text),
        }
    }

    /// Write `value` into `metadata`; `None` clears the field.
    ///
    /// A value of the wrong kind cannot arise from a typed edit or a
    /// `CHECK`-constrained row, so it leaves the field alone rather than
    /// panicking.
    pub fn apply(self, metadata: &mut TrackMetadata, value: Option<&TagValue>) {
        match (self, value) {
            (Self::Title, Some(TagValue::Text(v))) => metadata.title = Some(v.clone()),
            (Self::Title, None) => metadata.title = None,
            (Self::Artist, Some(TagValue::Text(v))) => metadata.artist = Some(v.clone()),
            (Self::Artist, None) => metadata.artist = None,
            (Self::Album, Some(TagValue::Text(v))) => metadata.album = Some(v.clone()),
            (Self::Album, None) => metadata.album = None,
            (Self::AlbumArtist, Some(TagValue::Text(v))) => metadata.album_artist = Some(v.clone()),
            (Self::AlbumArtist, None) => metadata.album_artist = None,
            (Self::TrackNumber, Some(TagValue::Number(v))) => metadata.track_number = Some(*v),
            (Self::TrackNumber, None) => metadata.track_number = None,
            (Self::DiscNumber, Some(TagValue::Number(v))) => metadata.disc_number = Some(*v),
            (Self::DiscNumber, None) => metadata.disc_number = None,
            (Self::Genre, Some(TagValue::Text(v))) => metadata.genre = Some(v.clone()),
            (Self::Genre, None) => metadata.genre = None,
            (Self::Year, Some(TagValue::Number(v))) => metadata.year = Some(*v),
            (Self::Year, None) => metadata.year = None,
            (Self::Composer, Some(TagValue::Text(v))) => metadata.composer = Some(v.clone()),
            (Self::Composer, None) => metadata.composer = None,
            (Self::Comment, Some(TagValue::Text(v))) => metadata.comment = Some(v.clone()),
            (Self::Comment, None) => metadata.comment = None,
            _ => {}
        }
    }
}

/// One field's value, typed by the field's kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagValue {
    Text(String),
    Number(u32),
}

/// What a user asked to happen to one field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagChange<T> {
    Set(T),
    Clear,
}

/// One field's stored override: a value pins the field against the imported
/// base tags; `None` is an explicit clear.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagOverride {
    pub field: TagField,
    pub value: Option<TagValue>,
}

/// A sparse edit over the editable metadata fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TagEdit {
    pub title: Option<TagChange<String>>,
    pub artist: Option<TagChange<String>>,
    pub album: Option<TagChange<String>>,
    pub album_artist: Option<TagChange<String>>,
    pub track_number: Option<TagChange<u32>>,
    pub disc_number: Option<TagChange<u32>>,
    pub genre: Option<TagChange<String>>,
    pub year: Option<TagChange<u32>>,
    pub composer: Option<TagChange<String>>,
    pub comment: Option<TagChange<String>>,
}

impl TagEdit {
    /// Whether this edit names no field at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.artist.is_none()
            && self.album.is_none()
            && self.album_artist.is_none()
            && self.track_number.is_none()
            && self.disc_number.is_none()
            && self.genre.is_none()
            && self.year.is_none()
            && self.composer.is_none()
            && self.comment.is_none()
    }

    /// The edit as stored overrides, in field order.
    #[must_use]
    pub fn changes(&self) -> Vec<TagOverride> {
        let Self {
            title,
            artist,
            album,
            album_artist,
            track_number,
            disc_number,
            genre,
            year,
            composer,
            comment,
        } = self;
        let text = |field: TagField, change: &Option<TagChange<String>>| {
            change.as_ref().map(|change| TagOverride {
                field,
                value: match change {
                    TagChange::Set(value) => Some(TagValue::Text(value.clone())),
                    TagChange::Clear => None,
                },
            })
        };
        let number = |field: TagField, change: &Option<TagChange<u32>>| {
            change.as_ref().map(|change| TagOverride {
                field,
                value: match change {
                    TagChange::Set(value) => Some(TagValue::Number(*value)),
                    TagChange::Clear => None,
                },
            })
        };
        [
            text(TagField::Title, title),
            text(TagField::Artist, artist),
            text(TagField::Album, album),
            text(TagField::AlbumArtist, album_artist),
            number(TagField::TrackNumber, track_number),
            number(TagField::DiscNumber, disc_number),
            text(TagField::Genre, genre),
            number(TagField::Year, year),
            text(TagField::Composer, composer),
            text(TagField::Comment, comment),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Apply every named field of this edit to `metadata`; a
    /// [`TagChange::Clear`] removes the field.
    pub fn apply_to(&self, metadata: &mut TrackMetadata) {
        for change in self.changes() {
            change.field.apply(metadata, change.value.as_ref());
        }
    }
}

impl TrackMetadata {
    /// This metadata with every override applied on top, leaving the source
    /// untouched.
    #[must_use]
    pub fn with_overrides(&self, overrides: &[TagOverride]) -> Self {
        let mut merged = self.clone();
        for change in overrides {
            change.field.apply(&mut merged, change.value.as_ref());
        }
        merged
    }
}

/// The Store's four `ReplayGain` facts, as one write carries them: gains in
/// dB, peaks as linear ratios. Only `Some` fields move; `None` fields leave
/// the stored value untouched — a write never clears a value it was not
/// asked to set.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ReplayGainTags {
    pub track_gain: Option<f32>,
    pub track_peak: Option<f32>,
    pub album_gain: Option<f32>,
    pub album_peak: Option<f32>,
}

impl ReplayGainTags {
    /// A write of just a Track's own measured pair.
    #[must_use]
    pub fn track_pair(gain: f32, peak: f32) -> Self {
        Self {
            track_gain: Some(gain),
            track_peak: Some(peak),
            ..Self::default()
        }
    }

    /// A write of just an Album's shared pair.
    #[must_use]
    pub fn album_pair(gain: f32, peak: f32) -> Self {
        Self {
            album_gain: Some(gain),
            album_peak: Some(peak),
            ..Self::default()
        }
    }

    /// Whether this write would change anything.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.track_gain.is_none()
            && self.track_peak.is_none()
            && self.album_gain.is_none()
            && self.album_peak.is_none()
    }

    /// Apply these facts to a Track's stored metadata: only the fields this
    /// write carries move, and a field it does not carry never clears what is
    /// there. There is no file mirror — the Store commit is the write.
    pub fn apply_to(&self, metadata: &mut TrackMetadata) {
        if let Some(gain) = self.track_gain {
            metadata.replaygain_track_gain = Some(gain);
        }
        if let Some(peak) = self.track_peak {
            metadata.replaygain_track_peak = Some(peak);
        }
        if let Some(gain) = self.album_gain {
            metadata.replaygain_album_gain = Some(gain);
        }
        if let Some(peak) = self.album_peak {
            metadata.replaygain_album_peak = Some(peak);
        }
    }
}
