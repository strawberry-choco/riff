//! Fingerprint adapter tests: the real `chromaprint-next` adapter behind
//! `AudioFingerprinter` decodes tags-independently and returns the typed
//! outcome shape the Fingerprint Pass persists.
//!
//! The Gate 0 suite pins the corpus statuses (ready / `too_short` / unreadable)
//! and the matcher thresholds over the real encoded corpus; this suite pins
//! the adapter's tag independence and compressed round-trip on a synthesised
//! WAV whose tags are deliberately missing and then deliberately wrong.

use riff_infra::audio::ChromaprintFingerprinter;
use riff_infra::audio::fingerprinter::CURRENT_ALGORITHM_VERSION;
use riff_infra::media::LoftyMetadataWriter;
use riff_library::app::traits::{
    AudioFingerprinter, FingerprintOutcome, MetadataWriter, TagChange, TagEdit,
};

/// Write a PCM WAV carrying `seconds` of a 440 Hz sine — long enough for the
/// fingerprint engine to emit sub-fingerprints.
fn write_sine_wav(path: &std::path::Path, seconds: u32) {
    const SAMPLE_RATE: u32 = 44_100;
    let samples = seconds * SAMPLE_RATE;
    let data_size = samples * 2;
    let mut bytes = Vec::with_capacity(44 + data_size as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_size.to_le_bytes());
    for index in 0..samples {
        let t = f64::from(index) / f64::from(SAMPLE_RATE);
        let value = 0.5 * (2.0 * std::f64::consts::PI * 440.0 * t).sin();
        #[allow(clippy::cast_possible_truncation)]
        let sample = (value * 32_767.0).round() as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("sine WAV fixture must be writable");
}

#[test]
fn fingerprint_is_independent_of_missing_or_wrong_tags() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("untagged.wav");
    write_sine_wav(&path, 6);
    let fingerprinter = ChromaprintFingerprinter::new();

    let first = fingerprinter
        .fingerprint_track(&path)
        .expect("an untagged WAV must fingerprint");
    let FingerprintOutcome::Ready(untagged) = first else {
        panic!("a six-second WAV should produce a ready fingerprint, got {first:?}");
    };
    assert_eq!(untagged.algorithm_version, CURRENT_ALGORITHM_VERSION);
    assert_ne!(untagged.raw, [] as [u32; 0]);
    assert_ne!(untagged.compressed, [] as [u8; 0]);
    assert!(untagged.duration >= std::time::Duration::from_secs(5));
    assert_eq!(
        fingerprinter
            .decompress_fingerprint(&untagged.compressed)
            .expect("the compressed blob round-trips"),
        untagged.raw
    );

    // Wrong tags do not change the decoding or the fingerprint: the pass
    // exists to catch files whose tags cannot be trusted.
    let writer = LoftyMetadataWriter::new();
    writer
        .write_tags(
            &path,
            &TagEdit {
                title: Some(TagChange::Set("Wrong Title".to_string())),
                artist: Some(TagChange::Set("Wrong Artist".to_string())),
                album: Some(TagChange::Set("Wrong Album".to_string())),
                ..TagEdit::default()
            },
        )
        .expect("the WAV tags must write");
    let second = fingerprinter
        .fingerprint_track(&path)
        .expect("a wrongly tagged WAV must fingerprint");
    let FingerprintOutcome::Ready(tagged) = second else {
        panic!("a six-second WAV should produce a ready fingerprint, got {second:?}");
    };
    assert_eq!(tagged.raw, untagged.raw);
    assert_eq!(tagged.compressed, untagged.compressed);
    assert_eq!(tagged.duration, untagged.duration);
}
