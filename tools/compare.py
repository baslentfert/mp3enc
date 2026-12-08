#!/usr/bin/env python3
"""Decode an MP3 with ffmpeg (and mpg123 as a strictness check) and compare it to the source WAV.

usage: compare.py source.wav encoded.mp3 [more.mp3 ...]
Prints: decoder errors, bitrate, sample-accurate alignment (lag after ffmpeg's gapless trim),
length difference, SNR and segmental SNR (dB), and noise-to-signal per frequency region.
"""
import subprocess, sys, os, numpy as np

def decode_ffmpeg(path, sr, ch):
    p = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-f", "f32le", "-ac", str(ch),
                        "-ar", str(sr), "-"], capture_output=True)
    return np.frombuffer(p.stdout, "<f4").reshape(-1, ch), p.stderr.decode().strip()

def read_src(path):
    p = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-f", "f32le", "-"], capture_output=True)
    probe = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=sample_rate,channels",
                            "-of", "csv=p=0", path], capture_output=True, text=True).stdout.split(",")
    sr, ch = int(probe[0]), int(probe[1])
    return np.frombuffer(p.stdout, "<f4").reshape(-1, ch), sr, ch

def best_lag(a, b, maxlag=3000):
    n = min(len(a), len(b), 1 << 17)
    x = a[:n, 0].astype(np.float64); y = b[:n, 0].astype(np.float64)
    if not np.any(x):
        return 0
    m = 1 << int(np.ceil(np.log2(2 * n)))
    c = np.fft.irfft(np.fft.rfft(y, m) * np.conj(np.fft.rfft(x, m)), m)
    c = np.concatenate([c[-maxlag:], c[:maxlag + 1]])
    return int(np.argmax(c)) - maxlag  # positive: decoded is late

def main():
    src, sr, ch = read_src(sys.argv[1])
    for mp3 in sys.argv[2:]:
        dec, err = decode_ffmpeg(mp3, sr, ch)
        strict = subprocess.run(["mpg123", "-q", "-t", mp3], capture_output=True, text=True).stderr.strip()
        secs = len(src) / sr
        kbps = os.path.getsize(mp3) * 8 / secs / 1000
        lag = best_lag(src, dec)
        d = dec[lag:] if lag >= 0 else np.concatenate([np.zeros((-lag, ch), np.float32), dec])
        n = min(len(src), len(d))
        s = src[:n].astype(np.float64); e = d[:n].astype(np.float64) - s
        snr = 10 * np.log10(np.sum(s ** 2) / max(np.sum(e ** 2), 1e-20)) if np.any(s) else float("nan")
        seg = []
        for i in range(0, n - 1152, 1152):
            ps = np.sum(s[i:i + 1152] ** 2); pe = np.sum(e[i:i + 1152] ** 2)
            if ps > 1e-6 * 1152:
                seg.append(np.clip(10 * np.log10(ps / max(pe, 1e-20)), -10, 80))
        spec = ""
        if np.any(s):
            S = np.abs(np.fft.rfft(s[:, 0])) ** 2; E = np.abs(np.fft.rfft(e[:, 0])) ** 2
            fr = np.fft.rfftfreq(n, 1 / sr)
            parts = []
            for lo, hi in [(0, 1000), (1000, 4000), (4000, 10000), (10000, 16000)]:
                m = (fr >= lo) & (fr < hi)
                if S[m].sum() > 0:
                    parts.append(f"{lo//1000}-{hi//1000}k:{10*np.log10(S[m].sum()/max(E[m].sum(),1e-20)):5.1f}")
            spec = " ".join(parts)
        print(f"{os.path.basename(mp3):32s} {kbps:6.1f} kbps  lag={lag:+5d}  len {len(dec)-len(src):+6d}  "
              f"SNR {snr:5.1f} dB  segSNR {np.mean(seg) if seg else float('nan'):5.1f}  [{spec}]")
        for label, msg in (("ffmpeg", err), ("mpg123", strict)):
            if msg:
                print(f"   {label}: " + msg.replace("\n", "\n   ")[:600])

main()
