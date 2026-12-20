//! Gate 0 duplicate-detection fixture corpus integrity.
//!
//! The corpus lives at the repository root under
//! `tests/fixtures/duplicate-detection/` so every crate and the benchmark
//! harness can address it by repository-relative path. This suite pins the
//! three properties later Gate 0 work relies on:
//!
//! - every required fixture shape is present in the manifest,
//! - the committed bytes match the manifest's size and SHA-256 and every
//!   non-corrupt fixture opens and decodes through the real
//!   [`SymphoniaDecoder`] (the corrupt fixture fails to decode),
//! - the committed labels cover every unordered pair exactly once and agree
//!   with the duplicate groups and analysis statuses.
//!
//! The fixture bytes and labels are never generated or rewritten here: a
//! failing check means the corpus drifted and must be fixed in the corpus.

use crate::SymphoniaDecoder;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The corpus directory, addressed from this crate's manifest so the test
/// works from any working directory.
fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/duplicate-detection")
}

fn read_json(name: &str) -> Value {
    let path = corpus_dir().join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("invalid JSON in {}: {e}", path.display()))
}

fn files(manifest: &Value) -> &Vec<Value> {
    manifest["files"]
        .as_array()
        .expect("manifest.json must carry a `files` array")
}

fn id(file: &Value) -> &str {
    file["id"].as_str().expect("fixture `id` must be a string")
}

fn str_field<'a>(file: &'a Value, key: &str) -> &'a str {
    file[key]
        .as_str()
        .unwrap_or_else(|| panic!("fixture `{}` must carry string `{key}`", file["id"]))
}

fn role(file: &Value) -> &str {
    str_field(file, "role")
}

fn analysis_status(file: &Value) -> &str {
    str_field(file, "analysis_status")
}

fn format(file: &Value) -> &str {
    str_field(file, "format")
}

fn duration_seconds(file: &Value) -> Option<f64> {
    file["duration_seconds"].as_f64()
}

fn bitrate_kbps(file: &Value) -> Option<u64> {
    file["bitrate_kbps"].as_u64()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[test]
fn corpus_contains_every_required_fixture_shape() {
    let manifest = read_json("manifest.json");
    let all = files(&manifest);

    let encodings: Vec<&Value> = all.iter().filter(|f| role(f) == "encode").collect();
    assert_eq!(encodings.len(), 4, "one recording in four encodings");
    let main_recording = str_field(encodings[0], "recording");
    assert!(
        encodings
            .iter()
            .all(|f| str_field(f, "recording") == main_recording),
        "all four encodes belong to the same recording"
    );
    let formats: BTreeMap<&str, Vec<&Value>> =
        encodings.iter().fold(BTreeMap::new(), |mut acc, f| {
            acc.entry(format(f)).or_default().push(*f);
            acc
        });
    assert!(
        formats.contains_key("flac"),
        "the recording has a FLAC encode"
    );
    assert!(
        formats.contains_key("m4a"),
        "the recording has an AAC (.m4a) encode"
    );
    let mp3_bitrates: BTreeSet<u64> = formats
        .get("mp3")
        .expect("the recording has MP3 encodes")
        .iter()
        .filter_map(|f| bitrate_kbps(f))
        .collect();
    assert!(
        mp3_bitrates.contains(&320) && mp3_bitrates.contains(&128),
        "the recording has MP3 320 and MP3 128 encodes, got {mp3_bitrates:?}"
    );
    for encode in &encodings {
        assert_eq!(analysis_status(encode), "ready");
        assert!(duration_seconds(encode).is_some_and(|d| d > 5.0));
    }

    let masters: Vec<&Value> = all
        .iter()
        .filter(|f| role(f) == "different_master")
        .collect();
    assert!(!masters.is_empty(), "a different master is present");
    assert!(
        masters
            .iter()
            .all(|f| str_field(f, "recording") == main_recording && analysis_status(f) == "ready"),
        "the different master is the same recording and analyzable"
    );

    let live: Vec<&Value> = all.iter().filter(|f| role(f) == "live_version").collect();
    assert!(!live.is_empty(), "a live version is present");
    assert!(live.iter().all(|f| analysis_status(f) == "ready"));

    let unrelated: Vec<&Value> = all.iter().filter(|f| role(f) == "unrelated").collect();
    assert!(unrelated.len() >= 2, "at least two unrelated tracks");
    let unrelated_recordings: BTreeSet<&str> = unrelated
        .iter()
        .map(|f| str_field(f, "recording"))
        .collect();
    assert_eq!(
        unrelated_recordings.len(),
        unrelated.len(),
        "every unrelated fixture is a distinct recording"
    );
    assert!(unrelated.iter().all(|f| analysis_status(f) == "ready"));
    assert!(
        !unrelated_recordings.contains(main_recording),
        "unrelated fixtures are not the main recording"
    );

    let too_short: Vec<&Value> = all.iter().filter(|f| role(f) == "too_short").collect();
    assert!(!too_short.is_empty(), "a too-short clip is present");
    for clip in &too_short {
        assert_eq!(analysis_status(clip), "too_short");
        assert!(
            duration_seconds(clip).is_some_and(|d| d > 0.0 && d < 3.0),
            "the too-short clip is short enough that fingerprinting cannot run"
        );
    }

    let corrupt: Vec<&Value> = all.iter().filter(|f| role(f) == "corrupt").collect();
    assert!(!corrupt.is_empty(), "a corrupt file is present");
    assert!(corrupt.iter().all(|f| analysis_status(f) == "unreadable"));

    let ids: BTreeSet<&str> = all.iter().map(id).collect();
    assert_eq!(ids.len(), all.len(), "fixture ids are unique");
}

#[test]
#[allow(clippy::too_many_lines)] // one linear pass per fixture: hash, metadata, full decode
fn corpus_manifest_matches_files_and_decodes() {
    let manifest = read_json("manifest.json");
    let root = corpus_dir();

    for file in files(&manifest) {
        let fixture_id = id(file);
        let relative = str_field(file, "path");
        assert!(
            !relative.contains("..") && !Path::new(relative).is_absolute(),
            "fixture `{fixture_id}` path must stay inside the corpus: {relative}"
        );
        let path = root.join(relative);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| {
            panic!("fixture `{fixture_id}` missing at {}: {e}", path.display())
        });

        let expected_size = file["size_bytes"]
            .as_u64()
            .unwrap_or_else(|| panic!("fixture `{fixture_id}` missing `size_bytes`"));
        assert_eq!(
            bytes.len() as u64,
            expected_size,
            "fixture `{fixture_id}` size matches the manifest"
        );

        let expected_sha = str_field(file, "sha256");
        assert_eq!(
            sha256_hex(&bytes),
            expected_sha,
            "fixture `{fixture_id}` SHA-256 matches the manifest"
        );

        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .expect("fixture path has an extension");
        assert_eq!(
            extension,
            format(file),
            "fixture `{fixture_id}` extension matches its declared format"
        );

        let mut decoder = SymphoniaDecoder::new();
        let opened = decoder.open(&path);
        if analysis_status(file) == "unreadable" {
            let failed = match opened {
                Err(_) => true,
                Ok(_) => decoder.next_frames(&mut [0.0_f32; 4096]).is_err(),
            };
            assert!(
                failed,
                "corrupt fixture `{fixture_id}` must fail to open or decode"
            );
            continue;
        }

        let info = opened.unwrap_or_else(|e| {
            panic!("fixture `{fixture_id}` must open with SymphoniaDecoder: {e:?}")
        });
        let expected_rate = u32::try_from(
            file["sample_rate_hz"]
                .as_u64()
                .expect("decodable fixture has sample_rate_hz"),
        )
        .expect("sample_rate_hz fits u32");
        assert_eq!(
            info.sample_rate, expected_rate,
            "fixture `{fixture_id}` sample rate matches the manifest"
        );
        let expected_channels = u16::try_from(
            file["channels"]
                .as_u64()
                .expect("decodable fixture has channels"),
        )
        .expect("channels fits u16");
        assert_eq!(
            info.channels, expected_channels,
            "fixture `{fixture_id}` channel count matches the manifest"
        );

        let mut scratch = vec![0.0_f32; 8192];
        let mut total_frames = 0u64;
        let mut peak = 0.0_f32;
        loop {
            let read = decoder
                .next_frames(&mut scratch)
                .unwrap_or_else(|e| panic!("fixture `{fixture_id}` must decode: {e:?}"));
            if read == 0 {
                break;
            }
            for &sample in &scratch[..read] {
                assert!(
                    sample.is_finite(),
                    "fixture `{fixture_id}` decodes finite samples"
                );
                peak = peak.max(sample.abs());
            }
            total_frames += read as u64;
        }
        assert!(total_frames > 0, "fixture `{fixture_id}` decoded no audio");
        let frame_count = u32::try_from(total_frames).expect("fixture frame count fits u32");
        let decoded_seconds =
            f64::from(frame_count) / (f64::from(info.sample_rate) * f64::from(info.channels));
        let declared_seconds = duration_seconds(file)
            .unwrap_or_else(|| panic!("fixture `{fixture_id}` missing duration_seconds"));
        assert!(
            (decoded_seconds - declared_seconds).abs() <= 0.25,
            "fixture `{fixture_id}` decoded {decoded_seconds:.3}s, manifest says {declared_seconds:.3}s"
        );
        assert!(
            peak > 0.01,
            "fixture `{fixture_id}` is audible audio, not silence (peak {peak})"
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)] // one linear check: statuses, pair coverage, group agreement
fn corpus_labels_cover_every_pair_and_agree_with_duplicate_groups() {
    let manifest = read_json("manifest.json");
    let labels = read_json("labels.json");
    let all = files(&manifest);

    let manifest_ids: BTreeSet<String> = all.iter().map(|f| id(f).to_owned()).collect();
    let manifest_statuses: BTreeMap<String, String> = all
        .iter()
        .map(|f| (id(f).to_owned(), analysis_status(f).to_owned()))
        .collect();

    let label_statuses: BTreeMap<String, String> = labels["analysis_status"]
        .as_object()
        .expect("labels.json must carry an `analysis_status` object")
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                v.as_str()
                    .unwrap_or_else(|| panic!("status for `{k}` must be a string"))
                    .to_owned(),
            )
        })
        .collect();
    assert_eq!(
        label_statuses, manifest_statuses,
        "labels.json analysis statuses agree with manifest.json"
    );

    let expected_pairs: BTreeSet<(String, String)> = manifest_ids
        .iter()
        .flat_map(|a| {
            manifest_ids
                .iter()
                .filter(move |b| a.as_str() < b.as_str())
                .map(move |b| (a.clone(), b.clone()))
        })
        .collect();

    let pairs = labels["pairs"]
        .as_array()
        .expect("labels.json must carry a `pairs` array");
    let mut seen: BTreeMap<(String, String), bool> = BTreeMap::new();
    for pair in pairs {
        let a = str_field(pair, "a").to_owned();
        let b = str_field(pair, "b").to_owned();
        assert!(a < b, "pair `{a}`/`{b}` must be ordered a < b");
        let duplicate = pair["duplicate"]
            .as_bool()
            .unwrap_or_else(|| panic!("pair `{a}`/`{b}` must carry boolean `duplicate`"));
        let reason = str_field(pair, "reason");
        assert!(
            !reason.trim().is_empty(),
            "pair `{a}`/`{b}` must carry a non-empty rationale"
        );
        assert!(
            seen.insert((a.clone(), b.clone()), duplicate).is_none(),
            "pair `{a}`/`{b}` is listed more than once"
        );
    }
    let seen_pairs: BTreeSet<(String, String)> = seen.keys().cloned().collect();
    assert_eq!(
        seen_pairs, expected_pairs,
        "every unordered fixture pair is labeled exactly once"
    );

    let groups = labels["duplicate_groups"]
        .as_array()
        .expect("labels.json must carry a `duplicate_groups` array");
    let mut group_ids: BTreeSet<String> = BTreeSet::new();
    let mut expected_duplicates: BTreeSet<(String, String)> = BTreeSet::new();
    for group in groups {
        let members: Vec<String> = group
            .as_array()
            .expect("each duplicate group is an array of fixture ids")
            .iter()
            .map(|v| {
                v.as_str()
                    .expect("group member must be a string")
                    .to_owned()
            })
            .collect();
        assert!(
            members.len() >= 2,
            "a duplicate group has at least two files"
        );
        for member in &members {
            assert!(
                manifest_ids.contains(member),
                "duplicate group names unknown fixture `{member}`"
            );
            assert!(
                label_statuses.get(member).map(String::as_str) == Some("ready"),
                "duplicate group member `{member}` must be analyzable"
            );
            assert!(
                group_ids.insert(member.clone()),
                "fixture `{member}` appears in more than one duplicate group"
            );
        }
        for (i, a) in members.iter().enumerate() {
            for b in &members[i + 1..] {
                let ordered = if a < b {
                    (a.clone(), b.clone())
                } else {
                    (b.clone(), a.clone())
                };
                expected_duplicates.insert(ordered);
            }
        }
    }

    let labeled_duplicates: BTreeSet<(String, String)> = seen
        .iter()
        .filter(|(_, duplicate)| **duplicate)
        .map(|(pair, _)| pair.clone())
        .collect();
    assert_eq!(
        labeled_duplicates, expected_duplicates,
        "the duplicate-labeled pairs are exactly the pairs inside duplicate_groups"
    );
    assert!(
        !labeled_duplicates.is_empty(),
        "the corpus has at least one duplicate pair to exercise matching"
    );

    for (pair, duplicate) in &seen {
        let a_status = &label_statuses[&pair.0];
        let b_status = &label_statuses[&pair.1];
        if a_status != "ready" || b_status != "ready" {
            assert!(
                !duplicate,
                "pair `{}`/`{}` involves a non-ready fixture and cannot be a duplicate",
                pair.0, pair.1
            );
        }
    }
}
