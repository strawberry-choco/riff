// riff-infra — adapter tests for the media and filesystem adapters.
//
// Moved verbatim from the workspace-root suite's `infra_tests` module by
// backend-crate-split issue 07: the lofty tag round-trips, the construction
// smoke tests, and the filesystem-watcher tests belong to `riff-infra`.
// Import paths were rewired to `riff-library` / `riff-persistence` /
// `riff-infra`; every pre-existing assertion is unchanged.

use super::*;
use riff_library::app::traits::{
    CoverLoader, MetadataWriter, ReplayGainTags, ReplayGainWriter, RequestedSize,
};

// --- ReplayGain tag parsing (pure) -------------------------------------------

#[test]
fn test_parse_replaygain_gain_strips_db_suffix() {
    assert_eq!(parse_replaygain_gain("-6.54 dB"), Some(-6.54));
    assert_eq!(parse_replaygain_gain("+3.21 dB"), Some(3.21));
    // Case-insensitive unit, with or without the space.
    assert_eq!(parse_replaygain_gain("3.21db"), Some(3.21));
    assert_eq!(parse_replaygain_gain("-1.5DB"), Some(-1.5));
}

#[test]
fn test_parse_replaygain_gain_accepts_bare_number() {
    assert_eq!(parse_replaygain_gain("3.21"), Some(3.21));
    assert_eq!(parse_replaygain_gain(" 0.0 "), Some(0.0));
}

#[test]
fn test_parse_replaygain_gain_rejects_garbage() {
    assert_eq!(parse_replaygain_gain("garbage"), None);
    assert_eq!(parse_replaygain_gain(""), None);
    assert_eq!(parse_replaygain_gain("dB"), None);
}

// --- Metadata tag writing on real files (REQ-ML-008) ------------------------
//
// The file on disk is the source of truth; these tests write tags with the
// real `LoftyMetadataWriter`, then re-read the same file (through the real
// `LoftyMetadataReader` in one case, raw lofty in another) to prove the new
// tags actually landed.

/// Write a tiny but fully valid PCM WAV file (0.1 s of mono 8 kHz audio)
/// so the tag writer/reader have a real audio file to work on.
pub(crate) fn write_minimal_wav(path: &std::path::Path) {
    const SAMPLES: u32 = 800; // 0.1 s at 8 kHz
    let data_size = SAMPLES * 2; // 16-bit mono
    let mut bytes = Vec::with_capacity(44 + data_size as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&8000u32.to_le_bytes()); // sample rate
    bytes.extend_from_slice(&16000u32.to_le_bytes()); // byte rate
    bytes.extend_from_slice(&2u16.to_le_bytes()); // block align
    bytes.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_size.to_le_bytes());
    for i in 0..SAMPLES {
        let sample = ((i % 100) as i16).wrapping_mul(64);
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("temp WAV fixture must be writable");
}

#[test]
fn test_lofty_writer_full_edit_lands_on_disk_and_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("song.wav");
    write_minimal_wav(&path);

    let edit = TagEdit {
        title: Some(TagChange::Set("Kind of Blue".to_string())),
        artist: Some(TagChange::Set("Miles Davis".to_string())),
        album: Some(TagChange::Set("Kind of Blue (Legacy Edition)".to_string())),
        album_artist: Some(TagChange::Set("Miles Davis Sextet".to_string())),
        genre: Some(TagChange::Set("Jazz".to_string())),
        year: Some(TagChange::Set(1959)),
        track_number: Some(TagChange::Set(1)),
        ..Default::default()
    };
    LoftyMetadataWriter::new()
        .write_tags(&path, &edit)
        .expect("writing tags to a valid audio file must succeed");

    // Re-reading the file confirms the on-disk tags are the source of
    // truth and carry exactly what was written.
    let metadata = LoftyMetadataReader::new()
        .read_metadata(&path)
        .expect("re-reading the written file must succeed");
    assert_eq!(metadata.title.as_deref(), Some("Kind of Blue"));
    assert_eq!(metadata.artist.as_deref(), Some("Miles Davis"));
    assert_eq!(
        metadata.album.as_deref(),
        Some("Kind of Blue (Legacy Edition)")
    );
    assert_eq!(metadata.album_artist.as_deref(), Some("Miles Davis Sextet"));
    assert_eq!(metadata.genre.as_deref(), Some("Jazz"));
    assert_eq!(metadata.year, Some(1959));
    assert_eq!(metadata.track_number, Some(1));
}

// lofty's ADTS parser treats any false `0xFF XX` sync word with
// `sample_rate_idx == 15` as a hard error during its bitrate-averaging
// walk (`lofty/src/aac/header.rs:83-89`). Files with any such byte pattern
// in their payload fail loudly; lofty never returns `Ok` for them. The
// fallback at `LoftyMetadataReader::read_all` re-runs the probe through
// symphonia's `AdtsReader` on that failure, which is more conservative
// and handles the same bytes without error. These tests exercise the
// fallback boundary directly: a crafted file where lofty is known to
// fail, plus a clean-format control where lofty succeeds without
// triggering it.

/// Build an ADTS frame of the given total length. MPEG-4, AAC-LC, 44.1 kHz,
/// stereo, no CRC; the payload bytes are zero-filled.
fn build_adts_frame(len: u16) -> Vec<u8> {
    let mut f: Vec<u8> = Vec::with_capacity(len as usize);
    f.push(0xff); // sync[0]
    f.push(0xf1); // sync[1] | MPEG-4 | layer 0 | protection=1 (no CRC)
    f.push(0x50); // AAC-LC | sf=4 (44.1 kHz) | private=0 | ch_high=0
    f.push(0x80 | ((len >> 10) & 0x03) as u8); // ch_low=10 (stereo) | M[14:13]
    f.push(((len >> 3) & 0xff) as u8); // M[12:5]
    // The masked low three bits shifted left five always land in 0..=224.
    f.push(u8::try_from((len & 0x07) << 5).unwrap()); // M[4:0] | buffer_fullness | num_raw_block=0
    f.push(0u8);
    while f.len() < len as usize {
        f.push(0);
    }
    f
}

/// Three 7-byte ADTS frames, a false `0xFF XX` sync word with
/// `sample_rate_idx == 15`, then more frames. lofty's `find_next_frame`
/// walk encounters the false sync as a real frame header (with the
/// forbidden sample rate) and hard-errors; symphonia's more conservative
/// parser reads the frames and moves on. Empirically, lofty requires at
/// least two frames after the false sync to trigger the walk (a single
/// trailing frame slips past the walk's `find_next_frame` call), so the
/// fixture emits two trailing frames to guarantee the bug surfaces.
fn build_adts_with_false_sync() -> Vec<u8> {
    let mut v = Vec::new();
    for _ in 0..3 {
        v.extend(build_adts_frame(7));
    }
    v.push(0xff);
    v.push(0xf8); // second byte has `sample_rate_idx == 15` (bits 2-5 all set)
    for _ in 0..2 {
        v.extend(build_adts_frame(7));
    }
    v
}

#[test]
fn test_metadata_reader_falls_back_to_symphonia_on_adts_with_false_sync() {
    // lofty's ADTS parser treats any false `0xFF XX` sync word with
    // `sample_rate_idx == 15` as a hard error during its bitrate-averaging
    // walk. Files with such a byte pattern fail loudly through lofty. The
    // fallback at `LoftyMetadataReader::read_all` re-runs the probe through
    // symphonia's `AdtsReader`, which handles the same bytes without error.
    //
    // The test asserts lofty genuinely fails on the fixture (proving the
    // bug is present), then that the reader still succeeds by falling
    // through, and that the fallback surfaces the expected format facts.
    // ReplayGain is not surfaced by symphonia — the fallback leaves it
    // unset — and cover art is not surfaced either.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("false_sync.aac");
    std::fs::write(&path, build_adts_with_false_sync()).unwrap();

    // Guard: confirm lofty actually errors on the fixture. If lofty ever
    // fixes this, the guard fails loudly rather than silently no-op'ing
    // the fallback coverage.
    let lofty_result = lofty::read_from_path(&path);
    assert!(
        lofty_result.is_err(),
        "the fixture should fail lofty's ADTS walk; if it doesn't, the \
        fixture no longer models the lofty bug and the fallback test below \
        is not exercising the intended path"
    );

    let reader = LoftyMetadataReader::new();
    let (metadata, _duration, cover, format) = reader
        .read_all(&path)
        .expect("the fallback should recover the file from lofty's error");

    // The fixture has no tags, so every text field stays unset.
    assert_eq!(metadata.title, None);
    assert_eq!(metadata.artist, None);
    // The fallback surfaces the frame header's facts: 44.1 kHz stereo.
    assert_eq!(format.sample_rate, 44_100);
    assert_eq!(format.channels, 2);
    // The fallback does not surface cover art.
    assert!(
        matches!(cover, CoverSource::None),
        "the fallback does not surface cover art"
    );
    // Symphonia does not read ReplayGain. If lofty ever regresses and the
    // fallback path stops firing, these stay None; a caller that expected
    // gains to round-trip must not rely on this path.
    assert_eq!(metadata.replaygain_track_gain, None);
    assert_eq!(metadata.replaygain_album_gain, None);
}

#[test]
fn test_metadata_reader_uses_lofty_on_a_format_lofty_handles() {
    // Existing behavior for a format lofty handles natively: `write_minimal_wav`
    // emits a clean PCM WAV, lofty's RIFF parser reads it without error, and
    // the fallback path is never entered. Pinning this in the same suite as
    // the fallback test above makes the two paths distinguishable - a caller
    // of `read_all` that silently fell through to symphonia on every input
    // would still pass the crafted-ADTS test, but would regress a clean WAV.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clean.wav");
    write_minimal_wav(&path);

    let result = lofty::read_from_path(&path);
    assert!(
        result.is_ok(),
        "lofty should handle a clean WAV without any error - the fallback should not fire"
    );

    let reader = LoftyMetadataReader::new();
    let (_metadata, _duration, cover, format) = reader
        .read_all(&path)
        .expect("reader must succeed on a clean WAV");

    // WAV is PCM mono 8 kHz in our fixture: the exact facts lofty surfaces.
    assert_eq!(format.sample_rate, 8_000);
    assert_eq!(format.channels, 1);
    assert!(
        matches!(cover, CoverSource::None),
        "a fresh WAV fixture carries no cover"
    );
}

#[test]
fn test_lofty_writer_partial_edit_preserves_untouched_tags_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("song.wav");
    write_minimal_wav(&path);
    let writer = LoftyMetadataWriter::new();

    writer
        .write_tags(
            &path,
            &TagEdit {
                title: Some(TagChange::Set("Flamenco Sketches".to_string())),
                artist: Some(TagChange::Set("Miles Davis".to_string())),
                album: Some(TagChange::Set("Kind of Blue".to_string())),
                album_artist: None,
                genre: Some(TagChange::Set("Jazz".to_string())),
                year: Some(TagChange::Set(1959)),
                track_number: Some(TagChange::Set(5)),
                ..Default::default()
            },
        )
        .expect("initial tag write must succeed");

    // A later edit touching only the title must not disturb the rest.
    writer
        .write_tags(
            &path,
            &TagEdit {
                title: Some(TagChange::Set("So What".to_string())),
                ..Default::default()
            },
        )
        .expect("partial tag write must succeed");

    let metadata = LoftyMetadataReader::new().read_metadata(&path).unwrap();
    assert_eq!(metadata.title.as_deref(), Some("So What"));
    // Untouched fields survive on disk.
    assert_eq!(metadata.artist.as_deref(), Some("Miles Davis"));
    assert_eq!(metadata.album.as_deref(), Some("Kind of Blue"));
    assert_eq!(metadata.genre.as_deref(), Some("Jazz"));
    assert_eq!(metadata.year, Some(1959));
    assert_eq!(metadata.track_number, Some(5));
}

#[test]
fn test_lofty_writer_clear_removes_only_the_named_tags() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("song.wav");
    write_minimal_wav(&path);
    let writer = LoftyMetadataWriter::new();

    writer
        .write_tags(
            &path,
            &TagEdit {
                title: Some(TagChange::Set("Old Title".to_string())),
                artist: Some(TagChange::Set("Miles Davis".to_string())),
                album: Some(TagChange::Set("Old Album".to_string())),
                genre: Some(TagChange::Set("Jazz".to_string())),
                year: Some(TagChange::Set(1959)),
                composer: Some(TagChange::Set("Bill Evans".to_string())),
                comment: Some(TagChange::Set("take 1".to_string())),
                ..Default::default()
            },
        )
        .expect("initial tag write must succeed");

    writer
        .write_tags(
            &path,
            &TagEdit {
                title: Some(TagChange::Clear),
                year: Some(TagChange::Clear),
                comment: Some(TagChange::Clear),
                album: Some(TagChange::Set("New Album".to_string())),
                ..Default::default()
            },
        )
        .expect("clear write must succeed");

    let metadata = LoftyMetadataReader::new().read_metadata(&path).unwrap();
    assert_eq!(metadata.title, None, "cleared title is removed");
    assert_eq!(metadata.year, None, "cleared year is removed");
    assert_eq!(metadata.comment, None, "cleared comment is removed");
    assert_eq!(metadata.album.as_deref(), Some("New Album"));
    assert_eq!(metadata.artist.as_deref(), Some("Miles Davis"));
    assert_eq!(metadata.genre.as_deref(), Some("Jazz"));
    assert_eq!(metadata.composer.as_deref(), Some("Bill Evans"));
}

#[test]
fn test_lofty_writer_extended_fields_round_trip() {
    // The tag-edit DTO's non-textual fields (disc number, composer, comment)
    // must every one reach the file tags and read back through the real
    // reader. `ReplayGain` is absent from this list on purpose — it is not a
    // `TagEdit` field; `test_writer_neither_writes_nor_clobbers_replaygain_tags`
    // and the seeded-file reader tests cover it instead.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("song.wav");
    write_minimal_wav(&path);

    let edit = TagEdit {
        title: Some(TagChange::Set("Blue in Green".to_string())),
        disc_number: Some(TagChange::Set(2)),
        composer: Some(TagChange::Set("Bill Evans".to_string())),
        comment: Some(TagChange::Set("take 3".to_string())),
        ..Default::default()
    };
    LoftyMetadataWriter::new()
        .write_tags(&path, &edit)
        .expect("writing extended fields must succeed");

    let metadata = LoftyMetadataReader::new().read_metadata(&path).unwrap();
    assert_eq!(metadata.disc_number, Some(2));
    assert_eq!(metadata.composer.as_deref(), Some("Bill Evans"));
    assert_eq!(metadata.comment.as_deref(), Some("take 3"));
}

// --- ReplayGain tag reading on real files -----------------------------------
//
// Album gain is not a `TagEdit` field and never will be, so it cannot be
// proven through the writer: these tests seed a file with lofty directly and
// assert the reader parses what some other tool left on disk.

/// Write a scratch WAV carrying `items` on its primary tag, using lofty
/// directly so the fixture does not depend on riff's own writer.
pub(crate) fn seed_file_with_items(path: &std::path::Path, items: &[(lofty::tag::ItemKey, &str)]) {
    use lofty::config::WriteOptions;
    use lofty::file::TaggedFileExt;
    use lofty::read_from_path;
    use lofty::tag::{Tag, TagExt};

    write_minimal_wav(path);
    let tagged_file = read_from_path(path).expect("scratch WAV must be readable");
    let mut tag = Tag::new(tagged_file.primary_tag_type());
    for (key, value) in items {
        tag.insert_text(*key, (*value).to_string());
    }
    tag.save_to_path(path, WriteOptions::default())
        .expect("seeding the scratch WAV must succeed");
}

#[test]
fn test_reader_parses_replaygain_album_gain_from_seeded_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tagged.wav");
    seed_file_with_items(
        &path,
        &[
            (lofty::tag::ItemKey::ReplayGainTrackGain, "-6.54 dB"),
            (lofty::tag::ItemKey::ReplayGainAlbumGain, "-7.12 dB"),
        ],
    );

    let metadata = LoftyMetadataReader::new()
        .read_metadata(&path)
        .expect("seeded file must read");
    assert_eq!(metadata.replaygain_track_gain, Some(-6.54));
    assert_eq!(
        metadata.replaygain_album_gain,
        Some(-7.12),
        "album gain parses through the same ` dB`-stripping helper as track gain"
    );
}

#[test]
fn test_reader_parses_replaygain_album_peak_from_seeded_file() {
    // The album peak rides the same bare-ratio contract as the track peak —
    // foobar2000, rsgain, and Mp3tag all write it unsuffixed — so a file
    // tagged by any of them round-trips both album values.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tagged.wav");
    seed_file_with_items(
        &path,
        &[
            (lofty::tag::ItemKey::ReplayGainTrackGain, "-6.54 dB"),
            (lofty::tag::ItemKey::ReplayGainTrackPeak, "0.98"),
            (lofty::tag::ItemKey::ReplayGainAlbumGain, "-7.12 dB"),
            (lofty::tag::ItemKey::ReplayGainAlbumPeak, "0.810000"),
        ],
    );

    let metadata = LoftyMetadataReader::new()
        .read_metadata(&path)
        .expect("seeded file must read");
    assert_eq!(
        metadata.replaygain_album_gain,
        Some(-7.12),
        "album gain keeps parsing through the ` dB`-stripping helper"
    );
    assert_eq!(
        metadata.replaygain_album_peak,
        Some(0.81),
        "album peak parses as a bare linear ratio, like the track peak"
    );
}

#[test]
fn test_reader_leaves_replaygain_album_gain_none_when_the_file_carries_no_tag() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("untagged.wav");
    write_minimal_wav(&path);

    let metadata = LoftyMetadataReader::new()
        .read_metadata(&path)
        .expect("bare file must read");
    assert_eq!(metadata.replaygain_album_gain, None);
    assert_eq!(metadata.replaygain_album_peak, None);
}

#[test]
fn test_writer_neither_writes_nor_clobbers_replaygain_tags() {
    // The contract Ticket 04 exists to make structural: a tag edit cannot
    // express a `ReplayGain` value, and saving one must leave whatever the
    // file already carries exactly as it found it.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keep_gain.wav");
    seed_file_with_items(
        &path,
        &[
            (lofty::tag::ItemKey::ReplayGainTrackGain, "-6.54 dB"),
            (lofty::tag::ItemKey::ReplayGainTrackPeak, "0.98"),
            (lofty::tag::ItemKey::ReplayGainAlbumGain, "-7.12 dB"),
            (lofty::tag::ItemKey::ReplayGainAlbumPeak, "0.810000"),
        ],
    );

    LoftyMetadataWriter::new()
        .write_tags(
            &path,
            &TagEdit {
                title: Some(TagChange::Set("Renamed".to_string())),
                ..Default::default()
            },
        )
        .expect("an edit that names no gain must still save");

    let metadata = LoftyMetadataReader::new()
        .read_metadata(&path)
        .expect("the edited file must read");
    assert_eq!(metadata.title.as_deref(), Some("Renamed"));
    assert_eq!(metadata.replaygain_track_gain, Some(-6.54));
    assert_eq!(metadata.replaygain_track_peak, Some(0.98));
    assert_eq!(metadata.replaygain_album_gain, Some(-7.12));
    assert_eq!(metadata.replaygain_album_peak, Some(0.81));
}

/// A minimal valid MP3 whose `ID3v2` tag carries a `COMM` frame with a
/// malformed language field (`"\x00en"` — exactly what some taggers write).
/// Hand-built because lofty itself refuses to *create* the malformation;
/// that strictness at save time is what this test pins the repair against.
fn write_mp3_with_malformed_comment(path: &std::path::Path) {
    // ID3v2.3 tag: "ID3" v2.3 flags 0, syncsafe size, one COMM frame whose
    // language bytes are `\x00en`; then a few MPEG-1 Layer III frames.
    const FRAME_BODY: &[u8] = &[
        0x00, // latin-1 encoding
        0x00, b'e', b'n', // malformed language field
        0x00, // empty description terminator
        b'h', b'e', b'l', b'l', b'o', 0x00, // comment text
    ];
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"ID3\x03\x00\x00");
    let body_len = 10usize + FRAME_BODY.len();
    #[allow(clippy::cast_possible_truncation)] // the fixture tag is one frame
    bytes.extend_from_slice(&[0x00, 0x00, 0x00, body_len as u8]);
    bytes.extend_from_slice(b"COMM");
    #[allow(clippy::cast_possible_truncation)] // the fixture frame body is tiny
    bytes.extend_from_slice(&(FRAME_BODY.len() as u32).to_be_bytes());
    bytes.extend_from_slice(&[0x00, 0x00]);
    bytes.extend_from_slice(FRAME_BODY);
    // MPEG-1 Layer III 128 kbps / 44.1 kHz frames (header + zero payload).
    let mut mpeg_frame = vec![0xFF_u8, 0xFB, 0x90, 0x00];
    mpeg_frame.resize(417, 0);
    for _ in 0..4 {
        bytes.extend_from_slice(&mpeg_frame);
    }
    std::fs::write(path, bytes).expect("malformed-MP3 fixture must be writable");
}

/// A file carrying a malformed `COMM` language field (written by some
/// real-world taggers) would fail EVERY tag write forever: lofty
/// re-serializes the whole tag on save and rejects the malformed frame.
/// riff normalizes the language to `XXX` before saving — the comment text
/// survives, the write lands, and the `ReplayGain` values read back.
#[test]
fn test_writer_repairs_a_malformed_comment_language_and_writes_replaygain() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("malformed.mp3");
    write_mp3_with_malformed_comment(&path);

    // Sanity: the file reads (lofty is lenient on read) and carries the
    // malformed comment's text.
    let before = LoftyMetadataReader::new()
        .read_metadata(&path)
        .expect("the malformed file must read");
    assert_eq!(before.comment.as_deref(), Some("hello"));

    LoftyMetadataWriter::new()
        .write_replaygain(
            &path,
            &ReplayGainTags {
                track_gain: Some(-6.54),
                track_peak: Some(0.98),
                album_gain: Some(-7.12),
                album_peak: Some(0.81),
            },
        )
        .expect("the write must repair the language field and land");

    let metadata = LoftyMetadataReader::new()
        .read_metadata(&path)
        .expect("the written file must read");
    assert_eq!(
        metadata.comment.as_deref(),
        Some("hello"),
        "the comment survives"
    );
    assert_eq!(metadata.replaygain_track_gain, Some(-6.54));
    assert_eq!(metadata.replaygain_track_peak, Some(0.98));
    assert_eq!(metadata.replaygain_album_gain, Some(-7.12));
    assert_eq!(metadata.replaygain_album_peak, Some(0.81));
}

#[test]
fn test_lofty_writer_unsupported_file_returns_graceful_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    std::fs::write(&path, "this is definitely not an audio file").unwrap();

    let result = LoftyMetadataWriter::new().write_tags(
        &path,
        &TagEdit {
            title: Some(TagChange::Set("Nope".to_string())),
            ..Default::default()
        },
    );

    // Unsupported/corrupt input is reported as a normal write error —
    // no panic, no crash.
    assert!(matches!(
        result.expect_err("unsupported format must fail the write"),
        LibraryError::MetadataWrite(_)
    ));
}

#[test]
fn test_lofty_writer_missing_file_returns_graceful_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("never-existed.wav");

    let result = LoftyMetadataWriter::new().write_tags(&path, &TagEdit::default());

    assert!(matches!(
        result.expect_err("missing file must fail the write"),
        LibraryError::MetadataWrite(_)
    ));
}

// --- Construction smoke tests (kept: verify real infra types build) -------

#[test]
fn test_symphonia_decoder_new() {
    let _decoder = SymphoniaDecoder::new();
    // Decoder creation test - we can't test much more without actual audio files
}

#[test]
fn test_lofty_metadata_reader_new() {
    let _reader = LoftyMetadataReader::new();
    // Reader creation test
}

#[test]
fn test_image_cover_loader_new() {
    let _loader = ImageCoverLoader::new();
    // Loader creation test
}

// --- CoverLoader boundary: the adapter owns the decode ----------------------
//
// The cover port hands out decoded RGBA8 pixels, not still-encoded bytes, so
// the `image` decode never runs on the UI thread (cover-decoding-on-worker
// issue 01). These tests drive the real adapter over real encoded fixtures.

/// Encode a `w`×`h` PNG whose every pixel is `rgba`, as the fixture an
/// embedded cover or a cover file would carry.
pub fn png_fixture(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let buffer: image::ImageBuffer<image::Rgba<u8>, Vec<u8>> =
        image::ImageBuffer::from_pixel(width, height, image::Rgba(rgba));
    let mut out = std::io::Cursor::new(Vec::new());
    buffer.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// A box big enough that every fixture below fits inside it, used where a
/// test is about something other than scaling.
const BIG_BOX: RequestedSize = RequestedSize {
    width: 512,
    height: 512,
};

#[test]
fn test_load_cover_decodes_embedded_png_to_rgba() {
    // A 2x2 flat PNG is the whole fixture; the expected pixels below are the
    // literal the fixture was built from, written out row-major.
    let source = CoverSource::Embedded(png_fixture(2, 2, [9, 9, 9, 255]).into());

    let cover = ImageCoverLoader::new()
        .load_cover(&source, BIG_BOX)
        .unwrap()
        .expect("an embedded PNG resolves to a cover");

    assert_eq!(
        (cover.width, cover.height),
        (2, 2),
        "a source already inside the box keeps its own dimensions"
    );
    assert_eq!(
        cover.rgba,
        vec![9, 9, 9, 255, 9, 9, 9, 255, 9, 9, 9, 255, 9, 9, 9, 255],
        "unpremultiplied RGBA8, row-major, length == width * height * 4"
    );
}

#[test]
fn test_load_cover_never_upscales_a_source_smaller_than_the_box() {
    // A 4x4 cover asked for at hero size must stay 4x4: upscaling would spend
    // pixels and memory inventing detail the artwork does not have.
    let source = CoverSource::Embedded(png_fixture(4, 4, [9, 9, 9, 255]).into());

    let cover = ImageCoverLoader::new()
        .load_cover(
            &source,
            RequestedSize {
                width: 512,
                height: 512,
            },
        )
        .unwrap()
        .expect("a small cover still resolves");

    assert_eq!(
        (cover.width, cover.height),
        (4, 4),
        "the result is clamped to the source, not stretched to the box"
    );
    assert_eq!(
        cover.rgba.len(),
        4 * 4 * 4,
        "the buffer is the source's own pixels"
    );
}

#[test]
fn test_load_cover_fits_a_wide_source_inside_the_requested_box() {
    // 8x4 into a square 4x4 box: the width is the binding side, so the height
    // scales with it. Exactly divisible, so the expectation is unambiguous.
    let source = CoverSource::Embedded(png_fixture(8, 4, [9, 9, 9, 255]).into());

    let cover = ImageCoverLoader::new()
        .load_cover(
            &source,
            RequestedSize {
                width: 4,
                height: 4,
            },
        )
        .unwrap()
        .expect("an embedded PNG resolves to a cover");

    assert_eq!(
        (cover.width, cover.height),
        (4, 2),
        "contain-fit preserves the 2:1 aspect ratio inside the box"
    );
    assert_eq!(
        cover.rgba.len(),
        4 * 2 * 4,
        "the pixel buffer matches the returned dimensions"
    );
}

#[test]
fn test_load_cover_fits_a_tall_source_inside_the_requested_box() {
    // The mirror image of the wide case: height binds, width follows.
    let source = CoverSource::Embedded(png_fixture(4, 8, [9, 9, 9, 255]).into());

    let cover = ImageCoverLoader::new()
        .load_cover(
            &source,
            RequestedSize {
                width: 4,
                height: 4,
            },
        )
        .unwrap()
        .expect("an embedded PNG resolves to a cover");

    assert_eq!(
        (cover.width, cover.height),
        (2, 4),
        "height binds, width scales"
    );
}

#[test]
fn test_load_cover_decodes_a_filesystem_cover_file() {
    // The fallback cover (`cover.jpg` / `folder.png` / …) reaches the loader
    // as a path, so reading the file is now the adapter's work too.
    let dir = tempfile::tempdir().unwrap();
    let cover_path = dir.path().join("cover.png");
    std::fs::write(&cover_path, png_fixture(2, 2, [1, 2, 3, 255])).unwrap();

    let cover = ImageCoverLoader::new()
        .load_cover(&CoverSource::Filesystem(cover_path), BIG_BOX)
        .unwrap()
        .expect("a cover file resolves to a cover");

    assert_eq!((cover.width, cover.height), (2, 2));
    assert_eq!(
        cover.rgba,
        vec![1, 2, 3, 255, 1, 2, 3, 255, 1, 2, 3, 255, 1, 2, 3, 255]
    );
}

#[test]
fn test_load_cover_has_nothing_to_decode_for_a_track_without_artwork() {
    // `CoverSource::None` is the artless case, not a failure: `Ok(None)` is
    // what lets the worker negative-cache the track.
    let cover = ImageCoverLoader::new()
        .load_cover(&CoverSource::None, BIG_BOX)
        .unwrap();

    assert!(cover.is_none(), "no source means no decoded cover");
}

#[test]
fn test_load_cover_reports_an_unreadable_cover_file_as_a_cover_load_error() {
    let missing = std::path::PathBuf::from("Z:/definitely/not/a/cover.png");

    let error = ImageCoverLoader::new()
        .load_cover(&CoverSource::Filesystem(missing), BIG_BOX)
        .expect_err("a cover file that cannot be read is not a cover");

    assert!(
        matches!(error, LibraryError::CoverLoad(ref message) if message.contains("read")),
        "the failure must surface as a read error, got: {error}"
    );
}

#[test]
fn test_load_cover_reports_a_container_it_cannot_decode_as_a_cover_load_error() {
    // A GIF header is a container the loader deliberately does not support:
    // only JPEG and PNG are enabled. Owning the decode means owning the
    // rejection too — it must surface as the existing cover-error path.
    let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00";
    let source = CoverSource::Embedded(gif.to_vec().into());

    let error = ImageCoverLoader::new()
        .load_cover(&source, BIG_BOX)
        .expect_err("an unsupported container is not a cover");

    assert!(
        matches!(error, LibraryError::CoverLoad(ref message) if message.contains("Unsupported")),
        "the rejection must name itself as an unsupported format, got: {error}"
    );
}

#[test]
fn test_load_cover_reports_truncated_artwork_as_a_cover_load_error() {
    // A PNG signature with no image behind it: the container is supported, so
    // the failure is the decode's, and this is the case the adapter never
    // used to face while it only handed out raw bytes.
    let truncated = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let source = CoverSource::Embedded(truncated.to_vec().into());

    let error = ImageCoverLoader::new()
        .load_cover(&source, BIG_BOX)
        .expect_err("a truncated image is not a cover");

    assert!(
        matches!(error, LibraryError::CoverLoad(ref message) if message.contains("decode")),
        "the failure must surface as a decode error, got: {error}"
    );
}

// --- The decode half, on its own --------------------------------------------
//
// `03` splits the cover loader so the cache can supply bytes and the decode stay
// here, in one implementation. These drive `decode_thumbnail` directly: no
// `CoverSource`, no filesystem, no tempdir — which is exactly the point, since
// the cached path has no file to read.

#[test]
fn test_decode_thumbnail_fits_supplied_bytes_without_reading_a_file() {
    let bytes = png_fixture(8, 4, [1, 2, 3, 255]);

    let cover = riff_infra::media::cover_loader::decode_thumbnail(
        &bytes,
        RequestedSize {
            width: 4,
            height: 4,
        },
    )
    .expect("a real PNG in memory decodes");

    // The same contain-fit the `load_cover` tests above pin: a 2:1 source into a
    // square box is limited by width, so the height follows the aspect ratio.
    assert_eq!(
        (cover.width, cover.height),
        (4, 2),
        "width binds on a wide source"
    );
    assert_eq!(cover.rgba.len(), 4 * 2 * 4, "row-major RGBA8");
}

/// A source that already fits is not resampled, so its bytes are what a plain
/// decode of the same file produces. `load_cover` already pins this behaviour
/// end to end; here it is pinned for the path the cache takes, where the same
/// bytes arrive from a disk entry instead of a cover file.
#[test]
fn test_decode_thumbnail_leaves_a_source_that_already_fits_byte_for_byte() {
    let bytes = png_fixture(2, 2, [10, 20, 30, 255]);

    let cover = riff_infra::media::cover_loader::decode_thumbnail(&bytes, BIG_BOX)
        .expect("a real PNG in memory decodes");

    assert_eq!((cover.width, cover.height), (2, 2), "never upscaled");
    assert_eq!(
        cover.rgba,
        vec![
            10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255,
        ],
        "unpremultiplied RGBA8, byte-identical to a plain decode"
    );
}

#[test]
fn test_decode_thumbnail_reports_a_container_it_cannot_decode_as_a_cover_load_error() {
    // The GIF header the `load_cover` gate test uses, arriving as cached bytes.
    let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00";

    let error = riff_infra::media::cover_loader::decode_thumbnail(gif, BIG_BOX)
        .expect_err("an unsupported container is not a cover");

    assert!(
        matches!(error, LibraryError::CoverLoad(ref message) if message.contains("Unsupported")),
        "the allowlist is enforced by the decode half, not by the read it was split from: {error}"
    );
}

#[test]
fn test_audio_file_scanner_new() {
    let _scanner = AudioFileScanner::new();
    // Scanner creation test
}

// --- AudioFileScanner: Library Scan options (design-handoff issue 12) -------
//
// The scanner's historical behavior (hidden files skipped, every supported
// format indexed) becomes the persisted [`ScalarSettings`] pair the Settings
// Library pane drives; the scan options reach the walk as an explicit
// [`ScanOptions`] value.

/// Seed one scan tree: two indexable files at the root, one hidden file, a
/// hidden directory holding an indexable file, a non-audio file, and an
/// indexable file in a nested directory.
fn seed_scan_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("album.mp3"), "x").unwrap();
    std::fs::write(dir.path().join("notes.txt"), "x").unwrap();
    std::fs::write(dir.path().join(".hidden.mp3"), "x").unwrap();
    std::fs::create_dir(dir.path().join(".hidden")).unwrap();
    std::fs::write(dir.path().join(".hidden").join("buried.flac"), "x").unwrap();
    std::fs::create_dir(dir.path().join("nested")).unwrap();
    std::fs::write(dir.path().join("nested").join("song.wav"), "x").unwrap();
    dir
}

fn scanned_names(options: &ScanOptions) -> Vec<PathBuf> {
    let cancel = riff_load_balancer::app::cancel_token::CancelToken::new();
    let budget = riff_load_balancer::app::work_budget::WorkBudget::default();
    let dir = seed_scan_tree();
    let mut found = AudioFileScanner::new().scan(dir.path(), options, &cancel, &budget);
    found.sort();
    found
        .iter()
        // Relative to the scratch root so the assertions name files, not
        // tempdir paths.
        .map(|path| path.strip_prefix(dir.path()).unwrap().to_path_buf())
        .collect()
}

#[test]
fn test_scanner_skips_hidden_entries_by_default_and_includes_them_when_asked() {
    // The historical default: hidden files and directories stay out.
    assert_eq!(
        scanned_names(&ScanOptions::default()),
        vec![
            PathBuf::from("album.mp3"),
            PathBuf::from("nested").join("song.wav")
        ],
        "the default options must skip every dot-entry"
    );

    // Disabling skip-hidden walks the dot-entries too.
    let include_hidden = ScanOptions {
        skip_hidden_files: false,
        ..ScanOptions::default()
    };
    assert_eq!(
        scanned_names(&include_hidden),
        vec![
            PathBuf::from(".hidden").join("buried.flac"),
            PathBuf::from(".hidden.mp3"),
            PathBuf::from("album.mp3"),
            PathBuf::from("nested").join("song.wav"),
        ],
        "with skip-hidden off, hidden files and directories are walked"
    );
}

#[test]
fn test_scanner_indexes_only_the_enabled_formats() {
    let mp3_only = ScanOptions {
        formats: vec![String::from("mp3")],
        ..ScanOptions::default()
    };
    assert_eq!(
        scanned_names(&mp3_only),
        vec![PathBuf::from("album.mp3")],
        "disabled formats are left unindexed"
    );

    // Extension matching stays case-insensitive and dot-free, as before.
    let uppercase = ScanOptions {
        formats: vec![String::from("WAV")],
        ..ScanOptions::default()
    };
    assert_eq!(
        scanned_names(&uppercase),
        vec![PathBuf::from("nested").join("song.wav")],
        "enabled formats match case-insensitively"
    );
}

// --- Filesystem watcher: debounced batch shaping (pure) -------------------

/// Build one synthetic debounced event carrying a single path.
fn debounced_event(
    kind: notify::EventKind,
    path: &std::path::Path,
) -> notify_debouncer_full::DebouncedEvent {
    let mut event = notify::Event::new(kind);
    event.paths.push(path.to_path_buf());
    notify_debouncer_full::DebouncedEvent::new(event, std::time::Instant::now())
}

#[test]
fn test_debounced_audio_paths_filters_and_dedupes_a_batch() {
    use notify::event::{CreateKind, DataChange, EventKind, ModifyKind};
    use std::path::Path;

    // One burst: an .mp3 created then modified (two raw events for the
    // same file), a non-audio file, and a case-insensitive extension hit.
    let events = vec![
        debounced_event(EventKind::Create(CreateKind::File), Path::new("/lib/a.mp3")),
        debounced_event(
            EventKind::Modify(ModifyKind::Data(DataChange::Any)),
            Path::new("/lib/a.mp3"),
        ),
        debounced_event(
            EventKind::Create(CreateKind::File),
            Path::new("/lib/notes.txt"),
        ),
        debounced_event(
            EventKind::Create(CreateKind::File),
            Path::new("/lib/b.FLAC"),
        ),
    ];

    // Expected straight from the audio-extension contract: audio paths
    // only, deduplicated, first-seen order preserved.
    assert_eq!(
        riff_infra::filesystem::watcher::debounced_audio_paths(&events),
        vec![PathBuf::from("/lib/a.mp3"), PathBuf::from("/lib/b.FLAC")]
    );
}

#[test]
fn test_debounced_audio_paths_keeps_every_canonical_extension() {
    use notify::event::{CreateKind, EventKind};
    use riff_persistence::store::AUDIO_EXTENSIONS;
    use std::path::Path;

    // Anti-drift: the watcher's filter must survive one path per canonical
    // entry. The expectation is read from the canonical constant — the one
    // house — so a format added there reaches the watcher automatically
    // and a reintroduced private copy cannot drift silently. Names are
    // distinct so deduplication cannot collapse two entries, and the order
    // is the constant's own, so first-seen order is what survives.
    let events: Vec<_> = AUDIO_EXTENSIONS
        .iter()
        .enumerate()
        .map(|(index, extension)| {
            debounced_event(
                EventKind::Create(CreateKind::File),
                Path::new(&format!("/lib/track-{index}.{extension}")),
            )
        })
        .collect();
    let expected: Vec<PathBuf> = AUDIO_EXTENSIONS
        .iter()
        .enumerate()
        .map(|(index, extension)| PathBuf::from(format!("/lib/track-{index}.{extension}")))
        .collect();

    assert_eq!(
        riff_infra::filesystem::watcher::debounced_audio_paths(&events),
        expected,
        "every canonical extension must survive the batch filter"
    );
}

#[test]
fn test_filesystem_watcher_forwards_debounced_audio_batches() {
    use riff_library::app::traits::FilesystemWatch;
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    // FSEvents (macOS) reports events under the canonical path — on this
    // machine /var/folders/... surfaces as /private/var/folders/... — so the
    // watcher must be registered on, and the expectation built from, the
    // canonical form for the comparison below to match.
    let watch_root = dir.path().canonicalize().unwrap();
    let (tx, rx) = crossbeam_channel::unbounded::<Vec<PathBuf>>();
    let mut watcher = FilesystemWatcher::new(tx).expect("watcher must build");
    watcher.watch(&watch_root).expect("watch must register");

    // One burst: an audio file and a non-audio file, written back to
    // back so the debouncer coalesces them into one flush.
    let song = watch_root.join("song.mp3");
    std::fs::write(&song, b"audio").unwrap();
    std::fs::write(dir.path().join("notes.txt"), b"text").unwrap();

    // The debouncer flushes once the filesystem has been quiet for its
    // 2s window; bound the wait so a wedged backend fails instead of
    // hanging the suite.
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut seen: Vec<PathBuf> = Vec::new();
    while !seen.contains(&song) {
        assert!(
            Instant::now() < deadline,
            "no batch containing {song:?} arrived; seen {seen:?}"
        );
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(batch) => seen.extend(batch),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                panic!("debouncer never flushed; seen {seen:?}")
            }
            Err(err) => panic!("event channel failed: {err}"),
        }
    }

    // Contract: which paths changed — audio only, non-audio filtered.
    assert!(
        !seen.iter().any(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
        }),
        "non-audio paths must not be forwarded; seen {seen:?}"
    );
}

#[test]
fn test_filesystem_watcher_new() {
    // This test might fail if there are filesystem permissions issues
    let (tx, _) = crossbeam_channel::unbounded::<Vec<PathBuf>>();
    let _result = FilesystemWatcher::new(tx);
    // The result could be Ok or Err depending on the system
}

// --- The encode half, for the cache's write path ------------------------------
//
// A stored Thumbnail is a *terminal* rung: nothing is ever derived from it, and
// that is the only reason a lossy container is acceptable here. A larger rung
// decoded out of a smaller lossy one would not be, and this design never does
// that — each box is encoded from the source's own pixels.

/// JPEG has no alpha channel, so a Cover that carries one cannot be stored as
/// JPEG without being flattened over a background the app never chose. The
/// decision, pinned here rather than left to fall out: an opaque Cover is stored
/// as JPEG, and a Cover with any non-opaque pixel is stored losslessly instead.
#[test]
fn test_encode_thumbnail_stores_png_only_for_a_cover_that_carries_alpha() {
    let opaque = riff_library::app::traits::DecodedCover {
        rgba: vec![
            200, 100, 50, 255, 200, 100, 50, 255, 200, 100, 50, 255, 200, 100, 50, 255,
        ],
        width: 2,
        height: 2,
    };
    let opaque_entry = riff_infra::media::cover_loader::encode_thumbnail(&opaque)
        .expect("an opaque cover is encodable");
    assert_eq!(
        image::guess_format(&opaque_entry.bytes).unwrap(),
        image::ImageFormat::Jpeg,
        "opaque art takes the lossy container, which is the size budget the design is built on"
    );

    let mut alpha = opaque.clone();
    alpha.rgba[7] = 0;
    let alpha_entry = riff_infra::media::cover_loader::encode_thumbnail(&alpha)
        .expect("a cover with alpha is encodable");
    assert_eq!(
        image::guess_format(&alpha_entry.bytes).unwrap(),
        image::ImageFormat::Png,
        "flattening this pixel would bake in a background colour egui is currently blending over"
    );

    let read_back = riff_infra::media::cover_loader::decode_thumbnail(&alpha_entry.bytes, BIG_BOX)
        .expect("the stored rung decodes through the same half the cache uses");
    assert_eq!(
        read_back.rgba[7], 0,
        "the transparent pixel survives the round trip; a JPEG could not have kept it"
    );
}

/// The round trip through the two halves the cache actually performs: encode a
/// decoded Cover, read the bytes back through `decode_thumbnail`, and the image
/// is the same size with near-enough the same pixels.
///
/// The tolerance is JPEG's, not a fudge: a flat-colour block survives DCT as
/// almost exactly its own DC value, and the assert below is what records how
/// well. The dimensions must match *exactly* — a rung is filed under the box it
/// was requested at, so a size that moved in the round trip would mean the cache
/// entry and the pixels disagree.
#[test]
fn test_encode_thumbnail_round_trips_a_cover_through_decode_thumbnail() {
    let width = 64;
    let height = 32;
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..width * height {
        rgba.extend_from_slice(&[10, 20, 30, 255]);
    }
    let cover = riff_library::app::traits::DecodedCover {
        rgba,
        width,
        height,
    };

    let entry =
        riff_infra::media::cover_loader::encode_thumbnail(&cover).expect("encodes to a Thumbnail");
    assert_eq!(
        (entry.width, entry.height),
        (width, height),
        "the entry reports the pixels it holds"
    );

    let read_back = riff_infra::media::cover_loader::decode_thumbnail(
        &entry.bytes,
        RequestedSize { width, height },
    )
    .expect("the stored bytes decode");
    assert_eq!((read_back.width, read_back.height), (width, height));
    assert_eq!(read_back.rgba.len(), cover.rgba.len());

    let worst = read_back
        .rgba
        .iter()
        .zip(cover.rgba.iter())
        .map(|(got, want)| got.abs_diff(*want))
        .max()
        .unwrap_or(u8::MAX);
    assert!(
        worst <= 4,
        "a flat JPEG block should sit within a few levels of its source, got a worst channel \
         error of {worst}"
    );
}
