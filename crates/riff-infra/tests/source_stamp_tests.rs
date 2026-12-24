// Fidelity source-stamp tests: length and nanosecond modification time, and a
// metadata failure that is a typed Fidelity error naming the path and reason.
//
// Run: cargo test -p riff-infra --test integration source_stamp_tests

use riff_infra::filesystem::FileSourceStamps;
use riff_library::app::errors::LibraryError;
use riff_library::infra::FidelitySourceStamps;
use std::time::UNIX_EPOCH;

#[test]
fn test_source_stamp_returns_length_and_nanosecond_mtime() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stamp.bin");
    let bytes: Vec<u8> = (0..257u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &bytes).unwrap();

    let stamps = FileSourceStamps::new();
    let stamp = stamps.stamp(&path).expect("stamp must read metadata");

    assert_eq!(stamp.len, 257);
    let metadata = std::fs::metadata(&path).unwrap();
    let elapsed = metadata
        .modified()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .expect("temp file mtime after epoch");
    let expected_mtime = i64::try_from(elapsed.as_nanos()).expect("nanos fit i64");
    assert_eq!(
        stamp.mtime_nanos, expected_mtime,
        "the stamp must carry the nanosecond mtime"
    );

    let as_port: &dyn FidelitySourceStamps = &stamps;
    assert_eq!(as_port.stamp(&path).unwrap(), stamp);
}

#[test]
fn test_source_stamp_metadata_failure_names_path_and_reason() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.bin");

    let err = FileSourceStamps::new()
        .stamp(&missing)
        .expect_err("a missing file must fail");

    match err {
        LibraryError::Fidelity(message) => {
            let path_text = missing.display().to_string();
            assert!(
                message.contains(&path_text),
                "the error must name the path {path_text}: {message}"
            );
            let reason = message
                .strip_prefix(&path_text)
                .unwrap_or("")
                .trim_start_matches([':', ' ']);
            assert!(
                !reason.is_empty(),
                "the error must name a reason: {message}"
            );
        }
        other => panic!("expected LibraryError::Fidelity, got {other:?}"),
    }
}
