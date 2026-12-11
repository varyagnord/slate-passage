#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
products="$root/crates/templates/static/products"
mkdir -p "$products/card"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

images=("$products"/*.avif)
minimum=65536
qualities=(80 90)
# Supplying a cover explicitly also benchmarks the lightweight first image.
if (( $# )); then
    images=("$@")
    minimum=1
    qualities=(60 70 80 90)
fi

for image in "${images[@]}"; do
    size=$(wc -c < "$image")
    if (( size < minimum )); then continue; fi
    name=${image##*/}
    avifdec -j 2 "$image" "$scratch/source.png" >/dev/null
    width=$(magick identify -format '%w' "$scratch/source.png")
    for target in 480 832; do
        variant="$products/card/${name%.avif}-$target.avif"
        rm -f "$variant"
        if (( width <= target )); then continue; fi
        magick "$scratch/source.png" -resize "${target}x" -strip "$scratch/reference.png"
        for quality in "${qualities[@]}"; do
            avifenc --jobs 2 --speed 5 --yuv 444 --qcolor "$quality" --qalpha 100 \
                "$scratch/reference.png" "$scratch/candidate.avif" >/dev/null
            candidate_size=$(wc -c < "$scratch/candidate.avif")
            if (( candidate_size * 100 >= size * 85 )); then break; fi
            avifdec -j 2 "$scratch/candidate.avif" "$scratch/candidate.png" >/dev/null
            score=$(magick compare -metric SSIM "$scratch/reference.png" "$scratch/candidate.png" null: 2>&1 || true)
            if awk -v score="$score" 'BEGIN {
                if (score !~ /[(][0-9.e+-]+[)]$/) exit 1
                sub(/^.*[(]/, "", score)
                exit !(score+0 <= 0.01)
            }'; then
                install -m 0644 "$scratch/candidate.avif" "$variant"
                printf '%s %s → %s bytes, SSIM distance %s\n' "${variant##*/}" "$size" "$candidate_size" "$score"
                break
            fi
        done
    done
done
