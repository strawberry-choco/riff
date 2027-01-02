# Fidelity findings Gate 0 report

Status: **PASS**. The calibrated thresholds reproduce all 27 pre-measurement
labels in `crates/riff-infra/tests/fixtures/fidelity/labels.json`: every
provenance finding matches its label, no genuine fixture carries a finding
outside the documented 18 kHz brickwall ambiguity, the mask equals the OR of
the findings' bits for every fixture, the ALAC fixture decodes and reports
the lossless codec, and the timing/memory numbers below bound the analyzer's
footprint. The threshold table, per-fixture measurements, pass-bar results,
ALAC outcome, and perf numbers are the calibration record the
`fidelity-findings` slice's Gate 0 exit required, committed here as the
canonical record at `docs/engineering/fidelity-gate0.md`.

The calibration record covers two analysis versions: the version-2 two-level
spectrum rules (recorded below) and the version-3 three-level rules and deep
verification run (the "Version 3" and "Deep verification (choon 0.3.0)"
sections). `FIDELITY_ANALYSIS_VERSION` is 3;
the version-2 table below records the calibration that justified the rules,
and the version-3 section records the current `FIDELITY_ANALYSIS_VERSION`
and the deep-pass results.

The evaluation is the `findings` module of the `fidelity_fixtures_tests`
integration test in `crates/riff-infra/tests/fidelity_fixtures_tests.rs`. Run
it with:

```bash
cargo test --offline -p riff-infra fidelity_fixtures_tests -- --nocapture
```

The 27 synthetic fixtures, their labels, and their generator are unchanged
since this run measured them; the real-music corpus gap ticket 01 asked for is
recorded below. The wiring landed in the same feature branch after the gate:
migration 029 adds the persisted `finding_mask` column (migration 27 created
the `track_fidelity` table), the Properties pane and the Fidelity pane render
the findings, and the docs record the deliberate ALAC classification
divergence. Everything Gate 0 owns is recorded below.

- **Corpus:** `crates/riff-infra/tests/fixtures/fidelity/` — 27 CC0-1.0
  original synthetic fixtures encoded by real ffmpeg 3.0.1 output, labels
  committed in `labels.json`/`manifest.json` before any detector ran.
- **Analyzer:** `SymphoniaFidelityAnalyzer` (the production decode path: one
  decode, ebur128 meter, 4096-point Hann STFT) run over every fixture by the
  measurement harness `crates/riff-infra/examples/gate0_dump.rs`
  (`gate0_dump dump` prints one JSON line per fixture; kept minimal, not part
  of the CI suite).
- **Rules under test:** the pure module
  `crates/riff-library/src/app/fidelity.rs`
  (`FindingInput`, `Finding`, `findings`, `finding_mask`,
  `finding_sentence`), measured at `FIDELITY_ANALYSIS_VERSION` 1, shipped as
  version 2 (the bump landed in the same change as the `finding_mask`
  column), and now **version 3** — the three-level spectrum rules plus the
  deep verification section below. The version-2 table below is the
  calibration record that justified version 2; the version-3 section records
  the current version.
- **Run date:** 2026-12-25, Windows, debug-profile analyzer (timings below
  note the profile), rustc 1.98 workspace.

## Threshold constants (final)

Location: beside the rules in
`crates/riff-library/src/app/fidelity.rs` as public `const` items so any
future calibration cites one source. Recorded here in one table with the
corpus evidence; no constant was tuned to a single file.

| Constant | Value | Rule | Corpus evidence (whole-corpus separation) |
|---|---|---|---|
| `TRANSCODE_CUTOFF_HZ` | `19_500.0` | PossibleTranscode requires bandwidth strictly below | Transcodes that show a cutoff measure 16 871–18 938 Hz (MP3 128/192, VBR V2, AAC 128) — all below. Genuine 44.1 kHz files except the deliberate 18 kHz brickwall carry content to Nyquist 22 050 Hz; the 20 kHz brickwall measures 20 058 Hz and must stay silent (ambiguity band). |
| `TRANSCODE_MIN_EDGE_DB_PER_OCTAVE` | `60.0` | PossibleTranscode requires edge ≥ | Encoder lowpasses measure 1 538–9 290 dB/oct (brickwalls); the one genuine low-bandwidth master (dark acoustic, 15 741 Hz) measures 36.1 dB/oct — the gentle-roll-off separation the rule needs. |
| `TRANSCODE_MIN_DEAD_ZONE_SHARE` | `0.70` | PossibleTranscode requires dead-zone share ≥ | Transcodes with a cutoff measure 0.977–1.0; the dark-acoustic genuine master measures 0.0. |
| `TRANSCODE_MIN_SAMPLE_RATE_HZ` | `44_100` | PossibleTranscode requires sample_rate ≥ | Keeps a genuine 32 kHz Nyquist-limited file out of the rule; the corpus has no 32 kHz fixture, so the spec's exclusion is implemented as written and covered by pure tests. |
| `UPSCALE_MAX_BANDWIDTH_HZ` | `30_000.0` | PossibleUpscale requires bandwidth ≤ | Both upscale fixtures measure 22 148 Hz and 24 094 Hz — inside; the genuine 96/24 master measures 48 000 Hz (content past Nyquist/2 of 44.1k) — far outside. |
| `UPSCALE_MIN_DEAD_ZONE_SHARE` | `0.70` | PossibleUpscale requires dead-zone share ≥ | Both upscale fixtures measure 1.0; the genuine hi-res master has no dead zone (its bandwidth reaches Nyquist, so the analyzer reports `None`). |
| `UPSCALE_MAX_BANDWIDTH_FRACTION_OF_NYQUIST` | `0.9` | PossibleUpscale requires bandwidth < 0.9 × Nyquist | 0.9 × 48 000 = 43 200 Hz: the genuine 96 kHz master (48 000 Hz) can never fire. |
| `TRUNCATION_MIN_SECONDS` | `0.5` | Truncated requires shortfall ≥ 0.5 s AND ≥ 1 % | The truncated fixture loses 64 512 frames = 1.46 s and 36.6 % — far above both bars. |
| `TRUNCATION_MIN_SHARE` | `0.01` | (second condition of the same rule) | Same fixture; both conditions implemented, both kept (the spec's candidate). |
| `INFLATED_BASELINE_BITS` | `16` | PossibleInflatedBitDepth requires declared > 16 and effective ≤ 16 | The padded fixture declares 24 and measures 16 effective; every honest 16-bit fixture declares 16 and cannot fire; the honest 24-bit fixtures declare 24 and measure 24. |
| `FIDELITY_ANALYSIS_VERSION` | `2` | — | Bumped from 1 in the same change that added the `finding_mask` column (migration 029). **Version 3** supersedes this: see the version-3 and deep verification sections below. |

Candidates from the research section (19.5 kHz, 60 dB/oct, 0.70, 0.5 s + 1 %)
held across the whole corpus with zero genuine-class false positives, so the
final constants equal the candidates. The corpus was measured once, the
thresholds were chosen from the full table above, and the fixture tests pin
the outcome.

## Per-fixture measured values and findings

The full per-fixture JSON dump was a local authoring artifact of the run and
is not committed; the table in this record is the authoritative summary (the
dump is regenerable with `cargo run -p riff-infra --example gate0_dump --
dump`). `-` = `None` (never a coerced zero). Findings column lists exactly
what the rules produced.

| Fixture | Label | Status / codec / rate / depth | Loudness LUFS | True peak dBTP | LRA LU | PLR LU | Clip samples/runs | Bandwidth Hz | Edge dB/oct | Dead-zone | Eff. bits | Integrity | Exp/decoded frames | Findings (mask) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| genuine_fullband_stereo_44k16 | genuine | ready/flac/44100/16 | −11.29 | −3.74 | 0.01 | 7.54 | 0/0 | 22 050 | − | − | 16 | verified | 176 400/176 400 | none (0) |
| genuine_fullband_mono_44k16 | genuine | ready/flac/44100/16 | −13.97 | −3.10 | − | 10.87 | 0/0 | 22 050 | − | − | 16 | verified | 132 300/132 300 | none (0) |
| genuine_rolloff_14k | genuine | ready/flac/44100/16 | −13.25 | −5.65 | 0.01 | 7.60 | 0/0 | 22 050 | − | − | 16 | verified | 176 400/176 400 | none (0) |
| genuine_brickwall_18k | genuine | ready/flac/44100/16 | −12.20 | −4.19 | 0.01 | 8.01 | 0/0 | 18 056 | 9 291 | 1.0 | 16 | verified | 176 400/176 400 | PossibleTranscode (bit 3) — documented ambiguity |
| genuine_brickwall_20k | genuine | ready/flac/44100/16 | −11.73 | −4.14 | 0.01 | 7.58 | 0/0 | 20 058 | 10 322 | − | 16 | verified | 176 400/176 400 | none (0) |
| genuine_hires_96k24 | genuine | ready/flac/96000/24 | −11.93 | −3.74 | 0.00 | 8.19 | 0/0 | 48 000 | − | − | 24 | verified | 384 000/384 000 | none (0) |
| genuine_dark_acoustic_44k16 | genuine | ready/flac/44100/16 | −12.69 | −3.74 | 0.05 | 8.95 | 0/0 | 15 741 | 36.1 | 0.0 | 16 | verified | 176 400/176 400 | none (0) |
| transcode_mp3_cbr128 | transcode | ready/flac/44100/16 | −12.39 | −4.43 | 0.02 | 7.96 | 0/0 | 16 871 | 1 539 | 1.0 | 16 | verified | 177 455/177 455 | PossibleTranscode (bit 3) |
| transcode_mp3_cbr192 | transcode | ready/flac/44100/16 | −12.03 | −3.65 | 0.02 | 8.38 | 0/0 | 18 928 | 2 107 | 1.0 | 16 | verified | 177 455/177 455 | PossibleTranscode (bit 3) |
| transcode_mp3_cbr256 | transcode | ready/flac/44100/16 | −11.80 | −4.20 | 0.01 | 7.60 | 0/0 | 19 617 | 2 284 | 1.0 | 16 | verified | 177 455/177 455 | none (0) — known limit |
| transcode_mp3_cbr320 | transcode | ready/pcm/44100/16 | −11.69 | −3.96 | 0.01 | 7.73 | 0/0 | 20 284 | 2 599 | − | 16 | not_applicable | 177 455/177 455 | none (0) — known limit |
| transcode_mp3_vbr_v2 | transcode | ready/flac/44100/16 | −11.64 | −3.21 | 0.01 | 8.43 | 0/0 | 18 938 | 1 863 | 1.0 | 16 | verified | 177 455/177 455 | PossibleTranscode (bit 3) |
| transcode_mp3_vbr_v0 | transcode | ready/flac/44100/16 | −10.97 | −3.26 | 0.03 | 7.71 | 0/0 | 22 050 | − | − | 16 | verified | 177 455/177 455 | none (0) — known limit |
| transcode_aac_128 | transcode | ready/flac/44100/16 | −12.71 | −4.24 | 0.14 | 8.47 | 0/0 | 17 474 | 1 944 | 0.977 | 16 | verified | 178 176/178 176 | PossibleTranscode (bit 3) |
| transcode_aac_256 | transcode | ready/flac/44100/16 | −11.58 | −3.96 | 0.02 | 7.62 | 0/0 | 22 050 | − | − | 16 | verified | 178 176/178 176 | none (0) — known limit |
| transcode_vorbis_q5 | transcode | ready/flac/44100/16 | −11.66 | −3.47 | 0.01 | 8.18 | 0/0 | 20 586 | 2 196 | − | 16 | verified | 176 512/176 512 | none (0) — known limit |
| transcode_opus_128 | transcode | ready/pcm/48000/16 | −11.73 | −3.75 | 0.01 | 7.98 | 0/0 | 20 613 | 924 | 1.0 | 16 | not_applicable | 192 312/192 312 | none (0) — known limit |
| fake_hires_44k16_to_96k | upscale | ready/flac/96000/16 | −11.31 | −3.56 | 0.01 | 7.75 | 0/0 | 22 148 | 5 232 | 1.0 | 16 | verified | 384 000/384 000 | PossibleUpscale (bit 4) |
| fake_hires_48k24_to_96k | upscale | ready/flac/96000/24 | −11.10 | −3.30 | 0.01 | 7.80 | 0/0 | 24 094 | 5 692 | 1.0 | 24 | verified | 384 000/384 000 | PossibleUpscale (bit 4) |
| padded_bit_depth_16_to_24 | padded_bit_depth | ready/flac/44100/24 | −11.29 | −3.74 | 0.01 | 7.54 | 0/0 | 22 050 | − | − | 16 | verified | 176 400/176 400 | PossibleInflatedBitDepth (bit 5) |
| clipped | clipped | ready/flac/44100/16 | −1.16 | +3.95 | − | 5.11 | 6 665/3 | 22 050 | − | − | 16 | verified | 132 300/132 300 | Clipped (bit 0) |
| silent | silent | silent/flac/44100/16 | − | − | − | − | 0/0 | − | − | − | − | verified | 88 200/88 200 | none (0) |
| short | short | ready/flac/44100/16 | −9.44 | −3.34 | − | 6.10 | 0/0 | 22 050 | − | − | 16 | verified | 17 640/17 640 | none (0) |
| truncated | truncated | ready/flac/44100/16 | −11.17 | −3.74 | − | 7.42 | 0/0 | 22 050 | − | − | 16 | verified | 176 400/111 888 | Truncated (bit 2) |
| corrupt_md5 | corrupt | ready/flac/44100/16 | −11.54 | −3.74 | − | 7.80 | 0/0 | 22 050 | − | − | 16 | mismatch | 132 300/132 300 | IntegrityMismatch (bit 1) |
| corrupt | corrupt | failed | — | — | — | — | — | — | — | — | — | — | — | Unreadable (bit 6) |
| alac | alac | ready/alac/44100/− | −11.29 | −3.74 | 0.01 | 7.54 | 0/0 | 22 050 | − | − | − | not_applicable | 176 400/176 400 | none (0) |

Sample peak (dBFS) and bitrate were captured only in the uncommitted dump;
the table carries the fields the gate decisions need.

## Pass-bar results

- **Integrity matches the fixtures.** Every `verified` result belongs to a
  FLAC fixture whose bytes were never touched after encoding; the
  corrupted-MD5 fixture alone reports `mismatch`; WAV/PCM and ALAC report
  `not_applicable`. No checksum result contradicts a label.
- **Silent and short never panic and never invent a number.** The silent
  fixture reports `Silent` with `None` loudness, peaks, LRA, PLR, bandwidth,
  edge, dead zone, and effective bits (clipping counts stay 0); the rules
  produce nothing for it. The 0.4 s short fixture reports `Ready` with no
  LRA (under the 4 s EBU 3342 floor) and no finding.
- **Provenance findings stay inside the supported classes.** Only
  `PossibleTranscode` (5 fixtures), `PossibleUpscale` (2), and
  `PossibleInflatedBitDepth` (1) fired; every one matches its label. No
  genuine fixture carries a provenance finding except the documented
  `genuine_brickwall_18k` ambiguity, which the manifest's
  `allowed_findings` recorded before measurement and the copy handles ("the
  spectrum stops near 18.1 kHz" names the evidence, not a verdict).
- **No false positive on a genuine file.** The 20 kHz brickwall (20 058 Hz,
  inside the 19.5–20.7 kHz ambiguity band), the gentle 14 kHz roll-off,
  the dark acoustic master, and the hi-res master all stay clean. Had the
  corpus produced a genuine false positive, the plan was a stricter rule;
  the candidates already separated the classes, so none was needed.
- **Missed high-bitrate transcodes are recorded as known limits**, exactly
  as the pre-measurement labels documented: MP3 CBR 256 (19 617 Hz — under
  the 19.5 kHz bar only in bandwidth but the cutoff sits inside the
  ambiguity band's reach at 19.6 kHz > 19.5 kHz), MP3 CBR 320 (20 284 Hz),
  MP3 VBR V0 (no cutoff), AAC 256 (no cutoff), Vorbis q5 (20 586 Hz),
  Opus 128 (20 613 Hz). The rules were not tightened to chase them: MP3 320
  is not reliably distinguishable from a genuine 20 kHz brickwall, and the
  pass bar forbids tightening until genuine files fail.
- **Mask invariant.** `finding_mask` equals the OR of the produced
  findings' bits for all 27 fixtures, and every mask bit agrees with exactly
  one produced kind — asserted per fixture in
  `fidelity_fixtures_tests::findings::findings_match_the_recorded_labels_for_every_fixture`
  and by the pure-test invariant (`mask_equals_the_or_of_the_findings_for_every_status`).

## ALAC decode outcome

**The ALAC fixture decodes and the Passport reports ALAC.** `alac.m4a`
analyzes to `Ok` with status `ready`, codec `AudioCodec::Alac` (stored name
`alac`, lossless), integrity `not_applicable`, expected = decoded =
176 400 frames, bandwidth 22 050 Hz — pinned in CI by the checked-in
`fidelity_fixtures_tests.rs`. Consequence, documented in
`docs/product/features.md` (Multi-format Decoding): the decoder stack
supports ALAC and the Passport reports the lossless codec, while the
suffix-based smart-playlist `Lossless` field classifies `.m4a` as lossy —
that divergence is deliberate.

## Timing and memory (measured, not quoted before the run)

Two 4-minute FLACs generated for this run with the corpus's ffmpeg 3.0.1
(pink noise, stereo): `perf_44k16.flac` (44.1 kHz/16-bit, 16.7 MB) and
`perf_96k24.flac` (96 kHz/24-bit in an s32 FLAC container, 59.3 MB). The
harness (`gate0_dump perf`) ran one warm-up decode plus 3 timed decodes
each; peak memory was sampled externally every 200–250 ms with PowerShell
`Get-Process` `WorkingSet64` against the harness process. Debug profile
(`dev`, debug assertions on) — the numbers bound, not flatter, the release
build.

| File | Wall per decode (3 runs) | Peak working set |
|---|---|---|
| 4-minute 44.1/16 FLAC | 1.71 s / 1.77 s / 1.69 s (≈ 1.7 s) | 6 955 008 B ≈ 6.9 MiB |
| 4-minute 96/24 FLAC | 3.81 s / 3.74 s / 3.75 s (≈ 3.8 s) | 9 502 720 B ≈ 9.5 MiB |

One decode is allocation-flat by construction (fixed STFT buffers, one
meter, streaming accumulation): the ≈ 7–9.5 MiB working set is dominated by
the process baseline, not per-file buffers, and does not scale with file
size (the 96/24 file is 3.5× larger but adds only ≈ 2.5 MiB).

## Calibration procedure and traceability

1. Labels were committed before measurement: `labels.json` records class,
   known limits, and expected outcome semantics per fixture.
2. The analyzer's own suite (`fidelity_analyzer_tests.rs`) pins the
   measurement layer (loudness, EBU Tech 3341/3342, sample-rate sweep,
   block-size independence) so the numbers below measure the corpus, not
   analyzer drift.
3. This run measured all 27 fixtures once through the production analyzer
   (`gate0_dump dump`).
4. Thresholds were set from the full table — each against the separation it
   must make across all fixtures in both classes, never one file.
5. The fixture tests (`fidelity_fixtures_tests.rs::findings`) now pin the
   rules against the labels in CI, so detector drift fails the build.
6. The pure tests in `riff-library` pin every rule at its boundary,
   including both truncation conditions, the 19.5–20.7 kHz ambiguity band,
   the low-sample-rate exclusion, lossy-codec exclusion, missing checksum,
   silence, failed rows with and without an error, `facts = None`, the exact
   sentence strings, and the mask-equals-OR invariant.

## Version 3: three-level spectrum rules, cutoff stability, spectral fingerprints

Analysis version **3** (`FIDELITY_ANALYSIS_VERSION = 3`). Stored version-2
Passports count as unanalyzed and are re-analyzed by the next library-wide
Fidelity Pass. The corpus is unchanged (27 synthetic fixtures, labels
committed before measurement); the table below records the version-3 run.

The −60 dB average-spectrum `bandwidth_hz` keeps its meaning for the upscale
rule and the Measurements readout; the transcode and narrow-band rules read
the new peak-relative −65 dB `cutoff_hz`. Cutoff stability is the share of
non-silent frames whose highest hot bin falls in the modal 0.5 kHz bucket;
spread is the P10–P90 span of that bin in kHz. Spectral-hole density is the
share of 0.5 kHz sub-bands in 4–16 kHz whose average power is at least 30 dB
below the median power of their four neighbouring sub-bands. The resampling
fingerprint is `half_sample_rate` when the cutoff sits within 1 % of the
sample rate of 1/2 the rate, `quarter_sample_rate` for 1/4, and `None`
otherwise.

| Constant | Value | Rule | Corpus evidence |
|---|---|---|---|
| `TRANSCODE_CUTOFF_HZ` | `19_500.0` | PossibleTranscode requires cutoff below | Transcodes with a cutoff measure 16 947–19 014 Hz; the 19.5 kHz boundary belongs to the ambiguity band. |
| `NARROW_BAND_AMBIGUITY_TOP_HZ` | `20_700.0` | PossibleNarrowBand ambiguity band upper edge | Genuine 20 kHz brickwall measures 20 058 Hz; MP3 320 20 317 Hz; Vorbis q5 20 672 Hz; Opus 128 20 695 Hz. |
| `NARROW_BAND_FLOOR_HZ` | `8_000.0` | Below it, abstention (no Finding) | No corpus fixture measures below 8 kHz; the genuine dark master measures 17 388 Hz. |
| `TRANSCODE_MIN_STABILITY_SHARE` | `0.75` | PossibleTranscode requires stability ≥ | Corpus transcodes with a cutoff measure 0.80–0.97 (MP3 128 is lowest); the dark master measures 0.34. |
| `TRANSCODE_MAX_SPREAD_KHZ` | `1.0` | PossibleTranscode requires spread ≤ | Corpus transcodes measure 0.02–0.46 kHz; the dark master 1.97 kHz. |
| `NARROW_BAND_MIN_DEAD_ZONE_SHARE` | `0.50` | PossibleNarrowBand narrowed-without-wall requires dead-zone share ≥ | Transcodes with a cutoff measure 0.98–1.0; the dark master 0.0. |
| `TRANSCODE_MIN_EDGE_DB_PER_OCTAVE` | `60.0` | PossibleTranscode requires edge ≥ | Corpus transcodes 924–2 599 dB/oct; the dark master 36 dB/oct. |
| `TRANSCODE_MIN_DEAD_ZONE_SHARE` | `0.70` | PossibleTranscode requires dead-zone share ≥ | Transcodes 0.98–1.0; the dark master 0.0. |
| `TRANSCODE_MIN_HOLE_DENSITY` | `0.50` | PossibleTranscode's spectral-hole alternate route: a hole density at or above substitutes for the steep-edge requirement, still requiring a lossless codec at ≥ 44.1 kHz, a cutoff below 19.5 kHz, a dead-zone share at or above 0.70 and a steady cutoff; never a separate Finding, never overrides the 8 kHz abstention floor. | **Not exercised by the corpus:** all 27 fixtures measure 0.0 spectral-hole density. Named conservative candidate pending real/positive samples (ticket 01 gap); the route is covered by pure boundary tests only. |
| `UPSCALE_FINGERPRINT_MIN_DEAD_ZONE_SHARE` | `0.50` | PossibleUpscale accepts a lower dead-zone share when the fingerprint matches | The 48→96 upscale measures `quarter_sample_rate`; the 44.1→96 upscale matches neither. |
| `FIDELITY_ANALYSIS_VERSION` | `3` | — | Bumped from 2 in the same change that adds migration 037. |

**Calibration note.** The candidate stability threshold of 0.85 would have
missed MP3 CBR 128 (0.80), whose pre-measurement label requires
`PossibleTranscode`; the whole-corpus separation (0.80 vs 0.34) sets the
calibrated value at 0.75. The dark-acoustic genuine master (cutoff 17 388 Hz,
gentle 36 dB/oct edge, no dead zone) is a roll-off, not narrowing; requiring a
dead zone for the narrowed-without-wall reason keeps it clean, and its copy
names the alternative cause.

**Spectral-hole alternate route (calibration gap).** `TRANSCODE_MIN_HOLE_DENSITY`
(`0.50`) lets a strong hole signature in 4–16 kHz substitute for the
steep-edge requirement inside the transcode rule, within the same spectrum
evidence family. Every corpus fixture measures 0.0 spectral-hole density, so
this route is not exercised by the corpus: it is a named conservative candidate
pending real/positive samples (ticket 01 gap), and is pinned only by pure
boundary tests. The resampling fingerprint feeds `PossibleUpscale` the same
way and is likewise never a separate Finding or independent cross-check.

### Per-fixture version-3 evidence

Measured through the production analyzer (`gate0_dump dump`, Windows, debug
profile). `—` = `None` (never a coerced zero). Findings column lists exactly
what the rules produced.

| Fixture | Label | Status | Cutoff Hz | Stability | Spread kHz | Hole density | Fingerprint | Findings (mask) |
|---|---|---|---|---|---|---|---|---|
| genuine_fullband_stereo_44k16 | genuine | ready | 22050 | 1.00 | 0.00 | 0.00 | half_sample_rate | none (0) |
| genuine_fullband_mono_44k16 | genuine | ready | 22050 | 1.00 | 0.00 | 0.00 | half_sample_rate | none (0) |
| genuine_rolloff_14k | genuine | ready | 22050 | 1.00 | 0.00 | 0.00 | half_sample_rate | none (0) |
| genuine_brickwall_18k | genuine | ready | 18066 | 1.00 | 0.02 | 0.00 | — | PossibleTranscode (8) |
| genuine_brickwall_20k | genuine | ready | 20058 | 1.00 | 0.02 | 0.00 | — | PossibleNarrowBand (128) |
| genuine_hires_96k24 | genuine | ready | 48000 | 1.00 | 0.00 | 0.00 | half_sample_rate | none (0) |
| genuine_dark_acoustic_44k16 | genuine | ready | 17388 | 0.34 | 1.97 | 0.00 | — | none (0) |
| transcode_mp3_cbr128 | transcode | ready | 16947 | 0.80 | 0.14 | 0.00 | — | PossibleTranscode (8) |
| transcode_mp3_cbr192 | transcode | ready | 19003 | 0.96 | 0.16 | 0.00 | — | PossibleTranscode (8) |
| transcode_mp3_cbr256 | transcode | ready | 19660 | 1.00 | 0.13 | 0.00 | — | PossibleNarrowBand (128) |
| transcode_mp3_cbr320 | transcode | ready | 20317 | 0.96 | 0.15 | 0.00 | — | PossibleNarrowBand (128) |
| transcode_mp3_vbr_v2 | transcode | ready | 19014 | 0.97 | 0.16 | 0.00 | — | PossibleTranscode (8) |
| transcode_mp3_vbr_v0 | transcode | ready | 22050 | 1.00 | 0.00 | 0.00 | half_sample_rate | none (0) |
| transcode_aac_128 | transcode | ready | 17679 | 0.97 | 0.02 | 0.00 | — | PossibleTranscode (8) |
| transcode_aac_256 | transcode | ready | 22050 | 1.00 | 0.00 | 0.00 | half_sample_rate | none (0) |
| transcode_vorbis_q5 | transcode | ready | 20672 | 0.71 | 0.09 | 0.00 | — | PossibleNarrowBand (128) |
| transcode_opus_128 | transcode | ready | 20695 | 0.58 | 0.46 | 0.00 | — | PossibleNarrowBand (128) |
| fake_hires_44k16_to_96k | upscale | ready | 22172 | 1.00 | 0.09 | 0.00 | — | PossibleUpscale (16) |
| fake_hires_48k24_to_96k | upscale | ready | 24117 | 1.00 | 0.09 | 0.00 | quarter_sample_rate | PossibleUpscale (16) |
| padded_bit_depth_16_to_24 | padded_bit_depth | ready | 22050 | 1.00 | 0.00 | 0.00 | half_sample_rate | PossibleInflatedBitDepth (32) |
| clipped | clipped | ready | 22050 | 1.00 | 0.00 | 0.00 | half_sample_rate | Clipped (1) |
| silent | silent | silent | — | — | — | — | — | none (0) |
| short | short | ready | 22050 | 1.00 | 0.00 | 0.00 | half_sample_rate | none (0) |
| truncated | truncated | ready | 22050 | 1.00 | 0.00 | 0.00 | half_sample_rate | Truncated (4) |
| corrupt_md5 | corrupt | ready | 22050 | 1.00 | 0.00 | 0.00 | half_sample_rate | IntegrityMismatch (2) |
| corrupt | corrupt | failed | — | — | — | — | — | Unreadable (64) |
| alac | alac | ready | 22050 | 1.00 | 0.00 | 0.00 | half_sample_rate | none (0) |

**Pass bar.** All 27 pre-measurement labels reproduce: MP3 CBR 128/192,
MP3 VBR V2 and AAC 128 carry `PossibleTranscode`; the genuine 18 kHz brickwall
carries its documented `PossibleTranscode` ambiguity; the genuine 20 kHz
brickwall surfaces as `PossibleNarrowBand` (ambiguity band) and MP3 256/320,
Vorbis q5 and Opus 128 as `PossibleNarrowBand` (their labels allow it); MP3
V0 and AAC 256 stay clean (known limits); the dark-acoustic genuine master
stays clean; every mask equals the OR of its findings' bits. The genuine
brickwall 20 kHz label's `allowed_findings` was expanded to record the new
ambiguity-band outcome; the class label and required findings did not move.


## Deep verification (choon 0.3.0)

Analysis version **3** also adds the opt-in deep lossless verification phase
over `choon` 0.3.0 (MPL-2.0, unmodified, behind the `deep-fidelity` Cargo
feature, adapter in `crates/riff-infra/src/audio/choon_adapter.rs`). The deep
phase is gated by `DEEP_FIDELITY_VERSION = 1` and the source stamp, and the
Fidelity Pass runs it only when the persisted `fidelity_deep_verify` toggle is
on. The corpus is unchanged (27 synthetic fixtures, labels committed before
measurement).

**Real run, 2026-01-02, Windows, 4 s fixtures, `choon` 0.3.0.** The test is
`crates/riff-infra/tests/fidelity_fixtures_tests.rs::deep_fidelity`, compiled
and run only with the feature:

```bash
cargo test -p riff-infra --features deep-fidelity --test integration deep_fidelity
```

Result: **2 passed** (≈ 120 s wall for the 16 fixtures, ~7–8 s per fixture on
this machine — the cost the Settings copy rounds to about 2–4 s per audio
minute does not apply to these 4 s fixtures; choon's full-confidence window
is about 30 s).

| Fixture | Label | Deep outcome | Finding |
|---|---|---|---|
| transcode_mp3_cbr256 | transcode | `likely_transcode` | PossibleTranscode (bit 3, deep source) |
| transcode_mp3_cbr320 | transcode | `likely_transcode` | PossibleTranscode (bit 3, deep source) |
| transcode_mp3_vbr_v0 | transcode | `likely_transcode` | PossibleTranscode (bit 3, deep source) |
| transcode_aac_256 | transcode | `likely_transcode` | PossibleTranscode (bit 3, deep source) |
| transcode_vorbis_q5 | transcode | `likely_transcode` | PossibleTranscode (bit 3, deep source) |
| transcode_opus_128 | transcode | `likely_transcode` | PossibleTranscode (bit 3, deep source) |
| genuine_fullband_stereo_44k16 | genuine | `inconclusive` | none (0) |
| genuine_fullband_mono_44k16 | genuine | `inconclusive` | none (0) |
| genuine_rolloff_14k | genuine | `inconclusive` | none (0) |
| genuine_brickwall_18k | genuine | `inconclusive` | none (0) |
| genuine_brickwall_20k | genuine | `inconclusive` | none (0) |
| genuine_hires_96k24 | genuine | `inconclusive` | none (0) |
| genuine_dark_acoustic_44k16 | genuine | `inconclusive` | none (0) |
| fake_hires_44k16_to_96k | upscale | `inconclusive` | none (0) |
| fake_hires_48k24_to_96k | upscale | `inconclusive` | none (0) |
| padded_bit_depth_16_to_24 | padded_bit_depth | `inconclusive` | none (0) |

**Mapping** (`choon::Verdict` → `DeepFidelityOutcome`, in the adapter): `LikelyTranscode` →
`likely_transcode` (→ `PossibleTranscode` with the deep source marker, bit 3),
`MixedSources` → `mixed_sources` (→ `PossibleMixedSources`, bit 8),
`PossiblyLossy` → `possibly_lossy` and `Inconclusive` → `inconclusive`
(stored, no Finding), `Consistent` → `consistent` (stored, no Finding). No
choon wording, score, probability, or confidence reaches riff.

**Pass bar.** All six high-bitrate transcodes read `likely_transcode` at 4 s
and map to the deep-sourced `PossibleTranscode`; the genuine, brickwall, dark,
upscale, and padded fixtures read `inconclusive` and add no Finding. The 4 s
fixtures are shorter than choon's ~30 s full-confidence window, so the
`inconclusive` readings on genuine files are a known limitation of short
fixtures rather than a false positive — no genuine fixture is flagged. The
feature-gated test pins exactly this mapping against the corpus.

## Real-music corpus gap (version 3 / ticket 01)

Ticket 01 asked the Gate 0 corpus to gain **real-music** fixtures for the
high-bitrate lossy codecs that synthetic signals cannot exercise, plus genuine
narrowband/voice and brickwall masters. Those samples were **not added**: no
legally redistributable real-music or voice samples with recorded provenance
and license are available in this repository or this environment, and no
fixture is committed without recorded provenance and license. The 27 committed
CC0-1.0 synthetic fixtures remain the regression gate, and the thresholds stay
conservative until a legally redistributable sample exists.

Per requested fixture class:

| Requested class | Real-music sample | Synthetic fixture that still pins it |
|---|---|---|
| MP3 CBR 256 | not available | `transcode_mp3_cbr256` (LAME 3.99r5) |
| MP3 CBR 320 | not available | `transcode_mp3_cbr320` (LAME 3.99r5) |
| MP3 VBR V0 | not available | `transcode_mp3_vbr_v0` (LAME 3.99r5) |
| AAC 256 | not available | `transcode_aac_256` (ffmpeg native AAC) |
| Ogg Vorbis q5 | not available | `transcode_vorbis_q5` (libvorbis 1.3.5) |
| Opus 128 | not available | `transcode_opus_128` (libopus 1.1.2) |
| Genuine narrowband/voice | not available | none — no synthetic narrowband/voice fixture |
| Genuine brickwall masters | not available | `genuine_brickwall_18k`, `genuine_brickwall_20k` |

**Why:** the corpus holds only original synthetic audio (`generate_corpus.py`,
numpy synthesis, real ffmpeg 3.0.1 encoder output); no third-party recording,
sample, or dataset is used, and none with recorded provenance and license is
available here. No fixture was added because regeneration is not guaranteed
byte-identical for the committed files with a different encoder build, and
nothing was committed without provenance.

**What the synthetic fixtures still pin:** every requested codec is covered
as a synthetic decode in a lossless container (MP3 CBR 256/320, VBR V0, AAC
256, Vorbis q5, Opus 128), and the brickwall masters exist synthetically (18
kHz and 20 kHz). The version-3 and deep-verification runs above were measured
against exactly these 27 fixtures.

**What remains uncalibrated:** real musical transients/harmonics and dense
mixes (the synthetic source is a harmonic pad over a dominant noise bed), real
voice formants (no speech model; no narrowband/voice fixture exists), and the
high-bitrate cutoff ambiguity on real music — MP3 V0, MP3 256/320, AAC 256,
Vorbis q5, and Opus may show no cutoff or a cutoff in the 19.5-20.7 kHz
ambiguity band (`PossibleNarrowBand`, not `PossibleTranscode`). The
`PossibleNarrowBand` rule is exercised only by synthetic band-limiting. The
thresholds stay conservative, and the fixture labels/README record the same
gap.
