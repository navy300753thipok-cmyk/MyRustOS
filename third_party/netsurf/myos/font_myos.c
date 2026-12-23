/*
 * font_myos.c - smooth text for web pages (My Rust OS port of NetSurf; GPL v2 like NetSurf)
 *
 * Web pages use letters of any size. font_web.bin (made by `python tools/make_art.py fonts` from Inter and Noto Sans
 * Thai, both under the OFL) has one picture of every letter, 40 pixels high, regular and bold. A letter is made smaller
 * by averaging the part of that picture under each pixel; the result is kept, so a page draws from memory.
 * Italic = the rows are moved sideways while making it smaller.
 *
 * The file: for both faces u32 count, count x struct letter, 46 consonants x 6 int8, 7 upper vowels x 2 int8 (how far
 * marks move, in 1/4 pixel), padding to 4; then the pictures, 4 bits a pixel. The same as src/font_smooth.bin.
 */
#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libnsfb.h>
#include <libnsfb_plot.h>

#include "utils/errors.h"
#include "utils/utf8.h"
#include "netsurf/browser.h"
#include "netsurf/browser_window.h"
#include "netsurf/plot_style.h"
#include "framebuffer/gui.h"
#include "framebuffer/font.h"
#include "myos/font_myos.h"
#include "myos/webfont_myos.h"
#include "myos/webfonts_myos.h"
#include "font-path.h" /* FONT_WEB_BIN, FONT_WEB_COUNT */

__asm__(".section .rodata.font_web,\"a\"\n.balign 4\n.globl font_web\nfont_web:\n.incbin \"" FONT_WEB_BIN "\"\n.previous\n");
extern const uint8_t font_web[];

#define EM 40
#define COUNT FONT_WEB_COUNT
struct letter { uint16_t code, advance; int8_t x, y; uint8_t w, h; uint32_t at; }; /* advance in 1/64 pixel */
#define BASES (4 + COUNT * sizeof(struct letter))
#define VOWELS (BASES + 46 * 6)
#define FACE ((VOWELS + 7 * 2 + 3) / 4 * 4)
#define PICTURES (font_web + 2 * FACE)

static bool wanted = true;
static nsfb_t *nsfb; /* what the current smooth_plot draws on */

void smooth_init(void)
{
	char path[256], word[8] = "";
	const char *home = getenv("HOME");
	snprintf(path, sizeof path, "%s/font.cfg", home ? home : "");
	FILE *f = fopen(path, "r");
	if (f == NULL)
		return;
	if (fgets(word, sizeof word, f) != NULL && strncmp(word, "pixel", 5) == 0)
		wanted = false;
	fclose(f);
}

bool smooth_font(const plot_font_style_t *fstyle)
{
	return wanted && (fstyle->family != PLOT_FONT_FAMILY_MONOSPACE || (fstyle->web != 0 &&
		webfonts_ready(fstyle->web, fstyle->weight, (fstyle->flags & (FONTF_ITALIC | FONTF_OBLIQUE)) != 0)));
}

/* ---------- letters ---------- */

struct look { float px, scale; int bold; bool italic; const plot_font_style_t *style; };

static struct look look_of(const plot_font_style_t *fstyle)
{
	struct look k;
	k.px = (float)fstyle->size * browser_get_dpi() / (72.0f * PLOT_STYLE_SCALE);
	if (k.px < 5) k.px = 5;
	if (k.px > 160) k.px = 160;
	k.px = (int)(k.px * 16 + 0.5f) / 16.0f; /* the cache knows sizes in steps of 1/16 */
	k.scale = k.px / EM;
	k.bold = fstyle->weight >= 600;
	k.italic = (fstyle->flags & (FONTF_ITALIC | FONTF_OBLIQUE)) != 0;
	k.style = fstyle;
	return k;
}

static const struct letter *letter_of(int bold, uint32_t code)
{
	const struct letter *all = (const struct letter *)(font_web + bold * FACE + 4);
	if (code >= 0x20 && code < 0x7f)
		return &all[code - 0x20]; /* ASCII is at the start, complete */
	int low = 0, high = COUNT;
	while (low < high) {
		int middle = (low + high) / 2;
		if (all[middle].code == code)
			return &all[middle];
		if (all[middle].code < code)
			low = middle + 1;
		else
			high = middle;
	}
	return NULL;
}

struct made { uint64_t key; int16_t x, y, w, h; uint8_t *dots; };
#define SLOTS 8192 /* a power of 2 */
static struct made cache[SLOTS];
static int cached;
static size_t cached_bytes;

/* the average of values[a..b), a and b anywhere; sums[i] = values before i */
static float average(const float *sums, int n, float a, float b)
{
	float from = a < 0 ? 0 : a > n ? n : a, to = b < 0 ? 0 : b > n ? n : b;
	int i = (int)from, j = (int)to;
	float s = sums[i] + (i < n ? (from - i) * (sums[i + 1] - sums[i]) : 0);
	float e = sums[j] + (j < n ? (to - j) * (sums[j + 1] - sums[j]) : 0);
	return (e - s) / (b - a);
}

/* the part of the big picture under pixel i; at least one pixel wide, or big letters would show squares */
static void under(float i, float scale, float *a, float *b)
{
	float size = 1 / scale, middle = (i + 0.5f) * size;
	if (size < 1)
		size = 1;
	*a = middle - size / 2;
	*b = middle + size / 2;
}

static void make(struct made *m, const struct letter *l, const struct look *k, float part)
{
	const float slant = k->italic ? 0.2f : 0;
	const uint8_t *from = PICTURES + l->at;
	m->dots = NULL;
	m->w = m->h = 0;
	if (l->w == 0)
		return;
	float left = l->x - slant * (l->y + l->h), right = l->x + l->w - slant * l->y;
	int x0 = (int)floorf(left * k->scale + part) - 1, x1 = (int)ceilf(right * k->scale + part) + 1;
	int y0 = (int)floorf(l->y * k->scale) - 1, y1 = (int)ceilf((l->y + l->h) * k->scale) + 1;
	int w = x1 - x0, h = y1 - y0;
	float *rows = malloc(sizeof(float) * w * (l->h + 1));
	uint8_t *dots = malloc(w * h);
	if (rows == NULL || dots == NULL) {
		free(rows);
		free(dots);
		return;
	}
	/* across: every row of the big picture becomes w values; rows[] adds them up downwards */
	float sums[257];
	memset(rows, 0, sizeof(float) * w);
	for (int j = 0; j < l->h; j++) {
		sums[0] = 0;
		for (int i = 0; i < l->w; i++) {
			unsigned n = (unsigned)j * l->w + i;
			sums[i + 1] = sums[i] + ((from[n / 2] >> (n % 2 * 4)) & 15);
		}
		float move = l->x - slant * (l->y + j + 0.5f);
		for (int i = 0; i < w; i++) {
			float a, b;
			under(x0 + i - part, k->scale, &a, &b);
			rows[(j + 1) * w + i] = rows[j * w + i] + average(sums, l->w, a - move, b - move);
		}
	}
	/* down */
	for (int j = 0; j < h; j++) {
		float a, b;
		under(y0 + j, k->scale, &a, &b);
		a -= l->y;
		b -= l->y;
		float from_row = a < 0 ? 0 : a > l->h ? l->h : a, to_row = b < 0 ? 0 : b > l->h ? l->h : b;
		int p = (int)from_row, q = (int)to_row;
		int p1 = p < l->h ? p + 1 : p, q1 = q < l->h ? q + 1 : q;
		for (int i = 0; i < w; i++) {
			float s = rows[p * w + i] + (from_row - p) * (rows[p1 * w + i] - rows[p * w + i]);
			float e = rows[q * w + i] + (to_row - q) * (rows[q1 * w + i] - rows[q * w + i]);
			int v = (int)((e - s) / (b - a) * 17 + 0.5f);
			dots[j * w + i] = v > 255 ? 255 : v < 0 ? 0 : v;
		}
	}
	free(rows);
	m->x = x0;
	m->y = y0;
	m->w = w;
	m->h = h;
	m->dots = dots;
	cached_bytes += w * h;
}

/* l, or a letter of a font that came with the page */
static void draw(const struct letter *l, const struct webfonts_pick *web, const struct look *k, float x, int y)
{
	int quarter = (int)floorf(x * 4 + 0.5f); /* letters stand on quarters of a pixel */
	int whole = quarter >> 2, part = quarter & 3;
	uint32_t index = web != NULL ? (uint32_t)web->letter : (uint32_t)(l - (const struct letter *)(font_web + k->bold * FACE + 4));
	int italic = web != NULL ? web->slant : k->italic, bold = web != NULL ? web->bold : k->bold;
	uint64_t key = ((uint64_t)(web != NULL ? web->id : 0) << 32 | index << 16 | (uint32_t)(k->px * 16) << 4 | part << 2 | italic << 1 | bold) + 1;
	uint32_t home = (((uint32_t)key ^ (uint32_t)(key >> 32) * 40503u) * 2654435761u) >> 19, slot = home;
	while (cache[slot].key != 0 && cache[slot].key != key)
		slot = (slot + 1) % SLOTS;
	struct made *m = &cache[slot];
	if (m->key == 0) {
		if (cached > SLOTS / 2 || cached_bytes > (4 << 20)) {
			for (int i = 0; i < SLOTS; i++)
				free(cache[i].dots);
			memset(cache, 0, sizeof cache);
			cached = 0;
			cached_bytes = 0;
			m = &cache[home];
		}
		m->key = key;
		cached++;
		if (web != NULL) {
			int wx, wy, ww, wh;
			m->dots = webfont_picture(web->font, web->letter, k->px, part / 4.0f, web->slant ? 0.2f : 0, web->bold ? k->px / 24 : 0, &wx, &wy, &ww, &wh);
			m->x = wx, m->y = wy, m->w = ww, m->h = wh;
			if (m->dots != NULL)
				cached_bytes += (size_t)ww * wh;
		} else {
			make(m, l, k, part / 4.0f);
		}
	}
	if (m->dots == NULL)
		return;
	nsfb_bbox_t at = { whole + m->x, y + m->y, whole + m->x + m->w, y + m->y + m->h };
	nsfb_plot_glyph8(nsfb, &at, m->dots, m->w, k->style->foreground);
}

/* ---------- text: one letter with everything that stands above and below it at a time ---------- */

static int upper_index(uint32_t c)
{
	static const uint16_t upper[] = { 0xe31, 0xe34, 0xe35, 0xe36, 0xe37, 0xe47, 0xe4d };
	for (int i = 0; i < 7; i++)
		if (upper[i] == c)
			return i;
	return -1;
}
static bool is_lower(uint32_t c) { return c >= 0xe38 && c <= 0xe3a; }

static uint32_t next_char(const char *text, size_t length, size_t *i)
{
	if (*i >= length)
		return 0;
	uint32_t c = (unsigned char)text[*i];
	if (c < 0x80) {
		++*i;
		return c;
	}
	c = utf8_to_ucs4(text + *i, length - *i);
	*i = utf8_next(text, length, *i);
	return c;
}

static float put(const struct look *k, const struct letter *l, bool show, float x, int y, int dx, int dy)
{
	if (l == NULL)
		return 0;
	if (show)
		draw(l, NULL, k, x + dx / 4.0f * k->scale, y + (int)floorf(dy / 4.0f * k->scale + 0.5f));
	return l->advance / 64.0f * k->scale;
}

/* the letter at byte *i (moves *i behind it): its width; drawn at x on line y if show */
static float cluster(const struct look *k, const char *text, size_t length, size_t *i, bool show, float x, int y)
{
	size_t start = *i;
	uint32_t c = next_char(text, length, i);
	struct webfonts_pick web;
	/* Thai stays in our own font: its marks need tables that we only have for that one */
	if (k->style->web != 0 && c >= 0x20 && !(c >= 0xe00 && c <= 0xe7f) && webfonts_pick(k->style->web, k->style->weight, k->italic, c, &web)) {
		if (webfont_joins(web.font) && c > 0x20) { /* icon fonts: "menu" is one picture */
			int letters[32], count = 0, used = 0;
			size_t at[33], look = start;
			while (count < 32 && look < length && (unsigned char)text[look] > 0x20) {
				at[count] = look;
				letters[count++] = webfont_letter(web.font, next_char(text, length, &look));
			}
			at[count] = look;
			int joined = count > 1 ? webfont_join(web.font, letters, count, &used) : 0;
			if (joined != 0) {
				web.letter = joined;
				*i = at[used];
			}
		}
		if (show && c > 0x20)
			draw(NULL, &web, k, x, y);
		return webfont_width(web.font, web.letter) * k->px;
	}
	if (c > 0x20 && c < 0x7f) /* most of the web */
		return put(k, letter_of(k->bold, c), show, x, y, 0, 0);
	if (c <= 0x20 || c == 0xa0 || c == 0x202f)
		return letter_of(k->bold, ' ')->advance / 64.0f * k->scale;
	if (c >= 0x2000 && c <= 0x200a)
		return c <= 0x2003 ? k->px * (c & 1 ? 1 : 0.5f) : k->px * 0.2f;
	if ((c >= 0x200b && c <= 0x200f) || c == 0xad || c == 0x2060 || c == 0xfeff || (c >= 0x300 && c <= 0x36f) || (c >= 0xfe00 && c <= 0xfe0f))
		return 0; /* nothing to see */

	if (!(c >= 0xe01 && c <= 0xe5b)) {
		const struct letter *l = letter_of(k->bold, c);
		if (l != NULL)
			return put(k, l, show, x, y, 0, 0);
		/* not in our font (Chinese, Arabic ...): the pixel letter, or a box with its number */
		int size = k->px >= 26 ? 2 : 1, w = FB_FONT_WIDTH * size, h = FB_FONT_HEIGHT * size;
		if (show) {
			nsfb_bbox_t at = { (int)(x + 0.5f), y - h * 3 / 4 + 1, (int)(x + 0.5f) + w, y - h * 3 / 4 + 1 + h };
			nsfb_plot_glyph1(nsfb, &at, fb_get_glyph(c, fb_get_font_style(k->style), size), FB_FONT_PITCH * size, k->style->foreground);
		}
		return w;
	}

	if (c == 0xe33) /* sara am without its letter */
		return put(k, letter_of(k->bold, 0xe32), show, x, y, 0, 0);

	/* Thai: look ahead first. Is there a vowel below? Does it end in sara am (= a ring above this letter + sara aa)? */
	size_t look = *i;
	bool low = false;
	uint32_t m;
	while (thai_mark(m = next_char(text, length, &look)))
		low |= is_lower(m);
	bool am = m == 0xe33;
	const int8_t *tables = (const int8_t *)font_web + k->bold * FACE;
	static const int8_t none[6];
	const int8_t *move = c <= 0xe2e ? tables + BASES + (c - 0xe01) * 6 : none; /* vowel above, tone, vowel below: x, y */
	uint32_t shape = low && (c == 0xe0d || c == 0xe10) ? 0xf780 | (c & 0x7f) : c; /* YO YING and THO THAN without foot */
	float wide = put(k, letter_of(k->bold, shape), show, x, y, 0, 0);
	int above = am ? upper_index(0xe4d) : -1;
	if (am)
		put(k, letter_of(k->bold, 0xe4d), show, x, y, move[0], move[1]);
	for (;;) {
		size_t after = *i;
		m = next_char(text, length, &after);
		if (!thai_mark(m))
			break;
		*i = after;
		int up = upper_index(m);
		if (up >= 0) {
			above = up;
			put(k, letter_of(k->bold, m), show, x, y, move[0], move[1]);
		} else if (is_lower(m)) {
			put(k, letter_of(k->bold, m), show, x, y, move[4], move[5]);
		} else if (above >= 0) { /* a tone above a vowel is a second, higher picture */
			const int8_t *v = tables + VOWELS + above * 2;
			put(k, letter_of(k->bold, 0xf700 | (m & 0x7f)), show, x, y, move[0] + v[0], move[1] + v[1]);
		} else {
			put(k, letter_of(k->bold, m), show, x, y, move[2], move[3]);
		}
	}
	if (am) {
		next_char(text, length, i);
		wide += put(k, letter_of(k->bold, 0xe32), show, x + wide, y, 0, 0);
	}
	return wide;
}

int smooth_width(const plot_font_style_t *fstyle, const char *text, size_t length)
{
	struct look k = look_of(fstyle);
	float x = 0;
	for (size_t i = 0; i < length;)
		x += cluster(&k, text, length, &i, false, 0, 0);
	return (int)(x + 0.5f);
}

void smooth_plot(nsfb_t *surface, const plot_font_style_t *fstyle, int x, int y, const char *text, size_t length)
{
	nsfb = surface;
	struct look k = look_of(fstyle);
	float at = x;
	for (size_t i = 0; i < length;)
		at += cluster(&k, text, length, &i, true, at, y);
}

void smooth_position(const plot_font_style_t *fstyle, const char *text, size_t length, int x, size_t *offset, int *actual_x)
{
	struct look k = look_of(fstyle);
	float at = 0;
	size_t i = 0;
	while (i < length) {
		size_t next = i;
		float w = cluster(&k, text, length, &next, false, 0, 0);
		if (at + w / 2 >= x)
			break;
		at += w;
		i = next;
	}
	*offset = i;
	*actual_x = (int)(at + 0.5f);
}

/* the same rules as fb_font_split in font_internal.c */
void smooth_split(const plot_font_style_t *fstyle, const char *text, size_t length, int x, size_t *offset, int *actual_x)
{
	struct look k = look_of(fstyle);
	float at = 0, space_x = 0, cluster_x = 0;
	size_t i = 0, space = 0, letter = 0;
	while (i < length) {
		if (text[i] == ' ' || thai_break(text, length, i)) {
			space_x = at;
			space = i;
		} else if (thai_cluster(text, length, i)) {
			cluster_x = at;
			letter = i;
		}
		at += cluster(&k, text, length, &i, false, 0, 0);
		if (at > x && space == 0 && letter != 0 && x >= 6 * k.px) {
			*actual_x = (int)(cluster_x + 0.5f);
			*offset = letter;
			return;
		}
		if (at > x && space != 0) {
			*actual_x = (int)(space_x + 0.5f);
			*offset = space;
			return;
		}
	}
	*actual_x = (int)(at + 0.5f);
	*offset = length;
}
