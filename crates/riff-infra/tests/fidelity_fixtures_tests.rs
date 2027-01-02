//! Gate 0 fidelity fixture corpus integrity.
//!
//! The corpus lives at `crates/riff-infra/tests/fixtures/fidelity/` and holds
//! original CC0-1.0 synthetic audio encoded by real ffmpeg encoder output.
//! This suite pins the three properties later Gate 0 work relies on:
//!
//! - every required fixture shape is present in the manifest and README,
//! - the committed bytes match the manifest's size and SHA-256, and every
//!   decodable fixture analyzes through the real
//!   [`SymphoniaFidelityAnalyzer`] path (the corrupt fixture returns a typed
//!   error, the truncated FLAC decodes fewer frames than STREAMINFO declares,
//!   the corrupted-MD5 FLAC reports `Mismatch`, and the ALAC fixture analyzes
//!   without panicking),
//! - the committed pre-measurement labels cover every fixture exactly once
//!   and agree with the manifest.
//!
//! The fixture bytes and labels are never generated or rewritten here: a
//! failing check means the corpus drifted and must be fixed in the corpus.

use super::*;
use riff_infra::audio::SymphoniaFidelityAnalyzer;
use riff_library::infra::FidelityAnalyzer;
use riff_persistence::fidelity::{FidelityFacts, FidelityStatus};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const ALLOWED_LABELS: [&str; 11] = [
    "genuine",
    "lossy_codec",
    "transcode",
    "upscale",
    "padded_bit_depth",
    "clipped",
    "truncated",
    "corrupt",
    "silent",
    "short",
    "alac",
];

const ALLOWED_FINDINGS: [&str; 8] = [
    "Clipped",
    "IntegrityMismatch",
    "Truncated",
    "PossibleTranscode",
    "PossibleUpscale",
    "PossibleInflatedBitDepth",
    "Unreadable",
    "PossibleNarrowBand",
];

/// The corpus directory, addressed from this crate's manifest so the test
/// works from any working directory.
fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fidelity")
}

fn read_json(name: &str) -> Value {
    let path = corpus_dir().join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("invalid JSON in {}: {e}", path.display()))
}

fn id(value: &Value) -> &str {
    value["id"]
        .as_str()
        .unwrap_or_else(|| panic!("fixture entry must carry string `id`: {value}"))
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key]
        .as_str()
        .unwrap_or_else(|| panic!("entry `{}` must carry string `{key}`", value["id"]))
}

fn string_set(value: &Value, key: &str) -> BTreeSet<String> {
    value[key]
        .as_array()
        .unwrap_or_else(|| panic!("entry `{}` must carry array `{key}`", value["id"]))
        .iter()
        .map(|item| {
            item.as_str()
                .unwrap_or_else(|| {
                    panic!("entry `{}` `{key}` entries must be strings", value["id"])
                })
                .to_owned()
        })
        .collect()
}

fn expected(value: &Value) -> &Value {
    &value["expected"]
}

fn by_id(items: &[Value]) -> BTreeMap<&str, &Value> {
    let mut map = BTreeMap::new();
    for item in items {
        let fixture_id = id(item);
        assert!(
            map.insert(fixture_id, item).is_none(),
            "fixture id `{fixture_id}` appears more than once"
        );
    }
    map
}

fn assert_finding_list_values(value: &Value, key: &str) {
    for finding in string_set(value, key) {
        assert!(
            ALLOWED_FINDINGS.contains(&finding.as_str()),
            "entry `{}` `{key}` names unknown finding `{finding}`",
            value["id"]
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)] // one linear inventory check across every fixture class
fn fidelity_corpus_manifest_matches_files_and_inventory() {
    let manifest = read_json("manifest.json");
    let root = corpus_dir();
    let all = files(&manifest);

    assert_eq!(manifest["schema_version"].as_u64(), Some(1));
    assert_eq!(manifest["corpus"].as_str(), Some("riff-fidelity-gate0"));
    assert!(
        str_field(&manifest, "license").contains("CC0-1.0"),
        "the corpus must be dedicated to the public domain under CC0-1.0"
    );
    let encoders = &manifest["encoder_versions"];
    assert!(
        str_field(encoders, "ffmpeg").starts_with("3.0.1"),
        "the README and manifest name ffmpeg 3.0.1"
    );
    for encoder in ["flac", "libmp3lame", "aac", "libvorbis", "libopus", "alac"] {
        assert!(
            encoders[encoder].as_str().is_some_and(|s| !s.is_empty()),
            "manifest names the `{encoder}` encoder version"
        );
    }

    let readme = std::fs::read_to_string(root.join("README.md")).expect("README.md exists");
    for needle in [
        "generate_corpus.py",
        "CC0-1.0",
        "ffmpeg 3.0.1",
        "libmp3lame",
        "libvorbis",
        "libopus",
        "ALAC",
    ] {
        assert!(readme.contains(needle), "README.md must name `{needle}`");
    }
    assert!(
        root.join("generate_corpus.py").is_file(),
        "the generator script is checked in beside the fixtures"
    );

    let mut manifest_paths = BTreeSet::new();
    let mut disk_paths = BTreeSet::new();
    for entry in std::fs::read_dir(root.join("audio"))
        .expect("audio directory exists")
        .map(|entry| entry.expect("audio directory entry is readable"))
    {
        assert!(entry.path().is_file(), "audio directory holds only files");
        disk_paths.insert(format!("audio/{}", entry.file_name().to_string_lossy()));
    }

    let mut total_size = 0_u64;
    for file in all {
        let fixture_id = id(file);
        let relative = str_field(file, "path");
        assert!(
            !relative.contains("..") && !Path::new(relative).is_absolute(),
            "fixture `{fixture_id}` path must stay inside the corpus: {relative}"
        );
        assert!(
            manifest_paths.insert(relative.to_owned()),
            "fixture path `{relative}` is listed more than once"
        );
        let path = root.join(relative);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| {
            panic!("fixture `{fixture_id}` missing at {}: {e}", path.display())
        });
        let expectation = expected(file);
        assert!(
            expectation.is_object(),
            "fixture `{fixture_id}` carries an expected outcome object"
        );

        assert_eq!(
            bytes.len() as u64,
            file["size_bytes"]
                .as_u64()
                .unwrap_or_else(|| panic!("fixture `{fixture_id}` missing `size_bytes`")),
            "fixture `{fixture_id}` size matches the manifest"
        );
        assert_eq!(
            sha256_hex(&bytes),
            str_field(file, "sha256"),
            "fixture `{fixture_id}` SHA-256 matches the manifest"
        );
        total_size += bytes.len() as u64;

        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .expect("fixture path has an extension");
        assert_eq!(
            extension,
            str_field(file, "format"),
            "fixture `{fixture_id}` extension matches its declared format"
        );
        let label = str_field(file, "label");
        assert!(
            ALLOWED_LABELS.contains(&label),
            "fixture `{fixture_id}` label `{label}` is in the canonical label set"
        );
        assert!(
            !str_field(file, "class").trim().is_empty()
                && !str_field(file, "description").trim().is_empty(),
            "fixture `{fixture_id}` carries a class and description"
        );
        assert!(
            !string_set(file, "tags").is_empty(),
            "fixture `{fixture_id}` carries descriptive tags"
        );
        assert_finding_list_values(expectation, "required_findings");
        assert_finding_list_values(expectation, "allowed_findings");
        let required = string_set(expectation, "required_findings");
        let allowed = string_set(expectation, "allowed_findings");
        assert!(
            required.is_disjoint(&allowed),
            "fixture `{fixture_id}` required and allowed findings are disjoint"
        );
        assert!(
            matches!(
                str_field(expectation, "analysis"),
                "ready" | "silent" | "error" | "probe_alac"
            ),
            "fixture `{fixture_id}` analysis outcome is one of the recorded shapes"
        );
        assert!(
            expectation["integrity"].is_null()
                || matches!(
                    expectation["integrity"].as_str(),
                    Some("verified" | "mismatch" | "not_applicable" | "no_checksum")
                ),
            "fixture `{fixture_id}` integrity outcome is a recorded shape or null"
        );
    }
    assert_eq!(
        disk_paths, manifest_paths,
        "the audio directory holds exactly the manifest's files"
    );
    assert!(
        total_size <= 40 * 1024 * 1024,
        "the corpus stays under the 40 MB budget, got {total_size} bytes"
    );

    let by_id = by_id(all);
    let required_ids = [
        "genuine_fullband_stereo_44k16",
        "genuine_fullband_mono_44k16",
        "genuine_rolloff_14k",
        "genuine_brickwall_18k",
        "genuine_brickwall_20k",
        "genuine_hires_96k24",
        "genuine_dark_acoustic_44k16",
        "transcode_mp3_cbr128",
        "transcode_mp3_cbr192",
        "transcode_mp3_cbr256",
        "transcode_mp3_cbr320",
        "transcode_mp3_vbr_v2",
        "transcode_mp3_vbr_v0",
        "transcode_aac_128",
        "transcode_aac_256",
        "transcode_vorbis_q5",
        "transcode_opus_128",
        "fake_hires_44k16_to_96k",
        "fake_hires_48k24_to_96k",
        "padded_bit_depth_16_to_24",
        "clipped",
        "silent",
        "short",
        "truncated",
        "corrupt_md5",
        "corrupt",
        "alac",
    ];
    for fixture_id in required_ids {
        assert!(
            by_id.contains_key(fixture_id),
            "required fixture `{fixture_id}` is present in the manifest"
        );
    }

    // Genuine lossless shapes: stereo/mono, rates, depths, brickwalls, dark.
    for fixture_id in [
        "genuine_fullband_stereo_44k16",
        "genuine_rolloff_14k",
        "genuine_brickwall_18k",
        "genuine_brickwall_20k",
        "genuine_dark_acoustic_44k16",
    ] {
        let fixture = by_id[fixture_id];
        assert_eq!(str_field(fixture, "class"), "genuine_lossless");
        assert_eq!(str_field(fixture, "label"), "genuine");
        assert_eq!(fixture["sample_rate_hz"].as_u64(), Some(44_100));
        assert_eq!(fixture["channels"].as_u64(), Some(2));
        assert_eq!(fixture["bit_depth"].as_u64(), Some(16));
        assert!(
            fixture["duration_seconds"]
                .as_f64()
                .is_some_and(|d| (3.0..=5.0).contains(&d))
        );
    }
    let mono = by_id["genuine_fullband_mono_44k16"];
    assert_eq!(str_field(mono, "label"), "genuine");
    assert_eq!(mono["channels"].as_u64(), Some(1));
    assert_eq!(mono["sample_rate_hz"].as_u64(), Some(44_100));
    let hires = by_id["genuine_hires_96k24"];
    assert_eq!(hires["sample_rate_hz"].as_u64(), Some(96_000));
    assert_eq!(hires["bit_depth"].as_u64(), Some(24));
    assert!(string_set(hires, "tags").contains("content_above_24k"));

    // Transcodes: every required lossy source and container, at least two
    // encoder families, wrapped only in FLAC or WAV.
    let mut transcode_containers = BTreeSet::new();
    let mut transcode_source_codecs = BTreeSet::new();
    let mut mp3_cbr_bitrates = BTreeSet::new();
    let mut tags = BTreeSet::new();
    for fixture_id in required_ids {
        if !fixture_id.starts_with("transcode_") {
            continue;
        }
        let fixture = by_id[fixture_id];
        assert_eq!(str_field(fixture, "class"), "transcode_lossless_container");
        assert_eq!(str_field(fixture, "label"), "transcode");
        let format = str_field(fixture, "format");
        assert!(
            matches!(format, "flac" | "wav"),
            "transcode `{fixture_id}` is wrapped in FLAC or WAV"
        );
        assert_eq!(
            str_field(fixture, "codec"),
            if format == "wav" { "pcm" } else { "flac" }
        );
        let integrity = str_field(expected(fixture), "integrity");
        assert_eq!(
            integrity,
            if format == "wav" {
                "not_applicable"
            } else {
                "verified"
            }
        );
        transcode_containers.insert(format.to_owned());
        let source_codec = str_field(fixture, "source_codec");
        transcode_source_codecs.insert(source_codec.to_owned());
        if source_codec == "mp3" && fixture_id.contains("cbr") {
            mp3_cbr_bitrates.insert(
                fixture["source_bitrate_kbps"]
                    .as_u64()
                    .expect("MP3 CBR fixture carries its bitrate"),
            );
        }
        tags.extend(string_set(fixture, "tags"));
    }
    assert_eq!(
        transcode_containers,
        BTreeSet::from(["flac".to_owned(), "wav".to_owned()]),
        "transcodes use both lossless container shapes"
    );
    assert_eq!(
        transcode_source_codecs,
        BTreeSet::from([
            "aac".to_owned(),
            "mp3".to_owned(),
            "opus".to_owned(),
            "vorbis".to_owned(),
        ]),
        "the corpus uses four encoder families"
    );
    assert_eq!(
        mp3_cbr_bitrates,
        BTreeSet::from([128, 192, 256, 320]),
        "MP3 CBR 128/192/256/320 are all present"
    );
    for tag in ["vbr_v2", "vbr_v0", "cbr_128", "cbr_256", "q5", "opus"] {
        assert!(tags.contains(tag), "transcode tags include `{tag}`");
    }

    // Fake hi-res and padded bit depth.
    let upscale_44 = by_id["fake_hires_44k16_to_96k"];
    assert_eq!(str_field(upscale_44, "label"), "upscale");
    assert_eq!(upscale_44["sample_rate_hz"].as_u64(), Some(96_000));
    assert_eq!(upscale_44["bit_depth"].as_u64(), Some(16));
    let upscale_48 = by_id["fake_hires_48k24_to_96k"];
    assert_eq!(str_field(upscale_48, "label"), "upscale");
    assert_eq!(upscale_48["sample_rate_hz"].as_u64(), Some(96_000));
    assert_eq!(upscale_48["bit_depth"].as_u64(), Some(24));
    let padded = by_id["padded_bit_depth_16_to_24"];
    assert_eq!(str_field(padded, "label"), "padded_bit_depth");
    assert_eq!(padded["bit_depth"].as_u64(), Some(24));
    assert_eq!(padded["sample_rate_hz"].as_u64(), Some(44_100));

    // Signal and failure shapes.
    assert_eq!(str_field(by_id["clipped"], "label"), "clipped");
    assert_eq!(str_field(by_id["silent"], "label"), "silent");
    let short = by_id["short"];
    assert_eq!(str_field(short, "label"), "short");
    assert!(
        short["duration_seconds"]
            .as_f64()
            .is_some_and(|d| d > 0.0 && d < 1.0),
        "the short fixture is under one second"
    );
    assert_eq!(str_field(by_id["truncated"], "label"), "truncated");
    assert_eq!(str_field(by_id["corrupt_md5"], "label"), "corrupt");
    assert_eq!(str_field(by_id["corrupt"], "label"), "corrupt");
    assert!(by_id["corrupt"]["sample_rate_hz"].is_null());
    assert!(by_id["corrupt"]["duration_seconds"].is_null());

    // ALAC container/codec proof.
    let alac = by_id["alac"];
    assert_eq!(str_field(alac, "class"), "alac");
    assert_eq!(str_field(alac, "label"), "alac");
    assert_eq!(str_field(alac, "format"), "m4a");
}

#[test]
#[allow(clippy::too_many_lines)] // one linear check: coverage, manifest agreement, known limits
fn fidelity_corpus_labels_cover_every_fixture_once_and_match_manifest() {
    let manifest = read_json("manifest.json");
    let labels = read_json("labels.json");
    let manifest_files = by_id(files(&manifest));

    assert_eq!(labels["schema_version"].as_u64(), Some(1));
    assert_eq!(labels["corpus"].as_str(), Some("riff-fidelity-gate0"));
    assert_eq!(
        labels["pre_measurement"].as_bool(),
        Some(true),
        "labels are recorded before any detector runs"
    );
    let label_vocabulary: BTreeSet<String> = labels["label_values"]
        .as_array()
        .expect("labels.json carries `label_values`")
        .iter()
        .map(|value| value.as_str().expect("label values are strings").to_owned())
        .collect();
    assert_eq!(
        label_vocabulary,
        ALLOWED_LABELS
            .iter()
            .map(|label| (*label).to_owned())
            .collect::<BTreeSet<_>>(),
        "labels.json declares the canonical label vocabulary"
    );

    let labeled = labels["fixtures"]
        .as_array()
        .expect("labels.json must carry a `fixtures` array");
    let labels_by_id = by_id(labeled);
    assert_eq!(
        labels_by_id.len(),
        labeled.len(),
        "each labeled fixture id appears once"
    );
    let manifest_ids: BTreeSet<&str> = manifest_files.keys().copied().collect();
    let label_ids: BTreeSet<&str> = labels_by_id.keys().copied().collect();
    assert_eq!(
        manifest_ids, label_ids,
        "labels cover every manifest fixture exactly once and name no others"
    );
    assert_eq!(
        labeled.len(),
        files(&manifest).len(),
        "one label per fixture"
    );

    for (fixture_id, label_entry) in &labels_by_id {
        let manifest_entry = manifest_files[fixture_id];
        assert_eq!(
            str_field(label_entry, "path"),
            str_field(manifest_entry, "path"),
            "fixture `{fixture_id}` path agrees with the manifest"
        );
        assert_eq!(
            str_field(label_entry, "class"),
            str_field(manifest_entry, "class"),
            "fixture `{fixture_id}` class agrees with the manifest"
        );
        assert_eq!(
            str_field(label_entry, "label"),
            str_field(manifest_entry, "label"),
            "fixture `{fixture_id}` label agrees with the manifest"
        );
        assert_eq!(
            &label_entry["expected"], &manifest_entry["expected"],
            "fixture `{fixture_id}` expected outcome agrees with the manifest"
        );
        let known_limits = label_entry["known_limits"]
            .as_array()
            .unwrap_or_else(|| panic!("fixture `{fixture_id}` must carry `known_limits`"));
        assert!(
            known_limits
                .iter()
                .all(|limit| limit.as_str().is_some_and(|text| !text.trim().is_empty())),
            "fixture `{fixture_id}` known limits are non-empty strings"
        );

        let expectation = expected(label_entry);
        let required = string_set(expectation, "required_findings");
        let allowed = string_set(expectation, "allowed_findings");
        assert!(required.is_disjoint(&allowed));
    }

    // Documented known limits must be present where the class needs them.
    for fixture_id in [
        "genuine_brickwall_18k",
        "genuine_brickwall_20k",
        "transcode_mp3_cbr256",
        "transcode_mp3_cbr320",
        "transcode_mp3_vbr_v0",
        "transcode_aac_256",
        "transcode_vorbis_q5",
        "transcode_opus_128",
        "alac",
    ] {
        assert!(
            !string_set(labels_by_id[fixture_id], "known_limits").is_empty(),
            "fixture `{fixture_id}` records its documented known limits"
        );
    }

    // The pre-measurement outcome semantics for the special classes.
    let corrupt = expected(labels_by_id["corrupt"]);
    assert_eq!(str_field(corrupt, "analysis"), "error");
    assert_eq!(corrupt["error"].as_bool(), Some(true));
    assert!(string_set(corrupt, "required_findings").contains("Unreadable"));

    let truncated = expected(labels_by_id["truncated"]);
    assert_eq!(
        truncated["expected_frames_greater_than_decoded_frames"].as_bool(),
        Some(true)
    );
    assert!(string_set(truncated, "required_findings").contains("Truncated"));

    let corrupted_md5 = expected(labels_by_id["corrupt_md5"]);
    assert_eq!(str_field(corrupted_md5, "integrity"), "mismatch");
    assert!(string_set(corrupted_md5, "required_findings").contains("IntegrityMismatch"));

    let clipped = expected(labels_by_id["clipped"]);
    assert!(string_set(clipped, "required_findings").contains("Clipped"));

    let silent = expected(labels_by_id["silent"]);
    assert_eq!(str_field(silent, "analysis"), "silent");
    assert!(string_set(silent, "required_findings").is_empty());

    assert_eq!(
        str_field(expected(labels_by_id["short"]), "analysis"),
        "ready"
    );

    let alac = expected(labels_by_id["alac"]);
    assert_eq!(str_field(alac, "analysis"), "probe_alac");
    assert_eq!(str_field(alac, "codec"), "alac");

    for fixture_id in ["fake_hires_44k16_to_96k", "fake_hires_48k24_to_96k"] {
        assert!(
            string_set(expected(labels_by_id[fixture_id]), "required_findings")
                .contains("PossibleUpscale"),
            "fixture `{fixture_id}` expects PossibleUpscale"
        );
    }
    assert!(
        string_set(
            expected(labels_by_id["padded_bit_depth_16_to_24"]),
            "required_findings"
        )
        .contains("PossibleInflatedBitDepth")
    );

    for fixture_id in [
        "transcode_mp3_cbr128",
        "transcode_mp3_cbr192",
        "transcode_mp3_vbr_v2",
        "transcode_aac_128",
    ] {
        assert!(
            string_set(expected(labels_by_id[fixture_id]), "required_findings")
                .contains("PossibleTranscode"),
            "fixture `{fixture_id}` expects PossibleTranscode"
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)] // one linear pass per fixture: analyze + semantic checks
fn fidelity_corpus_analyzes_through_real_analyzer() {
    let manifest = read_json("manifest.json");
    let labels = read_json("labels.json");
    let root = corpus_dir();
    let labels_by_id = by_id(
        labels["fixtures"]
            .as_array()
            .expect("labels.json carries fixtures"),
    );
    let analyzer = SymphoniaFidelityAnalyzer::new();
    let mut decoded_count = 0_usize;
    let mut failed_as_labeled = 0_usize;

    for file in files(&manifest) {
        let fixture_id = id(file);
        let path = root.join(str_field(file, "path"));
        let label = labels_by_id[fixture_id];
        let expectation = expected(label);
        let analysis_kind = str_field(expectation, "analysis");
        let required_findings = string_set(expectation, "required_findings");
        let expected_frames_greater = expectation["expected_frames_greater_than_decoded_frames"]
            .as_bool()
            .expect("expected_frames_greater_than_decoded_frames is a boolean");
        let expected_error = expectation["error"]
            .as_bool()
            .expect("expected.error is a boolean");

        let result = analyzer.analyze_track(&path);

        if analysis_kind == "error" {
            assert!(
                expected_error,
                "fixture `{fixture_id}` declares an analysis error"
            );
            let error = result.expect_err("the corrupt fixture must fail analysis");
            assert_fidelity_error(&error, &path);
            assert!(
                required_findings.contains("Unreadable"),
                "fixture `{fixture_id}` labels the failed outcome as Unreadable"
            );
            failed_as_labeled += 1;
            continue;
        }

        let analysis = match result {
            Ok(analysis) => analysis,
            Err(error) => {
                if analysis_kind == "probe_alac" {
                    assert_fidelity_error(&error, &path);
                    println!("ALAC fixture outcome: failed analysis ({error})");
                    assert!(
                        string_set(expectation, "allowed_findings").contains("Unreadable"),
                        "the ALAC fixture allows the recorded Failed outcome"
                    );
                    continue;
                }
                panic!("fixture `{fixture_id}` must analyze: {error:?}");
            }
        };
        decoded_count += 1;
        assert_bounded_facts(&analysis.facts, fixture_id);
        let expected_status = if analysis_kind == "probe_alac" {
            "ready"
        } else {
            analysis_kind
        };
        assert_eq!(
            analysis.status.as_str(),
            expected_status,
            "fixture `{fixture_id}` status matches its label"
        );
        assert_eq!(
            analysis.facts.codec.stored_name(),
            str_field(expectation, "codec"),
            "fixture `{fixture_id}` codec matches its label"
        );
        assert_eq!(
            analysis.facts.codec.is_lossless(),
            expectation["lossless"]
                .as_bool()
                .expect("expected.lossless is a boolean"),
            "fixture `{fixture_id}` losslessness matches its label"
        );
        assert_eq!(
            analysis.facts.integrity.as_str(),
            str_field(expectation, "integrity"),
            "fixture `{fixture_id}` integrity matches its label"
        );
        if analysis_kind == "probe_alac" {
            println!(
                "ALAC fixture outcome: decodes and reports codec `{}` status `{}` integrity `{}`",
                analysis.facts.codec.stored_name(),
                analysis.status.as_str(),
                analysis.facts.integrity.as_str()
            );
            assert!(
                required_findings.is_empty(),
                "the ALAC probe asserts no finding before its outcome is recorded"
            );
        }

        let facts = &analysis.facts;
        if expected_frames_greater {
            let expected = facts
                .expected_frames
                .unwrap_or_else(|| panic!("fixture `{fixture_id}` declares expected frames"));
            assert!(
                expected > facts.decoded_frames,
                "fixture `{fixture_id}` is truncated: expected {expected} frames > decoded {}",
                facts.decoded_frames
            );
            assert!(facts.decoded_frames > 0);
        }

        match str_field(label, "class") {
            "silent" => {
                assert_eq!(analysis.status, FidelityStatus::Silent);
                assert_eq!(facts.clipped_samples, 0);
                assert_eq!(facts.clipped_runs, 0);
                assert!(facts.loudness_lufs.is_none());
                assert!(facts.true_peak_dbtp.is_none());
                assert!(facts.sample_peak_dbfs.is_none());
                assert!(facts.loudness_range_lu.is_none());
                assert!(facts.plr_lu.is_none());
                assert!(facts.bandwidth_hz.is_none());
                assert!(facts.edge_db_per_octave.is_none());
                assert!(facts.dead_zone_share.is_none());
                assert!(facts.effective_bit_depth.is_none());
                assert!(facts.decoded_frames > 0);
            }
            "short" => {
                assert_eq!(analysis.status, FidelityStatus::Ready);
                assert!(
                    facts.decoded_frames < u64::from(facts.sample_rate),
                    "the short fixture decodes under one second"
                );
                assert!(
                    facts.loudness_range_lu.is_none(),
                    "a clip under 4 seconds has no defined LRA"
                );
            }
            "clipped" => {
                assert_eq!(analysis.status, FidelityStatus::Ready);
                assert!(
                    facts.clipped_samples > 0 && facts.clipped_runs > 0,
                    "fixture `{fixture_id}` has counted clipping: {facts:?}"
                );
            }
            "padded_bit_depth" => {
                assert_eq!(facts.bit_depth, Some(24));
                assert!(
                    facts.effective_bit_depth.is_some_and(|bits| bits <= 16),
                    "padded fixture reads at 16 effective bits: {:?}",
                    facts.effective_bit_depth
                );
            }
            "fake_hires" => {
                assert_eq!(facts.sample_rate, 96_000);
                assert!(
                    facts
                        .bandwidth_hz
                        .is_some_and(|bandwidth| bandwidth <= 30_000.0),
                    "upscaled fixture has no content above 30 kHz: {:?}",
                    facts.bandwidth_hz
                );
            }
            "corrupt_md5" => {
                assert_eq!(facts.integrity.as_str(), "mismatch");
            }
            _ => {}
        }

        if fixture_id == "genuine_hires_96k24" {
            assert!(
                facts
                    .bandwidth_hz
                    .is_some_and(|bandwidth| bandwidth > 24_000.0),
                "the genuine 96 kHz fixture carries content above 24 kHz: {:?}",
                facts.bandwidth_hz
            );
        }
    }

    assert_eq!(
        failed_as_labeled, 1,
        "the corrupt fixture is the one labeled analysis error"
    );
    assert_eq!(
        decoded_count + failed_as_labeled,
        files(&manifest).len(),
        "every fixture either analyzes or is labeled as the failed outcome"
    );
}

fn assert_bounded_facts(facts: &FidelityFacts, fixture_id: &str) {
    assert!(
        facts.decoded_frames > 0,
        "fixture `{fixture_id}` decoded no frames"
    );
    assert!(
        facts.sample_rate > 0 && facts.channels > 0,
        "fixture `{fixture_id}` carries its rate and channel count"
    );
    let optionals = [
        ("loudness_lufs", facts.loudness_lufs),
        ("true_peak_dbtp", facts.true_peak_dbtp),
        ("sample_peak_dbfs", facts.sample_peak_dbfs),
        ("loudness_range_lu", facts.loudness_range_lu),
        ("plr_lu", facts.plr_lu),
        ("bandwidth_hz", facts.bandwidth_hz),
        ("edge_db_per_octave", facts.edge_db_per_octave),
        ("dead_zone_share", facts.dead_zone_share),
    ];
    for (name, value) in optionals {
        if let Some(number) = value {
            assert!(
                number.is_finite(),
                "fixture `{fixture_id}` must not invent a non-finite `{name}`: {number}"
            );
        }
    }
}

// --- Findings and mask over the corpus --------------------------------------
//
// The pure rule module (`riff_library::app::fidelity`) is applied to every
// fixture's real analysis and compared with the labels the corpus was given
// before any detector ran: `required_findings` must fire, anything outside
// `required_findings + allowed_findings` must not. The mask is checked both
// ways: it must equal the OR of the findings' bits, and each mask bit must
// agree with exactly one produced finding kind.

mod findings {
    use super::*;
    use riff_library::app::fidelity::{FindingInput, finding_mask, findings};
    use riff_persistence::fidelity::{FidelityFacts, FidelityStatus};
    use std::collections::BTreeSet;

    /// One fixture's rule input plus the owned fields it borrows from: an
    /// `Ok(analysis)` carries its status and facts, an `Err` carries the
    /// stored reason (the analyzer prepends the path, so the reason is what
    /// follows the first `": "`, mirroring the pass's stored-error split).
    struct FixtureOutcome {
        status: FidelityStatus,
        facts: Option<FidelityFacts>,
        reason: Option<String>,
    }

    impl FixtureOutcome {
        fn analyze(analyzer: &SymphoniaFidelityAnalyzer, path: &Path) -> Self {
            match analyzer.analyze_track(path) {
                Ok(analysis) => Self {
                    status: analysis.status,
                    facts: Some(analysis.facts),
                    reason: None,
                },
                Err(error) => {
                    let reason = error.to_string();
                    let stripped = match reason.split_once(": ") {
                        Some((_, tail)) => tail.to_owned(),
                        None => reason,
                    };
                    Self {
                        status: FidelityStatus::Failed,
                        facts: None,
                        reason: Some(stripped),
                    }
                }
            }
        }

        /// The borrowed rule input over this outcome's owned fields.
        fn as_input(&self) -> FindingInput<'_> {
            FindingInput {
                status: self.status,
                facts: self.facts.as_ref(),
                error: self.reason.as_deref(),

                deep_outcome: None,
            }
        }
    }

    /// The kinds a manifest entry names in `required_findings` +
    /// `allowed_findings`: the complete set the rules may produce for it.
    /// (The inventory test already pins both lists to the canonical
    /// seven-kind vocabulary.)
    fn permitted(expectation: &Value) -> BTreeSet<String> {
        string_set(expectation, "required_findings")
            .union(&string_set(expectation, "allowed_findings"))
            .cloned()
            .collect()
    }

    fn kinds_of(input: &FindingInput<'_>) -> BTreeSet<String> {
        findings(input)
            .iter()
            .map(|f| f.kind().to_owned())
            .collect()
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one linear pass per fixture: analyze + derive + compare
    fn findings_match_the_recorded_labels_for_every_fixture() {
        let manifest = read_json("manifest.json");
        let labels = read_json("labels.json");
        let root = corpus_dir();
        let labels_by_id = by_id(
            labels["fixtures"]
                .as_array()
                .expect("labels.json carries fixtures"),
        );
        let analyzer = SymphoniaFidelityAnalyzer::new();
        let mut checked = 0_usize;

        for file in files(&manifest) {
            let fixture_id = id(file);
            let path = root.join(str_field(file, "path"));
            let expectation = expected(labels_by_id[fixture_id]);
            let permitted = permitted(expectation);

            let outcome = FixtureOutcome::analyze(&analyzer, &path);
            let input = outcome.as_input();
            let produced = findings(&input);
            let produced_kinds: BTreeSet<String> =
                produced.iter().map(|f| f.kind().to_owned()).collect();

            // The mask equals the OR of the findings' bits for this fixture.
            let or_of_findings = produced
                .iter()
                .fold(0_u64, |mask, finding| mask | finding.mask_bit());
            assert_eq!(
                finding_mask(&input),
                or_of_findings,
                "fixture `{fixture_id}` mask equals the OR of its findings"
            );
            // Each mask bit agrees with a produced kind, and vice versa.
            for (bit, kind) in [
                (1 << 0, "Clipped"),
                (1 << 1, "IntegrityMismatch"),
                (1 << 2, "Truncated"),
                (1 << 3, "PossibleTranscode"),
                (1 << 4, "PossibleUpscale"),
                (1 << 5, "PossibleInflatedBitDepth"),
                (1 << 6, "Unreadable"),
                (1 << 7, "PossibleNarrowBand"),
            ] {
                assert_eq!(
                    finding_mask(&input) & bit != 0,
                    produced_kinds.contains(kind),
                    "fixture `{fixture_id}` bit `{kind}` agrees with the findings"
                );
            }

            // Only permitted kinds fired; every required kind fired.
            assert!(
                produced_kinds.is_subset(&permitted),
                "fixture `{fixture_id}` produced {produced_kinds:?} outside its permitted {permitted:?}"
            );
            let required = string_set(expectation, "required_findings");
            assert!(
                required.is_subset(&produced_kinds),
                "fixture `{fixture_id}` missed required {required:?}, produced {produced_kinds:?}"
            );

            // Status hygiene the labels recorded: silence invents nothing,
            // Unreadable only rides a Failed row, a Failed row yields
            // exactly Unreadable.
            if str_field(expectation, "analysis") == "silent" {
                assert!(
                    produced.is_empty(),
                    "fixture `{fixture_id}` silent must invent no finding: {produced:?}"
                );
            }
            if produced_kinds.contains("Unreadable") {
                assert_eq!(
                    input.status,
                    FidelityStatus::Failed,
                    "fixture `{fixture_id}` Unreadable only rides a Failed row"
                );
            }
            if input.status == FidelityStatus::Failed {
                assert_eq!(
                    produced_kinds,
                    BTreeSet::from(["Unreadable".to_owned()]),
                    "fixture `{fixture_id}` failed row yields exactly Unreadable"
                );
            }
            checked += 1;
        }

        assert_eq!(
            checked,
            files(&manifest).len(),
            "every fixture checked both findings and mask"
        );
    }

    /// The genuine fixtures may never carry a provenance finding except the
    /// documented 18 kHz brickwall ambiguity (whose copy names the
    /// alternative cause); the 20 kHz brickwall sits inside the 19.5 to
    /// 20.7 kHz ambiguity band and must stay silent.
    #[test]
    fn genuine_fixtures_carry_no_provenance_finding_outside_the_documented_ambiguity() {
        let manifest = read_json("manifest.json");
        let root = corpus_dir();
        let analyzer = SymphoniaFidelityAnalyzer::new();
        let mut ambiguity_seen = false;
        for file in files(&manifest) {
            if str_field(file, "class") != "genuine_lossless" {
                continue;
            }
            let fixture_id = id(file);
            let path = root.join(str_field(file, "path"));
            let outcome = FixtureOutcome::analyze(&analyzer, &path);
            let input = outcome.as_input();
            let produced_kinds = kinds_of(&input);
            let ambiguity = fixture_id == "genuine_brickwall_18k";
            if ambiguity {
                ambiguity_seen = true;
            }
            let ambiguity_band = fixture_id == "genuine_brickwall_20k";
            for kind in [
                "PossibleTranscode",
                "PossibleUpscale",
                "PossibleInflatedBitDepth",
                "PossibleNarrowBand",
            ] {
                if produced_kinds.contains(kind) {
                    let allowed = match kind {
                        "PossibleTranscode" => ambiguity,
                        "PossibleNarrowBand" => ambiguity_band,
                        _ => false,
                    };
                    assert!(
                        allowed,
                        "fixture `{fixture_id}` genuine carries provenance finding {kind}"
                    );
                }
            }
        }
        assert!(
            ambiguity_seen,
            "the 18 kHz brickwall ambiguity was exercised"
        );
    }
}

/// The real-choon deep verification corpus: run the feature-gated
/// `ChoonDeepFidelityScanner` over the committed Gate 0 fixtures and assert
/// the mapping against the corpus labels. Compiled and run only with
/// `--features deep-fidelity`.
///
/// The labels were committed before any detector ran; this test never
/// rewrites them. The real choon run at 4 s fixtures records the mapping in
/// `docs/engineering/fidelity-gate0.md`: the six high-bitrate transcodes read
/// `likely_transcode`, and the genuine / brickwall / dark / upscale / padded
/// fixtures read `inconclusive` (choon's 30 s minimum for full confidence is
/// a known limitation on these short fixtures).
#[cfg(feature = "deep-fidelity")]
mod deep_fidelity {
    use super::*;
    use riff_infra::audio::ChoonDeepFidelityScanner;
    use riff_library::infra::ports::{DeepFidelityScanner, DeepScanOptions};
    use riff_load_balancer::app::cancel_token::CancelToken;
    use riff_persistence::fidelity::DeepFidelityOutcome;

    /// The six high-bitrate transcode fixtures that the deep pass must catch:
    /// MP3 CBR 256/320, MP3 VBR V0, AAC 256, Ogg Vorbis q5, Opus 128.
    const HIGH_BITRATE_TRANSCODES: [&str; 6] = [
        "transcode_mp3_cbr256",
        "transcode_mp3_cbr320",
        "transcode_mp3_vbr_v0",
        "transcode_aac_256",
        "transcode_vorbis_q5",
        "transcode_opus_128",
    ];

    /// Fixtures whose deep outcome must add no finding: genuine masters,
    /// brickwall / dark masters, upscaled hi-res copies, and padded bit depth.
    const NO_FINDING_FIXTURES: [&str; 9] = [
        "genuine_fullband_stereo_44k16",
        "genuine_fullband_mono_44k16",
        "genuine_rolloff_14k",
        "genuine_brickwall_18k",
        "genuine_brickwall_20k",
        "genuine_hires_96k24",
        "genuine_dark_acoustic_44k16",
        "fake_hires_44k16_to_96k",
        "fake_hires_48k24_to_96k",
    ];

    fn scan_fixture(scanner: &ChoonDeepFidelityScanner, path: &Path) -> DeepFidelityOutcome {
        let cancel = CancelToken::new();
        let mut progress = |_: u32| {};
        scanner
            .scan(
                path,
                DeepScanOptions {
                    cancel: &cancel,
                    deadline: None,
                    progress: &mut progress,
                },
            )
            .unwrap_or_else(|error| panic!("deep scan failed for {}: {error}", path.display()))
            .outcome
    }

    fn manifest_entry<'a>(manifest: &'a Value, fixture_id: &str) -> &'a Value {
        files(manifest)
            .iter()
            .find(|entry| id(entry) == fixture_id)
            .unwrap_or_else(|| panic!("manifest has no fixture `{fixture_id}`"))
    }

    #[test]
    fn deep_verification_maps_the_high_bitrate_transcodes_to_likely_transcode() {
        let manifest = read_json("manifest.json");
        let root = corpus_dir();
        let scanner = ChoonDeepFidelityScanner::new();

        for fixture_id in HIGH_BITRATE_TRANSCODES {
            let entry = manifest_entry(&manifest, fixture_id);
            let path = root.join(str_field(entry, "path"));
            let outcome = scan_fixture(&scanner, &path);
            assert_eq!(
                outcome,
                DeepFidelityOutcome::LikelyTranscode,
                "fixture `{fixture_id}` maps to likely_transcode"
            );
        }
    }

    #[test]
    fn deep_verification_adds_no_finding_for_genuine_brickwall_dark_upscale_and_padded() {
        let manifest = read_json("manifest.json");
        let root = corpus_dir();
        let scanner = ChoonDeepFidelityScanner::new();

        for fixture_id in NO_FINDING_FIXTURES {
            let entry = manifest_entry(&manifest, fixture_id);
            let path = root.join(str_field(entry, "path"));
            let outcome = scan_fixture(&scanner, &path);
            assert!(
                matches!(
                    outcome,
                    DeepFidelityOutcome::Consistent | DeepFidelityOutcome::Inconclusive
                ),
                "fixture `{fixture_id}` must add no finding, got {outcome:?}"
            );
        }

        // The padded-bit-depth fixture is a genuine full-band master with
        // padding bits; the deep pass must not flag it.
        let padded = manifest_entry(&manifest, "padded_bit_depth_16_to_24");
        let outcome = scan_fixture(&scanner, &root.join(str_field(padded, "path")));
        assert!(
            matches!(
                outcome,
                DeepFidelityOutcome::Consistent | DeepFidelityOutcome::Inconclusive
            ),
            "padded fixture must add no finding, got {outcome:?}"
        );
    }
}
