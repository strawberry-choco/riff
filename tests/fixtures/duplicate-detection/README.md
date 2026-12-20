# Duplicate detection Gate 0 fixture corpus

A small, self-generated, license-clean audio corpus used to pin the acoustic
duplicate-detection product definition before any matcher threshold is chosen.
The corpus holds original synthetic music-like audio created for this
repository; no third-party recordings, samples, or datasets are used.

- **License:** CC0-1.0. The audio and the generator script are original works
  authored for riff and dedicated to the public domain. They carry no
  third-party content and no attribution requirement.
- **Source:** `generate_corpus.py` synthesizes every performance with numpy
  (deterministic PRNG seeds and note sequences) and encodes the files with
  ffmpeg (`flac`, `libmp3lame`, native `aac`), developed against ffmpeg 3.0.1.
- **Identity:** `manifest.json` records each file's path, role, recording,
  encoding, sample rate, channels, duration, size, and SHA-256. `labels.json`
  records the pre-measurement pair labels and analysis statuses.
- **Size:** about 6.4 MB total (ten files; 15 s reference recording, 15 s
  different master, 15 s live version, two 10 s unrelated tracks, 0.8 s clip,
  corrupt stub).

## Files

| id | path | role | format | duration | size (bytes) | SHA-256 |
|---|---|---|---|---|---|---|
| `main_flac` | `audio/main.flac` | encode | FLAC lossless | 15.0 s | 1038409 | `fbaca286dd0c72473be419009de28a019c8844ad817b8662dd68ee88493821b3` |
| `main_mp3_320` | `audio/main_mp3_320.mp3` | encode | MP3 320 kbps CBR | 15.0 s | 602925 | `d967d6f16fc336229e80256b4eb200085ac34f10cb3232d588db41b9d12d6c49` |
| `main_mp3_128` | `audio/main_mp3_128.mp3` | encode | MP3 128 kbps CBR | 15.0 s | 241181 | `b2a5c71bf39fe4ea806983ece702f911302871eefec8bcad108d2e26656fe78e` |
| `main_aac` | `audio/main_aac.m4a` | encode | AAC 192 kbps in M4A (MP4) | 15.0 s | 383448 | `e0967a41e8021c4b01faf4059f59bf01eed6da051c5d32e1c4e1c1dd6bca3524` |
| `main_master` | `audio/main_master.flac` | different_master | FLAC lossless | 15.0 s | 1157109 | `bf7f880c14e65a69c9306b2a6cf206c9b6fea76b049e4937da6c41b568a52640` |
| `live` | `audio/live.flac` | live_version | FLAC lossless | 15.0 s | 1774171 | `9fe4b80bf87941d2bcc161a1a8fe92e23a0eda913156450ec221fa3c7b47a13c` |
| `unrelated_a` | `audio/unrelated_a.flac` | unrelated | FLAC lossless | 10.0 s | 543303 | `9e01c9fd264990016b6960859d9549ec213b2fee549d0e40c23695c88f1fc098` |
| `unrelated_b` | `audio/unrelated_b.flac` | unrelated | FLAC lossless | 10.0 s | 809144 | `7a0932e79e137b851aecaf60d578e396a20eb15a74fc3cb146c7223e62bbfc6c` |
| `too_short` | `audio/too_short.flac` | too_short | FLAC lossless | 0.8 s | 36932 | `50a8af2a280f204b6eacabfa36d92ffc19fe1a82a2a158a7811d896da428e39b` |
| `corrupt` | `audio/corrupt.mp3` | corrupt | non-audio garbage bytes | — | 509 | `888e462d333368088b9ba76ca00275025d8c66d96efcbaccc785b028152c3221` |

All decodable files are 44.1 kHz stereo. AAC is stored in an M4A (MP4)
container because riff's Symphonia stack decodes AAC through the isomp4
demuxer.

### How the fixtures differ

- **Main recording** (`main_*`): a 112 BPM A-minor progression with pad, bass,
  melody, and synthesized kick/snare/hat, rendered once and encoded four ways.
- **Different master** (`main_master`): the same performance re-mastered with a
  different EQ curve (low shelf +2.5 dB, high shelf −2.5 dB), soft saturation,
  and wider stereo image. Same recording per the product definition.
- **Live version** (`live`): the same chord progression played at 99 BPM with
  a different arrangement, a 0.9 s lead-in, and audience noise/applause. It is
  a different recorded performance, not a duplicate.
- **Unrelated tracks** (`unrelated_a`, `unrelated_b`): distinct seeds, tempos,
  keys, progressions, timbres, and melodies.
- **Too-short clip** (`too_short`): 0.8 s decodable audio, below the fingerprint
  minimum duration. Analysis must report `too_short`.
- **Corrupt file** (`corrupt`): deterministic garbage bytes carrying an `.mp3`
  extension. Opening or decoding must fail (`unreadable`).

## Labels

Labels are authored from fixture roles **before any fingerprint or matcher
measurement** and are committed as data in `labels.json`. They are the fixed
product definition the Gate 0 threshold must reproduce; the threshold cannot
redefine them after the fact.

Definition: a **Duplicate Group** is two or more Tracks with different paths
whose recorded audio is the same recording.

- **Duplicate group:** `main_flac`, `main_mp3_320`, `main_mp3_128`,
  `main_aac`, `main_master` — all 10 unordered pairs among these five files are
  `duplicate: true`. They are different paths holding encodings or masters of
  one recorded performance.
- **Not duplicates:** every other unordered pair (35 pairs) is
  `duplicate: false`:
  - Live version vs. studio encodings/masters: different recorded performance
    (tempo, arrangement, audience noise).
  - Any pair involving an unrelated track: different music.
  - Any pair involving `too_short` or `corrupt`: the fixture's analysis status
    is `too_short` or `unreadable`, so it cannot form a duplicate and analysis
    fails or is skipped.
  - `unrelated_a` vs. `unrelated_b`: distinct recordings.
  - `live` vs. `unrelated_*`: different recordings.

`labels.json` lists every unordered pair explicitly (`pairs`, 45 entries for
10 files, ordered `a < b` by id) with a `duplicate` boolean and a `reason`, plus
`duplicate_groups` and `analysis_status` maps. `crates/riff-infra/tests/duplicate_detection_fixtures_tests.rs`
pins that all pairs are covered exactly once, that the duplicate-labeled pairs
are exactly the pairs inside `duplicate_groups`, that labels agree with the
manifest statuses, and that the committed bytes match the manifest and decode
through `riff_infra::audio::SymphoniaDecoder` (with the corrupt file failing).

## Regenerating

```bash
python tests/fixtures/duplicate-detection/generate_corpus.py
# optional: --ffmpeg <path> --out <dir>
```

Requires Python 3.13 with numpy and an ffmpeg binary with `flac`,
`libmp3lame`, and `aac` encoders. The script defaults to the development
machine's ffmpeg path and falls back to `ffmpeg` on `PATH` (or `FFMPEG`).
Regeneration is deterministic with the same numpy and ffmpeg build; a
different ffmpeg/libmp3lame build can change encoded bytes, so if a future
regeneration changes SHA-256 values, update `manifest.json`, this README, and
re-verify the integrity test. Do not change labels to fit measurements.

## Addressing the corpus from tests and benchmarks

The corpus is checked in at the repository root so every crate and the
benchmark harness can reach it by repository-relative path:

- From a crate under `crates/<crate>`:
  `Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/duplicate-detection")`.
- From the workspace-root `tests` crate (`CARGO_MANIFEST_DIR` is `tests/`):
  `Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/duplicate-detection")`.

Prefer resolving via `manifest.json` ids and `path` entries rather than
hard-coding file names in tests.
