#!/usr/bin/env python3
"""Deterministic generator for the Gate 0 duplicate-detection fixture corpus.

Every fixture is synthesized here from scratch with numpy and encoded with
ffmpeg. No third-party audio is downloaded or used. Re-running the script with
the same ffmpeg build reproduces the corpus bytes, the manifest, and the
pre-measurement labels.

Usage:
    python generate_corpus.py [--ffmpeg PATH] [--out DIR]

Requirements:
    Python 3.13 with numpy, and ffmpeg with flac, libmp3lame and aac encoders
    (developed against ffmpeg 3.0.1).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import wave
from pathlib import Path

import numpy as np

SR = 44100
DEFAULT_FFMPEG = r"C:\Users\stink\AppData\Roaming\bilibili\ffmpeg\ffmpeg.exe"

MAIN_DURATION = 15.0
MASTER_DURATION = 15.0
LIVE_DURATION = 15.0
UNRELATED_DURATION = 10.0
SHORT_DURATION = 0.8


def midi_hz(note: float) -> float:
    return 440.0 * 2.0 ** ((note - 69.0) / 12.0)


def adsr(length: int, attack: float = 0.01, release: float = 0.08) -> np.ndarray:
    env = np.ones(length, dtype=np.float64)
    a = min(int(attack * SR), max(1, length // 2))
    r = min(int(release * SR), max(1, length // 2))
    env[:a] *= np.linspace(0.0, 1.0, a, endpoint=False)
    env[-r:] *= np.linspace(1.0, 0.0, r)
    return env


def tone(freq: float, duration: float, harmonics: tuple[float, ...], seed: int = 0) -> np.ndarray:
    n = max(1, int(duration * SR))
    t = np.arange(n, dtype=np.float64) / SR
    sig = np.zeros(n, dtype=np.float64)
    for k, amp in enumerate(harmonics, start=1):
        phase = 0.37 * k * (seed + 1)
        sig += amp * np.sin(2.0 * np.pi * freq * k * t + phase)
    return sig * adsr(n, 0.008, min(0.12, duration * 0.35))


def noise_burst(rng: np.random.Generator, duration: float, decay: float) -> np.ndarray:
    n = max(1, int(duration * SR))
    t = np.arange(n, dtype=np.float64) / SR
    raw = rng.standard_normal(n)
    # Difference filter: tilt toward high frequencies, snare/hat-like.
    shaped = np.diff(raw, prepend=raw[0])
    return shaped * np.exp(-t / decay)


def kick(duration: float = 0.28) -> np.ndarray:
    n = int(duration * SR)
    t = np.arange(n, dtype=np.float64) / SR
    freq = 115.0 * np.exp(-t * 28.0) + 42.0
    phase = 2.0 * np.pi * np.cumsum(freq) / SR
    return np.sin(phase) * np.exp(-t * 13.0)


def add(buf: np.ndarray, start_s: float, sig: np.ndarray, gain: float, pan: float) -> None:
    """Mix a mono signal into a stereo buffer with constant-power panning."""
    start = int(start_s * SR)
    if start >= buf.shape[0]:
        return
    end = min(buf.shape[0], start + sig.shape[0])
    piece = sig[: end - start] * gain
    angle = (pan + 1.0) * np.pi / 4.0
    buf[start:end, 0] += piece * np.cos(angle)
    buf[start:end, 1] += piece * np.sin(angle)


def compose(
    seed: int,
    bpm: float,
    duration: float,
    root: int,
    progression: tuple[int, ...],
    *,
    timbre: tuple[float, ...],
    melody_timbre: tuple[float, ...],
    percussion: bool = True,
    crowd: bool = False,
    lead_in: float = 0.0,
) -> np.ndarray:
    rng = np.random.default_rng(seed)
    n = int(duration * SR)
    buf = np.zeros((n, 2), dtype=np.float64)
    beat = 60.0 / bpm

    # Chord pad: each chord lasts two beats, cycling the progression.
    chord_len = 2.0 * beat
    t = lead_in
    chord_index = 0
    while t < duration - 0.1:
        chord_root = root + progression[chord_index % len(progression)]
        for offset, pan in ((0, -0.45), (4, 0.35), (7, 0.05)):
            sig = tone(
                midi_hz(chord_root + offset),
                min(chord_len, duration - t),
                timbre,
                seed=seed + chord_index,
            )
            add(buf, t, sig, 0.16, pan)
        chord_index += 1
        t += chord_len

    # Bass: root on beat one and the fifth on beat three of every bar.
    bar = 4.0 * beat
    t = lead_in
    bar_index = 0
    while t < duration - 0.1:
        chord_root = root + progression[(bar_index * 2) % len(progression)]
        for offset, at, length in ((0, 0.0, 0.9 * beat), (7, 2.0 * beat, 0.7 * beat)):
            remaining = duration - t - at
            if remaining <= 0.02:
                continue
            sig = tone(
                midi_hz(chord_root - 24 + offset),
                min(length, remaining),
                (1.0, 0.45, 0.2),
                seed=bar_index,
            )
            add(buf, t + at, sig, 0.30, 0.0)
        bar_index += 1
        t += bar

    # Melody: deterministic stepwise line from the pentatonic scale.
    scale = (0, 2, 4, 7, 9, 12, 14, 16)
    step = beat / 2.0
    t = lead_in + beat
    note_index = 0
    while t < duration - 0.1:
        degree = scale[int(rng.integers(0, len(scale)))]
        chord_root = root + progression[(note_index // 4) % len(progression)]
        sig = tone(
            midi_hz(chord_root + 12 + degree),
            min(step * 0.95, duration - t),
            melody_timbre,
            seed=seed + note_index,
        )
        add(buf, t, sig, 0.22, 0.25 if note_index % 2 else -0.25)
        note_index += 1
        t += step

    if percussion:
        t = lead_in
        beat_index = 0
        while t < duration - 0.1:
            if beat_index % 4 in (0, 2):
                add(buf, t, kick(), 0.42, 0.0)
            if beat_index % 4 in (1, 3):
                add(buf, t, noise_burst(rng, 0.16, 0.045), 0.20, 0.15)
            if beat_index % 2 == 0:
                add(buf, t, noise_burst(rng, 0.05, 0.012), 0.07, -0.3)
            beat_index += 1
            t += beat

    if crowd:
        # Audience bed plus periodic applause bursts, panned wide.
        crowd_noise = rng.standard_normal(n)
        # Cheap low-pass for a distant rumble.
        kernel = np.ones(24) / 24.0
        crowd_noise = np.convolve(crowd_noise, kernel, mode="same")
        swell = 0.5 + 0.5 * np.sin(2.0 * np.pi * np.arange(n) / (SR * 7.5))
        buf[:, 0] += crowd_noise * 0.09 * (0.4 + 0.6 * swell)
        buf[:, 1] += np.roll(crowd_noise, 311) * 0.09 * (0.4 + 0.6 * swell)
        for _ in range(8):
            at = float(rng.uniform(lead_in, max(lead_in + 0.1, duration - 1.0)))
            burst = noise_burst(rng, 0.9, 0.35)
            add(buf, at, burst, 0.10, float(rng.uniform(-0.8, 0.8)))

    peak = np.max(np.abs(buf))
    if peak > 0.0:
        buf *= 0.85 / peak
    return buf


def remaster(dry: np.ndarray) -> np.ndarray:
    """A different master of the same performance: EQ, saturation, width."""
    out = dry.copy()
    # Frequency-domain EQ: low shelf +2.5 dB, high shelf -2.5 dB.
    spectrum = np.fft.rfft(out, axis=0)
    freqs = np.fft.rfftfreq(out.shape[0], d=1.0 / SR)
    gain = np.ones_like(freqs)
    gain += 0.33 * (freqs < 220.0)  # ~+2.5 dB low shelf
    gain -= 0.25 * (freqs > 5000.0)  # ~-2.5 dB high shelf
    out = np.fft.irfft(spectrum * gain[:, None], n=out.shape[0], axis=0)

    # Soft saturation and a touch of width.
    out = np.tanh(out * 1.6) / 1.6
    mid = 0.5 * (out[:, 0] + out[:, 1])
    side = 0.5 * (out[:, 0] - out[:, 1]) * 1.2
    out[:, 0] = mid + side
    out[:, 1] = mid - side

    peak = np.max(np.abs(out))
    if peak > 0.0:
        out *= 0.9 / peak
    return out


def write_wav(path: Path, stereo: np.ndarray) -> None:
    pcm = np.clip(stereo, -1.0, 1.0)
    pcm = np.round(pcm * 32767.0).astype("<i2")
    with wave.open(str(path), "wb") as wav:
        wav.setnchannels(2)
        wav.setsampwidth(2)
        wav.setframerate(SR)
        wav.writeframes(pcm.tobytes())


def encode(ffmpeg: str, src: Path, dst: Path, codec_args: list[str]) -> None:
    cmd = [
        ffmpeg,
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-fflags",
        "+bitexact",
        "-i",
        str(src),
        "-map_metadata",
        "-1",
        "-flags:a",
        "+bitexact",
        *codec_args,
        str(dst),
    ]
    subprocess.run(cmd, check=True)


def duration_of(stereo: np.ndarray) -> float:
    return stereo.shape[0] / SR


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--ffmpeg",
        default=os.environ.get("FFMPEG", DEFAULT_FFMPEG),
        help="path to an ffmpeg binary with flac, libmp3lame and aac encoders",
    )
    parser.add_argument(
        "--out",
        default=str(Path(__file__).resolve().parent),
        help="corpus output directory (default: directory of this script)",
    )
    args = parser.parse_args()

    ffmpeg = args.ffmpeg
    if not Path(ffmpeg).exists():
        found = shutil.which("ffmpeg")
        if found is None:
            print(f"ffmpeg not found at {ffmpeg!r} and not on PATH", file=sys.stderr)
            return 1
        ffmpeg = found

    out_dir = Path(args.out).resolve()
    audio_dir = out_dir / "audio"
    audio_dir.mkdir(parents=True, exist_ok=True)

    # --- Synthesize the source performances -------------------------------
    main_dry = compose(
        seed=101,
        bpm=112.0,
        duration=MAIN_DURATION,
        root=57,  # A3
        progression=(0, 5, 3, 7),
        timbre=(1.0, 0.35, 0.18, 0.08),
        melody_timbre=(1.0, 0.5, 0.25, 0.12, 0.06),
    )
    main_master = remaster(main_dry)
    live_dry = compose(
        seed=202,
        bpm=99.0,
        duration=LIVE_DURATION,
        root=57,
        progression=(0, 5, 3, 7),
        timbre=(1.0, 0.25, 0.12, 0.05),
        melody_timbre=(1.0, 0.7, 0.4, 0.2),
        percussion=True,
        crowd=True,
        lead_in=0.9,
    )
    unrelated_a = compose(
        seed=303,
        bpm=84.0,
        duration=UNRELATED_DURATION,
        root=50,  # D3
        progression=(0, 3, 7, 5),
        timbre=(1.0, 0.5, 0.3, 0.15),
        melody_timbre=(1.0, 0.3, 0.2, 0.05),
    )
    unrelated_b = compose(
        seed=404,
        bpm=146.0,
        duration=UNRELATED_DURATION,
        root=64,  # E4
        progression=(0, 7, 5, 3),
        timbre=(1.0, 0.15, 0.35, 0.05),
        melody_timbre=(1.0, 0.85, 0.1, 0.45),
        percussion=True,
    )
    short_dry = compose(
        seed=505,
        bpm=120.0,
        duration=SHORT_DURATION,
        root=60,
        progression=(0,),
        timbre=(1.0, 0.4, 0.2),
        melody_timbre=(1.0, 0.5, 0.25),
        percussion=False,
    )

    # --- Encode the fixture files -----------------------------------------
    sources = {
        "main": (main_dry, MAIN_DURATION),
        "master": (main_master, MASTER_DURATION),
        "live": (live_dry, LIVE_DURATION),
        "unrelated_a": (unrelated_a, UNRELATED_DURATION),
        "unrelated_b": (unrelated_b, UNRELATED_DURATION),
        "short": (short_dry, SHORT_DURATION),
    }

    with tempfile.TemporaryDirectory(prefix="riff-gate0-") as tmp:
        tmp_dir = Path(tmp)
        wavs: dict[str, Path] = {}
        for name, (audio, _) in sources.items():
            wav_path = tmp_dir / f"{name}.wav"
            write_wav(wav_path, audio)
            wavs[name] = wav_path

        flac_args = ["-c:a", "flac", "-compression_level", "8"]
        encode(ffmpeg, wavs["main"], audio_dir / "main.flac", flac_args)
        encode(
            ffmpeg,
            wavs["main"],
            audio_dir / "main_mp3_320.mp3",
            ["-c:a", "libmp3lame", "-b:a", "320k"],
        )
        encode(
            ffmpeg,
            wavs["main"],
            audio_dir / "main_mp3_128.mp3",
            ["-c:a", "libmp3lame", "-b:a", "128k"],
        )
        encode(
            ffmpeg,
            wavs["main"],
            audio_dir / "main_aac.m4a",
            ["-c:a", "aac", "-b:a", "192k", "-strict", "-2"],
        )
        encode(ffmpeg, wavs["master"], audio_dir / "main_master.flac", flac_args)
        encode(ffmpeg, wavs["live"], audio_dir / "live.flac", flac_args)
        encode(ffmpeg, wavs["unrelated_a"], audio_dir / "unrelated_a.flac", flac_args)
        encode(ffmpeg, wavs["unrelated_b"], audio_dir / "unrelated_b.flac", flac_args)
        encode(ffmpeg, wavs["short"], audio_dir / "too_short.flac", flac_args)

    # Corrupt file: bytes that are not a valid audio container at all.
    corrupt_path = audio_dir / "corrupt.mp3"
    corrupt_bytes = b"RIFF\x00\x00\x00\x00riff-corrupt-fixture\n" + bytes(
        (i * 37 + 11) % 256 for i in range(480)
    )
    corrupt_path.write_bytes(corrupt_bytes)

    # --- Manifest ----------------------------------------------------------
    specs = [
        {
            "id": "main_flac",
            "path": "audio/main.flac",
            "role": "encode",
            "recording": "main",
            "format": "flac",
            "encoding": "FLAC lossless, 16-bit stereo 44.1 kHz",
            "bitrate_kbps": None,
            "sample_rate_hz": SR,
            "channels": 2,
            "duration_seconds": MAIN_DURATION,
            "analysis_status": "ready",
            "description": "Reference recording, lossless FLAC encode.",
        },
        {
            "id": "main_mp3_320",
            "path": "audio/main_mp3_320.mp3",
            "role": "encode",
            "recording": "main",
            "format": "mp3",
            "encoding": "MP3 (libmp3lame) 320 kbps CBR, stereo 44.1 kHz",
            "bitrate_kbps": 320,
            "sample_rate_hz": SR,
            "channels": 2,
            "duration_seconds": MAIN_DURATION,
            "analysis_status": "ready",
            "description": "Reference recording, MP3 320 kbps encode.",
        },
        {
            "id": "main_mp3_128",
            "path": "audio/main_mp3_128.mp3",
            "role": "encode",
            "recording": "main",
            "format": "mp3",
            "encoding": "MP3 (libmp3lame) 128 kbps CBR, stereo 44.1 kHz",
            "bitrate_kbps": 128,
            "sample_rate_hz": SR,
            "channels": 2,
            "duration_seconds": MAIN_DURATION,
            "analysis_status": "ready",
            "description": "Reference recording, MP3 128 kbps encode.",
        },
        {
            "id": "main_aac",
            "path": "audio/main_aac.m4a",
            "role": "encode",
            "recording": "main",
            "format": "m4a",
            "encoding": "AAC (ffmpeg native encoder) 192 kbps in MP4/M4A, stereo 44.1 kHz",
            "bitrate_kbps": 192,
            "sample_rate_hz": SR,
            "channels": 2,
            "duration_seconds": MAIN_DURATION,
            "analysis_status": "ready",
            "description": "Reference recording, AAC encode in an M4A container.",
        },
        {
            "id": "main_master",
            "path": "audio/main_master.flac",
            "role": "different_master",
            "recording": "main",
            "format": "flac",
            "encoding": "FLAC lossless, 16-bit stereo 44.1 kHz",
            "bitrate_kbps": None,
            "sample_rate_hz": SR,
            "channels": 2,
            "duration_seconds": MASTER_DURATION,
            "analysis_status": "ready",
            "description": "Different master of the reference recording (EQ, saturation, stereo width).",
        },
        {
            "id": "live",
            "path": "audio/live.flac",
            "role": "live_version",
            "recording": "live",
            "format": "flac",
            "encoding": "FLAC lossless, 16-bit stereo 44.1 kHz",
            "bitrate_kbps": None,
            "sample_rate_hz": SR,
            "channels": 2,
            "duration_seconds": LIVE_DURATION,
            "analysis_status": "ready",
            "description": "Live version of the same song: different tempo, arrangement and audience noise.",
        },
        {
            "id": "unrelated_a",
            "path": "audio/unrelated_a.flac",
            "role": "unrelated",
            "recording": "unrelated_a",
            "format": "flac",
            "encoding": "FLAC lossless, 16-bit stereo 44.1 kHz",
            "bitrate_kbps": None,
            "sample_rate_hz": SR,
            "channels": 2,
            "duration_seconds": UNRELATED_DURATION,
            "analysis_status": "ready",
            "description": "Unrelated synthetic track A (different tempo, key and melody).",
        },
        {
            "id": "unrelated_b",
            "path": "audio/unrelated_b.flac",
            "role": "unrelated",
            "recording": "unrelated_b",
            "format": "flac",
            "encoding": "FLAC lossless, 16-bit stereo 44.1 kHz",
            "bitrate_kbps": None,
            "sample_rate_hz": SR,
            "channels": 2,
            "duration_seconds": UNRELATED_DURATION,
            "analysis_status": "ready",
            "description": "Unrelated synthetic track B (different tempo, key and melody).",
        },
        {
            "id": "too_short",
            "path": "audio/too_short.flac",
            "role": "too_short",
            "recording": "too_short",
            "format": "flac",
            "encoding": "FLAC lossless, 16-bit stereo 44.1 kHz",
            "bitrate_kbps": None,
            "sample_rate_hz": SR,
            "channels": 2,
            "duration_seconds": SHORT_DURATION,
            "analysis_status": "too_short",
            "description": "Decodable clip below the fingerprint minimum duration; analysis must report too_short.",
        },
        {
            "id": "corrupt",
            "path": "audio/corrupt.mp3",
            "role": "corrupt",
            "recording": "corrupt",
            "format": "mp3",
            "encoding": "not audio (deterministic garbage bytes)",
            "bitrate_kbps": None,
            "sample_rate_hz": None,
            "channels": None,
            "duration_seconds": None,
            "analysis_status": "unreadable",
            "description": "Unreadable file with an audio extension; decoding must fail.",
        },
    ]

    manifest_files = []
    for spec in specs:
        path = out_dir / spec["path"]
        data = path.read_bytes()
        manifest_files.append(
            {
                "id": spec["id"],
                "path": spec["path"],
                "role": spec["role"],
                "recording": spec["recording"],
                "format": spec["format"],
                "encoding": spec["encoding"],
                "bitrate_kbps": spec["bitrate_kbps"],
                "sample_rate_hz": spec["sample_rate_hz"],
                "channels": spec["channels"],
                "duration_seconds": spec["duration_seconds"],
                "size_bytes": len(data),
                "sha256": hashlib.sha256(data).hexdigest(),
                "analysis_status": spec["analysis_status"],
                "description": spec["description"],
            }
        )

    manifest = {
        "schema_version": 1,
        "corpus": "riff-duplicate-detection-gate0",
        "license": "CC0-1.0 (original synthetic audio, self-generated; see README.md)",
        "source": "generate_corpus.py (numpy synthesis + ffmpeg encoding)",
        "sample_rate_hz": SR,
        "channels": 2,
        "files": manifest_files,
    }
    (out_dir / "manifest.json").write_text(
        json.dumps(manifest, indent=2) + "\n", encoding="utf-8", newline="\n"
    )

    # --- Pre-measurement labels -------------------------------------------
    # Labels are authored from fixture roles before any matcher measurement:
    # the duplicate group is fixed by the product definition in the spec.
    duplicate_groups = [["main_flac", "main_mp3_320", "main_mp3_128", "main_aac", "main_master"]]
    group_members = {member for group in duplicate_groups for member in group}
    by_id = {spec["id"]: spec for spec in specs}

    def pair_reason(a: str, b: str) -> str:
        if a in group_members and b in group_members:
            return (
                "Both are encodings or masters of the same recorded performance; "
                "same recording per the product definition."
            )
        a_spec, b_spec = by_id[a], by_id[b]
        for left, right in ((a_spec, b_spec), (b_spec, a_spec)):
            if left["analysis_status"] != "ready":
                return (
                    f"`{left['id']}` has analysis status `{left['analysis_status']}`, "
                    "so it cannot be a duplicate and analysis fails or is skipped."
                )
        roles = {a_spec["role"], b_spec["role"]}
        if "live_version" in roles and "unrelated" in roles:
            return "One fixture is the live version and the other is an unrelated recording."
        if "live_version" in roles and ("encode" in roles or "different_master" in roles):
            return (
                "Live version has a different tempo, arrangement and audience noise; "
                "not the same recording as the studio version."
            )
        if "unrelated" in roles:
            return "At least one fixture is an unrelated recording with different music."
        return "Distinct recordings; not the same recorded performance."

    pairs = []
    ids = sorted(by_id)
    for i, a in enumerate(ids):
        for b in ids[i + 1 :]:
            pairs.append(
                {
                    "a": a,
                    "b": b,
                    "duplicate": a in group_members and b in group_members,
                    "reason": pair_reason(a, b),
                }
            )

    labels = {
        "schema_version": 1,
        "corpus": manifest["corpus"],
        "definition": (
            "Duplicate Group = two or more Tracks with different paths whose recorded "
            "audio is the same recording. Encodes and different masters of one "
            "performance are duplicates; a live version and unrelated tracks are not; "
            "too-short and unreadable fixtures cannot be duplicates."
        ),
        "pre_measurement": True,
        "analysis_status": {spec["id"]: spec["analysis_status"] for spec in specs},
        "duplicate_groups": duplicate_groups,
        "pairs": pairs,
    }
    (out_dir / "labels.json").write_text(
        json.dumps(labels, indent=2) + "\n", encoding="utf-8", newline="\n"
    )

    print(f"wrote {len(manifest_files)} fixtures, {len(pairs)} labeled pairs to {out_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
