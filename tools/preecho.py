#!/usr/bin/env python3
"""Pre-echo check for testdata/castanets_mono.wav: noise energy in the 1024 samples before each
click (where the source is silent) relative to the click energy. Lower is better.
usage: preecho.py file.mp3 [...]"""
import subprocess, sys, numpy as np, wave
w = wave.open("testdata/castanets_mono.wav"); s = np.frombuffer(w.readframes(10**7), "<i2") / 32767.
sr = 44100
for f in sys.argv[1:]:
    d = np.frombuffer(subprocess.run(["ffmpeg", "-v", "error", "-i", f, "-f", "f32le", "-ac", "1", "-"],
                                     capture_output=True).stdout, "<f4")
    vals = []
    for p in range(sr // 3, len(s) - 4000, sr // 3):
        pre = np.sum(d[p - 1024:p - 16] ** 2) + 1e-20
        click = np.sum(s[p:p + 1024] ** 2)
        vals.append(10 * np.log10(pre / click))
    print(f"{f.split('/')[-1]:32s} pre-echo {np.mean(vals):6.1f} dB (worst {np.max(vals):6.1f})")
