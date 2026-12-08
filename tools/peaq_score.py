#!/usr/bin/env python3
"""PEAQ (GstPEAQ, basic version) Objective Difference Grade for encoded files.

usage: peaq_score.py source.wav enc1.mp3 [enc2.mp3 ...]   (runs in parallel)
ODG: 0 = imperceptible ... -4 = very annoying. Both signals are resampled to 48 kHz
(PEAQ requires it) and aligned by ffmpeg's gapless trimming.
"""
import os, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "third_party", "peaq-bin")
ENV = dict(os.environ, GST_PLUGIN_PATH=BIN)

def to48k(src, dst):
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", src, "-ar", "48000", "-ac", "2",
                    "-c:a", "pcm_s16le", dst], check=True)

def odg(ref48, enc, tmp):
    dec = os.path.join(tmp, os.path.basename(enc) + ".wav")
    to48k(enc, dec)
    out = subprocess.run([os.path.join(BIN, "peaq"), ref48, dec], capture_output=True, text=True, env=ENV).stdout
    for line in out.splitlines():
        if line.startswith("Objective Difference Grade:"):
            return float(line.split(":")[1])
    raise RuntimeError("peaq failed for " + enc + ": " + out)

def score(source, encoded, jobs=os.cpu_count()):
    with tempfile.TemporaryDirectory() as tmp:
        ref = os.path.join(tmp, "ref.wav")
        to48k(source, ref)
        with ThreadPoolExecutor(jobs) as ex:
            return list(ex.map(lambda e: odg(ref, e, tmp), encoded))

if __name__ == "__main__":
    src, encs = sys.argv[1], sys.argv[2:]
    for e, g in zip(encs, score(src, encs)):
        kbps = os.path.getsize(e) * 8 / 1000 / float(subprocess.run(
            ["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", src],
            capture_output=True, text=True).stdout)
        print(f"{os.path.basename(e):34s} {kbps:6.1f} kbps   ODG {g:+.3f}")
