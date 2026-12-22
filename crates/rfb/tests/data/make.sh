#!/usr/bin/env bash
# The JPEG pictures of the decoder's tests: a gradient of 48×32 whose every pixel is
# known (red x·5, green y·8, blue (x+y)·3), as ffmpeg writes it. Run once; the pictures
# are in the repository.
set -eu
cd "$(dirname "$0")"
src="nullsrc=s=48x32,format=gbrp,geq=r='X*5':g='Y*8':b='(X+Y)*3'"
for kind in 444:yuvj444p 420:yuvj420p; do
    ffmpeg -loglevel error -y -f lavfi -i "$src" -frames:v 1 -q:v 2 -pix_fmt "${kind#*:}" "gradient-${kind%:*}.jpg"
done
