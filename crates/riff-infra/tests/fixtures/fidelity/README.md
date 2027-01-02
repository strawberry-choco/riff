# Fidelity Gate 0 fixture corpus

A small, self-generated, license-clean audio corpus used to pin the Fidelity
analyzer's measurements and the finding-rule thresholds before any detector
runs. The corpus holds original synthetic audio created for this repository;
no third-party recordings, samples, or datasets are used.

- **License:** CC0-1.0. The audio and the generator script are original works
  authored for riff and dedicated to the public domain. They carry no
  third-party content and no attribution requirement.
- **Source:** `generate_corpus.py` synthesizes every performance with numpy
  (deterministic PRNG seeds) and encodes the files with real ffmpeg encoder
  output. Synthetic WAVs are never committed as encoded fixtures; the
  encoded files come from the encoder named in each manifest entry.
- **Encoder versions:** developed against **ffmpeg 3.0.1** (`libavutil
  55.17.103`, `libavcodec 57.24.102`, `libavformat 57.25.100`,
  `libswresample 2.0.101`), with **libmp3lame `LAME 3.99r5`**, **libvorbis
  `Xiph.Org libVorbis 1.3.5`** (`I 20150105`), **libopus `1.1.2`**, and the
  ffmpeg-native `aac`, `alac`, and `flac` encoders from `libavcodec
  57.24.102`. The two upscale fixtures are band-limited FFT-resampled to
  96 kHz in `generate_corpus.py` and then encoded with ffmpeg's FLAC encoder.
- **Identity:** `manifest.json` records each file's path, class, label,
  format, encoding, sample rate, channels, bit depth, duration, size, and
  SHA-256. `labels.json` records the pre-measurement label and expected
  outcome semantics for every fixture, including documented known limits.
- **Size:** about 16.2 MB total (27 files).

## Policy

- **Real encoder output.** Every encoded fixture is produced by a real
  encoder (ffmpeg 3.0.1) from a synthesized source; no encoded fixture is a
  hand-written or synthetic WAV. Lossless-container transcodes are decoded
  lossy output wrapped in FLAC or WAV by real ffmpeg.
- **Labels before measurement.** Labels are authored from each fixture's
  class before the analyzer runs and committed as data. `labels.json` records
  `required_findings` the class evidence must support and `allowed_findings`
  for documented ambiguities and known limits. Do not move a label to fit a
  measurement; a genuine false positive makes the rule or wording stricter.
  When the three-level rule legitimately adds a possible outcome (for example
  the 19.5-20.7 kHz ambiguity band on the 20 kHz brickwall), the label's
  `allowed_findings` is expanded and recorded in the calibration record; the
  required findings and the class label never move.
- **Known limits (three-level rules, analysis version 3).** The spectrum
  rules have three outcomes: `PossibleTranscode` for a stable steep cutoff
  cliff below 19.5 kHz, `PossibleNarrowBand` for a cutoff inside the
  19.5-20.7 kHz ambiguity band or a narrowed spectrum without a stable steep
  wall, and abstention (no Finding) below the 8 kHz narrow-band floor. A
  genuine 20 kHz brickwall and an MP3 320 kbps encode sit in the ambiguity
  band and must not trigger a transcode finding; they surface as
  `PossibleNarrowBand`. MP3 V0, high-bitrate MP3 (256/320), AAC 256, Vorbis q5,
  and Opus may show no cutoff or a cutoff in the ambiguity band. A deliberate
  genuine 18 kHz brickwall can resemble a transcode; that documented ambiguity
  is noted on its label. A genuine dark master can look filtered or
  upsampled; its gentle roll-off has no dead zone and is not a narrow-band
  Finding, and copy names the alternative cause.
- **Integrity pinned.** `crates/riff-infra/tests/fidelity_fixtures_tests.rs`
  pins the committed bytes against `manifest.json` (size and SHA-256), checks
  `labels.json` covers every fixture exactly once, and analyzes every
  decodable fixture through the real `SymphoniaFidelityAnalyzer`. It proves
  the corrupt file fails, the truncated FLAC decodes fewer frames than
  STREAMINFO declares, the corrupted-MD5 FLAC reports `Mismatch`, the silent
  and short fixtures stay finite and unset where undefined, and the ALAC
  fixture analyzes without panicking.

## Files

| id | path | class | label | format | duration | size (bytes) | SHA-256 |
|---|---|---|---|---|---|---|---|
| `genuine_fullband_stereo_44k16` | `audio/genuine_fullband_stereo_44k16.flac` | genuine_lossless | genuine | flac | 4.0 s | 638670 | `bfb3f66170caa73b288cc11f31423a51193acd261acdae6214f521e0d869804d` |
| `genuine_fullband_mono_44k16` | `audio/genuine_fullband_mono_44k16.flac` | genuine_lossless | genuine | flac | 3.0 s | 245929 | `bf1518d235a2abdf4827038439f5f249e32a6e4f3cfbf3f2c5a55940d415f064` |
| `genuine_rolloff_14k` | `audio/genuine_rolloff_14k.flac` | genuine_lossless | genuine | flac | 4.0 s | 611473 | `7f23736d6eb1ae86457b5ff030ec16687f4422d87df6aeb9ebd48b01f9c2c906` |
| `genuine_brickwall_18k` | `audio/genuine_brickwall_18k.flac` | genuine_lossless | genuine | flac | 4.0 s | 608231 | `6a8279d34a676f50bacf460ea8cd37557f8498e722e322ead00b0fbcad9ffba1` |
| `genuine_brickwall_20k` | `audio/genuine_brickwall_20k.flac` | genuine_lossless | genuine | flac | 4.0 s | 632969 | `905d0379fc4773a6ab0e10db8de8da95d7db5eafe39ce5d74ca83cbd62964891` |
| `genuine_hires_96k24` | `audio/genuine_hires_96k24.flac` | genuine_lossless | genuine | flac | 4.0 s | 2138218 | `0a19deb4dac9716c365cd28e898ff865a8b6961bb5b7967c1844066642070011` |
| `genuine_dark_acoustic_44k16` | `audio/genuine_dark_acoustic_44k16.flac` | genuine_lossless | genuine | flac | 4.0 s | 455518 | `3eb14694ea18a0aa7508f33fba51f9bcb16d171c0ab5ef04faef71c865ab082f` |
| `transcode_mp3_cbr128` | `audio/transcode_mp3_cbr128.flac` | transcode_lossless_container | transcode | flac | 4.0 s | 579926 | `ce097edd5436152d3b169b412bc648c5267c8fb13a686f693d865caf113b3371` |
| `transcode_mp3_cbr192` | `audio/transcode_mp3_cbr192.flac` | transcode_lossless_container | transcode | flac | 4.0 s | 619266 | `7b7083a321b8ac38a07f484be02f0a43cf70ce3163d9246cf35487dd7bad847a` |
| `transcode_mp3_cbr256` | `audio/transcode_mp3_cbr256.flac` | transcode_lossless_container | transcode | flac | 4.0 s | 628932 | `e21b52ea3c2016568beb60ea8d27e11c8e013f0de1ed491e299b1cfa6fb76287` |
| `transcode_mp3_cbr320` | `audio/transcode_mp3_cbr320.wav` | transcode_lossless_container | transcode | wav | 4.0 s | 709864 | `239623baf1a7f9ceefb4b2aa60137a8391c1d080f434abbdf1b7c7db064cff05` |
| `transcode_mp3_vbr_v2` | `audio/transcode_mp3_vbr_v2.flac` | transcode_lossless_container | transcode | flac | 4.0 s | 621594 | `56a145c3c04e32b5a8bdef6cf937e30622741cebb0b46f4b90a60609fc17c3c5` |
| `transcode_mp3_vbr_v0` | `audio/transcode_mp3_vbr_v0.flac` | transcode_lossless_container | transcode | flac | 4.0 s | 643821 | `355188b6dd8e70544ed09b24d0ad7ed7678ba9b91e5f1687dbdc0984dbe09580` |
| `transcode_aac_128` | `audio/transcode_aac_128.flac` | transcode_lossless_container | transcode | flac | 4.0 s | 591605 | `63286ec08e93d26c53776b0a378f9a7f347c8f3a5135b5f3bc1429999c7b2cb3` |
| `transcode_aac_256` | `audio/transcode_aac_256.flac` | transcode_lossless_container | transcode | flac | 4.0 s | 640650 | `3d079585b37eff151037c0de49b9fa9850989d27c0b461a0777a2046a4f4ef04` |
| `transcode_vorbis_q5` | `audio/transcode_vorbis_q5.flac` | transcode_lossless_container | transcode | flac | 4.0 s | 630373 | `8b22c94b72625d6ad24ba9a2ebced8969d6ddf0c02a7851e4a9f0f4cc941893a` |
| `transcode_opus_128` | `audio/transcode_opus_128.wav` | transcode_lossless_container | transcode | wav | 4.0 s | 769292 | `19329d913c53acd98a43d3c20738a1949778f24612fb4db500c3ec5d163eb8be` |
| `fake_hires_44k16_to_96k` | `audio/fake_hires_44k16_to_96k.flac` | fake_hires | upscale | flac | 4.0 s | 820671 | `81f16dac8fd789928c6889dcdd56cdeed78765c99891f6e813e7df293a023c2f` |
| `fake_hires_48k24_to_96k` | `audio/fake_hires_48k24_to_96k.flac` | fake_hires | upscale | flac | 4.0 s | 1611132 | `eaaf2a1436ddbde445af71ac41d2f89db2ddcada8fca4ce909f8c25359471ec0` |
| `padded_bit_depth_16_to_24` | `audio/padded_bit_depth_16_to_24.flac` | padded_bit_depth | padded_bit_depth | flac | 4.0 s | 660792 | `495c0e762e0fe94a05c23dc96a3fe7bb43a32153617477114c67cf14f27027c6` |
| `clipped` | `audio/clipped.flac` | clipped | clipped | flac | 3.0 s | 536439 | `1c1364cae4dfeb8f3509135dd6db451d7a34055696a44b754606d2cb4f13bb91` |
| `silent` | `audio/silent.flac` | silent | silent | flac | 2.0 s | 8538 | `e8f7c38bb01a86c5326ce06e2e5d57c722361b2fc53ae108536a8f75eadaf2ea` |
| `short` | `audio/short.flac` | short | short | flac | 0.4 s | 72866 | `c8cb0a7f3f88013bed8812e3b30451ecdc5f54579673ce6c4faab0107c4be3f6` |
| `truncated` | `audio/truncated.flac` | truncated | truncated | flac | 4.0 s | 408629 | `1b4e5f63c2770f9dab0d5bac58c55ccdd0ffcaca0d3bdecc19df5c9ae49e8dd8` |
| `corrupt_md5` | `audio/corrupt_md5.flac` | corrupt_md5 | corrupt | flac | 3.0 s | 480002 | `9d43420f884cc71193a3e2cc7485a80cb8335c73ec7413b6c462480e66c217b3` |
| `corrupt` | `audio/corrupt.flac` | corrupt_file | corrupt | flac | — | 518 | `3fd95f1b5235457c1cbd0298d6a9dcaea389985b3ac0996d094ac750609c7dac` |
| `alac` | `audio/alac.m4a` | alac | alac | m4a | 4.0 s | 639278 | `7c4fff4557c3822b2d6560a21d3a73929cafde16337a6e2a6462e2c236b1b191` |

## How the fixtures differ

- **Genuine lossless:** full-band 44.1 kHz 16-bit stereo and mono mixes; a
  gentle 24 dB/octave roll-off from 14 kHz; deliberate hard brickwalls at
  18 kHz and 20 kHz; a genuine 96 kHz 24-bit render with content above
  24 kHz; and a dark acoustic/tape-like 44.1 kHz 16-bit master.
- **Transcodes in lossless containers:** MP3 CBR 128/192/256/320, MP3 VBR
  V2/V0, AAC 128/256, Vorbis q5, and Opus 128, each encoded with a real
  encoder and then decoded into FLAC (or WAV for MP3 320 and Opus 128). Four
  encoder families are represented: LAME (libmp3lame), ffmpeg native AAC,
  libvorbis, and libopus.
- **Fake hi-res and bit depth:** 44.1 kHz 16-bit resampled to 96 kHz
  (16-bit), 48 kHz 24-bit resampled to 96 kHz, and 16-bit samples
  zero-padded to 24 bits at 44.1 kHz.
- **Signal and failure cases:** a hard-clipped lossless file; a silent
  file; a 0.4 s short clip; a truncated FLAC whose STREAMINFO declares 4.0 s
  while a contiguous run of complete middle frames is missing and the MD5
  matches the remaining decoded audio; a FLAC with a corrupted STREAMINFO MD5
  (valid frames, MD5 mismatch); and deterministic corrupt bytes that fail to
  decode.
- **ALAC container and codec proof:** an ALAC `.m4a` fixture. The fixture
  test analyzes it without panicking; the observed outcome (decodes and
  reports `AudioCodec::Alac`, or fails) is recorded in the Gate 0 notes.

## Real-music corpus gap

Ticket 01 asked the Gate 0 corpus to gain **real-music** fixtures covering the
high-bitrate lossy codecs that synthetic signals cannot exercise — MP3 CBR
256, MP3 CBR 320, MP3 VBR V0, AAC 256, Ogg Vorbis q5, Opus 128 — plus genuine
narrowband/voice and brickwall masters. Those real-music samples were **not
added**: no legally redistributable samples with recorded provenance and
license exist in this repository or in this environment, and no fixture is
committed without recorded provenance and license. The 27 committed CC0-1.0
synthetic fixtures remain the regression gate, and the gap is recorded here
and in `docs/engineering/fidelity-gate0.md`.

**Already covered synthetically** (real encoder output over a deterministic
numpy source; labels committed before measurement):

| Requested class | Synthetic fixture(s) | Encoder |
|---|---|---|
| MP3 CBR 256 | `transcode_mp3_cbr256` | LAME 3.99r5 |
| MP3 CBR 320 | `transcode_mp3_cbr320` | LAME 3.99r5 |
| MP3 VBR V0 | `transcode_mp3_vbr_v0` | LAME 3.99r5 |
| AAC 256 | `transcode_aac_256` | ffmpeg native AAC |
| Ogg Vorbis q5 | `transcode_vorbis_q5` | libvorbis 1.3.5 |
| Opus 128 | `transcode_opus_128` | libopus 1.1.2 |
| Genuine brickwall masters | `genuine_brickwall_18k`, `genuine_brickwall_20k` | FLAC (lossless) |
| Genuine narrowband/voice | **none** | — |

**Remaining uncalibrated real-world behavior** — what only real music or
voice would exercise, and what the synthetic corpus therefore does not pin:

- **Real musical transients and harmonics.** The synthetic source is a
  deterministic harmonic pad over a dominant broadband noise bed; it has no
  musical transients, no dense mixes, and no real stereo image. High-bitrate
  encoder behavior on dense music (where the cutoff may not appear at all and
  the frame-grid scan is the only evidence) is not validated against a real
  recording.
- **Real voice formants.** No fixture is narrowband or voice; the generator
  has no speech model. The narrowed-spectrum rule (`PossibleNarrowBand`) is
  exercised only by synthetic band-limiting, never by a real recording's
  formants, pitch contour, or inter-word silence.
- **High-bitrate cutoff ambiguity.** MP3 V0, high-bitrate MP3 (256/320),
  AAC 256, Vorbis q5, and Opus may show no cutoff or a cutoff in the
  19.5-20.7 kHz ambiguity band (version 3's `PossibleNarrowBand`, not
  `PossibleTranscode`). A synthetic noise bed makes that ambiguity easy to
  hit but does not prove the rule against real encoder behavior on music.
  The thresholds therefore stay conservative until a legally redistributable
  sample exists.

## Labels

`labels.json` holds every fixture once. A label is one of `genuine`,
`lossy_codec`, `transcode`, `upscale`, `padded_bit_depth`, `clipped`,
`truncated`, `corrupt`, `silent`, `short`, or `alac`. Each entry carries:

- `class` — the fixture shape (for example `genuine_lossless`,
  `transcode_lossless_container`, `fake_hires`, `corrupt_md5`),
- `known_limits` — documented ambiguities that may suppress or allow a
  finding,
- `expected` — `analysis` (`ready`, `silent`, `error`, or `probe_alac`),
  `codec`, `lossless`, `integrity`, whether expected frames exceed decoded
  frames, whether analysis errors, and the `required_findings` and
  `allowed_findings` lists.

## Regenerating

```bash
python crates/riff-infra/tests/fixtures/fidelity/generate_corpus.py
# optional: --ffmpeg <path> --out <dir>
```

Requires Python 3.13 with numpy and an ffmpeg binary with `flac`,
`libmp3lame`, `aac`, `libvorbis`, `libopus`, `alac`, and `pcm_s16le`
encoders. The script defaults to the development machine's ffmpeg path and
falls back to `ffmpeg` on `PATH` (or `FFMPEG`). Regeneration is deterministic
with the same numpy and ffmpeg build; a different encoder build can change
encoded bytes, so if a future regeneration changes SHA-256 values, update
`manifest.json`, this README, and re-verify the integrity test. Do not
change labels to fit measurements.

## Addressing the corpus from tests

Fixtures live beside the `riff-infra` adapter tests at:

`crates/riff-infra/tests/fixtures/fidelity/`

From the crate's integration test (`CARGO_MANIFEST_DIR` is
`crates/riff-infra`):

```rust
Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fidelity")
```

Prefer resolving via `manifest.json` ids and `path` entries rather than
hard-coding file names in tests.
