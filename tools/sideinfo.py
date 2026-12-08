#!/usr/bin/env python3
"""Dump / diff MPEG-1 Layer III side info.  usage: sideinfo.py a.mp3 [b.mp3]  (diff mode prints first differences)"""
import sys
BR = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320]
SR = [44100, 48000, 32000]

class Bits:
    def __init__(self, b, pos=0): self.b, self.p = b, pos * 8
    def r(self, n):
        v = 0
        for _ in range(n):
            v = (v << 1) | ((self.b[self.p >> 3] >> (7 - (self.p & 7))) & 1); self.p += 1
        return v

def frames(path):
    d = open(path, "rb").read(); o = 0; out = []
    while o + 4 <= len(d):
        h = d[o:o + 4]
        if h[0] != 0xFF or (h[1] & 0xE0) != 0xE0: raise SystemExit(f"lost sync at {o}")
        br, sr, pad, mode = BR[h[2] >> 4], SR[(h[2] >> 2) & 3], (h[2] >> 1) & 1, h[3] >> 6
        size = 144000 * br // sr + pad
        nch = 1 if mode == 3 else 2
        b = Bits(d, o + 4)
        fr = {"br": br, "ms": (h[3] >> 5) & 1, "mdb": b.r(9)}
        b.r(5 if nch == 1 else 3); b.r(4 * nch)
        g = []
        for gr in range(2):
            for ch in range(nch):
                e = dict(p23=b.r(12), bv=b.r(9), gg=b.r(8), sfc=b.r(4))
                if b.r(1):
                    e["bt"] = b.r(2); b.r(1); e["ts"] = (b.r(5), b.r(5)); e["sbg"] = (b.r(3), b.r(3), b.r(3))
                else:
                    e["bt"] = 0; e["ts"] = (b.r(5), b.r(5), b.r(5)); e["reg"] = (b.r(4), b.r(3))
                e["pre"], e["scs"], e["c1"] = b.r(1), b.r(1), b.r(1)
                g.append(e)
        fr["g"] = g
        out.append(fr); o += size
    return out[1:]  # skip Info frame

a = frames(sys.argv[1])
if len(sys.argv) == 2:
    for i, f in enumerate(a): print(i, f)
else:
    b = frames(sys.argv[2]); shown = 0
    for i, (x, y) in enumerate(zip(a, b)):
        for k, (gx, gy) in enumerate(zip(x["g"], y["g"])):
            if gx != gy or x["ms"] != y["ms"]:
                print(f"frame {i} gr/ch {k} ms {x['ms']}/{y['ms']}\n  A {gx}\n  B {gy}"); shown += 1
        if shown >= 6: break
    same = sum(x == y for x, y in zip(a, b))
    print(f"{same}/{len(a)} frames identical")
