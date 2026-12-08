# mp3encoder

Een eigen MPEG-1 Layer III (MP3) encoder, helemaal zelf geschreven, in twee talen
(de Rust-versie schrijft bij lage bitrates ook MPEG-2 LSF, 16–24 kHz):

| | Swift | Rust |
|---|---|---|
| map | `swift/` (library `MP3Core` + CLI `mp3enc-swift`) | `rust/` (crate + CLI `mp3enc-rust`, alleen std) |
| bouwen | `swift build -c release --package-path swift` | `cargo build --release --manifest-path rust/Cargo.toml` |
| tests | `swift test --package-path swift` | `cargo test --manifest-path rust/Cargo.toml` |
| extra | leest alles wat macOS kan decoderen (FLAC, AIFF, M4A, MP3, elke sample rate) en schrijft `.m4a` via Apple's AAC-encoder | — |

Beide volgen hetzelfde ontwerp: **[DESIGN.md](DESIGN.md)**.

## Gebruik

```
mp3enc-swift [-b kbps | -V 0-9] [-m j|s|m] [--lowpass Hz] [--no-tag] [-q] invoer uitvoer.mp3
mp3enc-rust  (zelfde opties, invoer alleen WAV)

  -b 128      constante bitrate (32 … 320 kbps)
  -V 2        variabele bitrate, 0 = beste kwaliteit … 9 = kleinste (standaard -V 2)
  -m j|s|m    joint stereo (standaard), stereo, mono
  --lowpass   lowpassfrequentie in Hz
  --resample  (alleen Rust) codeer op deze samplerate (16000 … 48000, ≤ invoer)
  --no-tag    geen Xing/LAME-infoframe (dan geen gapless-info)
```

Voorbeelden:

```
swift/.build/release/mp3enc-swift -V 0 album.flac album.mp3
swift/.build/release/mp3enc-swift -b 320 opname.wav opname.mp3
swift/.build/release/mp3enc-swift -V 2 opname.wav opname.m4a     # AAC via macOS
```

## Wat zit erin

- Polyphase analysefilterbank (ISO 11172-3, exacte venstertabel), MDCT met lange, start-, korte en stopvensters, alias-reductie
- Transiëntdetectie met één granule vooruitkijken → korte blokken tegen pre-echo
- Psychoakoestisch model in het MDCT-domein: bark-spreiding (Schroeder) met renormalisatie,
  tonaliteit via spectrale vlakheid, absolute gehoordrempel, pre-echo-controle
- Joint stereo: per frame M/S of L/R op basis van perceptuele entropie
- Ruisgevormde quantisatie: per band de grofste stap die onder de maskeringsdrempel blijft →
  schaalfactoren, `scalefac_scale`, `preflag`, `scfsi`
- CBR met bit reservoir (tot 511 bytes) en VBR (kleinste frame-bitrate per frame)
- Huffman-codering met een optimale keuze van regio-indeling en tabellen
- Xing/Info-frame met LAME-tag: seek-tabel, encoder delay/padding (sample-exact gapless), CRC's

## Testen

```
python3 tools/gensignals.py                       # testsignalen → testdata/
tools/encode_all.sh <encoder> out/<map> [wavs]    # -b 128, -b 320, -V 0, -V 2, -V 5
python3 tools/compare.py bron.wav a.mp3 [b.mp3 …] # decodeert met ffmpeg + mpg123: fouten, uitlijning, SNR
python3 tools/preecho.py out/…/castanets_mono_*.mp3
```

`compare.py` moet voor elk bestand `lag=+0 len +0` tonen (gapless klopt sample-exact) en
geen ffmpeg/mpg123-meldingen. SNR is alleen een grove maat: een psychoakoestische encoder
laat bewust ruis toe waar je die niet hoort.

### Resultaten vs LAME 3.100

PEAQ (GstPEAQ, ODG: 0 = onhoorbaar … −4 = zeer storend) op 16 EBU SQAM-fragmenten die niet
voor het afstemmen zijn gebruikt. Swift en Rust geven (vrijwel) identieke uitvoer.

| modus | deze encoder | LAME |
|---|---|---|
| CBR 32 | −2.53 | −3.51 |
| CBR 40 | −2.49 | −2.66 |
| CBR 48 | −2.32 | −3.58 |
| CBR 56 | −2.30 | −3.66 |
| CBR 64 | −2.16 | −2.59 |
| CBR 80 | −1.93 | −2.30 |
| CBR 96 | −1.67 | −1.68 |
| CBR 112 | −1.18 | −1.51 |
| CBR 128 | −0.68 | −0.98 |
| CBR 160 | −0.38 | −0.37 |
| CBR 192 | −0.12 | −0.03 |
| CBR 224 | −0.01 | +0.05 |
| CBR 256 | +0.04 | −0.03 |
| CBR 320 | +0.04 | −0.01 |
| V0 | −0.09 @ 224 | +0.01 @ 224 |
| V1 | −0.11 @ 195 | −0.01 |
| V2 | −0.20 @ 168 | −0.12 |
| V3 | −0.41 @ 144 | −0.27 |
| V4 | −0.84 @ 121 | −0.63 |
| V5 | −1.22 @ 96 | −1.31 @ 97 |
| V6 | −1.40 @ 81 | −1.86 |
| V7 | −1.58 @ 74 | −1.90 |
| V8 | −1.84 @ 66 | −1.86 |
| V9 | −2.07 @ 50 | −2.26 |

CBR 96–128 kbps en V5 coderen op 32 kHz; CBR ≤ 80 kbps en V6–V9 als MPEG-2 LSF op 16–24 kHz
(Rust; Swift volgt — tot dan geven Swift en Rust daar verschillende uitvoer, de tabel toont Rust). Bij 192/224 kbps ligt LAME nog ±0.06–0.09 voor.

Afstemmen: `tools/tune.py` (coördinaatzoektocht op PEAQ, met aparte testset), `tools/peaq_score.py`, `tools/sweep.py` (alle standen vs LAME).

Snelheid (release, Apple Silicon): Swift ±150×, Rust ±250× realtime voor stereo.

## Mappen

- `tools/gentables.py` genereert de tabellen uit de standaard (Huffman, schaalfactorbanden,
  analysevenster) voor zowel Swift als Rust, uit `reference/` (shine- en FFmpeg-bronnen).
- `reference/` bevat alleen bronmateriaal voor de tabellen; het wordt niet meegecompileerd.
