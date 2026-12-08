#!/usr/bin/env python3
"""Generate test WAV files into testdata/ (16-bit PCM unless noted)."""
import os, numpy as np, wave

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "testdata")
os.makedirs(OUT, exist_ok=True)
rng = np.random.default_rng(1234)

def save(name, x, sr, bits=16):
    x = np.clip(x, -1.0, 1.0 - 1.0 / 32768)
    if x.ndim == 1:
        x = x[:, None]
    path = os.path.join(OUT, name)
    if bits == 16:
        data = (x * 32767).astype("<i2").tobytes()
        with wave.open(path, "wb") as w:
            w.setnchannels(x.shape[1]); w.setsampwidth(2); w.setframerate(sr)
            w.writeframes(data)
    else:  # 32-bit float WAV (format 3), written by hand
        data = x.astype("<f4").tobytes()
        ch = x.shape[1]
        fmt = (3).to_bytes(2, "little") + ch.to_bytes(2, "little") + sr.to_bytes(4, "little") \
            + (sr * ch * 4).to_bytes(4, "little") + (ch * 4).to_bytes(2, "little") + (32).to_bytes(2, "little")
        with open(path, "wb") as f:
            f.write(b"RIFF" + (4 + 8 + len(fmt) + 8 + len(data)).to_bytes(4, "little") + b"WAVE")
            f.write(b"fmt " + len(fmt).to_bytes(4, "little") + fmt)
            f.write(b"data" + len(data).to_bytes(4, "little") + data)
    print("wrote", path)

def music(sr, secs):
    """Synthetic 'music': chords with harmonics, bass, hi-hat noise and kick/snare transients."""
    t = np.arange(int(sr * secs)) / sr
    L = np.zeros_like(t); R = np.zeros_like(t)
    chords = [[220, 277.2, 329.6], [196, 246.9, 293.7], [174.6, 220, 261.6], [196, 246.9, 311.1]]
    beat = 0.5
    for i, start in enumerate(np.arange(0, secs, 2.0)):
        seg = (t >= start) & (t < start + 2.0)
        for j, f in enumerate(chords[i % 4]):
            env = np.exp(-(t[seg] - start) * 0.8)
            tone = sum(np.sin(2 * np.pi * f * k * t[seg] + j) / k ** 1.3 for k in range(1, 9))
            pan = 0.3 + 0.2 * j
            L[seg] += 0.08 * env * tone * (1 - pan); R[seg] += 0.08 * env * tone * pan
        bass = 0.25 * np.sin(2 * np.pi * chords[i % 4][0] / 2 * t[seg])
        L[seg] += bass; R[seg] += bass
    for k, start in enumerate(np.arange(0, secs, beat / 2)):
        n0 = int(start * sr)
        hat = rng.standard_normal(int(0.04 * sr)) * np.exp(-np.arange(int(0.04 * sr)) / (0.008 * sr))
        hat = np.diff(hat, prepend=0)  # brighten
        n1 = min(len(t), n0 + len(hat))
        L[n0:n1] += 0.05 * hat[:n1 - n0]; R[n0:n1] += 0.04 * hat[:n1 - n0]
        if k % 4 == 0:  # kick
            m = int(0.15 * sr); tt = np.arange(m) / sr
            kick = 0.6 * np.sin(2 * np.pi * (50 + 100 * np.exp(-tt * 30)) * tt) * np.exp(-tt * 18)
            n1 = min(len(t), n0 + m); L[n0:n1] += kick[:n1 - n0]; R[n0:n1] += kick[:n1 - n0]
        if k % 4 == 2:  # snare / castanet-like click
            m = int(0.1 * sr)
            sn = rng.standard_normal(m) * np.exp(-np.arange(m) / (0.02 * sr)) * 0.35
            n1 = min(len(t), n0 + m); L[n0:n1] += sn[:n1 - n0]; R[n0:n1] += sn[:n1 - n0]
    return np.stack([L, R], 1) * 0.9

sr = 44100
t = np.arange(sr * 4) / sr
save("sine1k_mono.wav", 0.5 * np.sin(2 * np.pi * 1000 * t), sr)
f = 20 * (1000 ** (t / t[-1]))
save("sweep_stereo.wav", np.stack([0.5 * np.sin(2 * np.pi * np.cumsum(f) / sr)] * 2, 1), sr)
save("noise_stereo.wav", rng.standard_normal((sr * 4, 2)) * 0.15, sr)
clicks = np.zeros(sr * 4)
for p in range(0, len(clicks), sr // 3):
    n = np.arange(2000); clicks[p:p + 2000] = 0.8 * np.sin(2 * np.pi * 3000 * n / sr) * np.exp(-n / 150)
save("castanets_mono.wav", clicks, sr)
save("music_stereo.wav", music(sr, 12.0), sr)
save("music_48k_float.wav", music(48000, 6.0), 48000, bits=32)
save("silence_stereo.wav", np.zeros((sr * 2, 2)), sr)
