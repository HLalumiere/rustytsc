/* Ways of making full colour again from a picture whose colour planes are half the size
 * each way (4:2:0, as JPEG's lower qualities and H.264 have it), measured against the
 * picture they came from. For scripts/compare-chroma.sh.
 *
 *   chroma split PICTURE.ppm OUT.yuv
 *       The picture as planes: brightness at full size, the two colour planes at half,
 *       each of their samples the mean of the four pixels it stands for (so it sits at
 *       their middle, as JPEG has it). JFIF's sums, the full range.
 *   chroma judge PICTURE.ppm PLANES.yuv LABEL
 *       PLANES.yuv (as split writes them, or as a codec gave them back) made RGB again
 *       in each way, and how far each is from PICTURE.ppm: a line per way, with a
 *       pair of figures for each of the picture's three parts: the left half's upper
 *       half (a fractal, another colour at every pixel), its lower half (colours that
 *       run into each other smoothly) and the right half (coloured text). The four
 *       pixels on each side of where two parts meet count for none: what happens at
 *       that edge is neither part's.
 *
 * The ways:
 *   nearest    each colour sample for its four pixels
 *   bilinear   between the four colour samples around a pixel: what a GPU's linear
 *              filter gives, and what rustytsc does today
 *   guided S   bilinear, with each of the four samples weighed by how near the
 *              brightness it stands for is to the pixel's own (1 / (1 + (d / S)^2)): a
 *              pixel takes its colour from its own side of an edge. Five more texture
 *              reads in a shader.
 *   wide S     the same over the sixteen samples around
 */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int W, H;

static uint8_t *read_ppm(const char *path) {
    FILE *f = fopen(path, "rb");
    int max;
    if (!f || fscanf(f, "P6 %d %d %d", &W, &H, &max) != 3 || max != 255 || fgetc(f) == EOF) {
        fprintf(stderr, "chroma: %s is no P6 picture of 255 levels\n", path);
        exit(2);
    }
    if (W % 2 || H % 2) { fprintf(stderr, "chroma: %dx%d: both sides must be even\n", W, H); exit(2); }
    uint8_t *rgb = malloc((size_t)W * H * 3);
    if (fread(rgb, 3, (size_t)W * H, f) != (size_t)W * H) { fprintf(stderr, "chroma: %s is cut short\n", path); exit(2); }
    fclose(f);
    return rgb;
}

static uint8_t clamp(double v) { return v < 0 ? 0 : v > 255 ? 255 : (uint8_t)(v + 0.5); }

static int split(const char *picture, const char *out) {
    uint8_t *rgb = read_ppm(picture);
    int cw = W / 2, ch = H / 2;
    uint8_t *y = malloc((size_t)W * H), *u = malloc((size_t)cw * ch), *v = malloc((size_t)cw * ch);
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
            u[j * cw + i] = clamp((fu[a] + fu[a + 1] + fu[a + W] + fu[a + W + 1]) / 4);
            v[j * cw + i] = clamp((fv[a] + fv[a + 1] + fv[a + W] + fv[a + W + 1]) / 4);
        }
    FILE *f = fopen(out, "wb");
    if (!f) { perror(out); return 2; }
    fwrite(y, 1, (size_t)W * H, f), fwrite(u, 1, (size_t)cw * ch, f), fwrite(v, 1, (size_t)cw * ch, f);
    return fclose(f) ? 2 : 0;
}

static uint8_t *Y, *U, *V;
static double *low; /* the brightness each colour sample stands for */

static int clampi(int v, int most) { return v < 0 ? 0 : v > most ? most : v; }

/* The colour at pixel x, y: `radius` 0 for the nearest sample, 1 for the four around, 2
 * for sixteen; `sigma` 0 for no weighing by brightness. */
static void colour(int x, int y, int radius, double sigma, double *u, double *v) {
    int cw = W / 2, ch = H / 2;
    if (radius == 0) {
        *u = U[(y / 2) * cw + x / 2], *v = V[(y / 2) * cw + x / 2];
        return;
    }
    double cx = (x + 0.5) / 2 - 0.5, cy = (y + 0.5) / 2 - 0.5;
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

struct score { double squares; long n, far; };

static void judge_way(const uint8_t *rgb, const char *label, const char *way, int radius, double sigma) {
    struct score part[3] = { { 0, 0, 0 }, { 0, 0, 0 }, { 0, 0, 0 } };
    for (int y = 0; y < H; y++)
        for (int x = 0; x < W; x++) {
            if (abs(x - W / 2) < 4 || (x < W / 2 && abs(y - H / 2) < 4)) continue;
            double u, v, l = Y[y * W + x];
            colour(x, y, radius, sigma, &u, &v);
            u -= 128, v -= 128;
            int made[3] = { clamp(l + 1.402 * v), clamp(l - 0.344136 * u - 0.714136 * v), clamp(l + 1.772 * u) };
            struct score *s = &part[x >= W / 2 ? 2 : y >= H / 2];
            int worst = 0;
            for (int c = 0; c < 3; c++) {
                int d = abs(made[c] - rgb[3 * (y * W + x) + c]);
                s->squares += d * d;
                if (d > worst) worst = d;
            }
            s->n++;
            if (worst > 24) s->far++;
        }
    printf("%s|%s", label, way);
    for (int p = 0; p < 3; p++) {
        double mse = part[p].squares / (3.0 * part[p].n);
        printf("|%.2f|%.2f", mse > 0 ? 10 * log10(255.0 * 255.0 / mse) : 99.0, 100.0 * part[p].far / part[p].n);
    }
    printf("\n");
}

static int judge(const char *picture, const char *planes, const char *label) {
    uint8_t *rgb = read_ppm(picture);
    int cw = W / 2, ch = H / 2;
    size_t size = (size_t)W * H + 2 * (size_t)cw * ch;
    uint8_t *data = malloc(size);
    FILE *f = fopen(planes, "rb");
    if (!f || fread(data, 1, size, f) != size) { fprintf(stderr, "chroma: %s hasn't the planes of a %dx%d picture\n", planes, W, H); return 2; }
    fclose(f);
    Y = data, U = data + (size_t)W * H, V = U + (size_t)cw * ch;
    low = malloc(sizeof(double) * cw * ch);
    for (int j = 0; j < ch; j++)
        for (int i = 0; i < cw; i++) {
            int a = 2 * j * W + 2 * i;
            low[j * cw + i] = (Y[a] + Y[a + 1] + Y[a + W] + Y[a + W + 1]) / 4.0;
        }
    judge_way(rgb, label, "nearest", 0, 0);
    judge_way(rgb, label, "bilinear", 1, 0);
    judge_way(rgb, label, "guided 4", 1, 4);
    judge_way(rgb, label, "guided 10", 1, 10);
    judge_way(rgb, label, "guided 24", 1, 24);
    judge_way(rgb, label, "wide 10", 2, 10);
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 4 && !strcmp(argv[1], "split")) return split(argv[2], argv[3]);
    if (argc == 5 && !strcmp(argv[1], "judge")) return judge(argv[2], argv[3], argv[4]);
    fprintf(stderr, "usage: chroma split PICTURE.ppm OUT.yuv | chroma judge PICTURE.ppm PLANES.yuv LABEL\n");
    return 2;
}
