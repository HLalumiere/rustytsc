/* scripts/compare-vnc.sh's measure of a picture's error: how far what a viewer shows is
 * from what the server has.
 *
 *   differ LABEL SERVER.ppm SHOWN.ppm [X Y W H]
 *
 * Both pictures are P6 of one size. Prints, on one line,
 *   LABEL_off=P     the share of the pixels that aren't the server's, in percent
 *   LABEL_far=P     the share with a colour more than 24 of 255 away
 *   LABEL_mean=M    the mean distance of a colour (red, green or blue, 0 to 255)
 *   LABEL_worst=N   the greatest
 * The box X Y W H counts for nothing (the pointer: a viewer draws it into the picture
 * or leaves it to the desktop it runs on). Status 2 when the pictures can't be read or
 * aren't of one size. */
#include <stdio.h>
#include <stdlib.h>

static unsigned char *read_ppm(const char *path, int *w, int *h) {
    FILE *f = fopen(path, "rb");
    int max;
    if (!f || fscanf(f, "P6 %d %d %d", w, h, &max) != 3 || max != 255 || fgetc(f) == EOF || *w < 1 || *h < 1 || *w > 16384 || *h > 16384) {
        fprintf(stderr, "differ: %s isn't a picture this reads (P6, 255)\n", path);
        exit(2);
    }
    size_t size = (size_t)*w * *h * 3;
    unsigned char *data = malloc(size);
    if (!data || fread(data, 1, size, f) != size) { fprintf(stderr, "differ: %s is cut short\n", path); exit(2); }
    fclose(f);
    return data;
}

int main(int argc, char **argv) {
    if (argc != 4 && argc != 8) { fprintf(stderr, "usage: differ LABEL SERVER.ppm SHOWN.ppm [X Y W H]\n"); return 2; }
    int w, h, w2, h2, bx = 0, by = 0, bw = 0, bh = 0;
    unsigned char *a = read_ppm(argv[2], &w, &h), *b = read_ppm(argv[3], &w2, &h2);
    if (w != w2 || h != h2) { fprintf(stderr, "differ: %dx%d and %dx%d\n", w, h, w2, h2); return 2; }
    if (argc == 8) bx = atoi(argv[4]), by = atoi(argv[5]), bw = atoi(argv[6]), bh = atoi(argv[7]);
    long pixels = 0, off = 0, far = 0;
    double sum = 0;
    int worst = 0;
    for (int y = 0; y < h; y++)
        for (int x = 0; x < w; x++) {
            if (x >= bx && x < bx + bw && y >= by && y < by + bh) continue;
            const unsigned char *p = a + ((size_t)y * w + x) * 3, *q = b + ((size_t)y * w + x) * 3;
            int most = 0;
            for (int c = 0; c < 3; c++) {
                int d = abs(p[c] - q[c]);
                sum += d;
                if (d > most) most = d;
            }
            pixels++, off += most > 0, far += most > 24;
            if (most > worst) worst = most;
        }
    if (!pixels) { fprintf(stderr, "differ: the box leaves nothing\n"); return 2; }
    printf("%s_off=%.2f %s_far=%.2f %s_mean=%.3f %s_worst=%d\n", argv[1], 100.0 * off / pixels, argv[1], 100.0 * far / pixels,
        argv[1], sum / (pixels * 3.0), argv[1], worst);
    return 0;
}
