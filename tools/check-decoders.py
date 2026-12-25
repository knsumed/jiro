#!/usr/bin/env python3
"""Compares the decoders of jaudio with ffmpeg's, over many kinds of files.

Needs ffmpeg (with libmp3lame and libvorbis) and numpy. Makes its own sounds,
encodes them in every way worth it, decodes each with both and prints how far
apart they are; also from the middle, after a seek. Ends with 1 when one is
too far."""

import os
import subprocess
import sys
import tempfile

import numpy as np

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FULL = 1 << 23


def sound(rate, channels, seconds):
    """Chords, a sweep, clicks (for short blocks), noise and silence; not the
    same in each channel."""
    t = np.arange(int(rate * seconds)) / rate
    top = min(rate / 2.4, 15000)
    out = []
    rng = np.random.default_rng(rate + channels)
    for c in range(channels):
        x = 0.2 * np.sin(2 * np.pi * (220 + 55 * c) * t) + 0.15 * np.sin(2 * np.pi * 1330 * t + c)
        x += 0.15 * np.sin(2 * np.pi * (100 * t + (top - 100) * t * t / (2 * seconds)))
        clicks = np.exp(-((t * 5 + 0.3 * c) % 1) * 60) * rng.normal(size=len(t)) * 0.4
        x += np.where(t % 1 > 0.4, clicks, 0)
        x[int(len(t) * 0.8):int(len(t) * 0.85)] = 0
        out.append(np.clip(x, -0.98, 0.98))
    return np.stack(out, 1)


def run(*args, data=None):
    return subprocess.run(args, input=data, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True)


def ours(path, *more):
    r = run(os.path.join(HERE, "jaudio/target/release/examples/decode"), path, *more)
    words = r.stderr.decode().split()
    return np.frombuffer(r.stdout, "<i4").reshape(-1, 2) / FULL, words


def theirs(path, channels):
    # Without vector code: with it, its Vorbis decoder takes a middle of 0 for
    # more than 0, against the specification.
    r = run("ffmpeg", "-v", "error", "-cpuflags", "0", "-i", path, "-f", "f32le", "-")
    x = np.frombuffer(r.stdout, "<f4").reshape(-1, channels)
    return np.repeat(x, 2, 1) if channels == 1 else x


def db(x):
    return 20 * np.log10(max(np.sqrt(np.mean(x ** 2)), 1e-9)) if len(x) else 0


def main():
    run("cargo", "build", "-j2", "--release", "--examples", "--manifest-path", os.path.join(HERE, "jaudio/Cargo.toml"))
    only = sys.argv[1] if len(sys.argv) > 1 else ""
    cases = []
    for rate in (44100, 48000, 32000, 22050, 24000, 16000, 11025, 12000, 8000):
        for ch in (1, 2):
            rates = ("64k", "128k", "320k") if rate >= 32000 else ("16k", "48k", "160k") if rate >= 16000 else ("8k", "24k", "64k")
            for b in rates:
                cases.append((f"mp3-{rate}-{ch}-{b}", "mp3", rate, ch, ["-c:a", "libmp3lame", "-b:a", b]))
        cases.append((f"mp3-{rate}-2-v4", "mp3", rate, 2, ["-c:a", "libmp3lame", "-q:a", "4"]))
        cases.append((f"mp3-{rate}-2-lr", "mp3", rate, 2, ["-c:a", "libmp3lame", "-b:a", "64k", "-joint_stereo", "0"]))
    for rate in (44100, 48000, 32000, 22050, 8000):
        for ch in (1, 2):
            for q in ("0", "5", "10"):
                cases.append((f"ogg-{rate}-{ch}-q{q}", "ogg", rate, ch, ["-c:a", "libvorbis", "-q:a", q]))
    cases.append(("ogg-own-44100-2", "ogg", 44100, 2, ["-c:a", "vorbis", "-strict", "-2"]))
    for rate in (44100, 96000, 8000):
        for ch in (1, 2):
            for level in ("0", "5", "12"):
                for fmt in ("s16", "s32"):
                    cases.append((f"flac-{rate}-{ch}-{level}-{fmt}", "flac", rate, ch, ["-c:a", "flac", "-compression_level", level, "-sample_fmt", fmt]))
    for kind in ("u8", "s16le", "s24le", "s32le", "f32le", "f64le", "alaw", "mulaw"):
        cases.append((f"wav-{kind}", "wav", 44100, 2, ["-c:a", f"pcm_{kind}"]))
    bad = 0
    with tempfile.TemporaryDirectory() as d:
        for name, end, rate, ch, how in cases:
            if only not in name:
                continue
            path = os.path.join(d, "a." + end)
            x = sound(rate, ch, 3)
            run("ffmpeg", "-v", "error", "-y", "-f", "f32le", "-ar", str(rate), "-ac", str(ch), "-i", "-", *how, path, data=x.astype("<f4").tobytes())
            a, words = ours(path)
            b = theirs(path, ch)
            n = min(len(a), len(b))
            off = db(a[:n] - b[:n])
            # From the middle: the last bit is there, in its place.
            to = n // 2
            s, w = ours(path, str(to))
            tail = min(len(s), 4000)
            after = db(s[-tail:] - b[len(b) - tail:]) if end != "mp3" else 0
            # 24 bits: -144 dB; 16 bits: -96.
            limit = {"mp3": -100, "ogg": -100, "flac": -140, "wav": -140}[end]
            ok = len(a) == len(b) and off < limit and (end == "mp3" or (len(s) == len(b) - to and after < limit))
            bad += not ok
            print(f"{'ok ' if ok else 'BAD'} {name:26} {len(a):7} {len(b):7} {off:7.1f} dB  level {db(b):6.1f}  seek {len(s) - len(b) + to:5} {after:7.1f} dB", flush=True)
    sys.exit(bad > 0)


main()
