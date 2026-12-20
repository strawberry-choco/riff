//! Gate 0 duplicate-detection evaluation over the committed fixture corpus.
//!
//! This suite fingerprints every fixture with the real adapter, runs the
//! transient blocking index, scores candidate pairs with the full matcher,
//! and asserts that one fixed threshold and overlap rule reproduce every
//! pre-measurement label in `tests/fixtures/duplicate-detection/labels.json`.
//!
//! It also measures real database growth for the compressed fingerprint
//! BLOB in a scratch temporary SQLite table — never migration 25 or the
//! production `track_fingerprints` schema.
//!
//! The recorded numbers live in `docs/engineering/fingerprint-gate0.md`.

use crate::{CURRENT_ALGORITHM_VERSION, ChromaprintFingerprinter};
use riff_library::app::duplicate_detection::{
    AlignmentScore, BlockingTrack, DURATION_SAFETY_MARGIN, DURATION_TOLERANCE, MAX_BAND_POSTING,
    MAX_BITS_PER_HASH, MIN_BAND_VOTES, MIN_MATCH_SCORE, MIN_OVERLAP_HASHES, MIN_OVERLAP_RATIO,
    block_tracks, match_at_offsets, score_offset,
};
use riff_library::app::traits::{AudioFingerprinter, FingerprintOutcome};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Rows inserted into the scratch database for the steady-state bytes-per-Track
/// measurement; the corpus BLOBs are repeated across unique realistic paths.
const SCALED_ROWS: usize = 10_000;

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

struct Fixture {
    id: String,
    duration: Duration,
    raw: Vec<u32>,
    compressed: Vec<u8>,
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

#[test]
#[allow(clippy::too_many_lines)]
fn gate0_matcher_and_blocking_reproduce_labels() {
    let manifest = read_json("manifest.json");
    let labels = read_json("labels.json");
    let root = corpus_dir();

    let fingerprint_files = manifest["files"].as_array().expect("files array");
    let mut ready: Vec<Fixture> = Vec::new();
    let mut statuses: BTreeMap<String, String> = BTreeMap::new();

    let fingerprinter = ChromaprintFingerprinter::new();
    for file in fingerprint_files {
        let id = file["id"].as_str().unwrap().to_owned();
        let rel = file["path"].as_str().unwrap();
        let path = root.join(rel);
        let outcome = fingerprinter
            .fingerprint_track(&path)
            .unwrap_or_else(|e| panic!("fingerprint `{id}` failed: {e}"));
        match outcome {
            FingerprintOutcome::Ready(fp) => {
                assert_eq!(fp.algorithm_version, CURRENT_ALGORITHM_VERSION);
                let decoded = fingerprinter
                    .decompress_fingerprint(&fp.compressed)
                    .expect("compressed fingerprint decompresses");
                assert_eq!(decoded, fp.raw, "compressed round-trip for `{id}`");
                let recompressed = fingerprinter
                    .compress_fingerprint(&fp.raw)
                    .expect("raw compresses");
                assert_eq!(recompressed, fp.compressed, "compression is deterministic");
                statuses.insert(id.clone(), "ready".to_owned());
                ready.push(Fixture {
                    id,
                    duration: fp.duration,
                    raw: fp.raw,
                    compressed: fp.compressed,
                });
            }
            FingerprintOutcome::TooShort { duration } => {
                eprintln!("TOO_SHORT {id}: duration={:.3}s", duration.as_secs_f64());
                statuses.insert(id, "too_short".to_owned());
            }
            FingerprintOutcome::Unreadable { reason } => {
                eprintln!("UNREADABLE {id}: {reason}");
                statuses.insert(id, "unreadable".to_owned());
            }
        }
    }

    let expected_statuses: BTreeMap<String, String> = labels["analysis_status"]
        .as_object()
        .expect("analysis_status object")
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(
        statuses, expected_statuses,
        "analysis statuses match labels"
    );

    // Blocking over the ready tracks, with ids equal to ready indices.
    let blocking_tracks: Vec<BlockingTrack<'_>> = ready
        .iter()
        .enumerate()
        .map(|(i, f)| BlockingTrack {
            id: i,
            duration: f.duration,
            raw: &f.raw,
        })
        .collect();
    let candidates = block_tracks(&blocking_tracks);
    let candidate_set: BTreeSet<(usize, usize)> =
        candidates.iter().map(|pair| (pair.a, pair.b)).collect();
    let candidate_offsets: BTreeMap<(usize, usize), Vec<i64>> = candidates
        .iter()
        .map(|pair| ((pair.a, pair.b), pair.offsets.clone()))
        .collect();

    let mut candidate_count_per_track: BTreeMap<String, usize> = BTreeMap::new();
    for f in &ready {
        candidate_count_per_track.insert(f.id.clone(), 0);
    }
    for (a, b) in &candidate_set {
        *candidate_count_per_track.get_mut(&ready[*a].id).unwrap() += 1;
        *candidate_count_per_track.get_mut(&ready[*b].id).unwrap() += 1;
    }
    for pair in &candidates {
        eprintln!(
            "CANDIDATE {}/{} votes={} offsets={:?}",
            ready[pair.a].id, ready[pair.b].id, pair.votes, pair.offsets
        );
    }
    eprintln!("CANDIDATE_COUNTS {candidate_count_per_track:?}");

    // Per-pair diagnostics over every labeled pair.
    let pairs = labels["pairs"].as_array().expect("pairs array");
    let ready_index: BTreeMap<&str, usize> = ready
        .iter()
        .enumerate()
        .map(|(i, f)| (f.id.as_str(), i))
        .collect();

    let mut verified_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    let mut false_positives = 0usize;
    let mut false_negatives = 0usize;

    for pair in pairs {
        let a_id = pair["a"].as_str().unwrap();
        let b_id = pair["b"].as_str().unwrap();
        let duplicate = pair["duplicate"].as_bool().unwrap();
        let (Some(&ai), Some(&bi)) = (ready_index.get(a_id), ready_index.get(b_id)) else {
            eprintln!(
                "PAIR {a_id}/{b_id} label={duplicate} non_ready=true candidate=false verified=false score=0 overlap=0 delta_ms=- offsets=[] full_matches=0"
            );
            continue;
        };
        let (a, b) = (&ready[ai], &ready[bi]);
        let key = (ai.min(bi), ai.max(bi));
        let is_candidate = candidate_set.contains(&key);
        let delta = a.duration.abs_diff(b.duration);
        let (offsets, verified, score, overlap, aligned, matching, full_match_count) =
            if is_candidate {
                let offsets = candidate_offsets[&key].clone();
                let best = match_at_offsets(&a.raw, &b.raw, &offsets).expect("candidate aligns");
                let full_match_count = offsets
                    .iter()
                    .filter_map(|&o| score_offset(&a.raw, &b.raw, o))
                    .filter(|s| s.verified)
                    .count();
                (
                    offsets,
                    best.verified,
                    best.score,
                    best.overlap_ratio,
                    best.aligned_hashes,
                    best.matching_hashes,
                    full_match_count,
                )
            } else {
                // Diagnostic only: best alignment across every offset to
                // record margins for non-candidates. Blocking recall is
                // asserted separately below.
                let mut best: Option<AlignmentScore> = None;
                for offset in
                    -(i64::try_from(b.raw.len()).unwrap())..=i64::try_from(a.raw.len()).unwrap()
                {
                    if let Some(score) = score_offset(&a.raw, &b.raw, offset) {
                        let is_better = match best {
                            None => true,
                            Some(previous) => match (score.verified, previous.verified) {
                                (true, false) => true,
                                (false, true) => false,
                                _ => score.score > previous.score,
                            },
                        };
                        if is_better {
                            best = Some(score);
                        }
                    }
                }
                let best = best.expect("some alignment exists");
                (
                    Vec::new(),
                    best.verified,
                    best.score,
                    best.overlap_ratio,
                    best.aligned_hashes,
                    best.matching_hashes,
                    0,
                )
            };
        let label_verified = verified;
        if label_verified {
            verified_pairs.insert((a_id.to_owned(), b_id.to_owned()));
        }
        if duplicate && !label_verified {
            false_negatives += 1;
        }
        if !duplicate && label_verified {
            false_positives += 1;
        }
        eprintln!(
            "PAIR {a_id}/{b_id} label={duplicate} candidate={is_candidate} verified={label_verified} score={score:.4} overlap={overlap:.4} aligned={aligned} matching={matching} delta_ms={} offsets={offsets:?} full_matches={full_match_count}",
            delta.as_millis()
        );
    }

    eprintln!(
        "GATE0 fp={false_positives} fn={false_negatives} candidates={} verified={} ready_pairs={} labeled_pairs={}",
        candidate_set.len(),
        verified_pairs.len(),
        ready.len() * (ready.len() - 1) / 2,
        pairs.len()
    );
    eprintln!(
        "THRESHOLDS max_bits={MAX_BITS_PER_HASH} min_overlap_hashes={MIN_OVERLAP_HASHES} min_overlap_ratio={MIN_OVERLAP_RATIO} min_score={MIN_MATCH_SCORE} duration_tol={DURATION_TOLERANCE:?} safety={DURATION_SAFETY_MARGIN:?} min_votes={MIN_BAND_VOTES} max_posting={MAX_BAND_POSTING}"
    );

    // --- Gate assertions ---------------------------------------------------
    assert_eq!(false_positives, 0, "no non-duplicate pair may verify");
    assert_eq!(false_negatives, 0, "every labeled duplicate must verify");

    let labeled_duplicates: BTreeSet<(String, String)> = pairs
        .iter()
        .filter(|pair| pair["duplicate"].as_bool().unwrap())
        .map(|pair| {
            (
                pair["a"].as_str().unwrap().to_owned(),
                pair["b"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        verified_pairs, labeled_duplicates,
        "verified pairs reproduce the labeled duplicate pairs exactly"
    );

    for pair in pairs {
        if pair["duplicate"].as_bool().unwrap() {
            let a_id = pair["a"].as_str().unwrap();
            let b_id = pair["b"].as_str().unwrap();
            let (&ai, &bi) = (
                ready_index.get(a_id).expect("duplicate is ready"),
                ready_index.get(b_id).expect("duplicate is ready"),
            );
            let key = (ai.min(bi), ai.max(bi));
            assert!(
                candidate_set.contains(&key),
                "labeled duplicate `{a_id}`/`{b_id}` must be a blocking candidate"
            );
        }
    }

    // Candidate counts stay well below all pairs: with 8 ready tracks there
    // are 28 ready pairs and 45 labeled pairs.
    assert!(
        candidate_set.len() < pairs.len(),
        "candidate count must be below all labeled pairs"
    );

    // --- Scratch SQLite growth measurement ---------------------------------
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("scratch.sqlite3");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA wal_checkpoint(TRUNCATE);
         CREATE TABLE scratch_fingerprints(path TEXT PRIMARY KEY, blob BLOB);",
    )
    .unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    let schema_bytes = file_len(&db_path);

    let mut total_blob_bytes = 0usize;
    for f in &ready {
        conn.execute(
            "INSERT INTO scratch_fingerprints(path, blob) VALUES (?1, ?2)",
            rusqlite::params![f.id, f.compressed],
        )
        .unwrap();
        total_blob_bytes += f.compressed.len();
        eprintln!(
            "BLOB {} bytes={} raw_hashes={}",
            f.id,
            f.compressed.len(),
            f.raw.len()
        );
    }
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    let populated_bytes = file_len(&db_path);
    let row_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM scratch_fingerprints", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(usize::try_from(row_count).unwrap(), ready.len());
    eprintln!(
        "SCRATCH_CORPUS rows={} schema_bytes={} populated_bytes={} growth_bytes={} blob_bytes={} avg_blob_bytes={}",
        row_count,
        schema_bytes,
        populated_bytes,
        populated_bytes - schema_bytes,
        total_blob_bytes,
        total_blob_bytes / ready.len(),
    );

    // The eight corpus BLOBs fit inside the table's existing root page, so
    // page-granularity growth for the tiny direct insert is zero. Repeat the
    // same compressed corpus BLOBs to 10,000 rows (unique realistic paths) to
    // measure the steady-state bytes per Track, including page and index
    // overhead, against the empty schema database.
    conn.execute_batch("DELETE FROM scratch_fingerprints; PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    let empty_bytes = file_len(&db_path);
    {
        let mut insert = conn
            .prepare("INSERT INTO scratch_fingerprints(path, blob) VALUES (?1, ?2)")
            .unwrap();
        conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
        for i in 0..SCALED_ROWS {
            let fixture = &ready[i % ready.len()];
            let path = format!(
                "music/library/{}/album-{:03}/track-{:05}.{}",
                fixture.id,
                i / 1000,
                i,
                if i % 4 == 0 { "flac" } else { "mp3" }
            );
            insert
                .execute(rusqlite::params![path, fixture.compressed])
                .unwrap();
        }
        conn.execute_batch("COMMIT;").unwrap();
    }
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    let scaled_bytes = file_len(&db_path);
    let scaled_growth = scaled_bytes - empty_bytes;
    let scaled_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM scratch_fingerprints", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(usize::try_from(scaled_rows).unwrap(), SCALED_ROWS);
    eprintln!(
        "SCRATCH_SCALED rows={} empty_bytes={} populated_bytes={} growth_bytes={} bytes_per_track={} bytes_per_track_x10k={}",
        scaled_rows,
        empty_bytes,
        scaled_bytes,
        scaled_growth,
        scaled_growth / SCALED_ROWS as u64,
        scaled_growth * (10_000 / SCALED_ROWS as u64),
    );
    assert!(
        scaled_bytes > empty_bytes,
        "inserting 10,000 fingerprint BLOBs must grow the scratch database"
    );
}
