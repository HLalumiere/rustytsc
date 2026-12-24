# Sourced by scripts/compare-chroma.sh and scripts/compare-guided.sh: the picture both
# measure with.

# chroma_picture DIR: DIR/picture.ppm, 1280x720: on the left a fractal (another colour at
# every pixel) over colours that run into each other smoothly, on the right text, in
# bands of a ground and an ink each (black on white, colours on white and on black,
# colours on colours). tests/compare/chroma.c knows the three parts' places. Needs ffmpeg.
chroma_picture() {
    local dir=$1 w=1280 h=720 font=/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf k ground ink filter
    [ -r "$font" ] && font="fontfile=$font" || font="font=sans"
    printf '%s\n' \
        'The quick brown fox jumps over the lazy dog. 0123456789 {}[]() <=> != && ||' \
        'Sphinx of black quartz, judge my vow: il1| O0o rn m, 5S 2Z 8B; fn main() -> Result<()>' \
        'Pack my box with five dozen liquor jugs! @#$^&* ~/.config/rustytsc/connections.toml' > "$dir/text.txt"
    local bands=("white black" "white red" "white 0x0000d0" "black 0x00ff00" "0x0000c0 yellow" "0xc00000 cyan" "0x808080 magenta" "0x202020 orange")
    filter="[1]format=yuv444p"
    for k in "${!bands[@]}"; do
        read -r ground ink <<< "${bands[$k]}"
        filter+=",drawbox=x=0:y=$((k * 90)):w=640:h=90:color=$ground:t=fill"
        filter+=",drawtext=$font:textfile=$dir/text.txt:fontsize=13:fontcolor=$ink:x=8:y=$((k * 90 + 6)):line_spacing=3"
        filter+=",drawtext=$font:text='Small print 9 px - and large':fontsize=9:fontcolor=$ink:x=8:y=$((k * 90 + 62))"
        filter+=",drawtext=$font:text='Large 22':fontsize=22:fontcolor=$ink:x=300:y=$((k * 90 + 58))"
    done
    # The smooth colours and their line by name: left to itself the source takes others
    # each time, whatever its seed, and the figures of two runs couldn't be held together.
    local smooth="gradients=size=640x$((h / 2)):rate=30:n=6:c0=0x2060c0:c1=0xe0b020:c2=0x30a050:c3=0xc03060:c4=0x8040c0:c5=0x20c0c0:x0=40:y0=30:x1=600:y1=330:seed=7"
    filter+=",format=rgb24[t];[0]format=rgb24[f];[2]format=rgb24[g];[f][g]vstack[p];[p][t]hstack"
    ffmpeg -loglevel error -y -f lavfi -i "mandelbrot=size=640x$((h / 2)):rate=30" -f lavfi -i "color=c=white:s=640x$h:rate=30" \
        -f lavfi -i "$smooth" -filter_complex "$filter" -ss 3 -frames:v 1 "$dir/picture.ppm"
}
