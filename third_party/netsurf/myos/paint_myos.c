/*
 * My Rust OS: what modern pages look like, drawn straight into the frame buffer.
 * Part of our NetSurf port, GPL version 2 like NetSurf itself.
 *
 * NetSurf fills rectangles with one solid colour. Here: round corners (border-radius), colours with alpha,
 * linear gradients and soft shadows. A pixel at the edge of a corner is covered partly, so it gets a mix of
 * the new colour and what was there before (anti-aliasing): coverage = distance from the arc.
 */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <stdbool.h>
#include <stdint.h>
#include <libnsfb.h>
#include <libnsfb_plot.h>

#include "utils/utils.h"
#include "netsurf/plot_style.h"
#include "netsurf/css.h"
#include "html/html.h"
#include "html/private.h"
#include "html/box.h"
#include "html/layout_internal.h"

#include "myos/grid_myos.h"
#include "myos/paint_myos.h"

/* ---------- pixels: 0x00RRGGBB ---------- */

struct target { uint8_t *base; int stride, x0, y0, x1, y1; };

static bool aim(struct target *t, nsfb_t *fb, const struct rect *clip)
{
	nsfb_bbox_t c;
	int w, h;
	enum nsfb_format_e format;

	if (fb == NULL || !nsfb_plot_get_clip(fb, &c) || nsfb_get_geometry(fb, &w, &h, &format) != 0 || nsfb_get_buffer(fb, &t->base, &t->stride) != 0)
		return false;
	if (t->base == NULL || (format != NSFB_FMT_XRGB8888 && format != NSFB_FMT_ARGB8888))
		return false;
	t->x0 = c.x0 > 0 ? c.x0 : 0, t->y0 = c.y0 > 0 ? c.y0 : 0;
	t->x1 = c.x1 < w ? c.x1 : w, t->y1 = c.y1 < h ? c.y1 : h;
	if (clip != NULL) {
		if (clip->x0 > t->x0) t->x0 = clip->x0;
		if (clip->y0 > t->y0) t->y0 = clip->y0;
		if (clip->x1 < t->x1) t->x1 = clip->x1;
		if (clip->y1 < t->y1) t->y1 = clip->y1;
	}
	return t->x0 < t->x1 && t->y0 < t->y1;
}

static inline uint32_t *row(const struct target *t, int y) { return (uint32_t *)(t->base + (size_t)y * t->stride); }

/* a = 0..255 */
static inline uint32_t mix(uint32_t under, uint32_t over, unsigned a)
{
	unsigned b = 255 - a;
	uint32_t rb = ((over & 0xff00ff) * a + (under & 0xff00ff) * b + 0x800080), g = ((over & 0xff00) * a + (under & 0xff00) * b + 0x8000);
	return (((rb + ((rb >> 8) & 0xff00ff)) >> 8) & 0xff00ff) | (((g + ((g >> 8) & 0xff00)) >> 8) & 0xff00);
}

static inline uint32_t to_pixel(colour c) { return (c & 0xff) << 16 | (c & 0xff00) | (c >> 16 & 0xff); }
static inline unsigned alpha_of(colour c) { return 255 - (c >> 24); }

colour myos_blend(colour over, colour under)
{
	unsigned a = alpha_of(over);
	return a == 255 ? over : mix(under & 0xffffff, over & 0xffffff, a); /* the order of the channels does not matter */
}

void myos_fill(nsfb_t *fb, int x0, int y0, int x1, int y1, colour c)
{
	struct target t;
	uint32_t p = to_pixel(c);
	unsigned a = alpha_of(c);

	if (a == 0 || !aim(&t, fb, NULL))
		return;
	if (x0 < t.x0) x0 = t.x0;
	if (y0 < t.y0) y0 = t.y0;
	if (x1 > t.x1) x1 = t.x1;
	if (y1 > t.y1) y1 = t.y1;
	for (int y = y0; y < y1; y++) {
		uint32_t *d = row(&t, y);
		for (int x = x0; x < x1; x++) d[x] = mix(d[x], p, a);
	}
}

/* ---------- shapes ---------- */

/* a rectangle with four corner radii */
struct shape { int x0, y0, x1, y1, r[4]; };

/* how much of the pixel lies inside, 0..255 */
static unsigned inside(const struct shape *s, int x, int y)
{
	int k, cx, cy;

	if (x < s->x0 || x >= s->x1 || y < s->y0 || y >= s->y1)
		return 0;
	if (x < s->x0 + s->r[0] && y < s->y0 + s->r[0]) k = 0, cx = s->x0 + s->r[0], cy = s->y0 + s->r[0];
	else if (x >= s->x1 - s->r[1] && y < s->y0 + s->r[1]) k = 1, cx = s->x1 - s->r[1], cy = s->y0 + s->r[1];
	else if (x >= s->x1 - s->r[2] && y >= s->y1 - s->r[2]) k = 2, cx = s->x1 - s->r[2], cy = s->y1 - s->r[2];
	else if (x < s->x0 + s->r[3] && y >= s->y1 - s->r[3]) k = 3, cx = s->x0 + s->r[3], cy = s->y1 - s->r[3];
	else return 255;
	float dx = x + 0.5f - cx, dy = y + 0.5f - cy, d = s->r[k] + 0.5f - sqrtf(dx * dx + dy * dy);
	return d <= 0 ? 0 : d >= 1 ? 255 : (unsigned)(d * 255);
}

/* is the whole row between the corners? */
static bool straight(const struct shape *s, int y)
{
	int top = s->r[0] > s->r[1] ? s->r[0] : s->r[1], bottom = s->r[2] > s->r[3] ? s->r[2] : s->r[3];
	return y >= s->y0 + top && y < s->y1 - bottom;
}

static bool shape_of(struct shape *s, const css_computed_style *style, const css_unit_ctx *ctx, const struct rect *edge, float scale)
{
	*s = (struct shape){ edge->x0, edge->y0, edge->x1, edge->y1, { 0 } };
	if (!myos_radii(style, ctx, (edge->x1 - edge->x0) / scale, (edge->y1 - edge->y0) / scale, s->r))
		return false;
	for (int i = 0; i < 4; i++) s->r[i] *= scale;
	return true;
}

/* ---------- gradients: "ANGLE rrggbbaa POS rrggbbaa POS ..." ---------- */

struct gradient { float dx, dy, start, length; uint32_t c[16]; unsigned a[16]; float at[16]; int n; };

static bool read_gradient(const char *p, struct gradient *g, const struct rect *edge)
{
	char *end;
	float angle, w = edge->x1 - edge->x0, h = edge->y1 - edge->y0;

	if (p == NULL)
		return false;
	angle = strtof(p, &end) * 3.14159265f / 180;
	g->n = 0;
	for (p = end; g->n < 16; p = end) {
		unsigned long v = strtoul(p, &end, 16);
		if (end == p) break;
		g->c[g->n] = v >> 8 & 0xffffff;
		g->a[g->n] = v & 0xff;
		p = end;
		g->at[g->n++] = strtof(p, &end) / 100;
	}
	if (g->n < 2)
		return false;
	g->dx = (float)sin(angle), g->dy = -(float)cos(angle);
	g->length = fabsf(w * g->dx) + fabsf(h * g->dy);
	if (g->length < 1) g->length = 1;
	g->start = (edge->x0 + w / 2) * g->dx + (edge->y0 + h / 2) * g->dy - g->length / 2;
	return true;
}

static uint32_t gradient_at(const struct gradient *g, int x, int y, unsigned *a)
{
	float t = ((x + 0.5f) * g->dx + (y + 0.5f) * g->dy - g->start) / g->length;
	int i = 0;

	if (t <= g->at[0]) { *a = g->a[0]; return g->c[0]; }
	while (i + 1 < g->n && t > g->at[i + 1]) i++;
	if (i + 1 >= g->n) { *a = g->a[g->n - 1]; return g->c[g->n - 1]; }
	float span = g->at[i + 1] - g->at[i];
	unsigned k = span > 0 ? (unsigned)((t - g->at[i]) / span * 255) : 255;
	*a = (g->a[i] * (255 - k) + g->a[i + 1] * k) / 255;
	return mix(g->c[i], g->c[i + 1], k);
}

/* ---------- parts of a box ---------- */

bool myos_paint_background(const css_computed_style *style, const css_unit_ctx *ctx, const struct rect *edge, const struct rect *clip,
		float scale, colour *background)
{
	struct shape s;
	struct target t;
	struct gradient g;
	css_color css = 0;
	colour c;
	bool round = shape_of(&s, style, ctx, edge, scale), shade;

	css_computed_background_color(style, &css);
	c = nscss_color_to_ns(css);
	shade = read_gradient(myos_text(style, CSS_PROP_MYOS_GRADIENT), &g, edge);
	if (!shade && (alpha_of(c) == 0 || (!round && alpha_of(c) == 255)))
		return false;
	if (aim(&t, framebuffer_target(), clip)) {
		uint32_t p = to_pixel(c);
		unsigned a = alpha_of(c);
		if (t.x0 < s.x0) t.x0 = s.x0;
		if (t.y0 < s.y0) t.y0 = s.y0;
		if (t.x1 > s.x1) t.x1 = s.x1;
		if (t.y1 > s.y1) t.y1 = s.y1;
		for (int y = t.y0; y < t.y1; y++) {
			uint32_t *d = row(&t, y);
			bool whole = !round || straight(&s, y);
			if (!shade && whole && a == 255) {
				for (int x = t.x0; x < t.x1; x++) d[x] = p;
				continue;
			}
			for (int x = t.x0; x < t.x1; x++) {
				unsigned cover = whole ? 255 : inside(&s, x, y);
				if (cover == 0) continue;
				if (a > 0) d[x] = mix(d[x], p, a * cover / 255);
				if (shade) {
					unsigned ga;
					uint32_t gc = gradient_at(&g, x, y, &ga);
					d[x] = mix(d[x], gc, ga * cover / 255);
				}
			}
		}
	}
	*background = myos_blend(c, *background);
	if (shade) { /* text drawn on it is mixed with the middle colour */
		unsigned a;
		uint32_t m = gradient_at(&g, (edge->x0 + edge->x1) / 2, (edge->y0 + edge->y1) / 2, &a);
		*background = to_pixel(mix(to_pixel(*background), m, a));
	}
	return true;
}

static bool hex_color(const char *p, uint32_t *pixel, unsigned *a)
{
	unsigned r, g, b;
	float f = 1;
	if (sscanf(p, "rgba(%u,%u,%u,%f)", &r, &g, &b, &f) == 4) {
		*pixel = (r & 255) << 16 | (g & 255) << 8 | (b & 255);
		*a = f <= 0 ? 0 : f >= 1 ? 255 : (unsigned)(f * 255);
		return true;
	}
	if (*p == '#') {
		size_t n = strspn(p + 1, "0123456789abcdefABCDEF");
		unsigned long v = strtoul(p + 1, NULL, 16);
		*a = 255;
		if (n == 6) *pixel = v;
		else if (n == 3) *pixel = (v >> 8 & 15) * 0x110000 | (v >> 4 & 15) * 0x1100 | (v & 15) * 0x11;
		else return false;
		return true;
	}
	return false;
}

void myos_paint_shadow(const css_computed_style *style, const css_unit_ctx *ctx, const struct rect *edge, const struct rect *clip, float scale)
{
	const char *p = myos_text(style, CSS_PROP_MYOS_BOX_SHADOW);
	struct shape s, own;
	struct target t;

	if (p == NULL)
		return;
	shape_of(&own, style, ctx, edge, scale);
	for (int layer = 0; layer < 3 && p != NULL && *p != 0; layer++) {
		int v[4] = { 0 }, n = 0, depth = 0;
		uint32_t color = 0;
		unsigned a = 64;
		bool inset = false;
		while (*p != 0 && (*p != ',' || depth > 0)) {
			if (*p == ' ') { p++; continue; }
			if (strncmp(p, "inset", 5) == 0) { inset = true; p += 5; continue; }
			if (n < 4 && myos_length(&p, style, ctx, 0, &v[n])) { n++; continue; }
			hex_color(p, &color, &a);
			do {
				if (*p == '(') depth++;
				if (*p == ')') depth--;
				p++;
			} while (*p != 0 && (depth > 0 || (*p != ' ' && *p != ',')));
		}
		if (*p == ',') p++;
		if (inset || n < 2 || a == 0)
			continue;
		int blur = v[2] * scale, spread = v[3] * scale;
		if (blur < 0) blur = 0;
		if (blur > 60) blur = 60;
		s = own;
		s.x0 += v[0] * scale - spread, s.x1 += v[0] * scale + spread, s.y0 += v[1] * scale - spread, s.y1 += v[1] * scale + spread;
		if (s.x1 <= s.x0 || s.y1 <= s.y0)
			continue;
		struct rect reach = { s.x0 - blur, s.y0 - blur, s.x1 + blur, s.y1 + blur };
		if (clip != NULL) {
			if (clip->x0 > reach.x0) reach.x0 = clip->x0;
			if (clip->y0 > reach.y0) reach.y0 = clip->y0;
			if (clip->x1 < reach.x1) reach.x1 = clip->x1;
			if (clip->y1 < reach.y1) reach.y1 = clip->y1;
		}
		if (!aim(&t, framebuffer_target(), &reach))
			return;
		float radius = (own.r[0] + own.r[1] + own.r[2] + own.r[3]) / 4.0f + blur / 2.0f, wide = blur > 0 ? blur : 0.5f;
		float mx = (s.x0 + s.x1) / 2.0f, my = (s.y0 + s.y1) / 2.0f, hx = (s.x1 - s.x0) / 2.0f, hy = (s.y1 - s.y0) / 2.0f;
		if (radius > hx) radius = hx;
		if (radius > hy) radius = hy;
		for (int y = t.y0; y < t.y1; y++) {
			uint32_t *d = row(&t, y);
			for (int x = t.x0; x < t.x1; x++) {
				unsigned covered = inside(&own, x, y);
				if (covered == 255) { /* under the box itself: skip to its right side */
					if (straight(&own, y)) x = own.x1 - 1;
					continue;
				}
				float qx = fabsf(x + 0.5f - mx) - hx + radius, qy = fabsf(y + 0.5f - my) - hy + radius;
				float ox = qx > 0 ? qx : 0, oy = qy > 0 ? qy : 0, in = qx > qy ? qx : qy;
				float far = sqrtf(ox * ox + oy * oy) + (in < 0 ? in : 0) - radius; /* distance from the edge, < 0 inside */
				float k = 0.5f - far / (2 * wide);
				if (k <= 0) continue;
				if (k > 1) k = 1;
				k = k * k * (3 - 2 * k);
				d[x] = mix(d[x], color, (unsigned)(a * k) * (255 - covered) / 255);
			}
		}
	}
}

bool myos_paint_border(const struct box *box, const css_unit_ctx *ctx, const struct rect *edge, const struct rect *clip, float scale)
{
	const struct box_border *b = box->border;
	struct shape outer, inner;
	struct target t;
	int w = b[0].width * scale;

	for (int i = 0; i < 4; i++)
		if (b[i].width != b[0].width || b[i].c != b[0].c || b[i].style != CSS_BORDER_STYLE_SOLID)
			return false;
	if (w <= 0 || !shape_of(&outer, box->style, ctx, edge, scale))
		return false;
	inner = (struct shape){ outer.x0 + w, outer.y0 + w, outer.x1 - w, outer.y1 - w, { 0 } };
	for (int i = 0; i < 4; i++) inner.r[i] = outer.r[i] > w ? outer.r[i] - w : 0;
	if (!aim(&t, framebuffer_target(), clip))
		return true;
	colour c = nscss_color_to_ns(b[0].c);
	uint32_t p = to_pixel(c);
	unsigned a = alpha_of(c);
	if (t.x0 < outer.x0) t.x0 = outer.x0;
	if (t.y0 < outer.y0) t.y0 = outer.y0;
	if (t.x1 > outer.x1) t.x1 = outer.x1;
	if (t.y1 > outer.y1) t.y1 = outer.y1;
	for (int y = t.y0; y < t.y1; y++) {
		uint32_t *d = row(&t, y);
		bool middle = straight(&outer, y) && y >= inner.y0 && y < inner.y1;
		for (int x = t.x0; x < t.x1; x++) {
			if (middle && x == inner.x0 && inner.x1 > x) x = inner.x1;
			if (x >= t.x1) break;
			unsigned cover = inside(&outer, x, y) * (255 - inside(&inner, x, y)) / 255;
			if (cover > 0) d[x] = mix(d[x], p, a * cover / 255);
		}
	}
	return true;
}

/* ---------- cutting corners ---------- */

struct myos_corners { struct shape s; struct target t; uint32_t *kept[4]; int x[4], y[4]; };

struct myos_corners *myos_corners_begin(const css_computed_style *style, const css_unit_ctx *ctx, const struct rect *edge, const struct rect *clip, float scale)
{
	struct myos_corners *c;
	struct shape s;

	if (style == NULL || !shape_of(&s, style, ctx, edge, scale) || (c = calloc(1, sizeof(*c))) == NULL)
		return NULL;
	c->s = s;
	if (!aim(&c->t, framebuffer_target(), clip)) {
		free(c);
		return NULL;
	}
	for (int k = 0; k < 4; k++) {
		int r = s.r[k];
		c->x[k] = k == 0 || k == 3 ? s.x0 : s.x1 - r;
		c->y[k] = k < 2 ? s.y0 : s.y1 - r;
		if (r <= 0 || c->x[k] >= c->t.x1 || c->x[k] + r <= c->t.x0 || c->y[k] >= c->t.y1 || c->y[k] + r <= c->t.y0)
			continue;
		c->kept[k] = malloc(sizeof(uint32_t) * r * r);
		if (c->kept[k] == NULL)
			continue;
		for (int j = 0; j < r; j++)
			for (int i = 0; i < r; i++) {
				int x = c->x[k] + i, y = c->y[k] + j;
				if (x >= c->t.x0 && x < c->t.x1 && y >= c->t.y0 && y < c->t.y1) c->kept[k][j * r + i] = row(&c->t, y)[x];
			}
	}
	return c;
}

void myos_corners_end(struct myos_corners *c)
{
	if (c == NULL)
		return;
	for (int k = 0; k < 4; k++) {
		int r = c->s.r[k];
		if (c->kept[k] == NULL)
			continue;
		for (int j = 0; j < r; j++)
			for (int i = 0; i < r; i++) {
				int x = c->x[k] + i, y = c->y[k] + j;
				if (x < c->t.x0 || x >= c->t.x1 || y < c->t.y0 || y >= c->t.y1) continue;
				unsigned cover = inside(&c->s, x, y);
				uint32_t *d = &row(&c->t, y)[x];
				if (cover < 255) *d = mix(c->kept[k][j * r + i], *d, cover);
			}
		free(c->kept[k]);
	}
	free(c);
}

/* ---------- sizes of pictures ---------- */

bool myos_fit(const css_computed_style *style, const css_unit_ctx *ctx, bool background, int room_w, int room_h, int *w, int *h)
{
	const char *p = myos_text(style, CSS_PROP_MYOS_OBJECT_FIT);
	int a = 0, b = 0;

	if (p == NULL || *w <= 0 || *h <= 0 || room_w <= 0 || room_h <= 0)
		return false;
	bool cover = strncmp(p, "cover", 5) == 0, contain = strncmp(p, "contain", 7) == 0;
	if (strncmp(p, "scale-down", 10) == 0) contain = *w > room_w || *h > room_h;
	if (cover || contain) {
		bool by_width = ((int64_t)room_w * *h > (int64_t)room_h * *w) == cover;
		if (by_width) *h = (int64_t)*h * room_w / *w, *w = room_w;
		else *w = (int64_t)*w * room_h / *h, *h = room_h;
		if (*w < 1) *w = 1;
		if (*h < 1) *h = 1;
		return true;
	}
	if (!background)
		return strncmp(p, "none", 4) == 0 || strncmp(p, "scale-down", 10) == 0;
	bool have_a = myos_length(&p, style, ctx, room_w, &a);
	if (!have_a) while (*p != 0 && *p != ' ') p++;
	bool have_b = myos_length(&p, style, ctx, room_h, &b);
	if (!have_a && !have_b)
		return false;
	if (!have_a) a = (int64_t)*w * b / *h;
	if (!have_b) b = (int64_t)*h * a / *w;
	if (a < 1 || b < 1 || a > 20000 || b > 20000)
		return false;
	*w = a, *h = b;
	return true;
}
