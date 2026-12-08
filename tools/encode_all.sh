#!/bin/bash
# usage: tools/encode_all.sh <encoder-binary> <outdir> [files...]   — encodes with a set of option sets
ENC="$1"; OUT="$2"; shift 2
FILES=("$@"); [ ${#FILES[@]} -eq 0 ] && FILES=(testdata/*.wav)
mkdir -p "$OUT"
for f in "${FILES[@]}"; do
  base=$(basename "$f" .wav)
  for opts in "-b 128" "-b 320" "-V 0" "-V 2" "-V 5"; do
    tag=$(echo "$opts" | tr -d ' -')
    "$ENC" -q $opts "$f" "$OUT/${base}_$tag.mp3" || echo "FAILED: $opts $f"
  done
done
