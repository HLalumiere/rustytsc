/* Ways of making full colour again from a picture whose colour planes are half the size
 * each way (4:2:0, as JPEG's lower qualities and H.264 have it), measured against the
 * picture they came from. For scripts/compare-chroma.sh (on the processor alone) and
 * scripts/compare-guided.sh (what a session shows).
 *
 *   chroma split PICTURE.ppm OUT.yuv [KIND]
 *       The picture as planes: brightness at full size, the two colour planes at half.
 *   chroma judge PICTURE.ppm PLANES.yuv LABEL [KIND]
 *       PLANES.yuv (as split writes them, or as a codec gave them back) made RGB again
 *       in each way, and how far each is from PICTURE.ppm: a line per way, with a
 *       pair of figures for each of the picture's three parts: the left half's upper
 *       half (a fractal, another colour at every pixel), its lower half (colours that
 *       run into each other smoothly) and the right half (coloured text). The four
 *       pixels on each side of where two parts meet count for none: what happens at
 *       that edge is neither part's.
 *   chroma render PLANES.yuv WIDTH HEIGHT WAY OUT.ppm [KIND]
 *       The planes' last picture made RGB in one way (nearest, bilinear or guided:
 *       "guided 10" below), as a picture: what a session's own must be, pixel for pixel.
 *   chroma shown PICTURE.ppm SHOWN.ppm X Y LABEL WAY
 *       judge's line for a picture someone else made of the planes: the part of
 *       SHOWN.ppm (a picture of a screen) that starts at X, Y, against PICTURE.ppm.
 *   chroma same A.ppm SHOWN.ppm X Y
 *       How far that part of SHOWN.ppm is from A.ppm: the greatest distance of a
 *       colour (of 255), and the share of the pixels more than 1 off, in percent.
 *
 * KIND says where a colour sample stands and what the three values mean:
 *   middle  (when not given) in the middle of its four pixels, their mean, as JPEG has
 *           it; JFIF's sums (BT.601's weights, every value from 0 to 255)
 *   left    on the left pixel of its two across, between its two rows, as H.264 has it
 *           unless the stream says otherwise (across: a quarter, a half and a quarter of
 *           the pixels around; down: the mean of the two); JFIF's sums
 *   rdp     in the middle, and the sums of RDP's H.264 (FreeRDP's whole numbers, which
 *           are BT.709's weights over every value): the planes tests/testserver's
 *           rt-gfx.c makes, to the bit
 *
 * The ways:
 *   nearest    each colour sample for its four pixels (what FreeRDP does with RDP's
 *              AVC420, and so rustytsc without "rustytsc guided colour")
 *   bilinear   between the four colour samples around a pixel: what a GPU's linear
 *              filter gives, and what rustytsc does for VNC's H.264 and JPEG
 *   guided S   bilinear, with each of the four samples weighed by how near the
 *              brightness where it stands is to the pixel's own (1 / (1 + (d / S)^2)): a
 *              pixel takes its colour from its own side of an edge. "guided 10" is what
 *              "rustytsc guided colour" turns on (remote::Planes::to_bgra_guided, and
 *              the shader in crates/session/src/render/compositor.rs).
 *   wide S     the same over the sixteen samples around
 */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int W, H;
static int left, rdp; /* KIND */

static void kind(const char *word) {
    if (!word || !strcmp(word, "middle")) return;
    if (!strcmp(word, "left")) left = 1;
    else if (!strcmp(word, "rdp")) rdp = 1;
    else { fprintf(stderr, "chroma: %s is no kind (middle, left, rdp)\n", word); exit(2); }
}

static uint8_t *read_ppm(const char *path, int *w, int *h) {
    FILE *f = fopen(path, "rb");
    int max;
    if (!f || fscanf(f, "P6 %d %d %d", w, h, &max) != 3 || max != 255 || fgetc(f) == EOF || *w < 1 || *h < 1 || *w > 16384 || *h > 16384) {
        fprintf(stderr, "chroma: %s is no P6 picture of 255 levels\n", path);
        exit(2);
    }
    uint8_t *rgb = malloc((size_t)*w * *h * 3);
    if (fread(rgb, 3, (size_t)*w * *h, f) != (size_t)*w * *h) { fprintf(stderr, "chroma: %s is cut short\n", path); exit(2); }
    fclose(f);
    return rgb;
}

/* The picture the planes are of: it gives W and H. */
static uint8_t *read_picture(const char *path) {
    uint8_t *rgb = read_ppm(path, &W, &H);
    if (W % 2 || H % 2) { fprintf(stderr, "chroma: %dx%d: both sides must be even\n", W, H); exit(2); }
    return rgb;
}

static uint8_t clamp(double v) { return v < 0 ? 0 : v > 255 ? 255 : (uint8_t)(v + 0.5); }
static int clampi(int v, int most) { return v < 0 ? 0 : v > most ? most : v; }

static int split(const char *picture, const char *out) {
    uint8_t *rgb = read_picture(picture);
    int cw = W / 2, ch = H / 2;
    uint8_t *y = malloc((size_t)W * H), *u = malloc((size_t)cw * ch), *v = malloc((size_t)cw * ch);
    if (rdp) {
        /* As rt-gfx.c's send_avc420: the brightness of each pixel, the colour values of
         * the mean red, green and blue of each two by two, all in whole numbers. */
        for (int i = 0; i < W * H; i++) y[i] = (uint8_t)((54 * rgb[3 * i] + 183 * rgb[3 * i + 1] + 18 * rgb[3 * i + 2]) >> 8);
        for (int j = 0; j < ch; j++)
            for (int i = 0; i < cw; i++) {
                int sum[3] = { 0, 0, 0 };
                for (int dj = 0; dj < 2; dj++)
                    for (int di = 0; di < 2; di++)
                        for (int c = 0; c < 3; c++) sum[c] += rgb[3 * ((2 * j + dj) * W + 2 * i + di) + c];
                int r = sum[0] / 4, g = sum[1] / 4, b = sum[2] / 4;
                u[j * cw + i] = (uint8_t)(((-29 * r - 99 * g + 128 * b) >> 8) + 128);
                v[j * cw + i] = (uint8_t)(((128 * r - 116 * g - 12 * b) >> 8) + 128);
            }
    } else {
        double *fu = malloc(sizeof(double) * W * H), *fv = malloc(sizeof(double) * W * H);
        for (int i = 0; i < W * H; i++) {
            double r = rgb[3 * i], g = rgb[3 * i + 1], b = rgb[3 * i + 2];
            y[i] = clamp(0.299 * r + 0.587 * g + 0.114 * b);
            fu[i] = 128 - 0.168736 * r - 0.331264 * g + 0.5 * b;
            fv[i] = 128 + 0.5 * r - 0.418688 * g - 0.081312 * b;
        }
        for (int j = 0; j < ch; j++)
            for (int i = 0; i < cw; i++) {
                int a = 2 * j * W + 2 * i;
                if (left) {
                    /* Around the left pixel of the two, in both rows. */
                    int b = 2 * j * W + clampi(2 * i - 1, W - 1), c = a + 1;
                    u[j * cw + i] = clamp((fu[b] + 2 * fu[a] + fu[c] + fu[b + W] + 2 * fu[a + W] + fu[c + W]) / 8);
                    v[j * cw + i] = clamp((fv[b] + 2 * fv[a] + fv[c] + fv[b + W] + 2 * fv[a + W] + fv[c + W]) / 8);
                } else {
                    u[j * cw + i] = clamp((fu[a] + fu[a + 1] + fu[a + W] + fu[a + W + 1]) / 4);
                    v[j * cw + i] = clamp((fv[a] + fv[a + 1] + fv[a + W] + fv[a + W + 1]) / 4);
                }
            }
    }
    FILE *f = fopen(out, "wb");
    if (!f) { perror(out); return 2; }
    fwrite(y, 1, (size_t)W * H, f), fwrite(u, 1, (size_t)cw * ch, f), fwrite(v, 1, (size_t)cw * ch, f);
    return fclose(f) ? 2 : 0;
}

static uint8_t *Y, *U, *V;
static double *low; /* the brightness where each colour sample stands */

/* The last picture in a file of planes (W and H are known). */
static int read_planes(const char *planes) {
    int cw = W / 2, ch = H / 2;
    size_t size = (size_t)W * H + 2 * (size_t)cw * ch;
    uint8_t *data = malloc(size);
    FILE *f = fopen(planes, "rb");
    if (!f || fseek(f, 0, SEEK_END) || ftell(f) < (long)size || ftell(f) % (long)size || fseek(f, -(long)size, SEEK_END) || fread(data, 1, size, f) != size) {
        fprintf(stderr, "chroma: %s hasn't the planes of %dx%d pictures\n", planes, W, H);
        return 2;
    }
    fclose(f);
    Y = data, U = data + (size_t)W * H, V = U + (size_t)cw * ch;
    low = malloc(sizeof(double) * cw * ch);
    for (int j = 0; j < ch; j++)
        for (int i = 0; i < cw; i++) {
            int a = 2 * j * W + 2 * i;
            low[j * cw + i] = left ? (Y[a] + Y[a + W]) / 2.0 : (Y[a] + Y[a + 1] + Y[a + W] + Y[a + W + 1]) / 4.0;
        }
    return 0;
}

/* The colour at pixel x, y: `radius` 0 for the nearest sample, 1 for the four around, 2
 * for sixteen; `sigma` 0 for no weighing by brightness. */
static void colour(int x, int y, int radius, double sigma, double *u, double *v) {
    int cw = W / 2, ch = H / 2;
    if (radius == 0) {
        *u = U[(y / 2) * cw + x / 2], *v = V[(y / 2) * cw + x / 2];
        return;
    }
    double cx = (x + 0.5) / 2 - 0.5 + (left ? 0.25 : 0), cy = (y + 0.5) / 2 - 0.5;
    int i0 = (int)floor(cx), j0 = (int)floor(cy);
    double fx = cx - i0, fy = cy - j0, mine = Y[y * W + x];
    double sum = 0, su = 0, sv = 0;
    for (int dj = 1 - radius; dj <= radius; dj++)
        for (int di = 1 - radius; di <= radius; di++) {
            int at = clampi(j0 + dj, ch - 1) * cw + clampi(i0 + di, cw - 1);
            double ax = fabs(di - fx), ay = fabs(dj - fy), space;
            /* Linear between the four; a bell over the sixteen. */
            if (radius == 1) space = (1 - ax) * (1 - ay);
            else space = exp(-(ax * ax + ay * ay) / 0.9);
            double w = space;
            if (sigma > 0) {
                double d = (mine - low[at]) / sigma;
                w *= 1 / (1 + d * d);
            }
            sum += w, su += w * U[at], sv += w * V[at];
        }
    *u = su / sum, *v = sv / sum;
}

/* Pixel x, y made red, green and blue in a way. */
static void pixel(int x, int y, int radius, double sigma, uint8_t made[3]) {
    double u, v, l = Y[y * W + x];
    colour(x, y, radius, sigma, &u, &v);
    u -= 128, v -= 128;
    if (rdp) made[0] = clamp(l + 1.5748 * v), made[1] = clamp(l - 0.187324 * u - 0.468124 * v), made[2] = clamp(l + 1.8556 * u);
    else made[0] = clamp(l + 1.402 * v), made[1] = clamp(l - 0.344136 * u - 0.714136 * v), made[2] = clamp(l + 1.772 * u);
}

struct score { double squares; long n, far; };

/* A pixel's place among the picture's three parts; -1 where two of them meet. */
static int part_of(int x, int y) {
    if (abs(x - W / 2) < 4 || (x < W / 2 && abs(y - H / 2) < 4)) return -1;
    return x >= W / 2 ? 2 : y >= H / 2;
}

static void count(struct score *s, const uint8_t *made, const uint8_t *meant) {
    int worst = 0;
    for (int c = 0; c < 3; c++) {
        int d = abs(made[c] - meant[c]);
        s->squares += d * d;
        if (d > worst) worst = d;
    }
    s->n++;
    if (worst > 24) s->far++;
}

static void line(const char *label, const char *way, const struct score part[3]) {
    printf("%s|%s", label, way);
    for (int p = 0; p < 3; p++) {
        double mse = part[p].squares / (3.0 * part[p].n);
        printf("|%.2f|%.2f", mse > 0 ? 10 * log10(255.0 * 255.0 / mse) : 99.0, 100.0 * part[p].far / part[p].n);
    }
    printf("\n");
}

static void judge_way(const uint8_t *rgb, const char *label, const char *way, int radius, double sigma) {
    struct score part[3] = { { 0, 0, 0 }, { 0, 0, 0 }, { 0, 0, 0 } };
    for (int y = 0; y < H; y++)
        for (int x = 0; x < W; x++) {
            uint8_t made[3];
            if (part_of(x, y) < 0) continue;
            pixel(x, y, radius, sigma, made);
            count(&part[part_of(x, y)], made, rgb + 3 * (y * W + x));
        }
    line(label, way, part);
}

static int judge(const char *picture, const char *planes, const char *label) {
    uint8_t *rgb = read_picture(picture);
    if (read_planes(planes)) return 2;
    judge_way(rgb, label, "nearest", 0, 0);
    judge_way(rgb, label, "bilinear", 1, 0);
    judge_way(rgb, label, "guided 4", 1, 4);
    judge_way(rgb, label, "guided 10", 1, 10);
    judge_way(rgb, label, "guided 24", 1, 24);
    judge_way(rgb, label, "wide 10", 2, 10);
    return 0;
}

static int render(const char *planes, const char *way, const char *out) {
    int radius = strcmp(way, "nearest") != 0;
    double sigma = !strcmp(way, "guided") ? 10 : 0;
    if (radius && !sigma && strcmp(way, "bilinear")) { fprintf(stderr, "chroma: %s is no way (nearest, bilinear, guided)\n", way); return 2; }
    if (W < 2 || H < 2 || W % 2 || H % 2 || read_planes(planes)) return 2;
    FILE *f = fopen(out, "wb");
    if (!f) { perror(out); return 2; }
    fprintf(f, "P6\n%d %d\n255\n", W, H);
    for (int y = 0; y < H; y++)
        for (int x = 0; x < W; x++) {
            uint8_t made[3];
            pixel(x, y, radius, sigma, made);
            fwrite(made, 1, 3, f);
        }
    return fclose(f) ? 2 : 0;
}

/* The part of a picture of a screen that starts at x, y and is as large as the picture
 * it is held against. */
static const uint8_t *part_shown(const char *shown, int x, int y, int *stride) {
    int w, h;
    const uint8_t *all = read_ppm(shown, &w, &h);
    if (x < 0 || y < 0 || x + W > w || y + H > h) { fprintf(stderr, "chroma: %dx%d at %d,%d isn't inside %s (%dx%d)\n", W, H, x, y, shown, w, h); exit(2); }
    *stride = 3 * w;
    return all + (size_t)y * *stride + 3 * x;
}

static int shown(const char *picture, const char *file, int x0, int y0, const char *label, const char *way) {
    uint8_t *rgb = read_picture(picture);
    int stride;
    const uint8_t *got = part_shown(file, x0, y0, &stride);
    struct score part[3] = { { 0, 0, 0 }, { 0, 0, 0 }, { 0, 0, 0 } };
    for (int y = 0; y < H; y++)
        for (int x = 0; x < W; x++)
            if (part_of(x, y) >= 0) count(&part[part_of(x, y)], got + (size_t)y * stride + 3 * x, rgb + 3 * (y * W + x));
    line(label, way, part);
    return 0;
}

static int same(const char *a, const char *file, int x0, int y0) {
    uint8_t *rgb = read_ppm(a, &W, &H);
    int stride, worst = 0;
    long off = 0;
    const uint8_t *got = part_shown(file, x0, y0, &stride);
    for (int y = 0; y < H; y++)
        for (int x = 0; x < W; x++) {
            int far = 0;
            for (int c = 0; c < 3; c++) {
                int d = abs(got[(size_t)y * stride + 3 * x + c] - rgb[3 * (y * W + x) + c]);
                if (d > far) far = d;
            }
            if (far > worst) worst = far;
            if (far > 1) off++;
        }
    printf("worst=%d off=%.3f\n", worst, 100.0 * off / ((double)W * H));
    return 0;
}

int main(int argc, char **argv) {
    const char *verb = argc > 1 ? argv[1] : "";
    if ((argc == 4 || argc == 5) && !strcmp(verb, "split")) return kind(argv[4]), split(argv[2], argv[3]);
    if ((argc == 5 || argc == 6) && !strcmp(verb, "judge")) return kind(argv[5]), judge(argv[2], argv[3], argv[4]);
    if ((argc == 7 || argc == 8) && !strcmp(verb, "render")) return kind(argv[7]), W = atoi(argv[3]), H = atoi(argv[4]), render(argv[2], argv[5], argv[6]);
    if (argc == 8 && !strcmp(verb, "shown")) return shown(argv[2], argv[3], atoi(argv[4]), atoi(argv[5]), argv[6], argv[7]);
    if (argc == 6 && !strcmp(verb, "same")) return same(argv[2], argv[3], atoi(argv[4]), atoi(argv[5]));
    fprintf(stderr, "usage: chroma split PICTURE.ppm OUT.yuv [KIND] | judge PICTURE.ppm PLANES.yuv LABEL [KIND] |\n"
                    "       render PLANES.yuv WIDTH HEIGHT WAY OUT.ppm [KIND] | shown PICTURE.ppm SHOWN.ppm X Y LABEL WAY |\n"
                    "       same A.ppm SHOWN.ppm X Y      (KIND: middle, left or rdp; WAY: nearest, bilinear or guided)\n");
    return 2;
}
