#!/usr/bin/env python3
"""Every CBR bitrate and VBR level, ours vs LAME, on the SQAM holdout (PEAQ ODG + kbps).
usage: sweep.py [encoder-binary]   (default: the Rust release build)"""
import os, subprocess, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from peaq_score import score
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENC = sys.argv[1] if len(sys.argv) > 1 else os.path.join(ROOT, "rust/target/release/mp3enc-rust")
items = [x for x in open(os.path.join(ROOT, "out/holdout.txt")).read().strip().split(",") if x]
os.makedirs("/tmp/sweep", exist_ok=True)

def job(a):
    it, opt, who = a
    mp3 = f"/tmp/sweep/{os.path.basename(it)[:-4]}_{who}_{''.join(opt)}.mp3"
    cmd = ["lame", "--silent", *opt, it, mp3] if who == "lame" else [ENC, "-q", *opt, it, mp3]
    subprocess.run(cmd, check=True)
    sr = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=sample_rate", "-of", "csv=p=0", mp3],
                        capture_output=True, text=True).stdout.strip().strip(",").split(",")[0]
    return score(it, [mp3])[0], os.path.getsize(mp3) * 8 / 20 / 1000, sr

settings = [["-b", str(b)] for b in (32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320)] + \
           [["-V", str(v)] for v in range(10)]
print(f"{'setting':8s} {'ours ODG':>9s} {'kbps':>6s} {'kHz':>5s}   {'LAME ODG':>9s} {'kbps':>6s} {'kHz':>5s}   diff")
for opt in settings:
    row = {}
    for who in ("ours", "lame"):
        with ThreadPoolExecutor(8) as ex:
            r = list(ex.map(job, [(it, opt, who) for it in items]))
        rates = sorted({x[2] for x in r})
        row[who] = (sum(x[0] for x in r) / len(r), sum(x[1] for x in r) / len(r), "/".join(str(int(s) // 1000) for s in rates))
    o, l = row["ours"], row["lame"]
    print(f"{' '.join(opt):8s} {o[0]:+9.3f} {o[1]:6.1f} {o[2]:>5s}   {l[0]:+9.3f} {l[1]:6.1f} {l[2]:>5s}   {o[0]-l[0]:+.2f}", flush=True)
