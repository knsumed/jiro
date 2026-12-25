#!/usr/bin/env python3
"""Makes jaudio/tests/fixtures: short sounds in each format, tagged, and what
ffmpeg decodes them to (as FLAC). Needs ffmpeg and numpy."""

import os
import subprocess

import numpy as np

OUT = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "jaudio/tests/fixtures")


def ffmpeg(*args, data=None):
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-bitexact", "-cpuflags", "0", *args], input=data, check=True)


def sound(rate, channels, seconds):
    t = np.arange(int(rate * seconds)) / rate
    rng = np.random.default_rng(7)
    out = []
    for c in range(channels):
        x = 0.25 * np.sin(2 * np.pi * (300 + 130 * c) * t) + 0.1 * np.sin(2 * np.pi * (rate / 7) * t + c)
        x += np.exp(-((t * 7 + 0.3 * c) % 1) * 60) * rng.normal(size=len(t)) * 0.3 * (t > 0.2)
        out.append(np.clip(x, -0.98, 0.98))
    return np.stack(out, 1).astype("<f4").tobytes()


def make(name, rate, channels, seconds, *how):
    path = os.path.join(OUT, name)
    ffmpeg("-f", "f32le", "-ar", str(rate), "-ac", str(channels), "-i", "-", *how, path, data=sound(rate, channels, seconds))
    if not name.endswith(".flac"):
        ffmpeg("-i", path, "-c:a", "flac", "-sample_fmt", "s16", "-compression_level", "12", path + ".flac")


cover = os.path.join(OUT, "cover.png")
ffmpeg("-f", "lavfi", "-i", "color=c=0x3366cc:s=16x16:d=1", "-frames:v", "1", cover)
# The picture is a second input: the sound comes from a file then.
tags = ["-metadata", "title=Été à Genève", "-metadata", "artist=The Oscillators", "-metadata", "album=Fixtures", "-metadata", "track=3/12"]
plain = os.path.join(OUT, "plain.wav")
ffmpeg("-f", "f32le", "-ar", "44100", "-ac", "2", "-i", "-", plain, data=sound(44100, 2, 0.6))
for name, how in (("tagged.mp3", ["-c:a", "libmp3lame", "-b:a", "128k", "-id3v2_version", "3"]), ("tagged.flac", ["-c:a", "flac"])):
    path = os.path.join(OUT, name)
    ffmpeg("-i", plain, "-i", cover, "-map", "0", "-map", "1", "-c:v", "copy", "-disposition:v", "attached_pic", *how, *tags, path)
ffmpeg("-i", os.path.join(OUT, "tagged.mp3"), "-map", "0:a", "-c:a", "flac", "-sample_fmt", "s16", "-compression_level", "12", os.path.join(OUT, "tagged.mp3.flac"))
os.remove(plain)
make("low.mp3", 16000, 2, 0.6, "-c:a", "libmp3lame", "-b:a", "40k")
make("mono.mp3", 32000, 1, 0.5, "-c:a", "libmp3lame", "-q:a", "3")
# Pages of 0.2 s: ffmpeg takes the length wrong when there is only one.
make("tagged.ogg", 44100, 2, 0.6, "-page_duration", "200000", "-c:a", "libvorbis", "-q:a", "4", *tags)
make("mono.ogg", 8000, 1, 0.6, "-page_duration", "200000", "-c:a", "libvorbis", "-q:a", "2")
