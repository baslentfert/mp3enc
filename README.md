# mp3encoder

Een eigen MPEG-1 Layer III (MP3) encoder, helemaal zelf geschreven, in twee talen:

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

### Resultaten Swift vs LAME 3.100 (SNR in dB, hoger = minder ruis)

| clip | Swift | LAME |
|---|---|---|
| hoorngeschal, CBR 128 | 32.0 | 25.7 |
| spraak, CBR 128 | 24.2 | 25.6 |
| hoorngeschal, V2 | 41.7 @ 155 kbps | 42.9 @ 124 kbps |
| spraak, V2 | 30.6 @ 116 kbps | 31.2 @ 100 kbps |
| castagnetten V2, pre-echo (lager = beter) | −52.5 dB @ 34 kbps | −60.1 dB @ 47 kbps |
| castagnetten CBR 128, pre-echo | −44.8 dB | −52.7 dB |

Snelheid (Swift, release, Apple Silicon): ±150× realtime voor stereo.

## Mappen

- `tools/gentables.py` genereert de tabellen uit de standaard (Huffman, schaalfactorbanden,
  analysevenster) voor zowel Swift als Rust, uit `reference/` (shine- en FFmpeg-bronnen).
- `reference/` bevat alleen bronmateriaal voor de tabellen; het wordt niet meegecompileerd.
