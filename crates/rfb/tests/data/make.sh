#!/usr/bin/env bash
# The JPEG pictures of the decoder's tests: a gradient of 48×32 whose every pixel is
# known (red x·5, green y·8, blue (x+y)·3), as ffmpeg writes it. Run once; the pictures
# are in the repository.
set -eu
cd "$(dirname "$0")"
src="nullsrc=s=48x32,format=gbrp,geq=r='X*5':g='Y*8':b='(X+Y)*3'"
for kind in 444:yuvj444p 422:yuvj422p 420:yuvj420p; do
    ffmpeg -loglevel error -y -f lavfi -i "$src" -frames:v 1 -q:v 2 -pix_fmt "${kind#*:}" "gradient-${kind%:*}.jpg"
done
# The same cut to an odd size, its colours halved both ways: the last column and the
# last row have a colour sample to themselves.
ffmpeg -loglevel error -y -f lavfi -i "$src,crop=47:31:0:0" -frames:v 1 -q:v 2 -pix_fmt yuvj420p gradient-odd.jpg
# A picture of brightness alone, which ffmpeg's encoder doesn't write: 48×32, each block
# of eight by eight one grey, (its column + its row) × 16 + 40. The least a JPEG can be:
# one component, every block its mean and nothing more, Huffman tables of its own.
python3 - << 'EOF'
import struct
W, H = 48, 32
def segment(marker, body):
    return bytes([0xFF, marker]) + struct.pack(">H", len(body) + 2) + body
bits = []
def put(value, count):
    bits.extend((value >> (count - 1 - i)) & 1 for i in range(count))
last = 0
for row in range(H // 8):
    for column in range(W // 8):
        level = (column + row) * 16 + 40 - 128     # the block's mean, less the 128 JPEG takes off
        diff, last = level - last, level
        size = abs(diff).bit_length()
        put(size, 4)                                # the size's code: itself, in four bits
        if size:
            put(diff if diff > 0 else diff - 1 + (1 << size), size)
        put(0, 1)                                   # the end of the block
bits += [1] * (-len(bits) % 8)
scan = bytearray()
for i in range(0, len(bits), 8):
    byte = int("".join(map(str, bits[i:i + 8])), 2)
    scan += bytes([byte, 0]) if byte == 0xFF else bytes([byte])
out = b"\xFF\xD8"
out += segment(0xE0, b"JFIF\0\1\1\0\0\1\0\1\0\0")
out += segment(0xDB, bytes([0]) + bytes([8] * 64))                      # every step 8: a mean is its value
out += segment(0xC0, bytes([8]) + struct.pack(">HH", H, W) + bytes([1, 1, 0x11, 0]))
out += segment(0xC4, bytes([0x00] + [0, 0, 0, 9] + [0] * 12) + bytes(range(9)))   # sizes 0 to 8, four bits each
out += segment(0xC4, bytes([0x10] + [1] + [0] * 15) + bytes([0]))                 # "end of block", one bit
out += segment(0xDA, bytes([1, 1, 0x00, 0, 63, 0]))
out += bytes(scan) + b"\xFF\xD9"
open("gradient-grey.jpg", "wb").write(out)
EOF
