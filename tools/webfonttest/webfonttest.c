/* Tries webfont_myos.c on Windows, see run.sh.  brotli PACKED PLAIN | same FONT FONT | show FONT OUT.ppm TEXT | fuzz FILE N */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include "../../third_party/netsurf/myos/webfont_myos.c"

static uint8_t *load(const char *name, size_t *n)
{
	FILE *f = fopen(name, "rb");
	uint8_t *d;
	if (f == NULL) { printf("no %s\n", name); exit(2); }
	fseek(f, 0, SEEK_END); *n = ftell(f); rewind(f);
	d = malloc(*n + 1);
	*n = fread(d, 1, *n, f);
	fclose(f);
	return d;
}

int main(int argc, char **argv)
{
	size_t n, m, size;
	uint8_t *a = load(argv[2], &n), *b;
	if (strcmp(argv[1], "brotli") == 0) {
		b = load(argv[3], &m);
		uint8_t *o = myos_brotli(a, n, m, &size);
		bool ok = o != NULL && size == m && memcmp(o, b, m) == 0;
		if (!ok) printf("BAD %s: %s size %zu of %zu\n", argv[2], o ? "differs" : "refused", o ? size : 0, m);
		return !ok;
	}
	if (strcmp(argv[1], "same") == 0) {
		b = load(argv[3], &m);
		clock_t t = clock();
		struct webfont *f = webfont_open(a, n), *g = webfont_open(b, m);
		if (!f || !g) { printf("BAD open %d %d\n", f != NULL, g != NULL); return 1; }
		int bad = f->letters != g->letters, seen = 0;
		for (int i = 0; i < f->letters; i++) {
			int x, y, w, h, x2, y2, w2, h2;
			uint8_t *p = webfont_picture(f, i, 23, 0.25f, 0, 0, &x, &y, &w, &h), *q = webfont_picture(g, i, 23, 0.25f, 0, 0, &x2, &y2, &w2, &h2);
			bool same = (p == NULL) == (q == NULL) && x == x2 && y == y2 && w == w2 && h == h2 && (p == NULL || memcmp(p, q, w * h) == 0) && webfont_width(f, i) == webfont_width(g, i);
			bad += !same; seen += p != NULL;
			free(p); free(q);
		}
		printf("%s %s: %d letters, %d drawn, %d differ, %ld ms\n", argv[2], argv[3], f->letters, seen, bad, (long)((clock() - t) * 1000 / CLOCKS_PER_SEC));
		return bad != 0;
	}
	if (strcmp(argv[1], "show") == 0) {
		struct webfont *f = webfont_open(a, n);
		if (!f) { puts("BAD open"); return 1; }
		static uint8_t page[260][900];
		float sizes[4] = { 13, 18, 30, 72 }; int base[4] = { 20, 50, 95, 190 };
		for (int s = 0; s < 4; s++) {
			float at = 10;
			for (const char *c = argv[4]; *c; c++) {
				int g = webfont_letter(f, (unsigned char)*c), x, y, w, h;
				uint8_t *p = webfont_picture(f, g, sizes[s], at - (int)at, 0, s == 1 ? sizes[s] / 24 : 0, &x, &y, &w, &h);
				for (int j = 0; j < h; j++) for (int i = 0; i < w; i++) {
					int px = (int)at + x + i, py = base[s] + y + j;
					if (px >= 0 && px < 900 && py >= 0 && py < 260 && page[py][px] < p[j * w + i]) page[py][px] = p[j * w + i];
				}
				free(p);
				at += webfont_width(f, g) * sizes[s];
			}
		}
		FILE *o = fopen(argv[3], "wb");
		fprintf(o, "P6\n900 260\n255\n");
		for (int j = 0; j < 260; j++) for (int i = 0; i < 900; i++) for (int c = 0; c < 3; c++) fputc(255 - page[j][i], o);
		fclose(o);
		return 0;
	}
	/* fuzz: damaged files, and damaged tables behind an undamaged packing (brotli would stop nearly all of them) */
	int times = atoi(argv[3]), opened = 0;
	unsigned seed = n;
#define R (seed = seed * 1103515245u + 12345u, seed >> 8)
	for (int i = 0; i < times; i++) {
		uint8_t *c = malloc(n); /* exactly as long as the file, so that the sanitizer sees a step too far */
		size_t len = R % 8 ? n : R % n;
		memcpy(c, a, n);
		for (int k = R % 12; k >= 0; k--) c[(R % 3 ? R % 2000 : R * 7u) % n] = R % 3 ? R : R % 2 ? 255 : 0;
		struct webfont *f = webfont_open(c, len);
		free(c);
		if (f == NULL) continue;
		opened++;
		for (int k = 0; k < 40; k++) {
			int x, y, w, h, used, l[4] = { R % f->letters, R % f->letters, R % f->letters, R % f->letters };
			webfont_letter(f, R % 0x11000); webfont_join(f, l, 4, &used); webfont_width(f, l[0]);
			free(webfont_picture(f, l[1], 5 + R % 60, 0.5f, k % 2 * 0.2f, k % 3, &x, &y, &w, &h));
		}
		webfont_free(f);
	}
	printf("fuzz %s: %d damaged files, %d still opened, no crash\n", argv[2], times, opened);
	return 0;
}
