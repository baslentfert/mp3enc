# MP3 encoder — shared design (Swift + Rust)

Two independent implementations of the same MPEG-1 Layer III encoder:

- `swift/` — Swift package, library `MP3Core` + executable `mp3enc-swift`
- `rust/`  — Cargo crate, library + binary `mp3enc-rust`, **std only, no crates**

Both follow this document so their output is comparable. Constants marked *(tune)*
are starting points; when one implementation retunes them, update this file.

Shared, generated, do not hand-edit: `swift/Sources/MP3Core/Tables.swift`,
`rust/src/tables.rs` (from `tools/gentables.py`; Huffman tables, scalefactor band
tables, exact analysis window). Tests: `tools/gensignals.py` → `testdata/*.wav`;
`tools/compare.py src.wav a.mp3 [b.mp3…]` decodes with ffmpeg + mpg123 and reports
decoder errors, alignment (must be lag 0 thanks to the LAME tag), length, SNR.
`out/lame/` holds LAME reference encodes.

## 0. Scope

- **Low rates are encoded at 32 kHz** (like LAME): when the lowpass (after lp_scale) is
  ≤ resample_lp = 17.5 kHz — CBR stereo ≤ 128 kbps, mono ≤ 64 kbps, VBR V5–V9 — 44.1/48 kHz input
  is first resampled to 32 kHz (polyphase windowed sinc, Kaiser β 8, 64 taps, cutoff
  min(lowpass, 15.5 kHz), centred kernel so no delay is added). Holdout PEAQ: 64 kbps −2.80 → −2.61,
  96 kbps −2.00 → −1.67, 128 kbps −1.09 → −0.80, V5 −1.60 → −1.22 (LAME −2.59 / −1.68 / −0.98 / −1.31).
  Costs bandwidth (~15.5 kHz) but wins on every measured clip set.
- Input: WAV (PCM 8/16/24/32-bit int, 32/64-bit float, WAVE_FORMAT_EXTENSIBLE),
  1–2 channels (more → error). Whole file is loaded into memory as Float/f32
  scaled to **±32768** (i.e. int16 units). **The polyphase filterbank input is divided by
  32768** so the spectrum is in full-scale = 1.0 units, which is what decoders reconstruct
  (global_gain 210 ↔ amplitude 1.0). The attack detector works on the int16-unit PCM. Rates 32000/44100/48000 only (MPEG-1);
  others → clear error. (Swift may additionally decode/resample other inputs via
  AVFoundation — that is Swift-only extra.)
- Output: MPEG-1 Layer III, CBR (`-b kbps`) or VBR (`-V 0..9`, default `-V 2`),
  modes joint stereo (default for stereo), stereo, mono (`-m j|s|m`).
- No CRC, no intensity stereo, no mixed blocks, subblock_gain = 0, no ID3.
- First frame is a Xing/Info frame with a LAME-format extension (gapless delay
  and padding) so ffmpeg trims exactly (compare.py must report `lag=+0 len +0`).

CLI (both): `mp3enc-xxx [-b kbps | -V n] [-m j|s|m] [--lowpass Hz] [--no-tag] [-q] in.wav out.mp3`
Print a one-line summary at the end: frames, avg kbps, seconds, ×realtime.

## 1. Frame pipeline

Per frame (1152 samples/channel = 2 granules × 576):

```
PCM ─► polyphase analysis (32 subbands × 18 per granule)
     ─► block-type decision (attack detector, 1 granule lookahead)
     ─► MDCT (long / start / short / stop) + alias reduction (long only)
     ─► lowpass (MDCT domain)
     ─► psy model per channel  → xmin[band] (allowed noise energy)
     ─► stereo decision per frame (LR vs MS)
     ─► quantization / rate control per granule & channel
     ─► Huffman + side info → bit reservoir writer → frames
```

Granule index g is global (g = 2·frame + gr). Frames needed:
`nFrames = ceil((N + TOTAL_LAG) / 1152)` where N = input samples/channel and
TOTAL_LAG is the measured encoder+decoder delay (§9). Input beyond N is zeros.

## 2. Polyphase analysis filterbank (ISO 11172-3 §C.1.3)

Per channel keep a 512-float FIFO X. For each subband time slot (32 new samples):
shift X by 32 and insert new samples reversed: `X[31-i] = in[i]` (newest at X[0]).
```
Z[i] = C[i]·X[i]                           i = 0..511   (C = Tables enwindow, double)
Y[i] = Σ_{j=0..7} Z[i + 64j]               i = 0..63
S[k] = Σ_{i=0..63} cos((2k+1)(i−16)π/64)·Y[i]   k = 0..31
```
Precompute the 32×64 cosine matrix. 18 slots per granule → `sb[18][32]`.
Before the MDCT, invert odd subbands' odd slots: `if k odd and t odd: sb[t][k] = −sb[t][k]`.

## 3. Block switching

Attack detector on each channel (decision is OR-ed over channels; both channels
always use the same block type — required for MS):

- High-pass: `h[n] = x[n] − 2x[n−1] + x[n−2]`.
- Granule g's MDCT covers PCM roughly `[576(g−1) − 224, 576(g+1) − 224)`; its short windows
  cover ≈ `[576g − 609, 576g + 159)`. Region for g: `start = 576·g − 608`, **four** segments of
  192 samples (k = 0..3, overlapping the next granule's region by one segment so an attack near
  a granule boundary — which also lands in the next block's window slope — makes both blocks
  short) plus the two segments before it (k = −2, −1). `E_k = Σ h²` over the segment (samples
  outside [0,N) are 0). Segment s = 3g + k starts at `192·s − 608`.
- `attack(g) = ∃k∈{0,1,2,3}: E_k > ATTACK_RATIO · max(E_{k−1}, E_{k−2}) and E_k > ATTACK_FLOOR`
  with ATTACK_RATIO = 10, ATTACK_FLOOR = 192 · 40² (int16 units).
- Block types (prev = type(g−1), initially 0):
  - attack(g) → 2 (short)
  - else attack(g+1): prev == 2 ? 2 : 1 (start)
  - else prev == 2 ? 3 (stop) : 0
  (prev == 1 always implies attack(g) so a start is always followed by short.)

## 4. MDCT

Input z[0..35] = [18 slots of granule g−1, 18 slots of granule g] for each subband
(subband samples of the previous granule are kept per channel).

Long (types 0, 1, 3): `X[k] = (1/9) Σ_{n=0..35} w[n]·z[n]·cos(π/72·(2n+19)(2k+1))`, k = 0..17
- type 0: `w[n] = sin(π/36·(n+½))`
- type 1 (start): n<18 `sin(π/36(n+½))`; 18..23 → 1; 24..29 → `sin(π/12(n−18+½))`; 30..35 → 0
- type 3 (stop): 0..5 → 0; 6..11 → `sin(π/12(n−6+½))`; 12..17 → 1; n≥18 `sin(π/36(n+½))`

Short (type 2), windows w = 0,1,2: `y[n] = z[6+6w+n]·sin(π/12(n+½))`, n = 0..11;
`X_w[k] = (1/3) Σ_{n=0..11} y[n]·cos(π/24·(2n+7)(2k+1))`, k = 0..5.

Spectrum layout `xr[576]`:
- long: `xr[18·sb + k]`
- short: first collect `xs[w][j]` with j = 6·sb + k (0..191), then store in
  **bitstream order**: for short band s (bounds `b0 = sfbShort[s]`, `b1 = sfbShort[s+1]`,
  width W): `xr[3·b0 + w·W + (j − b0)] = xs[w][j]`. Huffman coding then simply runs
  over xr in index order; the decoder reorders.

Alias reduction (long types 0,1,3 only), for sb = 1..31, i = 0..7:
```
c = [−0.6, −0.535, −0.33, −0.185, −0.095, −0.041, −0.0142, −0.0037]
cs = 1/√(1+c²), ca = c/√(1+c²)
u = xr[18sb−1−i], d = xr[18sb+i]
xr[18sb−1−i] = u·cs + d·ca ;  xr[18sb+i] = d·cs − u·ca
```

Lowpass: line frequency `f = (i+½)·(fs/2)/576` (long) or `(j+½)·(fs/2)/192` (short).
Lines with f ≥ cutoff → 0; lines in [0.94·cutoff, cutoff) scaled by a cosine taper.
Default cutoffs (Hz) — CBR by kbps **per channel** (stereo: kbps/2, mono: kbps):
≤48: 15000, 56: 15600, 64: 17000, 80: 17500, 96: 18600, 112: 19400, 128: 19700, ≥160: 20500.
VBR: V0 19500, V1 19000, V2 18500, V3 18000, V4 17500, V5 16500, V6 15600,
V7 14800, V8 12500, V9 11000. Clamp to 0.98·fs/2. `--lowpass` overrides.

## 5. Psychoacoustic model (MDCT domain)

Runs on the spectrum that will actually be coded (after lowpass). Bands:
- long: 22 bands = sfb 0..20 (`sfbLong`) + band 21 = `sfbLong[21]..576`
- short: per window, 13 bands = sfb 0..11 (`sfbShort`) + band 12 = `sfbShort[12]..192`

For each band b: width `W_b`, energy `en_b = Σ xr²`, center frequency `f_b`
(mean of its line freqs), `z_b = bark(f_b)`, `bark(f) = 13·atan(0.00076f) + 3.5·atan((f/7500)²)`.

Tonality (long blocks): spectral flatness over a neighbourhood of the band extended by
`max(8, W_b)` lines on each side (clipped to 0..576), so a tone's leakage skirt also counts as
tonal: `p = xr² + 1e-14`, `sfm = 10·log10(geomean(p)/mean(p))`, `t_b = clamp((−sfm − 6)/24, 0, 1)`.
Short blocks: t = 0.
Masking offset: `o_b = t_b·max(29, 14.5 + z_b) + (1−t_b)·6` dB (LAME-like TMN 29 / NMT 6).

Spreading (Schroeder, dz = maskee − masker in bark):
`SF(dz) = 15.81 + 7.5(dz+0.474) − 17.5·√(1+(dz+0.474)²)` dB, ignore if < −60.
`thr_b = norm_b · Σ_j en_j · 10^((SF(z_b − z_j) − o_j)/10)` with `norm_b = 1 / Σ_j 10^(SF(z_b − z_j)/10)`
(ISO model-2 style renormalization; without it thresholds are several dB too high).

Pre-echo control, long blocks (previous granule of this channel also long-type):
`thr_b = min(thr_b, 2·prevThr_b)`; store thr (pre-ATH) for the next granule.
Short blocks, per short band sb, windows in order:
`thr_{sb,w} = max(min(thr_{sb,w}, 2·before), en_{sb,w}·10^(−SHORT_MAX_SNR/10))`, SHORT_MAX_SNR = 30 dB;
`before` = the (limited) threshold of the previous window; for w = 0 the previous granule's last
short window, or if the previous granule was long: `3 · prevThr_L / W_L · W_sb` with L the long band
containing long line `3·(s0+s1)/2` (short lines carry 3× the energy of long lines); no previous → ∞.
The SNR floor matters: without it short granules on music hit the 320 kbps ceiling (1–4 kHz SNR
19 → 8 dB). Castanets V2 pre-echo: −37 dB without the rule, −52.5 dB with it (30 dB floor),
−57.6 dB with a 40 dB floor (but music 1–4k drops to 15 dB). After a short granule there is no
long pre-echo limit for the next granule.

Absolute threshold (f in kHz, f ≥ 0.02):
`ath_dB(f) = 3.64 f^−0.8 − 6.5·e^(−0.6(f−3.3)²) + 0.001 f⁴`;
per-line energy `athLine(f) = 10^((ath_dB(f) + ATH_OFFSET_DB)/10)`, ATH_OFFSET_DB *(tuned)*: VBR −106; CBR depends on kbps per coded channel k:
−106 for k ≤ 48, −160 for k ≥ 64, linear in between. At high CBR rates the ATH zeroed quiet
high bands that PEAQ (and the ear, near the bandwidth edge) misses; −160 gained 0.2–0.3 ODG at
160–256 kbps (192: −0.33 → −0.12). VBR measured much worse with it (the bits must then be paid
for by raising Q_DB everywhere: V2 −0.20 → −0.46 at equal bitrate), so VBR keeps −106
(spectrum in full-scale = 1.0 units; −100.3 would map 96 dB SPL to a full-scale sine, −110 is ~10 dB safer).
`ath_b = W_b · min over band lines of athLine`.

Allowed noise: `xmin_b = max(thr_b, ath_b) · 10^(Q_DB/10)`.
Q_DB: VBR per-level table V0…V9 = −15.5, −12.2, −8.9, −5.6, −2.3, −0.5, 2.0, 3.4, 5.2, 9.8
*(calibrated so each level ≈ the LAME level's bitrate on the holdout set; V5–V9 run at 32 kHz)*; CBR 0.

## 6. Stereo (per frame, stereo input, `-m j`)

- Compute L and R spectra (both granules) and their xmin via §5.
- M = (L+R)/√2, S = (L−R)/√2. In MS mode both M and S use `xminMS_b = min(xminL_b, xminR_b)`
  (noise in M and S each lands half in L and R, so this keeps both within mask).
- `PE = Σ_bands W_b · ½·log2(max(1, en_b / xmin_b))` summed over both granules and channels.
  Choose MS if `PE_MS < PE_LR`. Header mode = joint stereo (01); mode_extension = 2 if MS else 0.
- `-m s`: always LR, header mode 00. `-m m`: downmix (L+R)/2 before encoding, mode 11.

## 7. Quantization & rate control

Quantizer, step parameter q (amplitude `A = 2^(q/4)`):
`ix = floor((|x|/A)^0.75 + 0.4054)`; reconstruction `ix^(4/3)·A`; max ix = 8191.
Relation to the bitstream (MPEG-1):
- long: `q = gg − 210 − m·(sf_b + preflag·pretab_b)`
- short: `q = gg − 210 − 8·subblock_gain_w − m·sf_{b,w}` (subblock_gain = 0)
- m = 2 if scalefac_scale = 0, else 4. Band 21 / short band 12 have no scalefactor.
- `pretab = [0,0,0,0,0,0,0,0,0,0,0,1,1,1,1,2,2,3,3,3,2]`
- sf limits: long sfb 0..10 ≤ 15, 11..20 ≤ 7; short sfb 0..5 ≤ 15, 6..11 ≤ 7.

**Ideal (noise-shaped) quantization** for one granule/channel:
1. For each band (long: 22; short: 3×13) find the largest q ∈ [−210, 45] with
   `noise(q) = Σ (|x| − ix^(4/3)A)² ≤ xmin_b` and no ix > 8191 (binary search; a band
   whose energy ≤ xmin gets q = 45). Call it `q_b`.
2. For m in [2, 4] (scalefac_scale 0, then 1):
   `gg = min(max_{b: q_b < 45} q_b + 210  (bands with energy ≤ xmin are left out; 45 if none),  min_{b has sf}(q_b + 210 + m·sfmax_b),  q_tail + 210 + TAIL_SLACK)`,
   clamp to [0, 255]; TAIL_SLACK = 8 *(tune)* (band 21 / short band 12 are allowed to be noisier).
   `sf_b = clamp(ceil((gg − 210 − q_b)/m), 0, sfmax_b)`.
   Compute gg for m = 2 and m = 4 and use the m with the larger gg (m = 2 on a tie).
3. Long blocks: if every sfb 11..20 has `sf_b ≥ pretab_b`, subtract pretab and set preflag = 1.
4. Quantize all lines with the final (gg, sf); if any ix > 8191, gg += 1 until valid.
Result: `ideal = (gg, sf, scalefac_scale, preflag)` and its bit count `b_i`.

**Fitting a budget** (sf fixed, only gg moves; noise rises uniformly across bands):
- too many bits (`b_i > maxBits`): smallest gg ∈ [gg_ideal, 255] with bits ≤ maxBits (binary search).
- fill (`fillTarget > b_i`): smallest gg ∈ [gg_ideal − 60, gg_ideal] with bits ≤ fillTarget
  and max ix ≤ 8191.
bits = part2 (scalefactors) + part3 (Huffman). Hard limit: part2_3_length ≤ 4095.

**CBR** (frame k, slot S_k bytes = frameBytes − 4 − sideInfoBytes; padding per §8):
- Reservoir R = free bytes available from previous frames (≤ RESV_MAX = 511),
  `resvBits = 8R` at frame start; `meanGr = 8·S_k / 2` bits per granule (all channels).
- Per granule: compute ideal for each channel, `need = Σ b_i`.
  `grant = min(need, meanGr + 0.6·resvBits)` (granule 1 may use all: factor 1.0).
  Channel budget: if need ≤ grant → b_i, else `grant·b_i/need`; clamp ≤ 4095.
  Fill: `over = resvBits + meanGr − need − RESV_MAX·8`; if over > 0 each channel gets
  `fillTarget = b_i + over/nch` (≤ 4095), and its maxBits is `max(budget, fillTarget)`. Then `resvBits += meanGr − actualBitsUsed`.
- The frame's total must satisfy `ceil(bits/8) ≤ R + S_k` (guaranteed by the above; assert).

**Outer loop** (as in ISO/LAME, OUTER_ITER = 8): whenever the budget forced the gain above the
ideal one (CBR: ideal bits > budget; VBR: fit changed the gain), repeat: measure the real noise of
every band, over-noise = Σ max(0, 10·log10(noise/xmin)) dB; give the worst band whose scalefactor
is below its maximum one more scalefactor step; refit the gain (smallest gain ≥ current that fits;
stop if even gain 255 does not fit). Keep the variant with the least over-noise. Holdout ODG:
CBR 128 −1.153 → −1.085, CBR 96 −2.061 → −1.998; saturates around 8 iterations. Retuning the
other parameters with the loop on did not help the holdout.

**VBR**: per granule/channel use ideal; `maxBits = min(4095, 8·(S_320 + R)/(2·nch))`.
After both granules, pick the smallest bitrate index (1..14) with `ceil(bits/8) ≤ R + S_k`
(padding = 0 in VBR). R afterwards = `min(511, R + S_k − ceil(bits/8))`.

## 8. Bitstream

Header (32 bits): `0xFFF` sync, ID=1 (MPEG-1), layer=01, protection=1 (no CRC),
bitrate index (kbps 32,40,48,56,64,80,96,112,128,160,192,224,256,320 → 1..14),
sampling index (44100=0, 48000=1, 32000=2), padding, private=0, mode, mode_ext,
copyright=0, original=1, emphasis=0.
Frame bytes = `floor(144000·kbps/fs) + padding`. CBR padding (44.1 kHz): keep a
remainder accumulator `rem += (144000·kbps) mod fs`; if rem ≥ fs → padding=1, rem −= fs.

Side info (mono 17 bytes, stereo 32 bytes):
```
main_data_begin 9 | private_bits 5 (mono) / 3 (stereo) | scfsi[ch][4] 1 each
for gr, ch: part2_3_length 12 | big_values 9 | global_gain 8 | scalefac_compress 4 |
  window_switching_flag 1 |
  if wsf: block_type 2 | mixed_block_flag 1 (0) | table_select[2] 5 each | subblock_gain[3] 3 each
  else:   table_select[3] 5 each | region0_count 4 | region1_count 3
  preflag 1 | scalefac_scale 1 | count1table_select 1
```
wsf = 1 for block types 1, 2, 3.

Main data per granule, per channel: scalefactors (part2) then Huffman (part3).
- scalefac_compress index c → `slen1 = [0,0,0,0,3,1,1,1,2,2,2,3,3,3,4,4][c]`,
  `slen2 = [0,1,2,3,0,1,2,3,1,2,3,1,2,3,2,3][c]`; choose the c with minimal part2 bits whose
  slen1/slen2 hold the max sf of their groups.
- long: sfb 0..10 in slen1 bits, 11..20 in slen2 bits (11·slen1 + 10·slen2).
  short: for sfb 0..5, for w 0..2 slen1 bits; sfb 6..11 slen2 bits (18·slen1 + 18·slen2).
- scfsi (granule 1 only, both granules long-type i.e. ≠ 2): for groups
  {0–5, 6–10, 11–15, 16–20}, if gr1's sf values equal gr0's → scfsi=1 and gr1 omits that group.
  Applied after quantization (bits saved go back to the reservoir).

Huffman (part3), over xr index order:
- `i = 576; while i > 1 and ix[i−1] == 0 and ix[i−2] == 0: i −= 2`;
  `while i > 3 and ix[i−1..i−4] all ≤ 1: i −= 4` (count1 quadruples); `big_values = i/2`.
- Regions: long (type 0): region boundaries at `sfbLong[r0+1]` and `sfbLong[r0+r1+2]`,
  clipped to 2·big_values; r0 ∈ 0..15, r1 ∈ 0..7, r0+r1+2 ≤ 22. Search all (r0, r1) for the
  minimum bits (precompute per-sfb costs per table). Window switching (types 1,2,3):
  region0 = lines 0..35, region1 = rest (no region2).
- Table per region by its max value v: v = 0 → table 0 (no bits). Otherwise the cheapest of all
  tables that can code v: {1,2,3,5,6,7,8,9,10,11,12,13,15} with `xlen − 1 ≥ v` (13 and 15 have
  xlen 16 → up to 15 without escape) and 16..31 with `15 + 2^linbits − 1 ≥ v` (escape tables are
  sometimes cheapest even for v ≤ 15). In the region search, track per table how many sfbs it
  cannot code instead of adding ∞ to a prefix sum — otherwise a table unusable in a low sfb is
  wrongly excluded from higher regions (this cost Swift ~10% of the bits on long blocks).
- Pair (x, y) in table t: if linbits > 0 clamp to 15 for the index; code at index
  `x'·xlen + y'`; emit `code (lens bits)`, then for x: `linbits` bits of x−15 if t has linbits and x ≥ 15,
  sign bit if x ≠ 0; then the same for y.
- count1: quadruples (v,w,x,y) ∈ {0,1}, index `8v+4w+2x+y`, table 32 (A) or 33 (B), whichever is
  cheaper (count1table_select); after each code, sign bits for its non-zero values in order.
- part2_3_length must be exactly the bits written (decoders decode count1 until it runs out).

Reservoir writer: keep the whole output in memory. Maintain a list of "free" byte positions in
already-written frames' main-data slots (oldest first, capped to the newest 511). For frame k:
`main_data_begin = R = len(free)`; write its main data (padded to a whole byte) first into those
R positions, then sequentially into its own slot; unused slot bytes become free positions; bytes
that drop out of the 511 cap stay zero (ancillary data).

## 9. Xing/Info + LAME tag, gapless

Frame 0 is an empty frame (all-zero side info and main data) with the same sample rate & mode;
bitrate: CBR → the stream bitrate; VBR → 128 kbps; in both cases bumped up to the first bitrate
whose frame holds `4 + sideInfo + 156` bytes (at 32 kbps the tag would not fit). At offset `4 + sideInfoBytes`:
`"Xing"` (VBR) / `"Info"` (CBR), u32be flags = 0x0F, u32be frames (audio frames, excluding this one),
u32be bytes (whole stream including this frame), 100-byte TOC
(`toc[i] = min(255, floor(256·offset(frame floor(i·nFrames/100)) / bytes))`, offsets from file start),
u32be quality (VBR: V·10, CBR: 0). Then the 36-byte LAME extension:
```
[0..8]   encoder string, 9 bytes: "LAMESwift" / "LAMERust " (ffmpeg only reads delays when it starts "LAME")
[9]      (revision 0 << 4) | method (1 = CBR, 4 = VBR)
[10]     lowpass / 100
[11..18] replay gain: zeros
[19]     flags/ATH: 0
[20]     bitrate: CBR kbps, VBR minimum 32 (clamp 255)
[21..23] 12-bit encoder delay | 12-bit padding
[24]     misc: source sample rate bits 6–7 (0 = 32k, 1 = 44.1k, 2 = 48k)
[25]     mp3 gain: 0
[26..27] preset/surround: 0
[28..31] music length = bytes (u32be, same as above)
[32..33] music CRC: CRC-16/ARC over all bytes after frame 0
[34..35] tag CRC: CRC-16/ARC over the frame's bytes before this field
```
CRC-16/ARC: reflected poly 0xA001, init 0: `crc = (crc >> 8) ^ T[(crc ^ byte) & 0xFF]`.

Gapless: ffmpeg keeps decoded samples [start_pad + 529, nFrames·1152 − end_pad + 529).
Measure TOTAL_LAG once (encode a click, decode with `--no-tag` via ffmpeg, find its position):
`start_pad = TOTAL_LAG − 529` (prepend zeros to the input if that would be negative),
`end_pad = nFrames·1152 − start_pad − N`. Measured (Swift): **TOTAL_LAG = 1057** → start_pad = 528, no prepending needed.

## 10. Verification checklist

1. `python3 tools/gensignals.py` once.
2. Unit tests: Huffman count == bits actually written for random ix vectors (all block types);
   bit writer; CRC-16/ARC("123456789") == 0xBB3D.
3. Every `testdata/*.wav` at `-b 128`, `-b 320`, `-V 0`, `-V 2`, `-V 5`, `-m s`, `-m m`:
   compare.py must show **no ffmpeg/mpg123 messages**, `lag=+0 len +0`, sane SNR.
4. Quality vs `out/lame/*`: at equal bitrate aim for segSNR ≥ LAME − 3 dB (SNR is only a
   sanity proxy — psychoacoustic encoders deliberately lose SNR). Listen to music_stereo and
   castanets_mono (no pre-echo smear, no warbling).
5. Speed: release build should run well above 20× realtime.

## 11. Pitfalls found while building (Swift)

- Per-channel quantizer state: keep |xr| and |xr|^0.75 per granule/channel. A shared buffer
  gets overwritten by channel 1's ideal pass before channel 0's budget fit (stereo collapses).
- In CBR fill, `maxBits` must be raised to the fill target, or the fill never happens.
- When disabling a multiplicative limit for a test, `1e30 · 0` is still 0 — an earlier
  "rule does not help" conclusion came from exactly that (found by the Rust implementation).
- subblock_gain was tried (gain follows the coarsest short window, finer windows get
  subblock_gain, iterated with the band limits): used in 25–75% of short granules but PEAQ on
  the SQAM holdout unchanged (CBR 128 −1.157 vs −1.153, V2 identical) and castanets pre-echo
  slightly worse. Our per-band, per-window scalefactors already shape the noise; subblock_gain
  only re-signals the same steps. Not kept.
- An FFT-based psy model (ISO model 2 style: 1024 / 3×256-point Hann FFTs aligned with the
  MDCT block, ⅓-bark partitions, unpredictability tonality, SMR mapped onto the MDCT bands) was
  built and tuned on SQAM: holdout J −3.15 vs −2.93 for the MDCT model. Not merged; the code is
  on branch `experiment/fft-psy`.
- Tunable rounding / dead zone (ix = floor(v + adj), v < zero_cut → 0) was tuned on SQAM
  together with cbr_q, tilt, nmt and tmn: no move improved anything; ISO's 0.4054 stays.
- From the LAME 3.100 study (third_party/lame, not in git): LAME's 3×/1.5× steeper spreading
  (retuned: holdout J −2.95 vs −2.82), ms_bias 1.0 (worse), multi-band / quadratic outer loop
  (worse or noise), ATH without ×width (mixed: better at 128, worse at 96) did not transfer.
  The 32 kHz encoding at low CBR rates did (see §0).
- Real-audio clips for tuning: `testdata/real_horn.wav`, `testdata/real_speech.wav`;
  `tools/preecho.py out.mp3` measures pre-echo on castanets_mono (LAME V2: −60 dB).
