# mp3enc

An MPEG-1 Layer III (MP3) encoder written from scratch, in several languages
(MPEG-2 LSF, 16–24 kHz, at low bitrates; Rust also MPEG-2.5, 8/11.025/12 kHz):

| language | directory | build | tests | notes |
|---|---|---|---|---|
| Swift | `swift/` (library `MP3Core` + CLI `mp3enc-swift`) | `swift build -c release --package-path swift` | `swift test -c release --package-path swift` | reads anything macOS can decode (FLAC, AIFF, M4A, MP3, any sample rate) and writes `.m4a` via Apple's AAC encoder |
| Rust | `rust/` (crate + CLI `mp3enc-rust`, std only) | `cargo build --release --manifest-path rust/Cargo.toml` | `cargo test --manifest-path rust/Cargo.toml` | reference implementation; also WebAssembly (`web/`) |
| Go | `go/` (package `mp3` + CLI `mp3enc-go`, standard library only) | `go build -C go -o bin/mp3enc-go ./cmd/mp3enc-go` | `go test -C go ./...` | bit-identical to Rust (except the encoder name in the LAME tag) |
| Kotlin | `kotlin/` (Gradle: module `lib` + CLI `mp3enc-kt`, JVM 17, no libraries) | `cd kotlin && ./gradlew :cli:installDist` (or `:cli:fatJar`) | `cd kotlin && ./gradlew check` | bit-identical to Rust (except the encoder name); usable on Android |
| C++ | `cpp/` (C++20: static library `mp3enc` + C ABI `mp3enc.h` + CLI `mp3enc-cpp`, standard library only) | `cmake -S cpp -B cpp/build && cmake --build cpp/build` | `cpp/build/mp3enc-tests` (or `ctest --test-dir cpp/build`); with ASan/UBSan: `-DMP3ENC_SANITIZE=ON` | bit-identical to Rust (except the encoder name); `-ffp-contract=off`, no fast-math |
| C# | `csharp/` (library `Mp3Encoder` + CLI `mp3enc-cs` + xUnit tests, .NET 10, no packages) | `dotnet build -c Release csharp/Mp3Encoder.slnx` ¹ | `dotnet test csharp/Mp3Encoder.slnx` ¹ | bit-identical to Rust (except the encoder name); native binary via `dotnet publish -c Release -r osx-arm64 -p:PublishAot=true csharp/mp3enc-cs` |

¹ If `dotnet` is not on your PATH, use the full path, e.g. `/usr/local/share/dotnet/dotnet`. The CLI
ends up in `csharp/mp3enc-cs/bin/Release/net10.0/mp3enc-cs`.

All of them follow the same design: **[DESIGN.md](DESIGN.md)**.

## Usage

```
mp3enc-swift [-b kbps | -V 0-9] [-m j|s|m] [--lowpass Hz] [--resample Hz] [--no-tag] [-q] input output.mp3
mp3enc-rust  (same options, WAV input only)
mp3enc-go    (same options, WAV input only)
mp3enc-kt    (same options, WAV input only; kotlin/cli/build/install/mp3enc-kt/bin/mp3enc-kt
              or java -jar kotlin/cli/build/libs/mp3enc-kt.jar)
mp3enc-cpp   (same options, WAV input only; cpp/build/mp3enc-cpp)
mp3enc-cs    (same options, WAV input only; csharp/mp3enc-cs/bin/Release/net10.0/mp3enc-cs)

  -b 128      constant bitrate (8 … 320 kbps; 8/16/24/144 only as MPEG-2 LSF)
  -V 2        variable bitrate, 0 = best quality … 9 = smallest (default -V 2)
  -m j|s|m    joint stereo (default), stereo, mono
  --lowpass   lowpass frequency in Hz
  --resample  encode at this sample rate (16000 … 48000, ≤ input; Rust from 8000)
  --no-tag    no Xing/LAME info frame (then no gapless info)
```

Examples:

```
swift/.build/release/mp3enc-swift -V 0 album.flac album.mp3
swift/.build/release/mp3enc-swift -b 320 recording.wav recording.mp3
swift/.build/release/mp3enc-swift -V 2 recording.wav recording.m4a     # AAC via macOS
```

Every implementation can also stream: feed PCM in pieces, get MP3 bytes as soon as they are final,
memory stays a few frames (Rust `StreamEncoder`, Go `NewStreamEncoder`, Kotlin/C# `Mp3StreamEncoder`,
C++ `mp3enc::StreamEncoder` and C `mp3_stream_*`; the Rust C/WebAssembly interface has `mp3_stream_*`
too, which the web page uses). In Swift:

```swift
let enc = try MP3StreamEncoder(sampleRate: 44100, channels: 2, config: EncoderConfig())
for (left, right) in blocks {                       // [Float] in int16 units, any length
    try file.write(contentsOf: enc.encode([left, right]))
}
try file.write(contentsOf: enc.finish())
if let tag = enc.tagFrame() {                       // Xing/LAME tag (seek table, gapless info)
    try file.seek(toOffset: 0)
    try file.write(contentsOf: tag)
}
```

## What's inside

- Polyphase analysis filterbank (ISO 11172-3, exact window table), MDCT with long, start, short and stop windows, alias reduction
- Transient detection with one granule of look-ahead → short blocks against pre-echo
- Psychoacoustic model in the MDCT domain: bark spreading (Schroeder) with renormalization,
  tonality from spectral flatness, absolute threshold of hearing, pre-echo control
- Joint stereo: M/S or L/R per frame based on perceptual entropy
- Noise-shaped quantization: per band the coarsest step that stays below the masking threshold →
  scalefactors, `scalefac_scale`, `preflag`, `scfsi`
- CBR with bit reservoir (up to 511 bytes) and VBR (smallest frame bitrate per frame)
- Resampling to 32 kHz and MPEG-2 LSF (16/22.05/24 kHz) at low bitrates
- Huffman coding with an optimal choice of region split and tables
- Xing/Info frame with LAME tag: seek table, encoder delay/padding (sample-exact gapless), CRCs

## Testing

```
python3 tools/gensignals.py                         # test signals → testdata/
tools/encode_all.sh <encoder> out/<dir> [wavs]      # -b 128, -b 320, -V 0, -V 2, -V 5
python3 tools/compare.py source.wav a.mp3 [b.mp3 …] # decodes with ffmpeg + mpg123: errors, alignment, SNR
python3 tools/preecho.py out/…/castanets_mono_*.mp3
tools/wasm_long_check.sh [minutes]                  # WASM (32-bit) vs native on a long signal
```

`compare.py` should show `lag=+0 len +0` for every file (gapless is sample-exact) and no
ffmpeg/mpg123 messages. SNR is only a rough measure: a psychoacoustic encoder deliberately
allows noise where you can't hear it.

### Results vs LAME 3.100

PEAQ (GstPEAQ, ODG: 0 = imperceptible … −4 = very annoying) on 16 EBU SQAM excerpts that were
not used for tuning. Swift gives (nearly) identical output to Rust; Go, Kotlin, C++ and C# are
bit-identical to Rust.

**Read this as a measurement, not a verdict.** PEAQ is a computational model of hearing, the
encoder was tuned on it, and the test set is small (mostly solo instruments and speech). It shows
that the encoder is on par with LAME by this measure, not that it sounds better; that would take a
blind listening test on broader material. PEAQ is also less reliable at low bitrates, where it
rewards a narrower bandwidth.

| mode | this encoder | LAME |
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

CBR 96–128 kbps and V5 encode at 32 kHz; CBR ≤ 80 kbps and V6–V9 as MPEG-2 LSF at 16–24 kHz.
At 192/224 kbps LAME is still ±0.05 ahead; all other settings score equal or higher on PEAQ.

**Test material and measurement tools are not in this repository** (`testdata/` and `third_party/`
are in `.gitignore`):
- Get EBU SQAM (Tech 3253) from the EBU yourself; its license only allows non-commercial research,
  so it can't be redistributed. The split into tuning and test items is in `tools/sqam_split/`
  (copy to `out/`; the excerpts as WAV in `testdata/corpus/`).
- PEAQ: [GstPEAQ](https://github.com/HSU-ANT/gstpeaq) (GPL), build it yourself into `third_party/peaq-bin/`.
- LAME 3.100 for the comparison: the `lame` CLI (e.g. via Homebrew).

Tuning: `tools/tune.py` (coordinate search on PEAQ, with a separate test set), `tools/peaq_score.py`,
`tools/sweep.py` (every setting vs LAME).

Speed (release, Apple Silicon, stereo): Swift ±150×, Rust ±250× realtime; Go and Kotlin ±0.6–0.7×
Rust, C++ ±1.0× Rust, C# ±0.55–0.6× Rust (JIT, ReadyToRun and Native AOT about the same); Kotlin
adds ±0.3 s JVM startup.

## Layout

- `tools/gentables.py` generates the tables for every language from `tools/iso_tables.json`: the
  numeric tables of ISO/IEC 11172-3 and 13818-3 (Huffman codes, scalefactor bands, analysis
  window). For Go it also writes libm-derived tables (cosines, powers, threshold of hearing) so
  they are bit-identical to Rust.

## License

MIT, see [LICENSE](LICENSE). No code from LAME, shine or FFmpeg; the constant tables come from the
ISO/IEC standards (`tools/iso_tables.json`). The MP3 patents have expired.

This is a hobby/research project, provided as is, with no promise of maintenance or support.
