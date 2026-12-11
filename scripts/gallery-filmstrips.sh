#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
products=crates/templates/static/products
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
mkdir -p "$products/filmstrip"
for image in "$products"/*.avif; do
 case "$image" in *-catalog.avif) continue;; esac
 name=$(basename "$image" .avif)
 size=$(stat -c %s "$image")
 avifdec -j 2 "$image" "$scratch/src.png" >/dev/null
 width=$(magick identify -format '%w' "$scratch/src.png")
 for w in 216 324; do
  variant="$products/filmstrip/$name-$w.avif"
  if ((width<=w)); then rm -f "$variant"; continue; fi
  accepted=false
  magick "$scratch/src.png" -resize "${w}x" -strip "$scratch/ref.png"
  for q in 65 78 90; do
   avifenc -j 2 -s 6 -q "$q" --qalpha 100 --yuv 444 "$scratch/ref.png" "$scratch/thumb.avif" >/dev/null
   (($(stat -c %s "$scratch/thumb.avif")*100 < size*85)) || break
   avifdec -j 2 "$scratch/thumb.avif" "$scratch/out.png" >/dev/null
   score=$(magick compare -metric SSIM "$scratch/ref.png" "$scratch/out.png" null: 2>&1 || :)
   if awk -v score="$score" 'BEGIN { sub(/ .*/, "", score); exit !(score+0>=0.985) }'; then
     install -m644 "$scratch/thumb.avif" "$variant"; accepted=true; break
   fi
  done
  if [[ $accepted == false ]]; then rm -f "$variant"; fi
 done
done
