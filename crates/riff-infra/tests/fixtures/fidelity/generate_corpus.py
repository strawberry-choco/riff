#!/usr/bin/env python3
"""Deterministic generator for the Gate 0 fidelity fixture corpus.

Every fixture is synthesized here from scratch with numpy and encoded with
ffmpeg. No third-party audio is downloaded or used. Re-running the script
with the same numpy and ffmpeg build reproduces the corpus bytes, the
manifest, the pre-measurement labels, and this corpus's README inventory.

Usage:
    python generate_corpus.py [--ffmpeg PATH] [--out DIR]

Requirements:
    Python 3.13 with numpy, and ffmpeg with flac, libmp3lame, aac,
    libvorbis, libopus, alac, and pcm_s16le encoders (developed against
    ffmpeg 3.0.1).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np

DEFAULT_FFMPEG = r"C:\Users\stink\AppData\Roaming\bilibili\ffmpeg\ffmpeg.exe"

ENCODER_VERSIONS = {
    "ffmpeg": "3.0.1",
    "libavutil": "55.17.103",
    "libavcodec": "57.24.102",
    "libavformat": "57.25.100",
    "libswresample": "2.0.101",
    "flac": "ffmpeg native FLAC encoder (libavcodec 57.24.102)",
    "libmp3lame": "LAME 3.99r5 (LAME3.99r5 tag, as printed in the ffmpeg binary)",
    "aac": "ffmpeg native AAC encoder (libavcodec 57.24.102)",
    "libvorbis": "Xiph.Org libVorbis 1.3.5 (Xiph.Org libVorbis I 20150105)",
    "libopus": "libopus 1.1.2",
    "alac": "ffmpeg native ALAC encoder (libavcodec 57.24.102)",
}

SR44 = 44100
SR48 = 48000
SR96 = 96000

BASE_DURATION = 4.0
MONO_DURATION = 3.0
SHORT_DURATION = 0.4
SILENT_DURATION = 2.0
CLIPPED_DURATION = 3.0
CORRUPT_MD5_DURATION = 3.0
TRUNCATED_DECLARED_DURATION = 4.0


def midi_hz(note: float) -> float:
    return 440.0 * 2.0 ** ((note - 69.0) / 12.0)


def synth_music(
    sr: int,
    duration: float,
    channels: int,
    seed: int,
    *,
    noise_rms: float = 0.35,
    tone_scale: float = 0.10,
    target_peak: float = 0.65,
    harmonic_limit: int = 14,
) -> np.ndarray:
    """A deterministic bright stereo or mono mix with broadband content.

    The noise bed dominates so the averaged spectrum stays flat within the
    analyzer's edge thresholds; the tonal pad is a quiet music-like color.
    """
    frames = int(round(duration * sr))
    t = np.arange(frames, dtype=np.float64) / sr
    rng = np.random.default_rng(seed)
    buf = np.zeros((frames, channels), dtype=np.float64)

    root = 57  # A3, 220 Hz
    progression = (0, 5, 3, 7)
    segment = duration / len(progression)
    for chord_index, semitone in enumerate(progression):
        start = int(round(chord_index * segment * sr))
        end = (
            frames
            if chord_index == len(progression) - 1
            else int(round((chord_index + 1) * segment * sr))
        )
        if end <= start:
            continue
        tt = t[start:end] - t[start]
        length = float(tt[-1]) if len(tt) > 1 else segment
        env = np.ones_like(tt)
        attack = min(0.04, length / 4.0)
        release = min(0.15, length / 4.0)
        a = max(1, min(len(env), int(attack * sr)))
        r = max(1, min(len(env), int(release * sr)))
        env[:a] *= np.linspace(0.0, 1.0, a, endpoint=False)
        env[-r:] *= np.linspace(1.0, 0.0, r)

        chord_root = root + semitone
        for offset, level, pan in (
            (0, 0.90, -0.50),
            (4, 0.65, 0.40),
            (7, 0.75, 0.00),
            (12, 0.40, 0.25),
        ):
            f0 = midi_hz(chord_root + offset)
            for k in range(1, harmonic_limit + 1):
                freq = f0 * k
                if freq >= 0.48 * sr:
                    break
                phase = 0.31 * k * (chord_index + 1) + 0.17 * offset
                amp = tone_scale * level / (k**1.25)
                sig = amp * np.sin(2.0 * np.pi * freq * tt + phase) * env
                if channels == 1:
                    buf[start:end, 0] += sig
                else:
                    angle = (pan + 1.0) * np.pi / 4.0
                    buf[start:end, 0] += sig * np.cos(angle)
                    buf[start:end, 1] += sig * np.sin(angle)

    if noise_rms > 0.0:
        for channel in range(channels):
            buf[:, channel] += rng.standard_normal(frames) * noise_rms

    peak = float(np.max(np.abs(buf)))
    if peak > 0.0:
        buf *= target_peak / peak
    return buf


def apply_lowpass(signal: np.ndarray, sr: int, cutoff: float, order: int) -> np.ndarray:
    """Butterworth-magnitude low-pass: ``order * 6`` dB per octave above cutoff."""
    frames = signal.shape[0]
    freqs = np.fft.rfftfreq(frames, d=1.0 / sr)
    magnitude = 1.0 / np.sqrt(1.0 + (freqs / cutoff) ** (2 * order))
    spectrum = np.fft.rfft(signal, axis=0)
    return np.fft.irfft(spectrum * magnitude[:, None], n=frames, axis=0)


def apply_brickwall(signal: np.ndarray, sr: int, cutoff: float, transition: float = 120.0) -> np.ndarray:
    """Sharp low-pass with a short raised-cosine transition and zero stopband."""
    frames = signal.shape[0]
    freqs = np.fft.rfftfreq(frames, d=1.0 / sr)
    low = cutoff - transition / 2.0
    high = cutoff + transition / 2.0
    magnitude = np.ones_like(freqs)
    magnitude[freqs >= high] = 0.0
    between = (freqs > low) & (freqs < high)
    magnitude[between] = 0.5 * (
        1.0 + np.cos(np.pi * (freqs[between] - low) / (high - low))
    )
    spectrum = np.fft.rfft(signal, axis=0)
    return np.fft.irfft(spectrum * magnitude[:, None], n=frames, axis=0)


def resample_fft(signal: np.ndarray, sr_in: int, sr_out: int) -> np.ndarray:
    """Ideal band-limited resample of an equal-duration signal via FFT."""
    frames_in = signal.shape[0]
    frames_out = int(round(frames_in * sr_out / sr_in))
    channels = signal.shape[1]
    full_in = np.fft.fft(signal, axis=0)
    full_out = np.zeros((frames_out, channels), dtype=complex)
    half = frames_in // 2
    full_out[:half] = full_in[:half]
    full_out[-half:] = full_in[-half:]
    full_out *= frames_out / frames_in
    return np.fft.ifft(full_out, axis=0).real


def quantize(audio: np.ndarray, bits: int) -> np.ndarray:
    max_value = (1 << (bits - 1)) - 1
    clipped = np.clip(audio, -1.0, 1.0)
    return np.round(clipped * max_value).astype(np.int32)


def write_wav_pcm(path: Path, samples: np.ndarray, sample_rate: int, bits: int) -> None:
    """Write integer PCM (frames x channels, int32) as a RIFF/WAVE file."""
    if samples.ndim != 2:
        raise ValueError("samples must be (frames, channels)")
    channels = samples.shape[1]
    if bits == 16:
        data = samples.astype("<i2").tobytes()
        bytes_per_sample = 2
    elif bits == 24:
        raw = samples.astype("<i4").tobytes()
        data = (
            np.frombuffer(raw, dtype=np.uint8)
            .reshape(-1, 4)[:, :3]
            .tobytes()
        )
        bytes_per_sample = 3
    else:
        raise ValueError(f"unsupported WAV bit depth: {bits}")
    block_align = channels * bytes_per_sample
    byte_rate = sample_rate * block_align
    header = (
        b"RIFF"
        + struct.pack("<I", 36 + len(data))
        + b"WAVE"
        + b"fmt "
        + struct.pack("<IHHIIHH", 16, 1, channels, sample_rate, byte_rate, block_align, bits)
        + b"data"
        + struct.pack("<I", len(data))
    )
    path.write_bytes(header + data)


def wav_pcm16(path: Path, audio: np.ndarray, sample_rate: int) -> None:
    write_wav_pcm(path, quantize(audio, 16), sample_rate, 16)


def wav_pcm24(path: Path, audio: np.ndarray, sample_rate: int) -> None:
    write_wav_pcm(path, quantize(audio, 24), sample_rate, 24)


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


def flac_streaminfo(path: Path) -> dict[str, int]:
    data = path.read_bytes()
    if data[:4] != b"fLaC":
        raise ValueError(f"{path} is not FLAC")
    if data[4:8] != bytes((0x00, 0x00, 0x00, 0x22)):
        raise ValueError(f"{path} does not start with a 34-byte STREAMINFO block")
    payload = data[8:42]
    packed = int.from_bytes(payload[10:18], "big")
    return {
        "sample_rate_hz": (packed >> 44) & 0xFFFFF,
        "channels": ((packed >> 41) & 0x7) + 1,
        "bit_depth": ((packed >> 36) & 0x1F) + 1,
        "total_samples": packed & ((1 << 36) - 1),
        "md5": payload[18:34].hex(),
    }


def assert_flac_shape(
    path: Path,
    *,
    sample_rate: int,
    channels: int,
    bit_depth: int,
    total_samples: int | None = None,
) -> dict[str, int]:
    info = flac_streaminfo(path)
    assert info["sample_rate_hz"] == sample_rate, (path, info)
    assert info["channels"] == channels, (path, info)
    assert info["bit_depth"] == bit_depth, (path, info)
    if total_samples is not None:
        assert info["total_samples"] == total_samples, (path, info)
    return info


def corrupt_flac_md5(path: Path) -> None:
    data = bytearray(path.read_bytes())
    if data[:4] != b"fLaC" or data[4:8] != bytes((0x00, 0x00, 0x00, 0x22)):
        raise ValueError(f"{path} does not start with STREAMINFO")
    data[26] ^= 0x01
    if not any(data[26:42]):
        raise ValueError("corrupted MD5 must stay nonzero")
    path.write_bytes(data)


def _flac_crc8(data: bytes) -> int:
    crc = 0
    for byte in data:
        crc ^= byte
        for _ in range(8):
            crc = ((crc << 1) ^ 0x07) & 0xFF if crc & 0x80 else (crc << 1) & 0xFF
    return crc


def _flac_parse_frame_header(data: bytes, pos: int) -> dict[str, int] | None:
    """Parse a FLAC frame header at ``pos`` and verify its CRC-8."""
    if pos + 6 > len(data) or data[pos] != 0xFF or (data[pos + 1] & 0xFE) != 0xF8:
        return None
    blocking = data[pos + 1] & 1
    block_code = (data[pos + 2] >> 4) & 0xF
    sample_rate_code = data[pos + 2] & 0xF
    channel_code = (data[pos + 3] >> 4) & 0xF
    sample_size_code = (data[pos + 3] >> 1) & 0x7
    if data[pos + 3] & 1:
        return None
    if block_code == 0 or sample_rate_code == 15 or channel_code > 10 or sample_size_code == 3:
        return None
    q = pos + 4
    first = data[q]
    if first < 0x80:
        sequence = first
        q += 1
    else:
        mask = 0x80
        extra = 0
        while first & mask:
            extra += 1
            mask >>= 1
        if extra < 2 or extra > 7:
            return None
        sequence = first & (0x7F >> extra)
        q += 1
        for _ in range(extra - 1):
            if q >= len(data) or (data[q] & 0xC0) != 0x80:
                return None
            sequence = (sequence << 6) | (data[q] & 0x3F)
            q += 1
    if block_code == 6:
        if q >= len(data):
            return None
        block_samples = data[q]
        q += 1
    elif block_code == 7:
        if q + 2 > len(data):
            return None
        block_samples = int.from_bytes(data[q : q + 2], "big")
        q += 2
    elif block_code == 1:
        block_samples = 192
    elif 2 <= block_code <= 5:
        block_samples = 576 << (block_code - 2)
    else:
        block_samples = 256 << (block_code - 8)
    if sample_rate_code == 12:
        q += 1
    elif sample_rate_code in (13, 14):
        q += 2
    if q >= len(data):
        return None
    if _flac_crc8(data[pos:q]) != data[q]:
        return None
    return {
        "header_len": q + 1 - pos,
        "sequence": sequence,
        "block_samples": block_samples,
        "blocking": blocking,
    }


def _flac_frame_offsets(data: bytes, total_samples: int, block_samples: int) -> list[int]:
    pos = 4
    while True:
        header = data[pos]
        last = bool(header & 0x80)
        block_len = int.from_bytes(data[pos + 1 : pos + 4], "big")
        pos += 4 + block_len
        if last:
            break
    first_frame = pos
    offsets: list[int] = []
    last_sequence = -1
    while pos < len(data):
        header = _flac_parse_frame_header(data, pos)
        if header is None:
            raise ValueError(f"invalid FLAC frame header at byte {pos}")
        if header["sequence"] <= last_sequence and header["sequence"] != 0:
            raise ValueError(f"non-monotonic FLAC frame sequence at byte {pos}")
        if header["block_samples"] > block_samples:
            raise ValueError(f"FLAC frame block size exceeds STREAMINFO at byte {pos}")
        offsets.append(pos)
        last_sequence = header["sequence"]
        next_pos = None
        for candidate in range(pos + 1, len(data) - 5):
            if data[candidate] == 0xFF and (data[candidate + 1] & 0xFE) == 0xF8:
                parsed = _flac_parse_frame_header(data, candidate)
                if parsed is not None and (
                    parsed["sequence"] > last_sequence or parsed["sequence"] == 0
                ):
                    next_pos = candidate
                    break
        if next_pos is None:
            break
        pos = next_pos
    expected_frames = (total_samples + block_samples - 1) // block_samples
    if len(offsets) != expected_frames:
        raise ValueError(
            f"FLAC frame scan found {len(offsets)} frames, expected {expected_frames}"
        )
    return offsets


def truncate_flac_frames(path: Path, pcm: np.ndarray) -> None:
    """Remove a contiguous run of complete middle frames and patch the MD5.

    The STREAMINFO total sample count stays at the real 4.0 s length, so the
    demuxer sees a stream that ends before its declared sample count. Leaving
    the final frame intact keeps the demuxer's monotonic sequence check and
    end-of-stream sample-count check satisfied; the MD5 is updated to the
    remaining decoded audio so integrity still verifies.
    """
    data = path.read_bytes()
    info = flac_streaminfo(path)
    if data[8:10] != data[10:12]:
        raise ValueError("truncated FLAC requires a fixed-block-size stream")
    block_samples = int.from_bytes(data[8:10], "big")
    total_samples = info["total_samples"]
    offsets = _flac_frame_offsets(data, total_samples, block_samples)
    frames_to_remove = max(
        1, int(round(1.5 * info["sample_rate_hz"] / block_samples))
    )
    first = 5
    last = first + frames_to_remove
    if last >= len(offsets):
        raise ValueError("not enough FLAC frames to remove a middle run")
    removed_start = first * block_samples
    removed_end = last * block_samples
    channels_bytes = info["channels"] * (info["bit_depth"] // 8)
    raw = pcm.astype("<i2").tobytes()
    remaining = raw[: removed_start * channels_bytes] + raw[removed_end * channels_bytes :]
    digest = hashlib.md5(remaining).digest()
    modified = bytearray(data[: offsets[first]] + data[offsets[last] :])
    modified[26:42] = digest
    path.write_bytes(modified)


def base_expected(**overrides: object) -> dict[str, object]:
    expected: dict[str, object] = {
        "analysis": "ready",
        "codec": "flac",
        "lossless": True,
        "integrity": "verified",
        "expected_frames_greater_than_decoded_frames": False,
        "error": False,
        "required_findings": [],
        "allowed_findings": [],
    }
    expected.update(overrides)
    return expected


def specs() -> list[dict[str, object]]:
    """The fixture inventory and its pre-measurement labels.

    Labels are authored from each fixture's class before any analyzer runs.
    ``required_findings`` are findings the class evidence must support;
    ``allowed_findings`` are documented ambiguities or known limits that may
    fire without contradicting the label.
    """
    entry: list[dict[str, object]] = [
        {
            "id": "genuine_fullband_stereo_44k16",
            "path": "audio/genuine_fullband_stereo_44k16.flac",
            "class": "genuine_lossless",
            "label": "genuine",
            "format": "flac",
            "codec": "flac",
            "encoding": "FLAC lossless, 16-bit stereo, 44.1 kHz",
            "source_encoding": None,
            "sample_rate_hz": SR44,
            "channels": 2,
            "bit_depth": 16,
            "duration_seconds": BASE_DURATION,
            "tags": ["genuine", "full_band", "stereo", "44k16"],
            "known_limits": [],
            "description": "Full-band 44.1 kHz 16-bit stereo synthetic mix with content to Nyquist.",
            "expected": base_expected(),
        },
        {
            "id": "genuine_fullband_mono_44k16",
            "path": "audio/genuine_fullband_mono_44k16.flac",
            "class": "genuine_lossless",
            "label": "genuine",
            "format": "flac",
            "codec": "flac",
            "encoding": "FLAC lossless, 16-bit mono, 44.1 kHz",
            "source_encoding": None,
            "sample_rate_hz": SR44,
            "channels": 1,
            "bit_depth": 16,
            "duration_seconds": MONO_DURATION,
            "tags": ["genuine", "full_band", "mono", "44k16"],
            "known_limits": [],
            "description": "Mono full-band 44.1 kHz 16-bit synthetic mix; the mono channel of the full-band performance.",
            "expected": base_expected(),
        },
        {
            "id": "genuine_rolloff_14k",
            "path": "audio/genuine_rolloff_14k.flac",
            "class": "genuine_lossless",
            "label": "genuine",
            "format": "flac",
            "codec": "flac",
            "encoding": "FLAC lossless, 16-bit stereo, 44.1 kHz (gentle 24 dB/oct roll-off from 14 kHz)",
            "source_encoding": None,
            "sample_rate_hz": SR44,
            "channels": 2,
            "bit_depth": 16,
            "duration_seconds": BASE_DURATION,
            "tags": ["genuine", "gentle_rolloff_14k", "stereo", "44k16"],
            "known_limits": [],
            "description": "The full-band performance with a gentle 24 dB/octave low-pass starting at 14 kHz; a soft master, not a brickwall.",
            "expected": base_expected(),
        },
        {
            "id": "genuine_brickwall_18k",
            "path": "audio/genuine_brickwall_18k.flac",
            "class": "genuine_lossless",
            "label": "genuine",
            "format": "flac",
            "codec": "flac",
            "encoding": "FLAC lossless, 16-bit stereo, 44.1 kHz (deliberate 18 kHz brickwall)",
            "source_encoding": None,
            "sample_rate_hz": SR44,
            "channels": 2,
            "bit_depth": 16,
            "duration_seconds": BASE_DURATION,
            "tags": ["genuine", "brickwall_18k", "stereo", "44k16"],
            "known_limits": [
                "Deliberate genuine 18 kHz hard brickwall: its spectrum can resemble a lossy transcode, so a PossibleTranscode finding on this genuine file is a documented ambiguity unless Gate 0 calibrates the rule away."
            ],
            "description": "The full-band performance with a deliberate hard brickwall low-pass at 18 kHz: genuine lossless with a transcode-like spectrum.",
            "expected": base_expected(allowed_findings=["PossibleTranscode"]),
        },
        {
            "id": "genuine_brickwall_20k",
            "path": "audio/genuine_brickwall_20k.flac",
            "class": "genuine_lossless",
            "label": "genuine",
            "format": "flac",
            "codec": "flac",
            "encoding": "FLAC lossless, 16-bit stereo, 44.1 kHz (deliberate 20 kHz brickwall)",
            "source_encoding": None,
            "sample_rate_hz": SR44,
            "channels": 2,
            "bit_depth": 16,
            "duration_seconds": BASE_DURATION,
            "tags": ["genuine", "brickwall_20k", "stereo", "44k16"],
            "known_limits": [
                "Genuine 20 kHz brickwall sits in the 19.5-20.7 kHz ambiguity band: no transcode finding may fire, and a 320 kbps MP3 is not reliably distinguishable from it."
            ],
            "description": "The full-band performance with a deliberate hard brickwall low-pass at 20 kHz: genuine lossless inside the ambiguity band.",
            "expected": base_expected(),
        },
        {
            "id": "genuine_hires_96k24",
            "path": "audio/genuine_hires_96k24.flac",
            "class": "genuine_lossless",
            "label": "genuine",
            "format": "flac",
            "codec": "flac",
            "encoding": "FLAC lossless, 24-bit stereo, 96 kHz (content above 24 kHz)",
            "source_encoding": None,
            "sample_rate_hz": SR96,
            "channels": 2,
            "bit_depth": 24,
            "duration_seconds": BASE_DURATION,
            "tags": ["genuine", "hires", "content_above_24k", "stereo", "96k24"],
            "known_limits": [],
            "description": "Genuine 96 kHz 24-bit render with real ultrasonic content up to near 48 kHz.",
            "expected": base_expected(),
        },
        {
            "id": "genuine_dark_acoustic_44k16",
            "path": "audio/genuine_dark_acoustic_44k16.flac",
            "class": "genuine_lossless",
            "label": "genuine",
            "format": "flac",
            "codec": "flac",
            "encoding": "FLAC lossless, 16-bit stereo, 44.1 kHz (dark acoustic/tape-like, 36 dB/oct roll-off from 6 kHz)",
            "source_encoding": None,
            "sample_rate_hz": SR44,
            "channels": 2,
            "bit_depth": 16,
            "duration_seconds": BASE_DURATION,
            "tags": ["genuine", "dark_acoustic", "tape_like", "stereo", "44k16"],
            "known_limits": [],
            "description": "Dark acoustic/tape-like genuine master: a warm low-pass with a 36 dB/octave slope from 6 kHz, not a hard brickwall.",
            "expected": base_expected(),
        },
    ]

    transcode_specs = [
        (
            "transcode_mp3_cbr128",
            "flac",
            "mp3",
            "MP3 CBR 128 kbps (libmp3lame 3.99r5)",
            "MP3 CBR 128 kbps",
            128,
            ["transcode", "mp3", "cbr_128", "flac_container"],
            [],
            ["PossibleTranscode"],
            [],
        ),
        (
            "transcode_mp3_cbr192",
            "flac",
            "mp3",
            "MP3 CBR 192 kbps (libmp3lame 3.99r5)",
            "MP3 CBR 192 kbps",
            192,
            ["transcode", "mp3", "cbr_192", "flac_container"],
            [],
            ["PossibleTranscode"],
            [],
        ),
        (
            "transcode_mp3_cbr256",
            "flac",
            "mp3",
            "MP3 CBR 256 kbps (libmp3lame 3.99r5)",
            "MP3 CBR 256 kbps",
            256,
            ["transcode", "mp3", "cbr_256", "flac_container"],
            [
                "High-bitrate MP3 (256 kbps CBR) may show no cutoff or cut inside the 19.5-20.7 kHz ambiguity band; a missed PossibleTranscode is a recorded limit, not a reason to tighten against genuine files."
            ],
            [],
            ["PossibleTranscode"],
        ),
        (
            "transcode_mp3_cbr320",
            "wav",
            "mp3",
            "MP3 CBR 320 kbps (libmp3lame 3.99r5)",
            "MP3 CBR 320 kbps",
            320,
            ["transcode", "mp3", "cbr_320", "wav_container"],
            [
                "MP3 320 kbps CBR may show no cutoff and is not reliably distinguishable from a genuine 20 kHz brickwall; no transcode finding is required."
            ],
            [],
            ["PossibleTranscode"],
        ),
        (
            "transcode_mp3_vbr_v2",
            "flac",
            "mp3",
            "MP3 VBR V2 (-q:a 2, libmp3lame 3.99r5)",
            "MP3 VBR V2",
            None,
            ["transcode", "mp3", "vbr_v2", "flac_container"],
            [],
            ["PossibleTranscode"],
            [],
        ),
        (
            "transcode_mp3_vbr_v0",
            "flac",
            "mp3",
            "MP3 VBR V0 (-q:a 0, libmp3lame 3.99r5)",
            "MP3 VBR V0",
            None,
            ["transcode", "mp3", "vbr_v0", "flac_container"],
            [
                "MP3 VBR V0 may show no cutoff; a missed PossibleTranscode is a recorded limit."
            ],
            [],
            ["PossibleTranscode"],
        ),
        (
            "transcode_aac_128",
            "flac",
            "aac",
            "AAC 128 kbps (ffmpeg native AAC encoder 57.24.102)",
            "AAC 128 kbps",
            128,
            ["transcode", "aac", "cbr_128", "flac_container"],
            [],
            ["PossibleTranscode"],
            [],
        ),
        (
            "transcode_aac_256",
            "flac",
            "aac",
            "AAC 256 kbps (ffmpeg native AAC encoder 57.24.102)",
            "AAC 256 kbps",
            256,
            ["transcode", "aac", "cbr_256", "flac_container"],
            [
                "AAC 256 kbps may show no cutoff; a missed PossibleTranscode is a recorded limit."
            ],
            [],
            ["PossibleTranscode"],
        ),
        (
            "transcode_vorbis_q5",
            "flac",
            "vorbis",
            "Vorbis q5 (libvorbis 1.3.5)",
            "Vorbis q5",
            None,
            ["transcode", "vorbis", "q5", "flac_container"],
            [
                "Vorbis q5 may show no cutoff; a missed PossibleTranscode is a recorded limit."
            ],
            [],
            ["PossibleTranscode"],
        ),
        (
            "transcode_opus_128",
            "wav",
            "opus",
            "Opus 128 kbps (libopus 1.1.2)",
            "Opus 128 kbps",
            128,
            ["transcode", "opus", "cbr_128", "wav_container", "48khz"],
            [
                "Opus 128 kbps may show no cutoff; a missed PossibleTranscode is a recorded limit. Opus decodes at 48 kHz."
            ],
            [],
            ["PossibleTranscode"],
        ),
    ]
    for (
        fixture_id,
        container,
        source_codec,
        source_encoding,
        source_label,
        bitrate,
        tags,
        known_limits,
        required,
        allowed,
    ) in transcode_specs:
        is_wav = container == "wav"
        entry.append(
            {
                "id": fixture_id,
                "path": f"audio/{fixture_id}.{container}",
                "class": "transcode_lossless_container",
                "label": "transcode",
                "format": container,
                "codec": "pcm" if is_wav else "flac",
                "encoding": (
                    f"PCM 16-bit stereo WAV 48 kHz (decoded from Opus 128 kbps)"
                    if fixture_id == "transcode_opus_128"
                    else f"PCM 16-bit stereo WAV 44.1 kHz (decoded from {source_label})"
                    if is_wav
                    else f"FLAC lossless 16-bit stereo 44.1 kHz (decoded from {source_label})"
                ),
                "source_encoding": source_encoding,
                "sample_rate_hz": SR48 if fixture_id == "transcode_opus_128" else SR44,
                "channels": 2,
                "bit_depth": 16,
                "duration_seconds": BASE_DURATION,
                "source_codec": source_codec,
                "source_bitrate_kbps": bitrate,
                "tags": tags,
                "known_limits": known_limits,
                "description": f"Lossless container holding decoded {source_label}: a transcode from real encoder output, not a lossless source.",
                "expected": base_expected(
                    codec="pcm" if is_wav else "flac",
                    integrity="not_applicable" if is_wav else "verified",
                    required_findings=required,
                    allowed_findings=allowed,
                ),
            }
        )

    entry.extend(
        [
            {
                "id": "fake_hires_44k16_to_96k",
                "path": "audio/fake_hires_44k16_to_96k.flac",
                "class": "fake_hires",
                "label": "upscale",
                "format": "flac",
                "codec": "flac",
                "encoding": "FLAC lossless, 16-bit stereo, 96 kHz (44.1 kHz 16-bit source resampled to 96 kHz)",
                "source_encoding": "44.1 kHz 16-bit full-band source band-limited FFT-resampled to 96 kHz in generate_corpus.py",
                "sample_rate_hz": SR96,
                "channels": 2,
                "bit_depth": 16,
                "duration_seconds": BASE_DURATION,
                "tags": ["fake_hires", "upscale", "96k16", "from_44k16"],
                "known_limits": [],
                "description": "44.1 kHz 16-bit full-band content resampled to 96 kHz: sample-rate upscale with no new ultrasonic content.",
                "expected": base_expected(required_findings=["PossibleUpscale"]),
            },
            {
                "id": "fake_hires_48k24_to_96k",
                "path": "audio/fake_hires_48k24_to_96k.flac",
                "class": "fake_hires",
                "label": "upscale",
                "format": "flac",
                "codec": "flac",
                "encoding": "FLAC lossless, 24-bit stereo, 96 kHz (48 kHz 24-bit source resampled to 96 kHz)",
                "source_encoding": "48 kHz 24-bit source band-limited FFT-resampled to 96 kHz in generate_corpus.py",
                "sample_rate_hz": SR96,
                "channels": 2,
                "bit_depth": 24,
                "duration_seconds": BASE_DURATION,
                "tags": ["fake_hires", "upscale", "96k24", "from_48k24"],
                "known_limits": [],
                "description": "48 kHz 24-bit content resampled to 96 kHz: sample-rate upscale that keeps real 24-bit samples but adds no content above the 48 kHz Nyquist.",
                "expected": base_expected(required_findings=["PossibleUpscale"]),
            },
            {
                "id": "padded_bit_depth_16_to_24",
                "path": "audio/padded_bit_depth_16_to_24.flac",
                "class": "padded_bit_depth",
                "label": "padded_bit_depth",
                "format": "flac",
                "codec": "flac",
                "encoding": "FLAC lossless, 24-bit stereo, 44.1 kHz (16-bit samples zero-padded to 24-bit)",
                "source_encoding": "44.1 kHz 16-bit samples shifted left by 8 bits into 24-bit PCM",
                "sample_rate_hz": SR44,
                "channels": 2,
                "bit_depth": 24,
                "duration_seconds": BASE_DURATION,
                "tags": ["padded_bit_depth", "44k24", "from_16"],
                "known_limits": [],
                "description": "A 16-bit 44.1 kHz source stored in a 24-bit FLAC container with the low 8 bits zero: declared depth 24, effective depth 16.",
                "expected": base_expected(required_findings=["PossibleInflatedBitDepth"]),
            },
            {
                "id": "clipped",
                "path": "audio/clipped.flac",
                "class": "clipped",
                "label": "clipped",
                "format": "flac",
                "codec": "flac",
                "encoding": "FLAC lossless, 16-bit stereo, 44.1 kHz (hard-clipped)",
                "source_encoding": None,
                "sample_rate_hz": SR44,
                "channels": 2,
                "bit_depth": 16,
                "duration_seconds": CLIPPED_DURATION,
                "tags": ["signal_failure", "clipped", "lossless"],
                "known_limits": [],
                "description": "Overdriven full-band lossless audio with hard flat tops at full scale: many clipped samples and runs.",
                "expected": base_expected(required_findings=["Clipped"]),
            },
            {
                "id": "silent",
                "path": "audio/silent.flac",
                "class": "silent",
                "label": "silent",
                "format": "flac",
                "codec": "flac",
                "encoding": "FLAC lossless, 16-bit stereo, 44.1 kHz (all-zero PCM)",
                "source_encoding": None,
                "sample_rate_hz": SR44,
                "channels": 2,
                "bit_depth": 16,
                "duration_seconds": SILENT_DURATION,
                "tags": ["signal_failure", "silent", "lossless"],
                "known_limits": [
                    "Silence has no loudness, loudness range, peaks, or spectral numbers; those facts stay None rather than zero."
                ],
                "description": "Two seconds of all-zero lossless PCM: analysis succeeds as Silent with unset signal facts and zero clipping.",
                "expected": base_expected(analysis="silent", required_findings=[]),
            },
            {
                "id": "short",
                "path": "audio/short.flac",
                "class": "short",
                "label": "short",
                "format": "flac",
                "codec": "flac",
                "encoding": "FLAC lossless, 16-bit stereo, 44.1 kHz (0.4 s clip)",
                "source_encoding": None,
                "sample_rate_hz": SR44,
                "channels": 2,
                "bit_depth": 16,
                "duration_seconds": SHORT_DURATION,
                "tags": ["signal_failure", "short", "lossless"],
                "known_limits": [
                    "A 0.4 s clip is under 1 second; LRA is undefined and stays None, and no signal fact may be invented."
                ],
                "description": "A 0.4-second full-band lossless clip: analysis must complete without panic and leave undefined LRA as None.",
                "expected": base_expected(),
            },
            {
                "id": "truncated",
                "path": "audio/truncated.flac",
                "class": "truncated",
                "label": "truncated",
                "format": "flac",
                "codec": "flac",
                "encoding": "FLAC lossless, 16-bit stereo, 44.1 kHz (complete middle frames removed, STREAMINFO total 4.0 s, MD5 patched to decoded audio)",
                "source_encoding": None,
                "sample_rate_hz": SR44,
                "channels": 2,
                "bit_depth": 16,
                "duration_seconds": TRUNCATED_DECLARED_DURATION,
                "tags": ["signal_failure", "truncated", "lossless"],
                "known_limits": [],
                "description": "A real 4.0-second FLAC stream with a contiguous run of complete middle frames removed and STREAMINFO MD5 patched to the remaining decoded audio: decodes without error with expected_frames > decoded_frames.",
                "expected": base_expected(
                    expected_frames_greater_than_decoded_frames=True,
                    required_findings=["Truncated"],
                ),
            },
            {
                "id": "corrupt_md5",
                "path": "audio/corrupt_md5.flac",
                "class": "corrupt_md5",
                "label": "corrupt",
                "format": "flac",
                "codec": "flac",
                "encoding": "FLAC lossless, 16-bit stereo, 44.1 kHz (valid frames, corrupted STREAMINFO MD5)",
                "source_encoding": None,
                "sample_rate_hz": SR44,
                "channels": 2,
                "bit_depth": 16,
                "duration_seconds": CORRUPT_MD5_DURATION,
                "tags": ["signal_failure", "corrupt_md5", "lossless"],
                "known_limits": [],
                "description": "A real FLAC file whose STREAMINFO MD5 byte was flipped while every frame stayed valid: decodes to Ready with IntegrityOutcome::Mismatch.",
                "expected": base_expected(
                    integrity="mismatch",
                    required_findings=["IntegrityMismatch"],
                ),
            },
            {
                "id": "corrupt",
                "path": "audio/corrupt.flac",
                "class": "corrupt_file",
                "label": "corrupt",
                "format": "flac",
                "codec": None,
                "encoding": "not audio (deterministic garbage bytes)",
                "source_encoding": None,
                "sample_rate_hz": None,
                "channels": None,
                "bit_depth": None,
                "duration_seconds": None,
                "tags": ["signal_failure", "corrupt_file"],
                "known_limits": [],
                "description": "Deterministic non-audio bytes with a .flac extension: probing/decoding must fail with a typed Fidelity error and no panic.",
                "expected": base_expected(
                    analysis="error",
                    codec=None,
                    lossless=None,
                    integrity=None,
                    error=True,
                    required_findings=["Unreadable"],
                ),
            },
            {
                "id": "alac",
                "path": "audio/alac.m4a",
                "class": "alac",
                "label": "alac",
                "format": "m4a",
                "codec": "alac",
                "encoding": "ALAC lossless, 16-bit stereo, 44.1 kHz in M4A (MP4)",
                "source_encoding": None,
                "sample_rate_hz": SR44,
                "channels": 2,
                "bit_depth": 16,
                "duration_seconds": BASE_DURATION,
                "tags": ["container_codec_proof", "alac", "m4a"],
                "known_limits": [
                    "ALAC decoder support in the Symphonia stack is proven only by this fixture; the fixture test analyzes it without panicking and the observed outcome is recorded in Gate 0 notes (01-alac-outcome.md)."
                ],
                "description": "The ALAC .m4a container and codec proof: settles whether the analyzer decodes it and reports AudioCodec::Alac or lands as Failed.",
                "expected": base_expected(
                    analysis="probe_alac",
                    codec="alac",
                    lossless=True,
                    integrity="not_applicable",
                    allowed_findings=["Unreadable"],
                ),
            },
        ]
    )
    return entry


def synth_sources() -> dict[str, np.ndarray]:
    base_44 = synth_music(SR44, BASE_DURATION, 2, seed=101)
    base_44_mono = synth_music(SR44, MONO_DURATION, 1, seed=109)
    base_48 = synth_music(SR48, BASE_DURATION, 2, seed=202)
    base_96 = synth_music(SR96, BASE_DURATION, 2, seed=303)
    dark = apply_lowpass(
        synth_music(SR44, BASE_DURATION, 2, seed=404, tone_scale=0.12, target_peak=0.75),
        SR44,
        6000.0,
        6,
    )
    dark *= 0.65 / float(np.max(np.abs(dark)))
    clipped = synth_music(SR44, CLIPPED_DURATION, 2, seed=505, target_peak=0.65)
    clipped = np.clip(clipped / float(np.max(np.abs(clipped))) * 2.4, -1.0, 1.0)
    short = synth_music(SR44, SHORT_DURATION, 2, seed=606)
    corrupt_md5 = synth_music(SR44, CORRUPT_MD5_DURATION, 2, seed=707)
    truncated = synth_music(SR44, TRUNCATED_DECLARED_DURATION, 2, seed=808)
    return {
        "base_44": base_44,
        "base_44_mono": base_44_mono,
        "base_48": base_48,
        "base_96": base_96,
        "rolloff_14k": apply_lowpass(base_44, SR44, 14000.0, 4),
        "brickwall_18k": apply_brickwall(base_44, SR44, 18000.0),
        "brickwall_20k": apply_brickwall(base_44, SR44, 20000.0),
        "dark": dark,
        "clipped": clipped,
        "short": short,
        "corrupt_md5": corrupt_md5,
        "truncated": truncated,
    }


def render_corpus(ffmpeg: str, audio_dir: Path) -> None:
    """Synthesize and encode every fixture file into ``audio_dir``."""
    src = synth_sources()

    flac_args = ["-c:a", "flac", "-compression_level", "8"]
    flac16_args = ["-c:a", "flac", "-sample_fmt", "s16", "-compression_level", "8"]
    wav_args = ["-c:a", "pcm_s16le"]

    with tempfile.TemporaryDirectory(prefix="riff-fidelity-gate0-") as tmp:
        tmp_dir = Path(tmp)

        def src_wav(name: str, audio: np.ndarray, sr: int, bits: int) -> Path:
            path = tmp_dir / f"{name}.wav"
            write_wav_pcm(path, quantize(audio, bits), sr, bits)
            return path

        base_wav = src_wav("base_44", src["base_44"], SR44, 16)
        mono_wav = src_wav("base_44_mono", src["base_44_mono"], SR44, 16)
        base96_wav = src_wav("base_96", src["base_96"], SR96, 24)

        # --- Genuine lossless -------------------------------------------
        write_wav_pcm(
            tmp_dir / "fullband.wav",
            quantize(src["base_44"], 16),
            SR44,
            16,
        )
        encode(ffmpeg, tmp_dir / "fullband.wav", audio_dir / "genuine_fullband_stereo_44k16.flac", flac_args)
        assert_flac_shape(
            audio_dir / "genuine_fullband_stereo_44k16.flac",
            sample_rate=SR44,
            channels=2,
            bit_depth=16,
            total_samples=round(BASE_DURATION * SR44),
        )

        encode(ffmpeg, mono_wav, audio_dir / "genuine_fullband_mono_44k16.flac", flac_args)
        assert_flac_shape(
            audio_dir / "genuine_fullband_mono_44k16.flac",
            sample_rate=SR44,
            channels=1,
            bit_depth=16,
            total_samples=round(MONO_DURATION * SR44),
        )

        encode(ffmpeg, src_wav("rolloff", src["rolloff_14k"], SR44, 16), audio_dir / "genuine_rolloff_14k.flac", flac_args)
        assert_flac_shape(
            audio_dir / "genuine_rolloff_14k.flac",
            sample_rate=SR44,
            channels=2,
            bit_depth=16,
            total_samples=round(BASE_DURATION * SR44),
        )

        encode(ffmpeg, src_wav("brickwall18", src["brickwall_18k"], SR44, 16), audio_dir / "genuine_brickwall_18k.flac", flac_args)
        assert_flac_shape(
            audio_dir / "genuine_brickwall_18k.flac",
            sample_rate=SR44,
            channels=2,
            bit_depth=16,
            total_samples=round(BASE_DURATION * SR44),
        )

        encode(ffmpeg, src_wav("brickwall20", src["brickwall_20k"], SR44, 16), audio_dir / "genuine_brickwall_20k.flac", flac_args)
        assert_flac_shape(
            audio_dir / "genuine_brickwall_20k.flac",
            sample_rate=SR44,
            channels=2,
            bit_depth=16,
            total_samples=round(BASE_DURATION * SR44),
        )

        encode(ffmpeg, base96_wav, audio_dir / "genuine_hires_96k24.flac", flac_args)
        assert_flac_shape(
            audio_dir / "genuine_hires_96k24.flac",
            sample_rate=SR96,
            channels=2,
            bit_depth=24,
            total_samples=round(BASE_DURATION * SR96),
        )

        encode(ffmpeg, src_wav("dark", src["dark"], SR44, 16), audio_dir / "genuine_dark_acoustic_44k16.flac", flac_args)
        assert_flac_shape(
            audio_dir / "genuine_dark_acoustic_44k16.flac",
            sample_rate=SR44,
            channels=2,
            bit_depth=16,
            total_samples=round(BASE_DURATION * SR44),
        )

        # --- Transcodes in lossless containers --------------------------
        lossy_jobs = [
            ("transcode_mp3_cbr128", ".mp3", ["-c:a", "libmp3lame", "-b:a", "128k"], "flac"),
            ("transcode_mp3_cbr192", ".mp3", ["-c:a", "libmp3lame", "-b:a", "192k"], "flac"),
            ("transcode_mp3_cbr256", ".mp3", ["-c:a", "libmp3lame", "-b:a", "256k"], "flac"),
            ("transcode_mp3_cbr320", ".mp3", ["-c:a", "libmp3lame", "-b:a", "320k"], "wav"),
            ("transcode_mp3_vbr_v2", ".mp3", ["-c:a", "libmp3lame", "-q:a", "2"], "flac"),
            ("transcode_mp3_vbr_v0", ".mp3", ["-c:a", "libmp3lame", "-q:a", "0"], "flac"),
            ("transcode_aac_128", ".m4a", ["-c:a", "aac", "-b:a", "128k", "-strict", "-2"], "flac"),
            ("transcode_aac_256", ".m4a", ["-c:a", "aac", "-b:a", "256k", "-strict", "-2"], "flac"),
            ("transcode_vorbis_q5", ".ogg", ["-c:a", "libvorbis", "-q:a", "5"], "flac"),
            ("transcode_opus_128", ".opus", ["-c:a", "libopus", "-b:a", "128k"], "wav"),
        ]
        for fixture_id, ext, lossy_args, container in lossy_jobs:
            lossy = tmp_dir / f"{fixture_id}{ext}"
            encode(ffmpeg, base_wav, lossy, lossy_args)
            dst = audio_dir / f"{fixture_id}.{container}"
            if container == "flac":
                encode(ffmpeg, lossy, dst, flac16_args)
                assert_flac_shape(
                    dst,
                    sample_rate=SR48 if fixture_id == "transcode_opus_128" else SR44,
                    channels=2,
                    bit_depth=16,
                )
            else:
                encode(ffmpeg, lossy, dst, wav_args)
                if fixture_id == "transcode_opus_128":
                    assert_wav_shape(dst, SR48, 2, 16)
                else:
                    assert_wav_shape(dst, SR44, 2, 16)

        # --- Fake hi-res and padded bit depth ---------------------------
        base44_16 = quantize(src["base_44"], 16).astype(np.float64) / 32767.0
        fake44_96 = resample_fft(base44_16, SR44, SR96)
        fake44_wav = tmp_dir / "fake_hires_44k16_to_96k.wav"
        write_wav_pcm(fake44_wav, quantize(fake44_96, 16), SR96, 16)
        encode(ffmpeg, fake44_wav, audio_dir / "fake_hires_44k16_to_96k.flac", flac_args)
        assert_flac_shape(
            audio_dir / "fake_hires_44k16_to_96k.flac",
            sample_rate=SR96,
            channels=2,
            bit_depth=16,
            total_samples=round(BASE_DURATION * SR96),
        )

        base48_24 = quantize(src["base_48"], 24).astype(np.float64) / 8388607.0
        fake48_96 = resample_fft(base48_24, SR48, SR96)
        fake48_wav = tmp_dir / "fake_hires_48k24_to_96k.wav"
        write_wav_pcm(fake48_wav, quantize(fake48_96, 24), SR96, 24)
        encode(ffmpeg, fake48_wav, audio_dir / "fake_hires_48k24_to_96k.flac", flac_args)
        assert_flac_shape(
            audio_dir / "fake_hires_48k24_to_96k.flac",
            sample_rate=SR96,
            channels=2,
            bit_depth=24,
            total_samples=round(BASE_DURATION * SR96),
        )

        padded = quantize(src["base_44"], 16) << 8
        padded_wav = tmp_dir / "padded.wav"
        write_wav_pcm(padded_wav, padded, SR44, 24)
        encode(ffmpeg, padded_wav, audio_dir / "padded_bit_depth_16_to_24.flac", flac_args)
        assert_flac_shape(
            audio_dir / "padded_bit_depth_16_to_24.flac",
            sample_rate=SR44,
            channels=2,
            bit_depth=24,
            total_samples=round(BASE_DURATION * SR44),
        )

        # --- Signal and failure cases -----------------------------------
        encode(ffmpeg, src_wav("clipped", src["clipped"], SR44, 16), audio_dir / "clipped.flac", flac_args)
        clipped_info = assert_flac_shape(
            audio_dir / "clipped.flac",
            sample_rate=SR44,
            channels=2,
            bit_depth=16,
            total_samples=round(CLIPPED_DURATION * SR44),
        )
        if clipped_info["md5"] == "0" * 32:
            raise ValueError("clipped FLAC unexpectedly has an empty MD5")

        silent_wav = tmp_dir / "silent.wav"
        write_wav_pcm(silent_wav, np.zeros((round(SILENT_DURATION * SR44), 2), dtype=np.int32), SR44, 16)
        encode(ffmpeg, silent_wav, audio_dir / "silent.flac", flac_args)
        assert_flac_shape(
            audio_dir / "silent.flac",
            sample_rate=SR44,
            channels=2,
            bit_depth=16,
            total_samples=round(SILENT_DURATION * SR44),
        )

        encode(ffmpeg, src_wav("short", src["short"], SR44, 16), audio_dir / "short.flac", flac_args)
        assert_flac_shape(
            audio_dir / "short.flac",
            sample_rate=SR44,
            channels=2,
            bit_depth=16,
            total_samples=round(SHORT_DURATION * SR44),
        )

        truncated_pcm = quantize(src["truncated"], 16)
        trunc_wav = tmp_dir / "truncated.wav"
        write_wav_pcm(trunc_wav, truncated_pcm, SR44, 16)
        encode(ffmpeg, trunc_wav, audio_dir / "truncated.flac", flac_args)
        assert_flac_shape(
            audio_dir / "truncated.flac",
            sample_rate=SR44,
            channels=2,
            bit_depth=16,
            total_samples=round(TRUNCATED_DECLARED_DURATION * SR44),
        )
        truncate_flac_frames(audio_dir / "truncated.flac", truncated_pcm)
        assert_flac_shape(
            audio_dir / "truncated.flac",
            sample_rate=SR44,
            channels=2,
            bit_depth=16,
            total_samples=round(TRUNCATED_DECLARED_DURATION * SR44),
        )

        encode(
            ffmpeg,
            src_wav("corrupt_md5", src["corrupt_md5"], SR44, 16),
            audio_dir / "corrupt_md5.flac",
            flac_args,
        )
        assert_flac_shape(
            audio_dir / "corrupt_md5.flac",
            sample_rate=SR44,
            channels=2,
            bit_depth=16,
            total_samples=round(CORRUPT_MD5_DURATION * SR44),
        )
        corrupt_flac_md5(audio_dir / "corrupt_md5.flac")

        corrupt_bytes = b"RIFF\x00\x00\x00\x00riff-fidelity-corrupt-fixture\n" + bytes(
            (i * 37 + 11) % 256 for i in range(480)
        )
        (audio_dir / "corrupt.flac").write_bytes(corrupt_bytes)

        # --- ALAC container/codec proof ---------------------------------
        encode(
            ffmpeg,
            src_wav("alac_source", src["base_44"], SR44, 16),
            audio_dir / "alac.m4a",
            ["-c:a", "alac"],
        )
        assert (audio_dir / "alac.m4a").stat().st_size > 0


def assert_wav_shape(path: Path, sample_rate: int, channels: int, bits: int) -> None:
    data = path.read_bytes()
    if data[:4] != b"RIFF" or data[8:12] != b"WAVE" or data[12:16] != b"fmt ":
        raise ValueError(f"{path} is not a canonical RIFF/WAVE file")
    audio_format, channel_count, rate, _byte_rate, _align, bit_depth = struct.unpack(
        "<HHIIHH", data[20:36]
    )
    assert audio_format == 1, (path, audio_format)
    assert channel_count == channels, (path, channel_count)
    assert rate == sample_rate, (path, rate)
    assert bit_depth == bits, (path, bit_depth)


def build_manifest(entries: list[dict[str, object]], out_dir: Path) -> dict[str, object]:
    files = []
    for spec in entries:
        path = out_dir / str(spec["path"])
        data = path.read_bytes()
        files.append(
            {
                "id": spec["id"],
                "path": spec["path"],
                "class": spec["class"],
                "label": spec["label"],
                "format": spec["format"],
                "codec": spec["codec"],
                "encoding": spec["encoding"],
                "source_encoding": spec["source_encoding"],
                "source_codec": spec.get("source_codec"),
                "source_bitrate_kbps": spec.get("source_bitrate_kbps"),
                "sample_rate_hz": spec["sample_rate_hz"],
                "channels": spec["channels"],
                "bit_depth": spec["bit_depth"],
                "duration_seconds": spec["duration_seconds"],
                "size_bytes": len(data),
                "sha256": hashlib.sha256(data).hexdigest(),
                "tags": spec["tags"],
                "description": spec["description"],
                "expected": spec["expected"],
            }
        )
    return {
        "schema_version": 1,
        "corpus": "riff-fidelity-gate0",
        "license": "CC0-1.0 (original synthetic audio, self-generated; see README.md)",
        "source": "generate_corpus.py (numpy synthesis + real ffmpeg encoder output)",
        "generator": "generate_corpus.py",
        "encoder_versions": ENCODER_VERSIONS,
        "total_size_bytes": sum(int(f["size_bytes"]) for f in files),
        "files": files,
    }


def build_labels(entries: list[dict[str, object]]) -> dict[str, object]:
    return {
        "schema_version": 1,
        "corpus": "riff-fidelity-gate0",
        "definition": (
            "Every fixture carries exactly one pre-measurement label from its class: "
            "genuine, lossy_codec, transcode, upscale, padded_bit_depth, clipped, "
            "truncated, corrupt, silent, short, or alac. Required findings are the "
            "findings the class evidence must support; allowed findings are documented "
            "ambiguities or known limits that may fire without contradicting the label."
        ),
        "pre_measurement": True,
        "label_values": [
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
        ],
        "finding_names": [
            "Clipped",
            "IntegrityMismatch",
            "Truncated",
            "PossibleTranscode",
            "PossibleUpscale",
            "PossibleInflatedBitDepth",
            "Unreadable",
        ],
        "fixtures": [
            {
                "id": spec["id"],
                "path": spec["path"],
                "class": spec["class"],
                "label": spec["label"],
                "description": spec["description"],
                "known_limits": spec["known_limits"],
                "expected": spec["expected"],
            }
            for spec in entries
        ],
    }


def build_readme(manifest: dict[str, object]) -> str:
    files = manifest["files"]
    total_mb = int(manifest["total_size_bytes"]) / (1024 * 1024)
    rows = []
    for file in files:
        duration = file["duration_seconds"]
        duration_text = "—" if duration is None else f"{duration:.1f} s"
        rows.append(
            "| `{id}` | `{path}` | {cls} | {label} | {fmt} | {dur} | {size} | `{sha}` |".format(
                id=file["id"],
                path=file["path"],
                cls=file["class"],
                label=file["label"],
                fmt=file["format"],
                dur=duration_text,
                size=file["size_bytes"],
                sha=file["sha256"],
            )
        )
    return f"""# Fidelity Gate 0 fixture corpus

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
- **Size:** about {total_mb:.1f} MB total ({len(files)} files).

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
- **Known limits.** A genuine 20 kHz brickwall and an MP3 320 kbps encode sit
  in the 19.5-20.7 kHz ambiguity band and must not trigger a transcode
  finding. MP3 V0, high-bitrate MP3 (256/320), AAC 256, Vorbis q5, and Opus
  may show no cutoff. A deliberate genuine 18 kHz brickwall can resemble a
  transcode; that documented ambiguity is noted on its label. A genuine dark
  master can look filtered or upsampled; copy names the alternative cause.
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
{chr(10).join(rows)}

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
"""


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--ffmpeg",
        default=os.environ.get("FFMPEG", DEFAULT_FFMPEG),
        help="path to an ffmpeg binary with flac, libmp3lame, aac, libvorbis, libopus, alac, and pcm_s16le encoders",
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

    render_corpus(ffmpeg, audio_dir)

    entries = specs()
    manifest = build_manifest(entries, out_dir)
    labels = build_labels(entries)

    (out_dir / "manifest.json").write_text(
        json.dumps(manifest, indent=2) + "\n", encoding="utf-8", newline="\n"
    )
    (out_dir / "labels.json").write_text(
        json.dumps(labels, indent=2) + "\n", encoding="utf-8", newline="\n"
    )
    (out_dir / "README.md").write_text(build_readme(manifest), encoding="utf-8", newline="\n")

    total_mb = int(manifest["total_size_bytes"]) / (1024 * 1024)
    print(
        f"wrote {len(entries)} fixtures ({total_mb:.1f} MB) to {out_dir}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
