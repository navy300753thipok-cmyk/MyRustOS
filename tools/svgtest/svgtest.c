/* svgtest: runs third_party/netsurf/myos/svgdraw_myos.c on the PC (. ./run.sh)
 *   svgtest IN.svg OUT.ppm WIDTH HEIGHT    draws on a white and grey chess board
 *   svgtest fuzz N FILE.svg...             damaged pictures must not crash */
#include <stdio.h>
#include <time.h>
#ifdef _WIN32
#define strncasecmp _strnicmp
#define strcasecmp _stricmp
#endif
#include "svgdraw_myos.c"

static char *load(const char *name, size_t *n)
{
	FILE *f = fopen(name, "rb");
	if (f == NULL) return NULL;
	fseek(f, 0, SEEK_END), *n = ftell(f), rewind(f);
	char *t = malloc(*n + 1);
	*n = fread(t, 1, *n, f);
	fclose(f);
	return t;
}

int main(int argc, char **argv)
{
	size_t n;
	if (argc > 3 && !strcmp(argv[1], "fuzz")) {
		srand(3);
		clock_t worst = 0;
		for (long i = 0; i < atol(argv[2]); i++) {
			char *t = load(argv[3 + rand() % (argc - 3)], &n);
			if (t == NULL || n == 0) continue;
			for (int k = rand() % 12; k >= 0; k--) {
				size_t at = rand() % n;
				if (rand() % 2) t[at] = "<>/=\"' 0123456789.-eMmLlAaCcZz#(),&\0"[rand() % 36];
				else { size_t m = rand() % 40; if (at + m < n) memmove(t + at, t + at + m, n - at - m), n -= m; }
			}
			char *exact = malloc(n);
			memcpy(exact, t, n);
			clock_t start = clock();
			struct myos_svg *s = myos_svg_parse(exact, n);
			if (s != NULL) {
				int w = 1 + rand() % 90, h = 1 + rand() % 90;
				float a, b;
				uint8_t *px = malloc(w * h * 4);
				myos_svg_size(s, &a, &b);
				myos_svg_draw(s, px, w, h, w * 4);
				myos_svg_free(s);
				free(px);
			}
			if (clock() - start > worst) worst = clock() - start;
			free(exact), free(t);
		}
		printf("fuzz done, slowest %ld ms\n", (long)(worst * 1000 / CLOCKS_PER_SEC));
		return 0;
	}
	char *t = load(argv[1], &n);
	struct myos_svg *s = t != NULL ? myos_svg_parse(t, n) : NULL;
	if (s == NULL) { printf("%s: not an SVG picture\n", argv[1]); return 1; }
	int w = atoi(argv[3]), h = atoi(argv[4]);
	float a, b;
	uint8_t *px = malloc(w * h * 4);
	clock_t start = clock();
	myos_svg_size(s, &a, &b);
	myos_svg_draw(s, px, w, h, w * 4);
	printf("%s: %g x %g, %d shapes, %ld ms\n", argv[1], a, b, s->shapes, (long)((clock() - start) * 1000 / CLOCKS_PER_SEC));
	FILE *f = fopen(argv[2], "wb");
	fprintf(f, "P6\n%d %d\n255\n", w, h);
	for (int y = 0; y < h; y++) for (int x = 0; x < w; x++) {
		uint8_t *p = px + (y * w + x) * 4;
		int under = (x / 16 + y / 16) & 1 ? 225 : 255;
		for (int c = 0; c < 3; c++) fputc((p[c] * p[3] + under * (255 - p[3])) / 255, f);
	}
	fclose(f);
	return 0;
}
