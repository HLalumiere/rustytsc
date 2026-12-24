#!/usr/bin/env bash
# Is it worth making a picture's colour again with the brightness as a guide?
#
# JPEG at its lower qualities and H.264 (RDP's AVC420, Open H.264) carry the colour at
# half the size each way. rustytsc makes it full size on the GPU with a linear filter,
# as everyone does: across a sharp edge the two sides' colours run into each other
# (coloured text has fringes). A filter that weighs each colour sample by how near its
# brightness is to the pixel's own keeps a pixel to its side of the edge. This measures
# what that gains, before anyone writes the shader: tests/compare/chroma.c does both on
# the processor, on one picture (a fractal with another colour at every pixel, colours
# that run into each other smoothly, and coloured text on coloured grounds), for the
# colour planes alone, after JPEG, and after H.264, and says how far each result is from
# the picture.
#
#   scripts/compare-chroma.sh
#
# scripts/compare-guided.sh measures the filter as it was then built, in a session.
#
# Needs gcc and ffmpeg (with libx264). The table goes to local/compare/DATE-chroma
# (not committed), or to COMPARE_OUT. A minute.
set -u
cd "$(dirname "$0")/.."
OUT="${COMPARE_OUT:-local/compare/$(date +%Y-%m-%d_%H%M%S)-chroma}"
mkdir -p "$OUT" || exit 1
W=1280 H=720
source tests/compare/picture.sh
gcc -O2 -Wall -o "$OUT/chroma" tests/compare/chroma.c -lm || exit 1
chroma_picture "$OUT" || exit 1

raw=(-f rawvideo -pix_fmt yuvj420p -s "${W}x$H")
"$OUT/chroma" split "$OUT/picture.ppm" "$OUT/planes.yuv" || exit 1
: > "$OUT/lines.txt"
"$OUT/chroma" judge "$OUT/picture.ppm" "$OUT/planes.yuv" "The colour planes alone, nothing lost but their size" >> "$OUT/lines.txt"
for q in 2 6 12 24; do
    ffmpeg -loglevel error -y "${raw[@]}" -i "$OUT/planes.yuv" -frames:v 1 -q:v "$q" "$OUT/q$q.jpg" || exit 1
    ffmpeg -loglevel error -y -i "$OUT/q$q.jpg" "${raw[@]}" "$OUT/q$q.yuv" || exit 1
    "$OUT/chroma" judge "$OUT/picture.ppm" "$OUT/q$q.yuv" "JPEG, $(($(stat -c %s "$OUT/q$q.jpg") / 1024)) kB (ffmpeg's q $q)" >> "$OUT/lines.txt"
done
for crf in 14 22 30; do
    ffmpeg -loglevel error -y "${raw[@]}" -i "$OUT/planes.yuv" -frames:v 1 -c:v libx264 -preset medium -crf "$crf" "$OUT/crf$crf.mkv" || exit 1
    ffmpeg -loglevel error -y -i "$OUT/crf$crf.mkv" "${raw[@]}" "$OUT/crf$crf.yuv" || exit 1
    "$OUT/chroma" judge "$OUT/picture.ppm" "$OUT/crf$crf.yuv" "H.264, $(($(stat -c %s "$OUT/crf$crf.mkv") / 1024)) kB (x264's crf $crf)" >> "$OUT/lines.txt"
done

{
    echo "| What the planes went through | Colour made by | Fractal: PSNR | far off | Smooth colours: PSNR | far off | Coloured text: PSNR | far off |"
    echo "|---|---|---|---|---|---|---|---|"
    awk -F'|' '{ printf "| %s | %s | %s dB | %s %% | %s dB | %s %% | %s dB | %s %% |\n", ($1 == last ? "" : $1), $2, $3, $4, $5, $6, $7, $8; last = $1 }' "$OUT/lines.txt"
    echo
    echo "PSNR: over red, green and blue against the picture before anything was done to it; higher is nearer. \"Far off\": a pixel with a colour more than 24 of 255 from the picture's. $(date +%Y-%m-%d); ${W}x$H; $(ffmpeg -version | head -1 | cut -d' ' -f1-3)."
} > "$OUT/summary.md"
cat "$OUT/summary.md"
echo
echo "the table, the picture and what each codec made of it: $OUT"
