# Core performance benchmarks

The core benchmark harness measures the library paths that decide how long a listener waits: importing a library into the SQLite Application Store and reading the views the UI draws from it. It is a manual tool for finding and checking optimization work. It is not a unit test and it does not gate CI.

The harness lives in `crates/riff-backend/examples/perf/` and runs the real adapters, the real `ScanService` wiring, and the real `SessionViews` seam over real SQLite. It deliberately does not call `AppRuntime::spawn`, because that starts every worker and opens the real user cover cache. The measured paths use the same service wiring as the Composition Root's scan setup.

For the research and operating model behind this suite, see [performance-practice.md](performance-practice.md).

## Run it

Run the release build. The example refuses a debug build because the dev profile uses a different optimization level.

```bash
# Quick correctness and protocol check. Not evidence for a performance claim.
cargo run --release -p riff-backend --example perf -- run --profile smoke

# Default manual suite: 100k-file scan and 100k/500k-track queries, 3 samples.
cargo run --release -p riff-backend --example perf -- run --profile core

# 1M-track queries and the metadata/art scan probe, 5 samples.
cargo run --release -p riff-backend --example perf -- run --profile full

# One suite or one case family while optimizing.
cargo run --release -p riff-backend --example perf -- run --suite scan --profile core
cargo run --release -p riff-backend --example perf -- run --suite queries --profile core --filter views.first_read
cargo run --release -p riff-backend --example perf -- run --suite metadata --profile smoke
cargo run --release -p riff-backend --example perf -- run --suite fingerprint --profile smoke
cargo run --release -p riff-backend --example perf -- run --suite duplicates --filter views.first_read --profile core
cargo run --release -p riff-backend --example perf -- run --suite duplicates --filter clear --profile core

# Custom query sizes. Pass one size per process when measuring resources.
cargo run --release -p riff-backend --example perf -- run --suite queries --profile full --query-tracks 1000000 --runs 1

# Discover the stable case IDs and datasets.
cargo run --release -p riff-backend --example perf -- list

# Compare runs that were saved earlier.
cargo run --release -p riff-backend --example perf -- compare
cargo run --release -p riff-backend --example perf -- compare path/to/baseline.json path/to/current.json
```

Useful options on `run`:

| Option | Effect |
|---|---|
| `--profile smoke\|core\|full` | Selects dataset sizes, sample count, and default suites. Default: `core`. |
| `--suite scan\|queries\|metadata\|fingerprint\|duplicates\|all` | Overrides the profile's default suites. |
| `--runs N` | Overrides the profile's sample count for every case. Use 5 or more for a close before/after decision. |
| `--query-tracks N[,N...]` | Overrides the query dataset sizes for this run. Scan, metadata, and fingerprint keep the profile sizes. |
| `--filter SUBSTR` | Runs only cases whose stable ID contains `SUBSTR`. |
| `--work-dir PATH` | Moves fixtures, temporary databases, and the default results directory. Default: `.scratch/perf` under the repository root. |
| `--results-dir PATH` | Moves only the saved run JSON files. |
| `--no-compare` | Skips the automatic comparison with the latest earlier run of the same profile. |
| `--json` | Prints the saved `RunRecord` JSON to stdout instead of the human table. Diagnostics still go to stderr. |

`compare` accepts no arguments (the latest two runs), one path (that baseline against the latest run), or two paths. `--min-change PCT` changes the default 5% decision threshold. `--results-dir` locates the latest runs.

## What gets measured

Each case has a stable `id` and a `dataset`. The pair is the identity used for comparisons. Changing the workload creates a new case ID. Never reuse an old ID for a changed workload, because historical records would silently measure two different things.

| Suite | Case IDs | Dataset | What it does |
|---|---|---|---|
| `scan` | `scan.walk_only` | `files=N` | Walks the synthetic library with `AudioFileScanner`. |
| `scan` | `scan.cold_end_to_end` | `files=N` | Runs the real scan pipeline into a fresh empty store per sample. One untimed scan warms the fixture in the OS cache before timed samples. |
| `scan` | `scan.warm_end_to_end` | `files=N` | Rescans an unchanged populated store. The freshness filter skips reads. |
| `scan` | `scan.breakdown.lookup` | `files=N` | Calls `get_track` for every walked path. |
| `scan` | `scan.breakdown.metadata` | `files=N` | Reads metadata for every walked path with `LoftyMetadataReader`. |
| `scan` | `scan.breakdown.commit` | `files=N` | Commits prebuilt tracks into a fresh store in `SCAN_BATCH_SIZE` batches. |
| `queries` | `views.first_read.*` | `tracks=N` | Builds a fresh `SessionViews` for each sample and times the first count, row, search, browse, folder, or smart-list reads. |
| `queries` | `views.warm.track_rows_300` | `tracks=N` | Reads 300 sequential track rows from warmed views. |
| `queries` | `views.warm.sidebar_counts` | `tracks=N` | Calls warmed `sidebar_counts` 1000 times per sample. |
| `queries` | `store.*` | `tracks=N` | Times the SQLite page, count, search, and browse reads directly for diagnosis. One untimed call warms each case. |
| `metadata` | `metadata.reads.<variant>` | `files=N,tags=...` | Reads every file's metadata for untagged, tagged, and tagged-with-300 KB-cover fixtures. |
| `metadata` | `scan.cold.<variant>` | `files=N,tags=...` | Runs one fresh scan per sample for each metadata variant. |
| `fingerprint` | `fingerprint.extract` | `tracks=3,formats=flac,mp3,aac,rounds=8` | Fingerprints real FLAC, MP3, and AAC Tracks copied from the committed Gate 0 corpus through `ChromaprintFingerprinter`, 8 rounds per sample (24 Tracks, 360 s of audio). Records seconds/Track, real-time factor, raw/compressed shape, and failures in the notes. |
| `fingerprint` | `fingerprint.storage` | `tracks=N` | Populates the production `track_fingerprints` table through `apply_fingerprint_batch` at 10,000 and 50,000 Tracks in a fresh store per sample, with the compressed fingerprint of one real ~3-minute WAV built from the Gate 0 corpus recordings. Records compressed bytes per Track, checkpointed `riff.sqlite3` growth, and total DB size in `result_bytes` and the notes. |
| `duplicates` | `duplicates.match` | `tracks=N` | Copies a cached store seeded with distinct 3-minute-shaped compressed fingerprints per Track (every 100th Track copies its predecessor), then times production blocking, decompression, full verification, and `apply_match_batch` commits. Records candidate pairs, verified pairs, SQLite reads, wall time, and peak RSS; verifies every seeded pair was a candidate and verified and the candidate count stays below the Gate 0 bound. |
| `duplicates` | `duplicates.views.first_read` | `tracks=N` | Opens a fresh store connection over a cached store seeded with 3-copy Duplicate Groups, distinct ready/matched Tracks, pending-match, pending-fingerprint, too-short, and unreadable rows, then times `SessionViews` construction plus the first `duplicate_groups` and `duplicate_coverage` reads. Verifies exact group count, size, members, order, title, artist, and evidence plus coverage totals. Registers a SQLite authorizer (with a `fingerprint_record` positive control) proving the first read reads no `track_fingerprints.fingerprint` BLOB column. Warm read time for 1,000 cached `duplicate_groups` + `duplicate_coverage` pairs and the result counts live in `notes`. |
| `duplicates` | `duplicates.clear` | `tracks=N` | Copies a cached two-root store (5,000 Tracks under the cleared root and 5,000 under the sibling root at 10,000 Tracks; a seeded 3-copy Duplicate Group every 100 Tracks per root, with ~3-minute-shaped compressed fingerprint BLOBs), then submits `FingerprintCommand::ClearAnalysis` to the production `FingerprintService` worker. The worker clears the one root through `clear_under`, bounded `incremental_vacuum(256)` batches, and `wal_checkpoint(TRUNCATE)`; its maintenance wrapper times the clear transaction, each vacuum batch, and the checkpoint, and answers a fresh `duplicate_groups` + `duplicate_coverage` read between vacuum batches. Verifies the sibling root's exact fingerprint-row, edge, and group counts, the cleared root's removal, Track survival, coverage totals, projection-read responsiveness, and on-disk `riff.sqlite3` shrink after checkpoint. The recorded `result_bytes` is bytes reclaimed; clear transaction time, longest store lock, file sizes/shrink, vacuum batches, and counts live in `notes`. |

The query fixtures contain `N/200` artists, 10 albums per artist, and 20 tracks per album, with deterministic metadata. The scan fixtures are tiny untagged WAV files in the same `artist/album/track` layout. The metadata suite can generate tagged WAVs and a 300 KB embedded cover payload. That payload tests metadata and scan cost only; it is not a real JPEG decode and does not exercise the cover service.

Every case checks its own result before a sample counts as valid. A scan must report the expected file total and commit the expected track count. A view read must return the expected count or row. A metadata read must succeed and find the expected tags or cover bytes. Failed or incorrect samples are recorded as errors or `verified: false`, and the run exits nonzero. A fast wrong answer is not a result.

## Resource measurements

Each run record stores a `process` block with wall time, CPU time, peak working set, and peak commit charge. The operating system supplies the peaks. A field is absent when the platform cannot report it. The numbers cover the whole process, including fixture generation. Run one dataset per process with `--query-tracks` when you need per-size peaks.

Scan and query measurements also store `result_bytes`. A scan case records the checkpointed store size in bytes. A query case records the fixture store size. Cases that only walk or read metadata leave it empty. The human table shows the value in the `result` column. `fingerprint.storage` records the checkpointed database size after populating the fingerprint rows; its compressed bytes per Track and growth over the tracks-only baseline live in `notes` because the run-record schema has one `result_bytes` slot. `duplicates.match` additionally fills the optional `candidate_pairs`, `verified_pairs`, `sqlite_reads`, and `peak_rss_bytes` fields (run-record schema 3). `duplicates.views.first_read` records its warm read time, group and coverage counts, BLOB-read proof counts, and metadata-read count in `notes`; its timed samples are the first projection read. `duplicates.clear` records bytes reclaimed in `result_bytes`; its clear transaction time, longest store lock, vacuum batch count and page bound, checkpointed file sizes and shrink, surviving/removed row counts, projection-read latency, and coverage totals live in `notes`.

## Fingerprint and duplicates keys and budgets

The `fingerprint` and `duplicates` suites were added for acoustic duplicate detection (ADR 0023). Their fixed matching budgets were recorded in [fingerprint-gate0.md](fingerprint-gate0.md) before the first 50k matching run and are enforced inside the cases:

| Case | Dataset | Fixed check / budget |
|---|---|---|
| `duplicates.match` | 10,000 stored fingerprints | ≤ 15 s wall, ≤ 768 MiB peak RSS, < 50,000 candidate pairs (< 0.1% of all pairs) |
| `duplicates.match` | 50,000 stored fingerprints | ≤ 90 s wall, ≤ 1.5 GiB (1,536 MiB) peak RSS, < 1,250,000 candidate pairs (< 0.1% of all pairs) |
| `duplicates.match` | both | every seeded duplicate pair is a blocking candidate and verifies; stored edges equal the seeded pairs |
| `duplicates.clear` | 10,000 Tracks (5,000 cleared, 5,000 sibling) | clear removes only the cleared root; sibling rows, edges, and groups survive; every inter-batch `SessionViews` projection read answers within 500 ms; on-disk `riff.sqlite3` shrinks after checkpoint |
| `duplicates.views.first_read` | 10,000 and 50,000 Tracks | exact group count, size, members, order, title, artist, evidence, and coverage; a SQLite authorizer (with a `fingerprint_record` positive control) proves zero reads of the `track_fingerprints.fingerprint` BLOB column |

### Fixture identity

Each cached fixture directory carries a `marker.json` (`schema_version`, `generator_version`, `kind`, `count`, `variant`); a mismatched marker rebuilds the fixture in a temporary directory and replaces the old one. The duplicate-detection fixtures and markers are:

- `fingerprint-extract-3-r8` — kind `fingerprint-extract`; copies of the three Gate 0 corpus Tracks (FLAC, MP3 320, AAC/M4A), run for 8 rounds per sample (24 Tracks, 360 s of audio).
- `fingerprint.storage` — no cached fixture: each sample builds a fresh temporary store, seeds Tracks, and inserts fingerprint rows in batches of 1,000 carrying the compressed fingerprint of one real ~3-minute WAV assembled from the Gate 0 corpus recordings. It measures checkpointed database growth and per-Track bytes, not decode.
- `duplicates-match-<N>` — kind `duplicates-match`, variant `3min-xorshift-v1`; one distinct 3-minute-shaped compressed fingerprint per Track (1,450 raw hashes) except every 100th Track, which copies its predecessor.
- `duplicates-views-<N>` — kind `duplicates-views`, variant `3min-xorshift-pool8-v1`; one 3-copy Duplicate Group per 100 Tracks, 93 distinct ready/matched Tracks, one ready row awaiting matching, one Track with no fingerprint row, one too-short row, and one unreadable row per 100 Tracks, with non-null compressed BLOBs drawn from an eight-sequence pool.
- `duplicates-clear-<N>` — kind `duplicates-clear`, variant `two-roots-3min-xorshift-v1`; a two-root store with 5,000 Tracks under each root at 10,000 Tracks (the smoke profile uses 2,000), a seeded 3-copy Duplicate Group every 100 Tracks per root, and a distinct 3-minute-shaped compressed BLOB per Track except the seeded copies.

### Recorded results (solo release runs)

These numbers are reference points recorded in the feature's ticket evidence and `docs/engineering/fingerprint-gate0.md`. They were measured with the workspace release profile (`core` profile unless noted) on the reference machine, in solo runs with no concurrent build or other load. The harness runs samples in one process and does not control OS cache or background load, so these are not portable promises; re-measure on the same machine with at least five samples before a close decision. The `duplicates` numbers below are the final post-review verification run on `cf86ba1` (5/5 measurements valid, within the fixed budgets).

- **`fingerprint.extract`** — 0 errors over 8 rounds × 3 corpus formats (24 Tracks, 360 s of audio), 359× real time, 0.042 s/Track (ticket 04).
- **`fingerprint.storage`** — a real ~3-minute fingerprint compresses to 4,189 bytes/Track; checkpointed database growth is 4,677 bytes/Track (48.4 MB at 10,000 Tracks, 241.4 MB at 50,000) (ticket 05, recorded in `fingerprint-gate0.md`).
- **`duplicates.match`** — 10,000 stored fingerprints: median 2.44 s wall (2.41–2.46 s for 3 samples), 298.3 MiB peak RSS, 139 candidate pairs (0.0003% of all pairs), 100/100 seeded pairs verified, 177 SQLite reads; 50,000 stored fingerprints: median 26.94 s (26.80–27.08 s), 943.0 MiB peak RSS, 1,377 candidates (0.0001%), 500/500 seeded pairs verified, 1,566 SQLite reads (budgets: 15 s / 768 MiB and 90 s / 1.5 GiB; Gate 0 recorded the fixed thresholds).
- **`duplicates.views.first_read`** — post-review run on `cf86ba1` (release, core profile, n=3): 10,000 Tracks: median 43.31 ms (min 43.03, max 43.41), 100 groups / 300 Tracks, coverage 10,000 total / 9,800 analyzed (9,600 matched); 50,000 Tracks: median 223.17 ms (min 222.48, max 224.42), 500 groups / 1,500 Tracks, coverage 50,000 total / 49,000 analyzed (48,000 matched); 0 BLOB reads (ticket 06; earlier pre-review run on `fbd90c5` measured 49.12 ms / 237.77 ms).
- **`duplicates.clear`** — 10,000-Track two-root store, one 5,000-Track root cleared, 3 samples (release, core profile): post-review run on `cf86ba1` median wall 1,315.6 ms (1,190.1–1,324.0 ms); clear transaction 151 ms; longest vacuum batch 203 ms (longest store lock); checkpoint 74 ms; 47 × 256-page batches reclaimed 49,332,224 B (47.0 MiB); `riff.sqlite3` shrank from 102,666,240 to 53,334,016 B; 47 inter-batch projection reads (max 25 ms, every one returned 50 groups); 5,000 fingerprint rows removed and 5,000 survived (ticket 07).

## Fixtures, results, and definitions

Fixtures are generated once and cached under `.scratch/perf/fixtures/` (or `--work-dir`). Each fixture directory carries a JSON marker with its generator version, kind, count, and variant. A matching marker reuses the fixture. A missing or mismatched marker rebuilds it in a temporary directory and replaces the old one.

Run JSON files are written to `.scratch/perf/results/` (or `--results-dir`). The schema stores the profile, suite selection, filter, fixture schema version, release/debug state, OS, architecture, logical CPU count, `rustc --version`, Git commit and dirty state, the process resource block, and every measurement's raw nanosecond samples alongside median, min, max, mean, work units, result bytes, error count, and verification flag. The raw samples are the evidence. No outlier is dropped silently.

Definitions that matter when reading the numbers:

- **Cold scan** means a fresh, empty Application Store per sample. It does not mean cold storage. One untimed scan warms the fixture in the OS file cache; the measured numbers are warm-NVMe and OS-cache numbers, not HDD, NAS, or first-boot numbers.
- **First read** means a fresh `SessionViews` and therefore empty projection caches. The SQLite connection and OS page cache are not flushed between cases. The case measures projection build and query cost, not cold storage latency.
- **Warm read** means the projection has already answered for the current generation. These calls are intentionally close to zero cost; the 300-row and 1000-call cases exist so the number is measurable.
- **Release** means the workspace's `[profile.release]`: `opt-level = 3`, LTO, one codegen unit, stripped. A benchmark run refuses debug builds.

The synthetic library is one shape, not every real library. It does not model FLAC, MP3, or Opus tag layouts, damaged files, very long paths, or network storage. The metadata suite's tagged WAVs use a small set of tags and a placeholder cover payload. These gaps are why the suite is a starting point for optimization, not a release gate on its own.

## Read a comparison correctly

`compare` pairs measurements by `(id, dataset)` and checks that the environment and fixture schema are compatible. It reports:

- `invalid` when either side had errors or an unverified result.
- `not comparable` when the fixture schema, profile, OS, architecture, logical CPU count, or Rust version differs.
- `inconclusive` when either side has fewer than two samples, or when the ranges overlap despite a delta above the noise floor.
- `no clear change` when the median change is within the larger of the threshold percentage and a 10 microsecond floor.
- `faster` or `slower` when the ranges do not overlap and the change clears the floor. Lower latency is better.

The default threshold is 5%. Use `--min-change` to change it. A single smoke run proves the harness works; it does not prove a speedup. For a close decision, run at least five samples per side, repeat the baseline and candidate back to back on the same machine, and keep the machine quiet. Compare absolute latency and range, not only percentage. A cached call that moves from 0.04 ms to 0.02 ms makes a large percentage from noise.

Absolute numbers are machine-specific. Compare runs on the same machine and OS. The saved environment fields exist to warn you when that assumption breaks; they do not normalize for faster or slower CPUs. A saved baseline is a reference point for one machine, not a portable promise.

## Add or change a case

1. Pick a stable lowercase dot-separated ID and a dataset string. Do not encode an unbounded parameter in the ID; put the dataset in `dataset`.
2. Add the case to the registry and its runner to the owning module. Use a real application entry point. Do not bypass the composition wiring with a shortcut that users never take.
3. Verify the result inside the case. Count rows, check totals, and reject an error path. Views degrade to empty defaults on store errors, so a missing assertion can turn a failed query into a fast benchmark.
4. Bump `FIXTURE_SCHEMA` when generated inputs change shape or content. Bump the run schema version when the JSON contract changes. A changed workload gets a new case ID rather than inherited history.
5. Update `perf list` output through the registry and update the table in this document.

Microbenchmarks for pure functions belong in a separate `cargo bench` suite when a real question needs them. The Rust Performance Book notes Criterion and Divan for that job, and CodSpeed or Gungraun for low-variance instruction or simulation metrics. Do not force a stateful scan or a SQLite read into Criterion's repeated-iteration model; setup placement and cache effects are the work there.

## Known gaps

- The fingerprint and duplicates suites are explicit (`--suite fingerprint`, `--suite duplicates`); they are not in any profile's default suites because the 50,000-row cases write or copy large stores at core/full. `fingerprint.extract` copies the three ~2 MB FLAC/MP3/AAC corpus fixtures once under the perf fixtures directory and repeats them across 8 rounds per sample.
- `fingerprint.storage` stores one compressed fingerprint of a real ~3-minute WAV assembled from the Gate 0 corpus recordings in every Track row; it measures storage growth and per-Track bytes for a realistic 3-minute fingerprint, not decode.
- `duplicates.match` seeds synthetic Tracks with deterministic distinct 3-minute-shaped fingerprints (compressed through the production adapter) plus seeded exact-copy groups, and times production matching within the fixed Gate 0 time, RSS, and candidate-count budgets.
- `duplicates.views.first_read` seeds one 3-copy Duplicate Group per 100 Tracks (clique edges with fixed confidence and overlap), 93 distinct ready/matched Tracks, one ready row awaiting matching, one Track with no fingerprint row, one too-short row, and one unreadable row per 100 Tracks. Every ready row carries a non-null compressed BLOB drawn from an eight-sequence pool so a BLOB scan would be observable; the case measures the `SessionViews` projection seam, not UI frame time. The first-read sample includes opening the store connection's projections (`SessionViews::new`), while the fresh connection's SQLite page cache is warm from the fixture's earlier checkpointed write.
- `duplicates.clear` seeds a 10,000-Track two-root library (the smoke profile uses 2,000) with 5,000 Tracks under each root at core/full, a 3-copy Duplicate Group every 100 Tracks per root, and a distinct compressed 3-minute-shaped fingerprint BLOB per Track except the seeded copies. Each sample copies the cached fixture store, submits one `FingerprintCommand::ClearAnalysis` for the cleared root through the production `FingerprintService` worker, and times the whole clear + bounded vacuum + checkpoint workflow. The maintenance wrapper records the clear transaction time, each bounded vacuum call, the checkpoint, and the longest of those store-lock calls, and answers a fresh `SessionViews` `duplicate_groups` + `duplicate_coverage` read between vacuum batches under a 500 ms responsiveness bound. It verifies the cleared root's fingerprint rows and edges are gone, the sibling root keeps its exact row/edge/group counts, all 10,000 Tracks survive, coverage returns the cleared root's Tracks to pending fingerprinting, and the on-disk `riff.sqlite3` file shrinks after the checkpoint. The recorded `result_bytes` is bytes reclaimed; the detailed timings and counts live in `notes`. It measures the worker/store path, not UI frame time or audio decoding.
- The suite does not yet measure playback decoding, cover resolution and decoding, tag editing, ReplayGain measurement, app startup, or UI frame and scroll time. Existing probes for the UI live in `tests/nsh_perf_fixture.rs` and the ignored `n6_scroll_drive` test; they use a mock store or a fixture selected by `RIFF_N3_STORE` and are not part of this harness.

The suite also runs each sample in the same process. A fresh store and fresh `SessionViews` isolate the application state under test, but allocator state and compiler code layout remain. If case-to-case variance becomes a blocker, the next step is process isolation for each trial, as CodSpeed does for microbenchmarks, rather than adding more samples to a noisy setup.

## Related reading

The sources and the continuous-performance operating model are in [performance-practice.md](performance-practice.md). A prior throwaway scale baseline may sit under `.scratch/scale-bench/results/` on this machine; it is not part of the repository.
