# Duplicate detection Gate 0 report

Status: **PASS**. One fixed threshold and overlap rule reproduce all 45
pre-measurement labels in `tests/fixtures/duplicate-detection/labels.json`
(0 false positives, 0 false negatives), every labeled duplicate pair is in the
blocking candidate set, and the 10k/50k matching budgets are fixed below
before any 50k run.

The evaluation is the `fingerprint_gate0_tests` integration test in
`crates/riff-infra/tests/fingerprint_gate0_tests.rs`. Run it with:

```bash
cargo test --offline -p riff-infra fingerprint_gate0_tests -- --nocapture
```

The corpus, its labels, and its generator are unchanged from ticket 01.

## Engine and adapter

- Engine: `chromaprint-next` 0.1.0 (Rust library name `chromaprint`), pinned
  as a workspace dependency and depended on only by `riff-infra`. `riff-library`
  never names the crate.
- Algorithm: `Algorithm::Test2` (the engine's default), algorithm version
  `1` (`CURRENT_ALGORITHM_VERSION`, derived from the algorithm selector).
- Adapter: `ChromaprintFingerprinter` in
  `crates/riff-infra/src/audio/fingerprinter.rs`, behind the
  `AudioFingerprinter` port in `riff-library`. It decodes each file through
  `SymphoniaDecoder` (one decode, no tag dependence), converts interleaved
  `f32` samples to clamped 16-bit PCM, and feeds the engine's streaming API
  with the decoder's native sample rate and channel count. The engine accepts
  44.1 kHz stereo (and any rate above 1 kHz and any channel count), mixing to
  mono and resampling to 11,025 Hz internally.
- Typed outcome:
  - `Ready(TrackFingerprint { raw, compressed, duration, algorithm_version })`.
    `raw` is the `Vec<u32>` sub-fingerprint sequence the matcher scores;
    `compressed` is the engine's raw binary `compress_raw` BLOB (not base64);
    `duration` is measured from decoded frames.
  - `TooShort { duration }` when the engine emits no sub-fingerprints (the
    `too_short` 0.8 s fixture; the engine's first sub-fingerprint needs about
    2.7 s of audio).
  - `Unreadable { reason }` when opening or decoding fails (the `corrupt`
    MP3 fixture reports `no suitable format reader found`).
- `decompress_fingerprint` round-trips the persisted BLOB back to the raw
  sequence; the Gate 0 test asserts the compressed bytes decompress to the
  exact raw sequence and compress deterministically.
- Observed corpus shapes: 15 s fixtures produce 100 raw sub-fingerprints and
  299–301 compressed bytes; 10 s fixtures produce 59 raw sub-fingerprints and
  171–193 compressed bytes.

## Fixed matcher threshold and overlap rule

`crates/riff-library/src/app/duplicate_detection/matcher.rs`:

| Rule | Fixed value |
|---|---|
| Sub-fingerprint match tolerance (`MAX_BITS_PER_HASH`) | Hamming distance ≤ 3 bits of 32 |
| Score (`matching_hashes / aligned_hashes`) threshold (`MIN_MATCH_SCORE`) | ≥ 0.5 |
| Minimum aligned sub-fingerprints (`MIN_OVERLAP_HASHES`) | 30 |
| Minimum overlap ratio of the shorter fingerprint (`MIN_OVERLAP_RATIO`) | ≥ 0.5 |

Offset alignment: offset `d` aligns `a[i]` with `b[i + d]`; the overlap is the
aligned span where both indices are in range. Per-pair score is the fraction
of aligned positions with Hamming distance ≤ 3. The full matcher scores the
offsets proposed by blocking, and a pair verifies only when all three gates
pass.

## Blocking algorithm

`crates/riff-library/src/app/duplicate_detection/blocking.rs`:

1. **Duration window.** Compare only tracks whose measured durations differ by
   at most `DURATION_TOLERANCE` (2 s) plus `DURATION_SAFETY_MARGIN` (1 s) =
   3 s.
2. **Content-defined banded index.** Mix each 32-bit sub-fingerprint
   (`hash.wrapping_mul(0x9E37_79B9).rotate_left(13)`). Sample it when the low
   `SAMPLE_BITS` = 2 mixed bits are zero (about one in four positions; the
   choice is content-defined, so a shifted copy samples the same positions
   and the offset is recovered from posting positions). Index the low
   `BAND_BITS` = 24 mixed bits (including the two sampling bits, so equal
   bands are equally sampled). The index is transient and holds postings only.
   A posting list reaching `MAX_BAND_POSTING` = 128 is a common band and is
   banned and dropped so it cannot fan out the library.
3. **Offset vote.** Equal bands at positions `p_a` and `p_b` vote for offset
   `p_b - p_a` (`a[i]` aligns with `b[i + offset]`). Votes within
   `OFFSET_VOTE_JITTER` = 1 position fold together. A pair becomes a candidate
   only when at least `MIN_BAND_VOTES` = 2 votes agree on an offset; the
   qualifying offsets are proposed to the full matcher.

Blocking is never all-pairs: it builds postings from each fingerprint once and
looks up only the sampled bands.

## Per-pair results

All 45 labeled pairs are listed. `candidate` is blocking membership;
`verified` is the full matcher result at the proposed offset. For
non-candidates, `score`, `overlap`, and `delta` are the diagnostic best
alignment across every offset (recorded to show the margin); the candidate
path itself only scores proposed offsets. `full_matches` is the number of
proposed offsets whose full alignment verifies (1 for each verified duplicate,
0 otherwise). `overlap` shows the overlap ratio with the aligned sub-fingerprint
count in parentheses. `delta` is the measured duration difference in ms.
`n/a` marks a pair where at least one fixture has no fingerprint (`too_short`
or `unreadable`); such pairs cannot be candidates or duplicates.

| pair (a/b) | label | candidate | verified | score | overlap (aligned) | delta ms | full_matches |
|---|---|---|---|---|---|---|---|
| corrupt/live | false | false | false | n/a | n/a | n/a | 0 |
| corrupt/main_aac | false | false | false | n/a | n/a | n/a | 0 |
| corrupt/main_flac | false | false | false | n/a | n/a | n/a | 0 |
| corrupt/main_master | false | false | false | n/a | n/a | n/a | 0 |
| corrupt/main_mp3_128 | false | false | false | n/a | n/a | n/a | 0 |
| corrupt/main_mp3_320 | false | false | false | n/a | n/a | n/a | 0 |
| corrupt/too_short | false | false | false | n/a | n/a | n/a | 0 |
| corrupt/unrelated_a | false | false | false | n/a | n/a | n/a | 0 |
| corrupt/unrelated_b | false | false | false | n/a | n/a | n/a | 0 |
| live/main_aac | false | false | false | 0.0137 | 0.7300 (73) | 23 | 0 |
| live/main_flac | false | false | false | 0.0135 | 0.7400 (74) | 0 | 0 |
| live/main_master | false | false | false | 0.0270 | 0.7400 (74) | 0 | 0 |
| live/main_mp3_128 | false | false | false | 0.0125 | 0.8000 (80) | 21 | 0 |
| live/main_mp3_320 | false | false | false | 0.0135 | 0.7400 (74) | 21 | 0 |
| live/too_short | false | false | false | n/a | n/a | n/a | 0 |
| live/unrelated_a | false | false | false | 0.0000 | 0.6949 (41) | 5000 | 0 |
| live/unrelated_b | false | false | false | 0.0169 | 1.0000 (59) | 5000 | 0 |
| main_aac/main_flac | true | true | true | 0.9900 | 1.0000 (100) | 23 | 1 |
| main_aac/main_master | true | true | true | 0.7300 | 1.0000 (100) | 23 | 1 |
| main_aac/main_mp3_128 | true | true | true | 0.9900 | 1.0000 (100) | 1 | 1 |
| main_aac/main_mp3_320 | true | true | true | 0.9900 | 1.0000 (100) | 1 | 1 |
| main_aac/too_short | false | false | false | n/a | n/a | n/a | 0 |
| main_aac/unrelated_a | false | false | false | 0.0000 | 0.6949 (41) | 5023 | 0 |
| main_aac/unrelated_b | false | false | false | 0.0000 | 0.6949 (41) | 5023 | 0 |
| main_flac/main_master | true | true | true | 0.7800 | 1.0000 (100) | 0 | 1 |
| main_flac/main_mp3_128 | true | true | true | 1.0000 | 1.0000 (100) | 21 | 1 |
| main_flac/main_mp3_320 | true | true | true | 1.0000 | 1.0000 (100) | 21 | 1 |
| main_flac/too_short | false | false | false | n/a | n/a | n/a | 0 |
| main_flac/unrelated_a | false | false | false | 0.0000 | 0.6949 (41) | 5000 | 0 |
| main_flac/unrelated_b | false | false | false | 0.0000 | 0.6949 (41) | 5000 | 0 |
| main_master/main_mp3_128 | true | true | true | 0.7800 | 1.0000 (100) | 21 | 1 |
| main_master/main_mp3_320 | true | true | true | 0.7800 | 1.0000 (100) | 21 | 1 |
| main_master/too_short | false | false | false | n/a | n/a | n/a | 0 |
| main_master/unrelated_a | false | false | false | 0.0000 | 0.6949 (41) | 5000 | 0 |
| main_master/unrelated_b | false | false | false | 0.0000 | 0.6949 (41) | 5000 | 0 |
| main_mp3_128/main_mp3_320 | true | true | true | 1.0000 | 1.0000 (100) | 0 | 1 |
| main_mp3_128/too_short | false | false | false | n/a | n/a | n/a | 0 |
| main_mp3_128/unrelated_a | false | false | false | 0.0000 | 0.6949 (41) | 5021 | 0 |
| main_mp3_128/unrelated_b | false | false | false | 0.0000 | 0.6949 (41) | 5021 | 0 |
| main_mp3_320/too_short | false | false | false | n/a | n/a | n/a | 0 |
| main_mp3_320/unrelated_a | false | false | false | 0.0000 | 0.6949 (41) | 5021 | 0 |
| main_mp3_320/unrelated_b | false | false | false | 0.0000 | 0.6949 (41) | 5021 | 0 |
| too_short/unrelated_a | false | false | false | n/a | n/a | n/a | 0 |
| too_short/unrelated_b | false | false | false | n/a | n/a | n/a | 0 |
| unrelated_a/unrelated_b | false | false | false | 0.0000 | 0.0169 (1) | 0 | 0 |

Gate totals: false positives **0**, false negatives **0**; 10 verified pairs,
exactly the 10 labeled duplicate pairs; 10 candidate pairs out of 45 labeled
pairs (28 pairs between ready fingerprints). The lowest duplicate score is
0.7300 (`main_aac`/`main_master`) and the highest non-duplicate score is
0.0270 (`live`/`main_master`), so the fixed 0.5 threshold separates the corpus
with a wide margin. Every duplicate aligned at offset 0 with overlap ratio
1.0000.

## Candidate pairs per Track

Blocking candidate pairs found (votes in parentheses, proposed offsets all
`[0]`):

- `main_flac`/`main_mp3_320` (33), `main_flac`/`main_mp3_128` (31),
  `main_flac`/`main_aac` (11), `main_flac`/`main_master` (4)
- `main_mp3_320`/`main_mp3_128` (31), `main_mp3_320`/`main_aac` (11),
  `main_mp3_320`/`main_master` (4)
- `main_mp3_128`/`main_aac` (12), `main_mp3_128`/`main_master` (4)
- `main_aac`/`main_master` (2)

| Track | candidate pairs | labeled duplicates | recall |
|---|---|---|---|
| `main_flac` | 4 | 4 | 4/4 |
| `main_mp3_320` | 4 | 4 | 4/4 |
| `main_mp3_128` | 4 | 4 | 4/4 |
| `main_aac` | 4 | 4 | 4/4 |
| `main_master` | 4 | 4 | 4/4 |
| `live` | 0 | 0 | — |
| `unrelated_a` | 0 | 0 | — |
| `unrelated_b` | 0 | 0 | — |
| `too_short` | not analyzed (`TooShort`) | — | — |
| `corrupt` | not analyzed (`Unreadable`) | — | — |

Labeled duplicate recall in the candidate set: **10/10** (every labeled
duplicate pair is a blocking candidate). No non-duplicate pair is a candidate:
candidate precision on this corpus is 10/10. Candidate pairs are 10 of 28
ready pairs and 10 of 45 labeled pairs, far below all pairs.

## Scratch SQLite growth measurement

Measured in the Gate 0 test with a temporary SQLite database using WAL,
`synchronous = NORMAL`, a `PRAGMA wal_checkpoint(TRUNCATE)` after commit, and
the scratch table:

```sql
CREATE TABLE scratch_fingerprints(path TEXT PRIMARY KEY, blob BLOB);
```

No migration 25 or production `track_fingerprints` schema is created.

- Direct corpus insert (8 ready compressed BLOBs, 2,160 bytes total, average
  270 bytes per track; min 171, max 301): schema-only file 12,288 bytes,
  populated file 12,288 bytes, growth 0 bytes — the eight rows fit in the
  table's existing root page, so page-granularity growth is zero for the tiny
  direct insert.
- Steady-state measurement: the same 8 compressed corpus BLOBs repeated to
  10,000 rows with unique realistic paths: empty schema 12,288 bytes,
  populated 4,096,000 bytes, growth **4,083,712 bytes** = **408 bytes per
  Track** (270 bytes BLOB average + 138 bytes average page and primary-key
  index overhead), about 4.08 MB per 10,000 corpus-sized Tracks.

These corpus clips are 10–15 s, not three-minute Tracks; a three-minute Track
has roughly ten times the sub-fingerprints, so ticket 04's
`fingerprint.storage` benchmark measures the real 10k/50k stored size.

## Fixed 10k/50k matching budgets (fixed before any 50k run)

Reference machine recorded for this Gate 0 run:

- CPU: Intel(R) Core(TM) i7-8850H CPU @ 2.60 GHz, 6 cores / 12 logical
  processors
- RAM: 34,057,596,928 bytes (31.7 GiB)
- OS: Microsoft Windows 11 Pro, version 10.0.22631, 64-bit
- Toolchain: rustc 1.98.1 / cargo 1.98.1
- Build profile for the benchmark: workspace release (`opt-level = 3`, LTO,
  `codegen-units = 1`, stripped)

Budgets for `duplicates.match` over stored compressed fingerprints (blocking
plus full verification of candidates, including SQLite reads and decompression):

| Dataset | Wall-time budget | Peak-RSS budget | Candidate-pair budget |
|---|---|---|---|
| 10,000 stored fingerprints | ≤ 15 s | ≤ 768 MiB | < 0.1% of all pairs (< 50,000 of 49,995,000) |
| 50,000 stored fingerprints | ≤ 90 s | ≤ 1.5 GiB (1,536 MiB) | < 0.1% of all pairs (< 1,250,000 of 1,249,975,000) |

Additional fixed exit requirements for the later benchmark:

- Every seeded duplicate pair must be in the candidate set before full
  verification, and every seeded pair must verify with the Gate 0 threshold
  and overlap rule.
- Candidate pairs must stay well below all pairs as bounded above; a failed
  benchmark adds a persisted band index or tighter postings, never an
  all-pairs fallback.
- The `duplicates.match` record must include candidate pairs, verified pairs,
  wall time, peak RSS, and SQLite reads. No 50k benchmark is run in ticket 02;
  these numbers are fixed now.

## Gate verdict

**Gate 0 PASS.** One fixed threshold and overlap rule reproduce all 45
labels with 0 false positives and 0 false negatives; every labeled duplicate
pair is in the blocking candidate set (10/10 recall); no non-duplicate pair is
verified; the scratch compressed-BLOB growth is measured; and the 10k/50k
time, RSS, and candidate-count budgets are fixed before the 50k benchmark.
Ticket 03 (schema/store), the Fingerprint worker, and the verification UI may
proceed after this gate.

## Risks / notes for later tickets

- `chromaprint-next` carries `MIT AND LGPL-2.1-or-later` (the FFmpeg resampler
  port); the distribution compliance plan is still required before shipping.
- `main_aac`/`main_master` is a blocking candidate with only 2 votes against
  `MIN_BAND_VOTES = 2`; the other master pairs have 4. That is the thinnest
  blocking margin in the corpus and should be watched when the benchmark seeds
  duplicate groups.
- The transient index must be streamed one decompressed fingerprint at a time
  (`BlockingIndex::propose` then `insert`); do not hold all 50k raw
  fingerprints in memory to stay within the RSS budget.
- Matching from stored fingerprints must decompress BLOBs through
  `AudioFingerprinter::decompress_fingerprint`; `riff-library` never names the
  engine crate.
- `full_matches` in the table is the count of proposed offsets whose full
  alignment verifies, not the number of matching sub-fingerprints (that is
  `matching`, shown by the test's per-pair diagnostic output).

## Production matching benchmark results (ticket 05)

Measured in release builds on the reference machine above with the
`duplicates.match` case (run-record schema 3):

```bash
perf run --suite duplicates --profile core --runs 1 --no-compare --work-dir <temp>
```

| Dataset | Wall time | Budget | Peak RSS | Budget | Candidate pairs | Budget | Verified pairs | SQLite reads |
|---|---|---|---|---|---|---|---|---|
| 10,000 stored fingerprints | 2.01–2.35 s | ≤ 15 s | 301–316 MiB | ≤ 768 MiB | 139 (0.0003% of pairs) | < 50,000 | 100/100 seeded | 177 |
| 50,000 stored fingerprints | 23.1–25.1 s | ≤ 90 s | 671–704 MiB | ≤ 1.5 GiB | 1,377 (0.0001% of pairs) | < 1,250,000 | 500/500 seeded | 1,566 |

All seeded pairs were blocking candidates and verified; the stored edges equal
the seeded pairs. The run used the production `SqliteStore` fixture with one
distinct 3-minute-shaped compressed fingerprint per Track (1,450 raw hashes)
except every 100th Track, which copies its predecessor.

The corrected `fingerprint.storage` case (one real ~3-minute WAV assembled
from the corpus recordings, compressed to 4,189 bytes per Track) measures
4,677 bytes of checkpointed database growth per Track: 48.4 MB total at 10,000
Tracks and 241.4 MB at 50,000.
