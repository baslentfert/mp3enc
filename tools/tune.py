#!/usr/bin/env python3
"""Tune the Rust encoder's perceptual parameters (rust/src/tuning.rs) on PEAQ ODG.

usage: tune.py [--rounds N] [--rates 96,128] [--holdout a.wav,b.wav] train1.wav train2.wav ...

Objective: at fixed CBR bitrates, mean ODG over all items plus extra weight on the worst
quarter (critical items matter most for codecs). Coordinate search: each parameter is moved
by +/- its step; improvements are kept and the step grows, otherwise it shrinks.
Results are appended to out/tune/log.jsonl; the best set is printed as an MP3_TUNE string.
"""
import argparse, json, os, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENC = os.environ.get("ENC", os.path.join(ROOT, "rust", "target", "release", "mp3enc-rust"))
PEAQ_DIR = os.path.join(ROOT, "third_party", "peaq-bin")
OUT = os.path.join(ROOT, "out", "tune")

PARAMS = {
    # name: (current default in rust/src/tuning.rs, step, min, max)
    "ath":          (-106.0, 4.0, -130.0, -90.0),
    "ath_hi":       (-160.0, 12.0, -200.0, -90.0),
    "ath_k0":       (48.0, 8.0, 16.0, 120.0),
    "ath_k1":       (64.0, 8.0, 24.0, 160.0),
    "tmn":          (30.8, 3.0, 12.0, 40.0),
    "tmn_bark":     (12.5, 2.0, 5.0, 30.0),
    "nmt":          (13.125, 1.5, 0.0, 20.0),
    "ton_lo":       (5.4, 2.0, 0.0, 15.0),
    "ton_range":    (27.6, 6.0, 6.0, 60.0),
    "ton_ext":      (27, 4, 0, 48),
    "long_echo":    (2.25, 1.0, 1.0, 20.0),
    "short_echo":   (3.9, 1.0, 1.0, 20.0),
    "short_snr":    (27.6, 4.0, 10.0, 60.0),
    "tail_slack":   (8, 4, 0, 24),
    "attack_ratio": (2.0, 0.5, 1.2, 40.0),
    "ms_bias":      (1.25, 0.1, 0.5, 1.6),
    "cbr_q":        (-6.972, 3.0, -20.0, 10.0),
    "resv_frac":    (0.6, 0.15, 0.1, 1.0),
    "lp_scale":     (1.024, 0.04, 0.8, 1.1),
    "tilt":         (0.95, 0.3, -2.0, 3.0),
}
INT_PARAMS = {"ton_ext", "tail_slack"}


FIXED = ""
# VBR rates ("V2"): ODG penalty per kbps above the starting bitrate. Only increases count:
# rewarding savings let the search trade quality for size.
BITPEN = 0.006


def spec(p):
    s = ",".join(f"{k}={v}" for k, v in sorted(p.items()))
    return f"{FIXED},{s}" if FIXED else s


def to48k(src, dst):
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", src, "-ar", "48000", "-ac", "2",
                    "-c:a", "pcm_s16le", dst], check=True)


class Evaluator:
    def __init__(self, items, rates, tmp):
        self.items, self.rates, self.tmp = items, rates, tmp
        self.refs = {}
        for i, item in enumerate(items):
            ref = os.path.join(tmp, f"ref{i}.wav")
            to48k(item, ref)
            self.refs[item] = ref
        self.counter = 0

    def one(self, job):
        item, rate, params, tag = job
        mp3 = os.path.join(self.tmp, f"{tag}.mp3")
        dec = os.path.join(self.tmp, f"{tag}.wav")
        env = dict(os.environ, MP3_TUNE=spec(params))
        opt = ["-V", rate[1:]] if str(rate).startswith("V") else ["-b", str(rate)]
        subprocess.run([ENC, "-q", *opt, item, mp3], check=True, env=env)
        kbps = os.path.getsize(mp3) * 8 / 20 / 1000
        to48k(mp3, dec)
        out = subprocess.run([os.path.join(PEAQ_DIR, "peaq"), self.refs[item], dec], capture_output=True,
                             text=True, env=dict(os.environ, GST_PLUGIN_PATH=PEAQ_DIR)).stdout
        os.remove(mp3); os.remove(dec)
        return float(next(l for l in out.splitlines() if l.startswith("Objective Difference Grade")).split(":")[1]), kbps

    def score(self, params):
        jobs = []
        for item in self.items:
            for rate in self.rates:
                self.counter += 1
                jobs.append((item, rate, params, f"j{self.counter}"))
        with ThreadPoolExecutor(os.cpu_count()) as ex:
            res = list(ex.map(self.one, jobs))
        odgs = [r[0] for r in res]
        worst = sorted(odgs)[:max(1, len(odgs) // 4)]
        j = sum(odgs) / len(odgs) + 0.5 * sum(worst) / len(worst)
        vbr = [r[1] for r, job in zip(res, jobs) if str(job[1]).startswith("V")]
        if vbr:
            kbps = sum(vbr) / len(vbr)
            if not hasattr(self, "base_kbps"):
                self.base_kbps = kbps
            j -= 1.5 * BITPEN * max(0.0, kbps - self.base_kbps) * len(vbr) / len(jobs)  # J ≈ 1.5 × mean ODG
            print(f"    kbps {kbps:.1f} (start {self.base_kbps:.1f})", flush=True)
        return j, odgs


def clamp(name, v):
    _, _, lo, hi = PARAMS[name]
    v = min(max(v, lo), hi)
    return int(round(v)) if name in INT_PARAMS else round(v, 4)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--rounds", type=int, default=4)
    ap.add_argument("--rates", default="96,128")
    ap.add_argument("--start", default="", help="MP3_TUNE string to start from")
    ap.add_argument("--fixed", default="", help="extra MP3_TUNE settings that are not tuned, e.g. psy_fft=1")
    ap.add_argument("--params", default="", help="comma-separated subset of parameters to tune")
    ap.add_argument("--holdout", default="", help="comma-separated items scored only before/after")
    ap.add_argument("files", nargs="+")
    a = ap.parse_args()
    files = a.files
    holdout = [h for h in a.holdout.split(",") if h]
    rates = [r if r.startswith("V") else int(r) for r in a.rates.split(",")]
    global FIXED
    FIXED = a.fixed
    names = [n for n in a.params.split(",") if n] or list(PARAMS)
    os.makedirs(OUT, exist_ok=True)
    log = open(os.path.join(OUT, "log.jsonl"), "a")

    params = {k: v[0] for k, v in PARAMS.items()}
    for item in filter(None, a.start.split(",")):
        k, v = item.split("=")
        params[k] = clamp(k, float(v))
    steps = {k: v[1] for k, v in PARAMS.items()}

    with tempfile.TemporaryDirectory() as tmp:
        train = Evaluator(files, rates, tmp)
        test = Evaluator(holdout, rates, tmp) if holdout else None
        best, odgs = train.score(params)
        base_test = test.score(params)[0] if test else None
        print(f"start: train J={best:+.4f} mean ODG={sum(odgs)/len(odgs):+.4f}"
              + (f"  holdout J={base_test:+.4f}" if test else ""), flush=True)
        t0 = time.time()
        for rnd in range(a.rounds):
            improved = False
            for name in names:
                for sign in (+1, -1):
                    cand = dict(params)
                    cand[name] = clamp(name, params[name] + sign * steps[name])
                    if cand[name] == params[name]:
                        continue
                    j, odgs = train.score(cand)
                    log.write(json.dumps({"round": rnd, "param": name, "value": cand[name], "J": j}) + "\n")
                    log.flush()
                    if j > best + 0.002:
                        print(f"  r{rnd} {name:12s} {params[name]!s:>7} -> {cand[name]!s:<7} J {best:+.4f} -> {j:+.4f}"
                              f"   ({time.time() - t0:.0f}s)", flush=True)
                        best, params = j, cand
                        steps[name] *= 1.5
                        improved = True
                        break
                else:
                    steps[name] *= 0.6
            if not improved:
                break
        print(f"\nbest train J={best:+.4f}")
        if test:
            print(f"holdout J: {base_test:+.4f} -> {test.score(params)[0]:+.4f}")
        changed = {k: v for k, v in params.items() if v != PARAMS[k][0]}
        print("MP3_TUNE=\"" + spec(changed) + "\"")


if __name__ == "__main__":
    main()
