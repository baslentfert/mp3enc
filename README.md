# mp3encoder

Een eigen MPEG-1 Layer III (MP3) encoder, helemaal zelf geschreven, in meerdere talen
(bij lage bitrates ook MPEG-2 LSF, 16–24 kHz):

| taal | map | bouwen | tests | bijzonderheden |
|---|---|---|---|---|
| Swift | `swift/` (library `MP3Core` + CLI `mp3enc-swift`) | `swift build -c release --package-path swift` | `swift test -c release --package-path swift` | leest alles wat macOS kan decoderen (FLAC, AIFF, M4A, MP3, elke sample rate) en schrijft `.m4a` via Apple's AAC-encoder |
| Rust | `rust/` (crate + CLI `mp3enc-rust`, alleen std) | `cargo build --release --manifest-path rust/Cargo.toml` | `cargo test --manifest-path rust/Cargo.toml` | referentie; ook WebAssembly (`web/`) |
| Go | `go/` (package `mp3` + CLI `mp3enc-go`, alleen standaardbibliotheek) | `go build -C go -o bin/mp3enc-go ./cmd/mp3enc-go` | `go test -C go ./...` | bit-identiek aan Rust (op de encodernaam in de LAME-tag na) |
| Kotlin | `kotlin/` (Gradle: module `lib` + CLI `mp3enc-kt`, JVM 17, geen libraries) | `cd kotlin && ./gradlew :cli:installDist` (of `:cli:fatJar`) | `cd kotlin && ./gradlew check` | bit-identiek aan Rust (op de encodernaam na); bruikbaar op Android |
| C++ | `cpp/` (C++20: static library `mp3enc` + C-ABI `mp3enc.h` + CLI `mp3enc-cpp`, alleen standaardbibliotheek) | `cmake -S cpp -B cpp/build && cmake --build cpp/build` | `cpp/build/mp3enc-tests` (of `ctest --test-dir cpp/build`); met ASan/UBSan: `-DMP3ENC_SANITIZE=ON` | bit-identiek aan Rust (op de encodernaam na); `-ffp-contract=off`, geen fast-math |
| C# | `csharp/` (library `Mp3Encoder` + CLI `mp3enc-cs` + xUnit-tests, .NET 10, geen packages) | `dotnet build -c Release csharp/Mp3Encoder.slnx` ¹ | `dotnet test csharp/Mp3Encoder.slnx` ¹ | bit-identiek aan Rust (op de encodernaam na); native binary via `dotnet publish -c Release -r osx-arm64 -p:PublishAot=true csharp/mp3enc-cs` |

¹ Staat `dotnet` niet in je PATH, gebruik dan het volledige pad, bijv. `/usr/local/share/dotnet/dotnet`. De CLI
staat daarna in `csharp/mp3enc-cs/bin/Release/net10.0/mp3enc-cs`.

Alle volgen hetzelfde ontwerp: **[DESIGN.md](DESIGN.md)**.

## Gebruik

```
mp3enc-swift [-b kbps | -V 0-9] [-m j|s|m] [--lowpass Hz] [--resample Hz] [--no-tag] [-q] invoer uitvoer.mp3
mp3enc-rust  (zelfde opties, invoer alleen WAV)
mp3enc-go    (zelfde opties, invoer alleen WAV)
mp3enc-kt    (zelfde opties, invoer alleen WAV; kotlin/cli/build/install/mp3enc-kt/bin/mp3enc-kt
              of java -jar kotlin/cli/build/libs/mp3enc-kt.jar)
mp3enc-cpp   (zelfde opties, invoer alleen WAV; cpp/build/mp3enc-cpp)
mp3enc-cs    (zelfde opties, invoer alleen WAV; csharp/mp3enc-cs/bin/Release/net10.0/mp3enc-cs)

  -b 128      constante bitrate (8 … 320 kbps; 8/16/24/144 alleen als MPEG-2 LSF)
  -V 2        variabele bitrate, 0 = beste kwaliteit … 9 = kleinste (standaard -V 2)
  -m j|s|m    joint stereo (standaard), stereo, mono
  --lowpass   lowpassfrequentie in Hz
  --resample  codeer op deze samplerate (16000 … 48000, ≤ invoer)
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
voor het afstemmen zijn gebruikt. Swift geeft (vrijwel) identieke uitvoer als Rust; Go, Kotlin, C++ en C# zijn
bit-identiek aan Rust.

**Lees dit als een meting, niet als een eindoordeel.** PEAQ is een rekenmodel van het gehoor, de encoder
is erop afgestemd, en de testset is klein (vooral solo-instrumenten en spraak). Daarmee is aangetoond dat
de encoder op deze maat gelijkwaardig is aan LAME, niet dat hij beter klinkt; dat vraagt een blinde
luistertest op breder materiaal. PEAQ is bij lage bitrates bovendien minder betrouwbaar en beloont daar
een smallere bandbreedte.

| modus | deze encoder | LAME |
|---|---|---|
| CBR 32 | −2.53 | −3.51 |
| CBR 40 | −2.48 | −2.66 |
| CBR 48 | −2.30 | −3.58 |
| CBR 56 | −2.27 | −3.66 |
| CBR 64 | −2.12 | −2.59 |
| CBR 80 | −1.83 | −2.30 |
| CBR 96 | −1.42 | −1.68 |
| CBR 112 | −1.02 | −1.51 |
| CBR 128 | −0.66 | −0.98 |
| CBR 160 | −0.34 | −0.37 |
| CBR 192 | −0.10 | −0.03 |
| CBR 224 | +0.00 | +0.05 |
| CBR 256 | +0.04 | −0.03 |
| CBR 320 | +0.04 | −0.01 |
| V0 | +0.04 @ 229 | +0.01 @ 224 |
| V1 | +0.02 @ 195 | −0.01 @ 191 |
| V2 | −0.05 @ 164 | −0.12 @ 162 |
| V3 | −0.22 @ 146 | −0.27 @ 143 |
| V4 | −0.46 @ 124 | −0.63 @ 122 |
| V5 | −0.81 @ 98 | −1.31 @ 97 |
| V6 | −1.28 @ 82 | −1.86 @ 81 |
| V7 | −1.43 @ 76 | −1.90 @ 74 |
| V8 | −1.70 @ 67 | −1.86 @ 66 |
| V9 | −2.04 @ 51 | −2.26 @ 50 |

CBR 96–128 kbps en V5 coderen op 32 kHz; CBR ≤ 80 kbps en V6–V9 als MPEG-2 LSF op 16–24 kHz. Bij 192/224 kbps ligt LAME nog ±0.05 voor; alle andere standen scoren op PEAQ gelijk of hoger.

**Testmateriaal en meetgereedschap zitten niet in deze repo** (`testdata/` en `third_party/` staan in
`.gitignore`):
- EBU SQAM (Tech 3253) haal je zelf bij de EBU; de licentie staat alleen niet-commercieel onderzoek toe,
  dus het mag niet worden meegeleverd. De verdeling over afstemmen en meten staat in
  `tools/sqam_split/` (kopieer naar `out/`; de fragmenten als WAV in `testdata/corpus/`).
- PEAQ: [GstPEAQ](https://github.com/HSU-ANT/gstpeaq) (GPL), zelf te bouwen in `third_party/peaq-bin/`.
- LAME 3.100 voor de vergelijking: de `lame`-CLI (bijv. via Homebrew).

Afstemmen: `tools/tune.py` (coördinaatzoektocht op PEAQ, met aparte testset), `tools/peaq_score.py`, `tools/sweep.py` (alle standen vs LAME).

Snelheid (release, Apple Silicon, stereo): Swift ±150×, Rust ±250×, Go en Kotlin ±0,6–0,7× Rust, C++ ±1,0× Rust realtime
(Kotlin plus ±0,3 s JVM-opstart), C# ±0,55–0,6× Rust (JIT, ReadyToRun en Native AOT ongeveer gelijk).

## Mappen

- `tools/gentables.py` genereert de tabellen voor alle talen uit `tools/iso_tables.json`: de
  getallentabellen van ISO/IEC 11172-3 en 13818-3 (Huffman-codes, schaalfactorbanden,
  analysevenster). Voor Go ook de tabellen met libm-waarden (cosinussen, machten, gehoordrempel),
  zodat die bit-gelijk zijn aan Rust.

## Licentie

MIT, zie [LICENSE](LICENSE). Geen code van LAME, shine of FFmpeg; de constante tabellen komen uit de
ISO/IEC-standaarden (`tools/iso_tables.json`). De MP3-patenten zijn verlopen.

Dit is een hobby-/onderzoeksproject: zoals het is, zonder belofte van onderhoud of ondersteuning.
