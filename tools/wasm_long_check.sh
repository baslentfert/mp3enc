#!/bin/bash
# Long-input check for the WebAssembly build (32-bit usize): encodes a generated 25-minute stereo
# signal with a WASM build that has overflow checks on, whole and through the stream encoder,
# and compares it byte for byte with the native Rust CLI. Catches arithmetic that only overflows
# on long input (positions × rates, offsets × 256, …), which the short test signals never reach.
# usage: tools/wasm_long_check.sh [minutes]
set -euo pipefail
cd "$(dirname "$0")/.."
MIN=${1:-25}
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT

RUSTFLAGS="-C overflow-checks=on -C debug-assertions=on" cargo build -q --release --lib \
  --target wasm32-unknown-unknown --manifest-path rust/Cargo.toml --target-dir "$T/target"
cargo build -q --release --manifest-path rust/Cargo.toml
sed "s#new URL(\"../rust/target/wasm32-unknown-unknown/release/mp3enc.wasm\", import.meta.url)#\"$T/target/wasm32-unknown-unknown/release/mp3enc.wasm\"#" \
  web/node_test.mjs > "$T/node_test.mjs"

python3 - "$T/long.wav" "$MIN" <<'EOF'
import math, random, struct, sys, wave
fs, n = 44100, int(sys.argv[2]) * 60 * 44100
rnd = random.Random(1)
w = wave.open(sys.argv[1], "wb"); w.setnchannels(2); w.setsampwidth(2); w.setframerate(fs)
block = 44100
for b in range(0, n, block):
    f = 200 + (b // block) % 40 * 50
    fr = bytearray()
    for i in range(b, min(b + block, n)):
        s = 6000 * math.sin(2 * math.pi * f * i / fs)
        fr += struct.pack("<hh", int(s + rnd.uniform(-800, 800)), int(0.7 * s + rnd.uniform(-800, 800)))
    w.writeframes(bytes(fr))
w.close()
EOF

fail=0
for spec in "0 128 0" "0 320 0" "0 32 0" "0 8 0" "1 0 0" "1 2 0" "1 5 0" "1 9 0" "0 128 262144" "1 2 262144" "0 32 4097"; do
  set -- $spec
  if [ "$1" = 0 ]; then opt="-b $2"; t="CBR $2"; else opt="-V $2"; t="V$2"; fi
  if [ "$3" = 0 ]; then t="$t (whole)"; else t="$t (stream, $3 per call)"; fi
  rust/target/release/mp3enc-rust -q $opt "$T/long.wav" "$T/native.mp3"
  if ! node "$T/node_test.mjs" "$T/long.wav" "$T/wasm.mp3" "$1" "$2" "$3" > "$T/log" 2> "$T/err"; then
    echo "$t: WASM error: $(head -3 "$T/err")"; fail=1; continue
  fi
  if cmp -s "$T/native.mp3" "$T/wasm.mp3"; then echo "$t: identical, $(tail -1 "$T/log" | sed 's/.*wasm memory/wasm memory/')"; else echo "$t: DIFFERS"; fail=1; fi
done
exit $fail
