/* css_myos.c - rewrites modern CSS into what LibCSS understands
 *
 * LibCSS (2024) knows CSS 2.1 and some of CSS 3. Sites of today are written with custom properties, calc(),
 * nesting, :is(), oklch() ... and a declaration LibCSS cannot read is thrown away, so pages lost most of their
 * look. Instead of changing every part of LibCSS, the text of a sheet is taken apart here and written again:
 *
 *   1. myos_css_parse     text -> list of rules. @layer/@supports/@container are resolved, nested rules
 *                         become flat, selectors LibCSS does not know are expanded (:is) or dropped.
 *   2. myos_vars_add      collects --name: value. One that applies to <html> or <body> counts for the page.
 *   3. myos_css_write     rules -> text: var() replaced, calc() worked out, new colours turned into rgba(),
 *                         logical properties into left/right ..., grid and corners into -myos-* strings.
 *
 * Custom properties set further down (".btn-blue { --bg: blue }" with ".btn { background: var(--bg) }") would
 * need the cascade itself. Here the rule is written once more for that place: ".btn.btn-blue, .btn-blue .btn".
 *
 * It does not depend on NetSurf: tools/csstest runs it on the PC.
 */

#include <ctype.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>

#include "css_myos.h"

#define MAX_SELECTORS 64	/* one rule, after :is() and nesting */
#define MAX_OUTPUT (6u << 20)

/* ---------- small tools ---------- */

struct str { const char *p; size_t n; };
#define S(literal) ((struct str){ literal, sizeof(literal) - 1 })
#define NONE ((struct str){ NULL, 0 })

struct arena { struct piece { struct piece *next; size_t used, room; char data[]; } *first; };

static void *take(struct arena *a, size_t n)
{
	n = (n + 7) & ~(size_t)7;
	if (a->first == NULL || a->first->room - a->first->used < n) {
		size_t room = n > 32000 ? n : 32000;
		struct piece *p = malloc(sizeof(*p) + room);
		if (p == NULL)
			return NULL;
		p->next = a->first;
		p->used = 0;
		p->room = room;
		a->first = p;
	}
	void *r = a->first->data + a->first->used;
	a->first->used += n;
	return r;
}

static void arena_free(struct arena *a)
{
	while (a->first != NULL) {
		struct piece *p = a->first;
		a->first = p->next;
		free(p);
	}
}

struct buf { char *p; size_t n, room; bool bad; };

static void put(struct buf *b, const char *p, size_t n)
{
	if (b->bad || b->n + n > MAX_OUTPUT) {
		b->bad = true;
		return;
	}
	if (b->n + n + 1 > b->room) {
		size_t room = (b->n + n + 1) * 2 + 64;
		char *q = realloc(b->p, room);
		if (q == NULL) {
			b->bad = true;
			return;
		}
		b->p = q;
		b->room = room;
	}
	memcpy(b->p + b->n, p, n);
	b->n += n;
	b->p[b->n] = 0;
}

static void puts_(struct buf *b, const char *s) { put(b, s, strlen(s)); }
static void put_str(struct buf *b, struct str s) { put(b, s.p, s.n); }

static struct str keep(struct arena *a, const char *p, size_t n)
{
	char *q = take(a, n + 1);
	if (q == NULL)
		return NONE;
	memcpy(q, p, n);
	q[n] = 0;
	return (struct str){ q, n };
}

static struct str keep_buf(struct arena *a, struct buf *b)
{
	struct str s = b->bad || b->p == NULL ? (b->bad ? NONE : S("")) : keep(a, b->p, b->n);
	free(b->p);
	memset(b, 0, sizeof(*b));
	return s;
}

static bool space(char c) { return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\f'; }
static bool name_char(char c) { return isalnum((unsigned char)c) || c == '-' || c == '_' || (c & 0x80); }

static struct str trim(struct str s)
{
	while (s.n > 0 && space(s.p[0])) s.p++, s.n--;
	while (s.n > 0 && space(s.p[s.n - 1])) s.n--;
	return s;
}

static bool is(struct str s, const char *text) { return s.n == strlen(text) && strncasecmp(s.p, text, s.n) == 0; }
static bool same(struct str a, struct str b) { return a.n == b.n && memcmp(a.p, b.p, a.n) == 0; }
static bool starts(struct str s, const char *text) { size_t n = strlen(text); return s.n >= n && strncasecmp(s.p, text, n) == 0; }
static bool ends(struct str s, const char *text) { size_t n = strlen(text); return s.n >= n && strncasecmp(s.p + s.n - n, text, n) == 0; }
static struct str from(struct str s, size_t n) { return (struct str){ s.p + n, s.n - n }; }

static bool contains(struct str s, const char *text)
{
	size_t n = strlen(text);
	for (size_t i = 0; i + n <= s.n; i++)
		if (strncasecmp(s.p + i, text, n) == 0)
			return true;
	return false;
}

/* the end of the string, bracket or single character at p[i] */
static size_t skip(const char *p, size_t n, size_t i)
{
	int depth = 0;
	do {
		char c = p[i];
		if (c == '\\' && i + 1 < n) {
			i += 2;
			continue;
		}
		if (c == '"' || c == '\'') {
			for (i++; i < n && p[i] != c && p[i] != '\n'; i++)
				if (p[i] == '\\')
					i++;
			i++;
			continue;
		}
		if (c == '(' || c == '[' || c == '{') {
			/* url(data:...;'") without quotes is one token */
			if (c == '(' && i >= 3 && strncasecmp(p + i - 3, "url", 3) == 0) {
				size_t k = i + 1;
				while (k < n && space(p[k])) k++;
				if (k < n && p[k] != '"' && p[k] != '\'') {
					while (k < n && p[k] != ')') k += p[k] == '\\' ? 2 : 1;
					i = k < n ? k + 1 : n;
					continue;
				}
			}
			depth++;
		} else if (c == ')' || c == ']' || c == '}') {
			if (depth > 0)
				depth--;
		}
		i++;
	} while (depth > 0 && i < n);
	return i < n ? i : n;
}

/* the next part of a list; sep = ' ' cuts at white space, '/' stays its own part then */
static bool next_part(struct str *rest, char sep, struct str *part)
{
	*rest = trim(*rest);
	if (rest->n == 0)
		return false;
	size_t i = 0;
	while (i < rest->n) {
		char c = rest->p[i];
		if (sep == ' ' ? space(c) || (c == '/' && i > 0) : c == sep)
			break;
		if (sep == ' ' && c == '/') {
			i++;
			break;
		}
		i = skip(rest->p, rest->n, i);
	}
	*part = trim((struct str){ rest->p, i });
	*rest = from(*rest, i < rest->n && rest->p[i] == sep && sep != ' ' ? i + 1 : i);
	return true;
}

/* "name(inside)" */
static bool function(struct str s, const char *name, struct str *inside)
{
	size_t n = strlen(name);
	if (!starts(s, name) || s.n < n + 2 || s.p[n] != '(' || s.p[s.n - 1] != ')')
		return false;
	*inside = trim((struct str){ s.p + n + 1, s.n - n - 2 });
	return true;
}

/* ---------- the viewport ---------- */

static double view_w = 1280, view_h = 800, root_px = 16;

void myos_css_viewport(int width, int height)
{
	if (width > 0 && height > 0) {
		view_w = width;
		view_h = height;
	}
}

/* ---------- numbers: calc(), min(), max(), clamp() ---------- */

enum { PLAIN, LENGTH, ANGLE };
struct num { double px, pct, em, n; int kind; };

static bool number_token(struct str s, struct num *out, size_t *used)
{
	size_t i = 0;
	if (i < s.n && (s.p[i] == '+' || s.p[i] == '-')) i++;
	size_t digits = i;
	while (i < s.n && isdigit((unsigned char)s.p[i])) i++;
	size_t had = i - digits;
	if (i + 1 < s.n && s.p[i] == '.' && isdigit((unsigned char)s.p[i + 1]))
		for (i++; i < s.n && isdigit((unsigned char)s.p[i]); i++) had++;
	if (had == 0)
		return false;
	if (i + 1 < s.n && (s.p[i] == 'e' || s.p[i] == 'E')) {
		size_t k = i + 1;
		if (s.p[k] == '-' || s.p[k] == '+') k++;
		if (k < s.n && isdigit((unsigned char)s.p[k]))
			while (k < s.n && isdigit((unsigned char)s.p[k])) i = ++k;
	}
	char text[48];
	if (i >= sizeof(text))
		return false;
	memcpy(text, s.p, i);
	text[i] = 0;
	double v = strtod(text, NULL);
	size_t u = i;
	while (u < s.n && (isalpha((unsigned char)s.p[u]) || s.p[u] == '%')) u++;
	struct str unit = { s.p + i, u - i };
	*used = u;
	*out = (struct num){ .kind = LENGTH };
	double less = view_w < view_h ? view_w : view_h, most = view_w < view_h ? view_h : view_w;
	if (unit.n >= 3 && strchr("sSlLdD", unit.p[0]) != NULL && (unit.p[1] == 'v' || unit.p[1] == 'V'))
		unit = from(unit, 1); /* svh, lvh, dvh ... */
	if (unit.n == 0) out->n = v, out->kind = PLAIN;
	else if (is(unit, "px")) out->px = v;
	else if (is(unit, "%")) out->pct = v;
	else if (is(unit, "rem")) out->px = v * root_px;
	else if (is(unit, "em")) out->em = v;
	else if (is(unit, "ex") || is(unit, "ch")) out->em = v / 2;
	else if (is(unit, "lh") || is(unit, "rlh")) out->em = v * 1.4;
	else if (is(unit, "vw") || is(unit, "vi") || is(unit, "cqw") || is(unit, "cqi")) out->px = v * view_w / 100;
	else if (is(unit, "vh") || is(unit, "vb") || is(unit, "cqh") || is(unit, "cqb")) out->px = v * view_h / 100;
	else if (is(unit, "vmin") || is(unit, "cqmin")) out->px = v * less / 100;
	else if (is(unit, "vmax") || is(unit, "cqmax")) out->px = v * most / 100;
	else if (is(unit, "pt")) out->px = v * 96 / 72;
	else if (is(unit, "pc")) out->px = v * 16;
	else if (is(unit, "in")) out->px = v * 96;
	else if (is(unit, "cm")) out->px = v * 96 / 2.54;
	else if (is(unit, "mm")) out->px = v * 96 / 25.4;
	else if (is(unit, "q")) out->px = v * 96 / 101.6;
	else if (is(unit, "deg")) out->n = v, out->kind = ANGLE;
	else if (is(unit, "turn")) out->n = v * 360, out->kind = ANGLE;
	else if (is(unit, "rad")) out->n = v * 180 / 3.14159265358979, out->kind = ANGLE;
	else if (is(unit, "grad")) out->n = v * 0.9, out->kind = ANGLE;
	else return false;
	return true;
}

/* a guess in pixels, only used to choose between the parts of min()/max() */
static double guess(const struct num *a, bool vertical)
{
	return a->kind != LENGTH ? a->n : a->px + a->em * root_px + a->pct * (vertical ? view_h : view_w) / 100;
}

static bool sum(struct str *s, struct num *out, bool vertical, int depth);

static bool value(struct str *s, struct num *out, bool vertical, int depth)
{
	*s = trim(*s);
	if (s->n == 0 || depth > 24)
		return false;
	double sign = 1;
	if ((s->p[0] == '-' || s->p[0] == '+') && s->n > 1 && !isdigit((unsigned char)s->p[1]) && s->p[1] != '.') {
		sign = s->p[0] == '-' ? -1 : 1;
		*s = from(*s, 1);
	}
	size_t used;
	if (number_token(*s, out, &used)) {
		*s = from(*s, used);
	} else {
		size_t open = 0;
		while (open < s->n && name_char(s->p[open])) open++;
		struct str name = { s->p, open };
		if (open < s->n && s->p[open] == '(') {
			size_t end = skip(s->p, s->n, open);
			struct str in = { s->p + open + 1, end > open + 1 && s->p[end - 1] == ')' ? end - open - 2 : end - open - 1 }, part;
			*s = from(*s, end);
			if (name.n == 0 || is(name, "calc") || is(name, "-webkit-calc")) {
				if (!sum(&in, out, vertical, depth + 1) || trim(in).n != 0)
					return false;
			} else {
				struct num v[8];
				int count = 0;
				bool rounding = is(name, "round");
				while (count < 8 && next_part(&in, ',', &part)) {
					if (rounding && count == 0 && (is(part, "up") || is(part, "down") || is(part, "nearest") || is(part, "to-zero")))
						continue;
					if (is(name, "clamp") && is(part, "none")) {
						v[count] = (struct num){ .px = count == 0 ? -1e9 : 1e9, .kind = LENGTH };
						count++;
						continue;
					}
					if (!sum(&part, &v[count], vertical, depth + 1) || trim(part).n != 0)
						return false;
					count++;
				}
				if (count == 0)
					return false;
				*out = v[0];
				if (is(name, "min") || is(name, "max")) {
					for (int i = 1; i < count; i++)
						if ((guess(&v[i], vertical) < guess(out, vertical)) == (tolower(name.p[1]) == 'i'))
							*out = v[i];
				} else if (is(name, "clamp") && count == 3) {
					*out = v[1];
					if (guess(out, vertical) > guess(&v[2], vertical)) *out = v[2];
					if (guess(out, vertical) < guess(&v[0], vertical)) *out = v[0];
				} else if (is(name, "abs")) {
					if (guess(out, vertical) < 0)
						*out = (struct num){ -v[0].px, -v[0].pct, -v[0].em, -v[0].n, v[0].kind };
				} else if (is(name, "sign")) {
					double g = guess(out, vertical);
					*out = (struct num){ .n = g > 0 ? 1 : g < 0 ? -1 : 0 };
				} else if (!rounding) {
					return false;
				}
			}
		} else if (is(name, "pi")) {
			*out = (struct num){ .n = 3.14159265358979 };
			*s = from(*s, open);
		} else if (is(name, "infinity")) {
			*out = (struct num){ .n = 1e7 };
			*s = from(*s, open);
		} else {
			return false;
		}
	}
	out->px *= sign, out->pct *= sign, out->em *= sign, out->n *= sign;
	return true;
}

static bool product(struct str *s, struct num *out, bool vertical, int depth)
{
	if (!value(s, out, vertical, depth))
		return false;
	for (;;) {
		*s = trim(*s);
		if (s->n == 0 || (s->p[0] != '*' && s->p[0] != '/'))
			return true;
		bool divide = s->p[0] == '/';
		*s = from(*s, 1);
		struct num b;
		if (!value(s, &b, vertical, depth))
			return false;
		if (divide) {
			if (b.kind != PLAIN) { /* length / length = number */
				double g = guess(&b, vertical);
				if (g == 0)
					return false;
				*out = (struct num){ .n = guess(out, vertical) / g };
				continue;
			}
			if (b.n == 0)
				return false;
			b.n = 1 / b.n;
		} else if (b.kind != PLAIN) {
			struct num t = b;
			b = *out;
			*out = t;
			if (b.kind != PLAIN)
				return false;
		}
		out->px *= b.n, out->pct *= b.n, out->em *= b.n, out->n *= b.n;
	}
}

static bool sum(struct str *s, struct num *out, bool vertical, int depth)
{
	if (!product(s, out, vertical, depth))
		return false;
	for (;;) {
		*s = trim(*s);
		if (s->n < 2 || (s->p[0] != '+' && s->p[0] != '-'))
			return true;
		double sign = s->p[0] == '-' ? -1 : 1;
		*s = from(*s, 1);
		struct num b;
		if (!product(s, &b, vertical, depth))
			return false;
		if (b.kind != out->kind) {
			/* 0 may stand for a length */
			if (b.kind == PLAIN && b.n == 0) continue;
			if (out->kind == PLAIN && out->n == 0) out->kind = b.kind;
			else return false;
		}
		out->px += sign * b.px, out->pct += sign * b.pct, out->em += sign * b.em, out->n += sign * b.n;
	}
}

static void put_number(struct buf *b, double v, const char *unit)
{
	char text[64];
	if (!(v > -1e7)) v = -1e7;
	if (v > 1e7) v = 1e7;
	snprintf(text, sizeof(text), "%.4f", v);
	char *end = text + strlen(text);
	while (end[-1] == '0') *--end = 0;
	if (end[-1] == '.') *--end = 0;
	if (strcmp(text, "-0") == 0) strcpy(text, "0");
	puts_(b, text);
	puts_(b, unit);
}

/* LibCSS has no value made of two units: the smaller part is turned into the unit of the bigger one */
static void put_num(struct buf *b, struct num v, bool vertical)
{
	if (v.kind == PLAIN) put_number(b, v.n, "");
	else if (v.kind == ANGLE) put_number(b, v.n, "deg");
	else if (v.pct != 0) put_number(b, v.pct + (v.px + v.em * root_px) * 100 / (vertical ? view_h : view_w), "%");
	else if (v.px == 0 && v.em != 0) put_number(b, v.em, "em");
	else put_number(b, v.px + v.em * root_px, "px");
}

static bool parse_num(struct str s, struct num *out, bool vertical)
{
	s = trim(s);
	return sum(&s, out, vertical, 0) && trim(s).n == 0;
}

/* ---------- colours ---------- */

struct color { double r, g, b, a; }; /* 0-1 */

static double clamp01(double v) { return v < 0 ? 0 : v > 1 ? 1 : v; }
static double to_linear(double v) { return v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4); }
static double from_linear(double v) { return v <= 0.0031308 ? v * 12.92 : 1.055 * pow(v, 1 / 2.4) - 0.055; }

static struct color oklab(double L, double a, double b, double alpha)
{
	double l = L + 0.3963377774 * a + 0.2158037573 * b, m = L - 0.1055613458 * a - 0.0638541728 * b, s = L - 0.0894841775 * a - 1.2914855480 * b;
	l = l * l * l, m = m * m * m, s = s * s * s;
	return (struct color){ clamp01(from_linear(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s)),
		clamp01(from_linear(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s)),
		clamp01(from_linear(-0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s)), alpha };
}

static struct color lab(double L, double a, double b, double alpha)
{
	double fy = (L + 16) / 116, fx = fy + a / 500, fz = fy - b / 200, e = 216.0 / 24389, k = 24389.0 / 27;
	double x = fx * fx * fx > e ? fx * fx * fx : (116 * fx - 16) / k, y = L > 8 ? fy * fy * fy : L / k, z = fz * fz * fz > e ? fz * fz * fz : (116 * fz - 16) / k;
	x *= 0.9642957, z *= 0.8251046; /* D50 */
	return (struct color){ clamp01(from_linear(3.1341359 * x - 1.6173864 * y - 0.4906619 * z)),
		clamp01(from_linear(-0.9787955 * x + 1.9162544 * y + 0.0334427 * z)),
		clamp01(from_linear(0.0719554 * x - 0.2289768 * y + 1.4053860 * z)), alpha };
}

static struct color hsl(double h, double s, double l, double alpha)
{
	double c[3];
	h = fmod(fmod(h, 360) + 360, 360);
	for (int i = 0; i < 3; i++) {
		double k = fmod((i == 0 ? 0 : i == 1 ? 8 : 4) + h / 30, 12), m = k - 3 < 9 - k ? k - 3 : 9 - k;
		if (m > 1) m = 1;
		if (m < -1) m = -1;
		c[i] = l - s * (l < 1 - l ? l : 1 - l) * m;
	}
	return (struct color){ clamp01(c[0]), clamp01(c[1]), clamp01(c[2]), alpha };
}

static const struct { const char *name; unsigned rgb; } names[] = {
	{ "aliceblue", 0xf0f8ff }, { "antiquewhite", 0xfaebd7 }, { "aqua", 0x00ffff }, { "aquamarine", 0x7fffd4 }, { "azure", 0xf0ffff }, { "beige", 0xf5f5dc },
	{ "bisque", 0xffe4c4 }, { "black", 0x000000 }, { "blanchedalmond", 0xffebcd }, { "blue", 0x0000ff }, { "blueviolet", 0x8a2be2 }, { "brown", 0xa52a2a },
	{ "burlywood", 0xdeb887 }, { "cadetblue", 0x5f9ea0 }, { "chartreuse", 0x7fff00 }, { "chocolate", 0xd2691e }, { "coral", 0xff7f50 }, { "cornflowerblue", 0x6495ed },
	{ "cornsilk", 0xfff8dc }, { "crimson", 0xdc143c }, { "cyan", 0x00ffff }, { "darkblue", 0x00008b }, { "darkcyan", 0x008b8b }, { "darkgoldenrod", 0xb8860b },
	{ "darkgray", 0xa9a9a9 }, { "darkgreen", 0x006400 }, { "darkgrey", 0xa9a9a9 }, { "darkkhaki", 0xbdb76b }, { "darkmagenta", 0x8b008b }, { "darkolivegreen", 0x556b2f },
	{ "darkorange", 0xff8c00 }, { "darkorchid", 0x9932cc }, { "darkred", 0x8b0000 }, { "darksalmon", 0xe9967a }, { "darkseagreen", 0x8fbc8f }, { "darkslateblue", 0x483d8b },
	{ "darkslategray", 0x2f4f4f }, { "darkslategrey", 0x2f4f4f }, { "darkturquoise", 0x00ced1 }, { "darkviolet", 0x9400d3 }, { "deeppink", 0xff1493 }, { "deepskyblue", 0x00bfff },
	{ "dimgray", 0x696969 }, { "dimgrey", 0x696969 }, { "dodgerblue", 0x1e90ff }, { "firebrick", 0xb22222 }, { "floralwhite", 0xfffaf0 }, { "forestgreen", 0x228b22 },
	{ "fuchsia", 0xff00ff }, { "gainsboro", 0xdcdcdc }, { "ghostwhite", 0xf8f8ff }, { "gold", 0xffd700 }, { "goldenrod", 0xdaa520 }, { "gray", 0x808080 },
	{ "green", 0x008000 }, { "greenyellow", 0xadff2f }, { "grey", 0x808080 }, { "honeydew", 0xf0fff0 }, { "hotpink", 0xff69b4 }, { "indianred", 0xcd5c5c },
	{ "indigo", 0x4b0082 }, { "ivory", 0xfffff0 }, { "khaki", 0xf0e68c }, { "lavender", 0xe6e6fa }, { "lavenderblush", 0xfff0f5 }, { "lawngreen", 0x7cfc00 },
	{ "lemonchiffon", 0xfffacd }, { "lightblue", 0xadd8e6 }, { "lightcoral", 0xf08080 }, { "lightcyan", 0xe0ffff }, { "lightgoldenrodyellow", 0xfafad2 }, { "lightgray", 0xd3d3d3 },
	{ "lightgreen", 0x90ee90 }, { "lightgrey", 0xd3d3d3 }, { "lightpink", 0xffb6c1 }, { "lightsalmon", 0xffa07a }, { "lightseagreen", 0x20b2aa }, { "lightskyblue", 0x87cefa },
	{ "lightslategray", 0x778899 }, { "lightslategrey", 0x778899 }, { "lightsteelblue", 0xb0c4de }, { "lightyellow", 0xffffe0 }, { "lime", 0x00ff00 }, { "limegreen", 0x32cd32 },
	{ "linen", 0xfaf0e6 }, { "magenta", 0xff00ff }, { "maroon", 0x800000 }, { "mediumaquamarine", 0x66cdaa }, { "mediumblue", 0x0000cd }, { "mediumorchid", 0xba55d3 },
	{ "mediumpurple", 0x9370db }, { "mediumseagreen", 0x3cb371 }, { "mediumslateblue", 0x7b68ee }, { "mediumspringgreen", 0x00fa9a }, { "mediumturquoise", 0x48d1cc }, { "mediumvioletred", 0xc71585 },
	{ "midnightblue", 0x191970 }, { "mintcream", 0xf5fffa }, { "mistyrose", 0xffe4e1 }, { "moccasin", 0xffe4b5 }, { "navajowhite", 0xffdead }, { "navy", 0x000080 },
	{ "oldlace", 0xfdf5e6 }, { "olive", 0x808000 }, { "olivedrab", 0x6b8e23 }, { "orange", 0xffa500 }, { "orangered", 0xff4500 }, { "orchid", 0xda70d6 },
	{ "palegoldenrod", 0xeee8aa }, { "palegreen", 0x98fb98 }, { "paleturquoise", 0xafeeee }, { "palevioletred", 0xdb7093 }, { "papayawhip", 0xffefd5 }, { "peachpuff", 0xffdab9 },
	{ "peru", 0xcd853f }, { "pink", 0xffc0cb }, { "plum", 0xdda0dd }, { "powderblue", 0xb0e0e6 }, { "purple", 0x800080 }, { "rebeccapurple", 0x663399 },
	{ "red", 0xff0000 }, { "rosybrown", 0xbc8f8f }, { "royalblue", 0x4169e1 }, { "saddlebrown", 0x8b4513 }, { "salmon", 0xfa8072 }, { "sandybrown", 0xf4a460 },
	{ "seagreen", 0x2e8b57 }, { "seashell", 0xfff5ee }, { "sienna", 0xa0522d }, { "silver", 0xc0c0c0 }, { "skyblue", 0x87ceeb }, { "slateblue", 0x6a5acd },
	{ "slategray", 0x708090 }, { "slategrey", 0x708090 }, { "snow", 0xfffafa }, { "springgreen", 0x00ff7f }, { "steelblue", 0x4682b4 }, { "tan", 0xd2b48c },
	{ "teal", 0x008080 }, { "thistle", 0xd8bfd8 }, { "tomato", 0xff6347 }, { "turquoise", 0x40e0d0 }, { "violet", 0xee82ee }, { "wheat", 0xf5deb3 },
	{ "white", 0xffffff }, { "whitesmoke", 0xf5f5f5 }, { "yellow", 0xffff00 }, { "yellowgreen", 0x9acd32 }, { "canvas", 0xffffff }, { "canvastext", 0x000000 },
	{ "linktext", 0x0000ee }, { "buttonface", 0xefefef }, { "buttontext", 0x000000 }, { "field", 0xffffff }, { "fieldtext", 0x000000 }, { "graytext", 0x808080 },
	{ "highlight", 0x0078d7 }, { "highlighttext", 0xffffff },
};

static bool parse_color(struct str s, struct color *out, int depth);

/* the parts of rgb(...), with or without commas; the one after / or the fourth is alpha */
static int channels(struct str in, struct num v[4], bool *has_alpha)
{
	int count = 0;
	bool commas = contains(in, ",");
	struct str part;
	*has_alpha = false;
	while (next_part(&in, commas ? ',' : ' ', &part)) {
		if (is(part, "/")) {
			*has_alpha = true;
			if (count != 3)
				return 0;
			continue;
		}
		if (count == 4)
			return 0;
		if (is(part, "none")) v[count] = (struct num){ .n = 0 };
		else if (!parse_num(part, &v[count], false)) return 0;
		count++;
	}
	if (count == 4)
		*has_alpha = true;
	return count;
}

static double part_of(struct num v, double whole) { return v.kind == LENGTH ? v.pct / 100 * whole : v.n; }

static bool parse_color(struct str s, struct color *out, int depth)
{
	struct str in;
	struct num v[4];
	bool alpha;
	s = trim(s);
	if (depth > 8 || s.n == 0)
		return false;
	if (s.p[0] == '#') {
		unsigned d[8];
		if (s.n != 4 && s.n != 5 && s.n != 7 && s.n != 9)
			return false;
		for (size_t i = 1; i < s.n; i++) {
			int c = tolower((unsigned char)s.p[i]);
			if (!isxdigit(c))
				return false;
			d[i - 1] = c <= '9' ? c - '0' : c - 'a' + 10;
		}
		double c[4] = { 0, 0, 0, 1 };
		if (s.n <= 5) for (size_t i = 0; i < s.n - 1; i++) c[i] = d[i] / 15.0;
		else for (size_t i = 0; i < (s.n - 1) / 2; i++) c[i] = (d[i * 2] * 16 + d[i * 2 + 1]) / 255.0;
		*out = (struct color){ c[0], c[1], c[2], c[3] };
		return true;
	}
	if (is(s, "transparent")) {
		*out = (struct color){ 0, 0, 0, 0 };
		return true;
	}
	for (size_t i = 0; i < sizeof(names) / sizeof(names[0]); i++)
		if (is(s, names[i].name)) {
			*out = (struct color){ (names[i].rgb >> 16) / 255.0, (names[i].rgb >> 8 & 255) / 255.0, (names[i].rgb & 255) / 255.0, 1 };
			return true;
		}
	if (function(s, "light-dark", &in)) {
		struct str light;
		return next_part(&in, ',', &light) && parse_color(light, out, depth + 1);
	}
	if (function(s, "color-mix", &in)) {
		struct str space_name, side[2], part;
		double share[2] = { -1, -1 };
		struct color c[2];
		if (!next_part(&in, ',', &space_name) || !next_part(&in, ',', &side[0]) || !next_part(&in, ',', &side[1]))
			return false;
		for (int i = 0; i < 2; i++) {
			bool got = false;
			while (next_part(&side[i], ' ', &part)) {
				struct num p;
				if (part.p[part.n - 1] == '%' || starts(part, "calc(")) {
					if (!parse_num(part, &p, false))
						return false;
					share[i] = p.kind == LENGTH ? p.pct / 100 : p.n;
				} else {
					got = parse_color(part, &c[i], depth + 1);
				}
			}
			if (!got)
				return false;
		}
		if (share[0] < 0 && share[1] < 0) share[0] = share[1] = 0.5;
		else if (share[0] < 0) share[0] = 1 - share[1];
		else if (share[1] < 0) share[1] = 1 - share[0];
		double total = share[0] + share[1];
		if (total <= 0)
			return false;
		double p = share[0] / total, q = share[1] / total, a = c[0].a * p + c[1].a * q;
		if (a <= 0) {
			*out = (struct color){ 0, 0, 0, 0 };
			return true;
		}
#define MIX(x) ((c[0].x * c[0].a * p + c[1].x * c[1].a * q) / a)
		*out = (struct color){ MIX(r), MIX(g), MIX(b), a * (total < 1 ? total : 1) };
		return true;
	}
	bool rgb = function(s, "rgb", &in) || function(s, "rgba", &in);
	if (rgb && channels(in, v, &alpha) >= 3) {
		*out = (struct color){ clamp01(part_of(v[0], 255) / 255), clamp01(part_of(v[1], 255) / 255), clamp01(part_of(v[2], 255) / 255), alpha ? clamp01(part_of(v[3], 1)) : 1 };
		return true;
	}
	if ((function(s, "hsl", &in) || function(s, "hsla", &in)) && channels(in, v, &alpha) >= 3) {
		*out = hsl(v[0].n, clamp01(v[1].kind == LENGTH ? v[1].pct / 100 : v[1].n / 100), clamp01(v[2].kind == LENGTH ? v[2].pct / 100 : v[2].n / 100), alpha ? clamp01(part_of(v[3], 1)) : 1);
		return true;
	}
	if (function(s, "hwb", &in) && channels(in, v, &alpha) >= 3) {
		double w = part_of(v[1], 100) / 100, k = part_of(v[2], 100) / 100;
		if (w + k > 1) { double t = w + k; w /= t, k /= t; }
		struct color c = hsl(v[0].n, 1, 0.5, alpha ? clamp01(part_of(v[3], 1)) : 1);
		*out = (struct color){ c.r * (1 - w - k) + w, c.g * (1 - w - k) + w, c.b * (1 - w - k) + w, c.a };
		return true;
	}
	bool ok = starts(s, "ok"), polar = starts(s, "oklch(") || starts(s, "lch(");
	if ((function(s, "oklch", &in) || function(s, "oklab", &in) || function(s, "lch", &in) || function(s, "lab", &in)) && channels(in, v, &alpha) >= 3) {
		double L = v[0].kind == LENGTH ? v[0].pct / (ok ? 100 : 1) : v[0].n, a, b, al = alpha ? clamp01(part_of(v[3], 1)) : 1;
		if (polar) {
			double c = part_of(v[1], ok ? 0.4 : 150), h = v[2].n * 3.14159265358979 / 180;
			a = c * cos(h), b = c * sin(h);
		} else {
			a = part_of(v[1], ok ? 0.4 : 125), b = part_of(v[2], ok ? 0.4 : 125);
		}
		*out = ok ? oklab(L, a, b, al) : lab(L, a, b, al);
		return true;
	}
	if (function(s, "color", &in)) {
		struct str name;
		if (!next_part(&in, ' ', &name) || channels(in, v, &alpha) < 3)
			return false;
		*out = (struct color){ clamp01(part_of(v[0], 1)), clamp01(part_of(v[1], 1)), clamp01(part_of(v[2], 1)), alpha ? clamp01(part_of(v[3], 1)) : 1 };
		if (is(name, "srgb-linear")) out->r = from_linear(out->r), out->g = from_linear(out->g), out->b = from_linear(out->b);
		return true;
	}
	return false;
}

bool myos_css_color(const char *text, size_t length, unsigned *argb)
{
	struct color c;
	if (!parse_color((struct str){ text, length }, &c, 0))
		return false;
	*argb = (unsigned)(c.a * 255 + 0.5) << 24 | (unsigned)(c.r * 255 + 0.5) << 16 | (unsigned)(c.g * 255 + 0.5) << 8 | (unsigned)(c.b * 255 + 0.5);
	return true;
}

static void put_color(struct buf *b, struct color c)
{
	char text[64];
	int r = (int)(c.r * 255 + 0.5), g = (int)(c.g * 255 + 0.5), bl = (int)(c.b * 255 + 0.5);
	if (c.a >= 0.999) snprintf(text, sizeof(text), "#%02x%02x%02x", r, g, bl);
	else snprintf(text, sizeof(text), "rgba(%d,%d,%d,%.3f)", r, g, bl, c.a);
	puts_(b, text);
}

static bool color_function(struct str name)
{
	static const char *all[] = { "rgb", "rgba", "hsl", "hsla", "hwb", "lab", "lch", "oklab", "oklch", "color", "color-mix", "light-dark" };
	for (size_t i = 0; i < sizeof(all) / sizeof(all[0]); i++)
		if (is(name, all[i]))
			return true;
	return false;
}

static bool math_function(struct str name)
{
	static const char *all[] = { "calc", "-webkit-calc", "min", "max", "clamp", "round", "abs", "sign" };
	for (size_t i = 0; i < sizeof(all) / sizeof(all[0]); i++)
		if (is(name, all[i]))
			return true;
	return false;
}

/* works out every calc() and colour in a value; units LibCSS does not know become px */
static bool simplify(struct buf *b, struct str v, bool vertical)
{
	size_t i = 0;
	while (i < v.n) {
		char c = v.p[i];
		if (c == '"' || c == '\'') {
			size_t e = skip(v.p, v.n, i);
			put(b, v.p + i, e - i);
			i = e;
		} else if (c == '#') {
			size_t e = i + 1;
			while (e < v.n && name_char(v.p[e])) e++;
			struct color col;
			if ((e - i == 5 || e - i == 9) && parse_color((struct str){ v.p + i, e - i }, &col, 0)) put_color(b, col);
			else put(b, v.p + i, e - i);
			i = e;
		} else if (isdigit((unsigned char)c) || ((c == '.' || c == '-' || c == '+') && i + 1 < v.n && (isdigit((unsigned char)v.p[i + 1]) || v.p[i + 1] == '.'))) {
			struct num num;
			size_t used;
			struct str rest = from(v, i);
			if (number_token(rest, &num, &used)) {
				struct str unit = { rest.p, used };
				static const char *known[] = { "px", "%", "rem", "em", "ex", "ch", "pt", "pc", "in", "cm", "mm", "deg", "rad", "grad" };
				bool plain = num.kind == PLAIN;
				for (size_t k = 0; k < sizeof(known) / sizeof(known[0]); k++)
					plain |= ends(unit, known[k]);
				if (plain) put_str(b, unit);
				else put_num(b, num, vertical);
				i += used;
			} else {
				put(b, &c, 1);
				i++;
			}
		} else if (name_char(c) || c == '\\') {
			size_t e = i;
			while (e < v.n && (name_char(v.p[e]) || v.p[e] == '\\')) e += v.p[e] == '\\' ? 2 : 1;
			if (e > v.n) e = v.n;
			struct str name = { v.p + i, e - i };
			if (e < v.n && v.p[e] == '(') {
				size_t end = skip(v.p, v.n, e);
				struct str whole = { v.p + i, end - i };
				if (is(name, "url")) {
					put_str(b, whole);
					i = end;
					continue;
				}
				if (math_function(name)) {
					struct num num;
					if (!parse_num(whole, &num, vertical))
						return false;
					put_num(b, num, vertical);
					i = end;
					continue;
				}
				if (color_function(name)) {
					struct color col;
					if (parse_color(whole, &col, 0)) put_color(b, col);
					else if (contains(whole, "currentcolor")) puts_(b, "currentColor");
					else return false;
					i = end;
					continue;
				}
				if (is(name, "env") || is(name, "anchor") || is(name, "anchor-size")) {
					puts_(b, "0px");
					i = end;
					continue;
				}
			}
			put_str(b, name);
			i = e;
		} else {
			put(b, &c, 1);
			i++;
		}
	}
	return !b->bad;
}

/* ---------- a sheet in parts ---------- */

struct decl { struct str name, value; bool important; };
struct rule {
	struct rule *next;
	struct str media;	/* "" = always */
	struct str *selectors;
	struct decl *decls;
	int selector_count, decl_count;
	bool uses, defines;	/* var(), --name: */
};

struct myos_css {
	struct arena arena;
	struct buf imports;
	struct rule *first, **last;
	struct rule *faces, **last_face; /* @font-face */
	struct rule *properties; /* @property: a value for everything that is not set */
	bool uses;
};

struct place { struct str media; struct str *parents; int parent_count; int depth; };

/* ---------- selectors ---------- */

static bool known_pseudo(struct str name)
{
	static const char *all[] = { "first-child", "link", "visited", "hover", "active", "focus", "root", "last-child", "first-of-type",
		"last-of-type", "only-child", "only-of-type", "empty", "target", "enabled", "disabled", "checked", "before", "after", "first-line", "first-letter" };
	for (size_t i = 0; i < sizeof(all) / sizeof(all[0]); i++)
		if (is(name, all[i]))
			return true;
	return false;
}

/* 1 = always true here, 0 = LibCSS cannot tell (the selector never matches) */
static bool true_pseudo(struct str name)
{
	return is(name, "defined") || is(name, "read-write") || is(name, "valid") || is(name, "optional") || is(name, "scope");
}

struct list { struct str items[MAX_SELECTORS]; int count; };

static void add(struct list *l, struct str s)
{
	if (s.p != NULL && s.n > 0 && l->count < MAX_SELECTORS)
		l->items[l->count++] = s;
}

/* replaces the first :is()/:where() by each of its parts, again until there is none; then checks the rest */
static void expand(struct arena *a, struct str s, struct list *out, int depth)
{
	size_t i = 0;
	struct buf b = { 0 };
	if (depth > 6)
		return;
	while (i < s.n) {
		char c = s.p[i];
		if (c == '\\' || c == '"' || c == '\'') {
			size_t e = c == '\\' ? (i + 2 < s.n ? i + 2 : s.n) : skip(s.p, s.n, i);
			put(&b, s.p + i, e - i);
			i = e;
			continue;
		}
		if (c == '[') {
			size_t e = skip(s.p, s.n, i), last = e;
			/* [type="a" i] : LibCSS does not know the flag */
			if (last - i > 4 && s.p[last - 1] == ']' && strchr("iIsS", s.p[last - 2]) != NULL && (space(s.p[last - 3]) || s.p[last - 3] == '"')) {
				put(&b, s.p + i, last - i - 2);
				puts_(&b, "]");
			} else {
				put(&b, s.p + i, e - i);
			}
			i = e;
			continue;
		}
		if (c == '|')
			goto drop;
		if (c != ':') {
			put(&b, &c, 1);
			i++;
			continue;
		}
		size_t at = i++;
		bool two = i < s.n && s.p[i] == ':';
		if (two) i++;
		size_t start = i;
		while (i < s.n && name_char(s.p[i])) i++;
		struct str name = { s.p + start, i - start }, in = NONE;
		if (i < s.n && s.p[i] == '(') {
			size_t e = skip(s.p, s.n, i);
			in = trim((struct str){ s.p + i + 1, e - i >= 2 ? e - i - 2 : 0 });
			i = e;
		}
		if (in.p != NULL && !two && (is(name, "is") || is(name, "where") || is(name, "-webkit-any") || is(name, "-moz-any") || is(name, "matches"))) {
			struct str part, before = b.p != NULL ? (struct str){ b.p, b.n } : S("");
			while (next_part(&in, ',', &part)) {
				struct buf one = { 0 };
				/* "a:is(.x)" is fine as text, "a:is(b .x)" becomes "b a.x": move everything but the last part to the front */
				size_t cut = 0;
				for (size_t k = 0; k < part.n; k = skip(part.p, part.n, k))
					if (space(part.p[k]) || part.p[k] == '>' || part.p[k] == '+' || part.p[k] == '~') cut = k + 1;
				struct str front = { part.p, cut }, last = from(part, cut);
				size_t subject = 0;
				for (size_t k = 0; k < before.n; k = skip(before.p, before.n, k))
					if (space(before.p[k]) || before.p[k] == '>' || before.p[k] == '+' || before.p[k] == '~') subject = k + 1;
				if (front.n > 0 && subject > 0)
					continue; /* two chains for one element: too rare */
				bool tag = last.n > 0 && (isalpha((unsigned char)last.p[0]) || last.p[0] == '*');
				struct str mine = from(before, subject);
				if (tag && mine.n > 0 && (isalpha((unsigned char)mine.p[0]) || mine.p[0] == '*'))
					continue; /* "a:is(b)" cannot be */
				put_str(&one, (struct str){ before.p, subject });
				put_str(&one, front);
				if (tag) put_str(&one, last), put_str(&one, mine);
				else put_str(&one, mine), put_str(&one, last);
				put_str(&one, from(s, i));
				expand(a, keep_buf(a, &one), out, depth + 1);
			}
			free(b.p);
			return;
		}
		if (is(name, "not") && in.p != NULL) {
			struct str part;
			while (next_part(&in, ',', &part)) {
				size_t k = part.n > 0 && part.p[0] == ':' ? 1 : 0;
				struct str inner = from(part, k);
				size_t e = 0;
				while (e < inner.n && name_char(inner.p[e])) e++;
				struct str pseudo = { inner.p, e };
				if (k == 1 && (true_pseudo(pseudo)))
					goto drop; /* never true */
				if (k == 1 && !known_pseudo(pseudo) && !starts(inner, "nth-") && !starts(inner, "lang("))
					continue; /* not(something that never matches) is always true */
				/* only one simple selector is allowed inside :not() */
				size_t simple = 0;
				for (size_t q = 0; q < part.n; q = part.p[q] == '\\' ? q + 2 : skip(part.p, part.n, q))
					simple += part.p[q] == '.' || part.p[q] == '#' || part.p[q] == '[' || part.p[q] == ':' || space(part.p[q]) || part.p[q] == '>' || (q == 0 && (isalpha((unsigned char)part.p[q]) || part.p[q] == '*'));
				if (simple != 1)
					continue;
				puts_(&b, ":not(");
				put_str(&b, part);
				puts_(&b, ")");
			}
			continue;
		}
		if (!two && in.p == NULL && true_pseudo(name)) {
			if (at == 0 || space(s.p[at - 1]))
				puts_(&b, is(name, "scope") ? ":root" : "*");
			continue;
		}
		if (!two && is(name, "focus-visible")) { /* only text fields have the focus here */
			puts_(&b, ":focus");
			continue;
		}
		if (!two && is(name, "any-link")) {
			puts_(&b, ":link");
			continue;
		}
		if (in.p != NULL ? !(starts(name, "nth-") && !contains(in, " of ")) && !is(name, "lang") : !known_pseudo(name))
			goto drop;
		put(&b, s.p + at, i - at);
	}
	add(out, trim(keep_buf(a, &b)));
	return;
drop:
	free(b.p);
}

/* the selectors of a rule written inside another one */
static void read_selectors(struct arena *a, struct str text, const struct place *where, struct list *out)
{
	struct str part;
	while (next_part(&text, ',', &part)) {
		if (where->parent_count == 0) {
			expand(a, part, out, 0);
			continue;
		}
		for (int i = 0; i < where->parent_count && out->count < MAX_SELECTORS; i++) {
			struct buf b = { 0 };
			bool used = false;
			for (size_t k = 0; k < part.n; k++) {
				if (part.p[k] == '&' && (k == 0 || part.p[k - 1] != '\\')) {
					put_str(&b, where->parents[i]);
					used = true;
				} else {
					put(&b, part.p + k, 1);
				}
			}
			if (!used) {
				b.n = 0;
				put_str(&b, where->parents[i]);
				puts_(&b, " ");
				put_str(&b, part);
			}
			expand(a, keep_buf(a, &b), out, 0);
		}
	}
}

/* ---------- media queries: only width and height are left for LibCSS ---------- */

/* 1 true, 0 false, 2 depends (text written) */
static int feature(struct str f, struct buf *b)
{
	size_t colon = 0;
	f = trim(f);
	while (colon < f.n && f.p[colon] != ':' && f.p[colon] != '<' && f.p[colon] != '>' && f.p[colon] != '=') colon++;
	struct str name = trim((struct str){ f.p, colon });
	if (colon == f.n || f.p[colon] == ':') {
		struct str v = colon < f.n ? trim(from(f, colon + 1)) : NONE;
		struct num num;
		if (is(name, "min-width") || is(name, "max-width") || is(name, "min-height") || is(name, "max-height")) {
			if (v.p == NULL || !parse_num(v, &num, false))
				return 0;
			puts_(b, "(");
			put_str(b, name);
			puts_(b, ": ");
			put_number(b, num.px + num.em * 16, "px)");
			return 2;
		}
		if (is(name, "hover") || is(name, "any-hover")) return v.p == NULL || is(v, "hover");
		if (is(name, "pointer") || is(name, "any-pointer")) return v.p == NULL || is(v, "fine");
		if (is(name, "prefers-color-scheme")) return v.p == NULL || is(v, "light");
		if (is(name, "prefers-reduced-motion")) return v.p == NULL || is(v, "reduce");
		if (is(name, "orientation")) return is(v, view_w >= view_h ? "landscape" : "portrait");
		if (is(name, "color") || is(name, "min-color") || is(name, "width") || is(name, "height") || is(name, "update")) return 1;
		if (is(name, "display-mode")) return is(v, "browser");
		if (is(name, "scripting")) return is(v, "enabled");
		if (is(name, "min-aspect-ratio") || is(name, "max-aspect-ratio")) {
			struct str p = v;
			if (!parse_num(p, &num, false) || num.kind != PLAIN)
				return 0;
			return tolower(name.p[1]) == 'i' ? view_w / view_h >= num.n : view_w / view_h <= num.n;
		}
		return 0;
	}
	/* 400px <= width < 800px */
	size_t i = 0;
	struct str parts[3], ops[2];
	int count = 0;
	while (count < 3) {
		size_t s = i;
		while (i < f.n && f.p[i] != '<' && f.p[i] != '>' && f.p[i] != '=') i = skip(f.p, f.n, i);
		parts[count++] = trim((struct str){ f.p + s, i - s });
		if (i >= f.n || count == 3)
			break;
		s = i;
		while (i < f.n && (f.p[i] == '<' || f.p[i] == '>' || f.p[i] == '=')) i++;
		ops[count - 1] = (struct str){ f.p + s, i - s };
	}
	int wrote = 0;
	for (int k = 0; k + 1 < count; k++) {
		bool name_first = is(parts[k], "width") || is(parts[k], "height") || is(parts[k], "inline-size");
		struct str n = name_first ? parts[k] : parts[k + 1], v = name_first ? parts[k + 1] : parts[k];
		struct num num;
		if (!(is(n, "width") || is(n, "height") || is(n, "inline-size")) || !parse_num(v, &num, false))
			return 0;
		bool more = (ops[k].p[0] == '>') == name_first;
		double px = num.px + num.em * 16;
		if (ops[k].n == 1 && ops[k].p[0] != '=') px += more ? 0.02 : -0.02;
		if (wrote++) puts_(b, " and ");
		puts_(b, more ? "(min-" : "(max-");
		puts_(b, is(n, "height") ? "height: " : "width: ");
		put_number(b, px, "px)");
	}
	return wrote ? 2 : 0;
}

/* a condition with and / or / not and brackets */
static int condition(struct str s, struct buf *out, int depth, int (*test)(struct str, struct buf *))
{
	int result = -1;
	bool either = false, negate = false;
	struct buf text = { 0 };
	struct str part;
	s = trim(s);
	while (next_part(&s, ' ', &part)) {
		if (is(part, "and") || is(part, "only") || is(part, "screen") || is(part, "all")) continue;
		if (is(part, "or")) { either = true; continue; }
		if (is(part, "not")) { negate = true; continue; }
		int r;
		struct buf b = { 0 };
		if (part.p[0] == '(' && part.n >= 2) {
			struct str in = trim((struct str){ part.p + 1, part.n - 2 });
			bool nested = in.n > 0 && (in.p[0] == '(' || starts(in, "not ") || starts(in, "not(") || starts(in, "selector("));
			r = nested && depth < 6 ? condition(in, &b, depth + 1, test) : test(in, &b);
			if (nested && r == 2 && b.p != NULL) {
				struct buf c = { 0 };
				puts_(&c, "("), put(&c, b.p, b.n), puts_(&c, ")");
				free(b.p);
				b = c;
			}
		} else {
			r = test(part, &b); /* print, tv, selector(...) */
		}
		if (negate) {
			negate = false;
			if (r == 2) {
				struct buf c = { 0 };
				puts_(&c, "(not "), put(&c, b.p, b.n), puts_(&c, ")");
				free(b.p);
				b = c;
			} else {
				r = !r;
			}
		}
		if (result < 0) {
			result = r;
			if (r == 2) put(&text, b.p, b.n);
		} else if (either) {
			if (r == 1 || result == 1) result = 1;
			else if (r == 2) {
				if (result == 2) puts_(&text, " or ");
				put(&text, b.p, b.n);
				result = 2;
			}
		} else {
			if (r == 0 || result == 0) result = 0;
			else if (r == 2) {
				if (result == 2) puts_(&text, " and ");
				put(&text, b.p, b.n);
				result = 2;
			}
		}
		free(b.p);
	}
	if (result < 0)
		result = 1;
	if (result == 2)
		put(out, text.p, text.n);
	free(text.p);
	return result;
}

/* a list of queries joined with the one around it. false = never */
static bool media(struct arena *a, struct str list, struct str outer, struct str *out)
{
	struct str part;
	struct buf b = { 0 };
	bool any = false;
	while (next_part(&list, ',', &part)) {
		struct buf one = { 0 };
		int r = condition(part, &one, 0, feature);
		if (r == 1) {
			free(one.p), free(b.p);
			*out = outer;
			return true;
		}
		if (r == 2) {
			if (any) puts_(&b, " or ");
			puts_(&b, "("), put(&b, one.p, one.n), puts_(&b, ")");
			any = true;
		}
		free(one.p);
	}
	if (!any) {
		free(b.p);
		return false;
	}
	if (outer.n > 0) {
		struct buf c = { 0 };
		put_str(&c, outer), puts_(&c, " and ("), put(&c, b.p, b.n), puts_(&c, ")");
		free(b.p);
		b = c;
	}
	*out = keep_buf(a, &b);
	return true;
}

/* is it true now? (custom properties inside @media) */
static int feature_now(struct str f, struct buf *b)
{
	struct str v = from(f, 0);
	size_t colon = 0;
	struct num num;
	(void)b;
	while (colon < v.n && v.p[colon] != ':') colon++;
	if (colon == v.n || !parse_num(from(v, colon + 1), &num, false))
		return 0;
	struct str name = trim((struct str){ v.p, colon });
	double have = ends(name, "height") ? view_h : view_w;
	return starts(name, "min") ? have >= num.px : have <= num.px;
}

static bool media_now(struct str m)
{
	struct buf b = { 0 };
	bool r = m.n == 0 || condition(m, &b, 0, feature_now) == 1;
	free(b.p);
	return r;
}

/* @supports: what this file and LibCSS together can do */
static int supported(struct str d, struct buf *b)
{
	(void)b;
	struct str in;
	if (function(d, "selector", &in))
		return !contains(in, ":has(") && !contains(in, "::-") && !contains(in, ":host");
	size_t colon = 0;
	while (colon < d.n && d.p[colon] != ':') colon++;
	if (colon == d.n)
		return 0;
	struct str name = trim((struct str){ d.p, colon }), v = trim(from(d, colon + 1));
	if (contains(v, "subgrid") || contains(v, "masonry") || contains(v, "anchor(") || contains(v, "conic-gradient") || contains(v, "from "))
		return 0;
	if (starts(name, "-webkit-") || starts(name, "-moz-") || starts(name, "-ms-") || starts(name, "animation-") || contains(name, "filter") ||
	    starts(name, "mask") || starts(name, "clip-path") || contains(name, "container") || starts(name, "view-") || starts(name, "anchor") ||
	    starts(name, "scroll") || starts(name, "background-clip") || starts(name, "initial-letter") || starts(name, "font-variation"))
		return 0;
	return 1;
}

/* ---------- reading ---------- */

static void read_rules(struct myos_css *css, struct str text, const struct place *where);

static bool read_decl(struct arena *a, struct str text, struct decl *d)
{
	size_t colon = 0;
	text = trim(text);
	while (colon < text.n && (name_char(text.p[colon]) || text.p[colon] == '\\')) colon += text.p[colon] == '\\' ? 2 : 1;
	if (colon == 0 || colon > text.n)
		return false;
	d->name = (struct str){ text.p, colon };
	text = trim(from(text, colon));
	if (text.n == 0 || text.p[0] != ':')
		return false;
	d->value = trim(from(text, 1));
	d->important = false;
	size_t bang = d->value.n;
	while (bang > 0 && d->value.p[bang - 1] != '!' && d->value.n - bang < 14) bang--;
	if (bang > 0 && d->value.p[bang - 1] == '!' && is(trim(from(d->value, bang)), "important")) {
		d->important = true;
		d->value = trim((struct str){ d->value.p, bang - 1 });
	}
	if (!starts(d->name, "--")) { /* names in lower case; LibCSS does not care, we do */
		char *low = take(a, d->name.n + 1);
		if (low == NULL)
			return false;
		for (size_t i = 0; i < d->name.n; i++) low[i] = tolower((unsigned char)d->name.p[i]);
		d->name.p = low;
	}
	return true;
}

/* the inside of { }: declarations, then the rules nested in it */
static void read_block(struct myos_css *css, struct str text, struct str *selectors, int count, const struct place *where)
{
	struct decl *local = NULL; /* themes set more than a thousand custom properties in one rule */
	int decls = 0, room = 0;
	struct rule *r = take(&css->arena, sizeof(*r));
	if (r == NULL)
		return;
	memset(r, 0, sizeof(*r));
	r->media = where->media;
	r->selectors = selectors;
	r->selector_count = count;
	*css->last = r;
	css->last = &r->next;
	struct place inside = { where->media, selectors, count, where->depth + 1 };
	size_t i = 0;
	while (i < text.n) {
		while (i < text.n && (space(text.p[i]) || text.p[i] == ';' || text.p[i] == '}')) i++;
		size_t s = i;
		bool custom = i + 1 < text.n && text.p[i] == '-' && text.p[i + 1] == '-';
		while (i < text.n && text.p[i] != ';' && (custom || text.p[i] != '{')) i = skip(text.p, text.n, i);
		if (i < text.n && text.p[i] == '{') {
			size_t e = skip(text.p, text.n, i);
			if (inside.depth < 8)
				read_rules(css, (struct str){ text.p + s, e - s }, &inside);
			i = e;
			continue;
		}
		struct decl d;
		if (i > s && text.p[s] != '@' && read_decl(&css->arena, (struct str){ text.p + s, i - s }, &d)) {
			if (starts(d.name, "--")) r->defines = true;
			else if (contains(d.value, "var(")) r->uses = css->uses = true;
			if (decls == room) {
				struct decl *more = realloc(local, sizeof(*local) * (room = room * 2 + 16));
				if (more == NULL)
					break;
				local = more;
			}
			local[decls++] = d;
		}
	}
	r->decls = take(&css->arena, sizeof(struct decl) * (decls + 1));
	if (r->decls != NULL) {
		if (decls > 0)
			memcpy(r->decls, local, sizeof(struct decl) * decls);
		r->decl_count = decls;
	}
	free(local);
}

static void read_rules(struct myos_css *css, struct str text, const struct place *where)
{
	size_t i = 0;
	struct arena *a = &css->arena;
	while (i < text.n) {
		while (i < text.n && (space(text.p[i]) || text.p[i] == ';' || text.p[i] == '}')) i++;
		if (i + 4 <= text.n && memcmp(text.p + i, "<!--", 4) == 0) { i += 4; continue; }
		if (i + 3 <= text.n && memcmp(text.p + i, "-->", 3) == 0) { i += 3; continue; }
		size_t s = i;
		while (i < text.n && text.p[i] != '{' && text.p[i] != ';') i = skip(text.p, text.n, i);
		struct str head = trim((struct str){ text.p + s, i - s });
		if (i >= text.n || text.p[i] == ';') {
			if (starts(head, "@import") && where->depth == 0) {
				/* keep the address and the media, not layer()/supports() */
				struct str rest = from(head, 7), part;
				puts_(&css->imports, "@import");
				while (next_part(&rest, ' ', &part)) {
					if (starts(part, "layer") || starts(part, "supports")) continue;
					puts_(&css->imports, " ");
					put_str(&css->imports, part);
				}
				puts_(&css->imports, ";\n");
			}
			i++;
			continue;
		}
		size_t e = skip(text.p, text.n, i);
		struct str body = { text.p + i + 1, e - i >= 2 && text.p[e - 1] == '}' ? e - i - 2 : e - i - 1 };
		i = e;
		if (head.n == 0)
			continue;
		if (head.p[0] != '@') {
			struct list l = { .count = 0 };
			read_selectors(a, head, where, &l);
			/* a rule whose selectors all went still holds nested ones that may be fine; rare, so drop it */
			if (l.count == 0)
				continue;
			struct str *kept = take(a, sizeof(struct str) * l.count);
			if (kept == NULL)
				return;
			memcpy(kept, l.items, sizeof(struct str) * l.count);
			read_block(css, body, kept, l.count, where);
			continue;
		}
		size_t n = 1;
		while (n < head.n && name_char(head.p[n])) n++;
		struct str name = { head.p, n }, rest = trim(from(head, n));
		struct place inner = *where;
		inner.depth++;
		if (inner.depth > 12)
			continue;
		if (is(name, "@media")) {
			if (!media(a, rest, where->media, &inner.media))
				continue;
		} else if (is(name, "@supports")) {
			struct buf b = { 0 };
			bool yes = condition(rest, &b, 0, supported) == 1;
			free(b.p);
			if (!yes)
				continue;
		} else if (is(name, "@container")) {
			/* the size of the window stands in for the size of the container */
			size_t open = 0;
			while (open < rest.n && rest.p[open] != '(') open++;
			if (starts(from(rest, open >= 5 ? open - 5 : 0), "style(") || open == rest.n || !media(a, from(rest, open), where->media, &inner.media))
				continue;
		} else if (is(name, "@font-face")) {
			struct place none = { S(""), NULL, 0, 20 };
			struct rule **last = css->last, *mine = NULL;
			css->last = &mine;
			read_block(css, body, NULL, 0, &none);
			css->last = last;
			*last = NULL;
			if (mine != NULL) {
				*css->last_face = mine;
				css->last_face = &mine->next;
			}
			continue;
		} else if (is(name, "@property")) {
			struct str *kept = take(a, sizeof(struct str));
			struct place none = { S(""), NULL, 0, 20 };
			struct rule **last = css->last, *mine = NULL;
			if (kept == NULL)
				continue;
			*kept = rest;
			css->last = &mine;
			read_block(css, body, kept, 1, &none);
			css->last = last;
			*last = NULL;
			if (mine != NULL) {
				mine->next = css->properties;
				css->properties = mine;
			}
			continue;
		} else if (!is(name, "@layer") && !is(name, "@scope") && !is(name, "@starting-style-off")) {
			continue; /* @keyframes, @page ... */
		}
		if (where->parent_count > 0) {
			/* @media inside a rule: its declarations belong to that rule */
			struct place out = { inner.media, NULL, 0, inner.depth };
			read_block(css, body, where->parents, where->parent_count, &out);
		} else {
			read_rules(css, body, &inner);
		}
	}
}

struct myos_css *myos_css_parse(const char *text, size_t length)
{
	struct myos_css *css = calloc(1, sizeof(*css));
	if (css == NULL)
		return NULL;
	css->last = &css->first;
	css->last_face = &css->faces;
	/* our own copy without comments; everything else points into it */
	char *copy = take(&css->arena, length + 1);
	if (copy == NULL) {
		free(css);
		return NULL;
	}
	size_t n = 0, i = 0;
	if (length >= 3 && memcmp(text, "\xef\xbb\xbf", 3) == 0)
		i = 3;
	while (i < length) {
		char c = text[i];
		if (c == '/' && i + 1 < length && text[i + 1] == '*') {
			for (i += 2; i + 1 < length && !(text[i] == '*' && text[i + 1] == '/'); i++) ;
			i += 2;
			copy[n++] = ' ';
		} else if (c == '"' || c == '\'') {
			size_t e = skip(text, length, i);
			memcpy(copy + n, text + i, e - i);
			n += e - i;
			i = e;
		} else if (c == '(' && i >= 3 && strncasecmp(text + i - 3, "url", 3) == 0) {
			size_t e = skip(text, length, i);
			memcpy(copy + n, text + i, e - i);
			n += e - i;
			i = e;
		} else {
			copy[n++] = c == 0 ? ' ' : c;
			i++;
		}
	}
	copy[n] = 0;
	struct place top = { S(""), NULL, 0, 0 };
	read_rules(css, (struct str){ copy, n }, &top);
	return css;
}

void myos_css_free(struct myos_css *css)
{
	if (css == NULL)
		return;
	free(css->imports.p);
	arena_free(&css->arena);
	free(css);
}

bool myos_css_uses_vars(const struct myos_css *css) { return css->uses; }
size_t myos_css_imports_size(const struct myos_css *css) { return css->imports.n; }

/* ---------- custom properties ---------- */

#define BUCKETS 1024
struct def {
	struct def *next;		/* same bucket */
	struct str name, value;		/* value.p == NULL: not set for the whole page */
	int rank;
	struct place_def { struct place_def *next; const struct rule *rule; } *places;	/* rules that set it for a part of the page */
};

struct myos_vars {
	struct arena arena;
	struct def *buckets[BUCKETS];
	myos_attribute_fn attribute;
	void *pw;
};

struct myos_vars *myos_vars_new(myos_attribute_fn attribute, void *pw, int width, int height)
{
	struct myos_vars *v = calloc(1, sizeof(*v));
	if (v != NULL) {
		v->attribute = attribute;
		v->pw = pw;
		myos_css_viewport(width, height);
		root_px = 16;
	}
	return v;
}

void myos_vars_free(struct myos_vars *vars)
{
	if (vars != NULL) {
		arena_free(&vars->arena);
		free(vars);
	}
}

static struct def *find(const struct myos_vars *vars, struct str name, struct arena *make)
{
	unsigned h = 5381;
	for (size_t i = 0; i < name.n; i++) h = h * 33 + (unsigned char)name.p[i];
	struct def **at = (struct def **)&vars->buckets[h % BUCKETS];
	for (struct def *d = *at; d != NULL; d = d->next)
		if (same(d->name, name))
			return d;
	struct def *d = make != NULL ? take(make, sizeof(*d)) : NULL;
	if (d != NULL) {
		*d = (struct def){ .next = *at, .name = name, .rank = -1 };
		*at = d;
	}
	return d;
}

/* does a selector without spaces match <html> (0) or <body> (1)? -1 = no, else how specific it is */
static int matches(const struct myos_vars *vars, struct str s, int which)
{
	char have[512];
	int rank = 0;
	size_t i = 0;
	if (vars->attribute == NULL)
		return -1;
	while (i < s.n) {
		char c = s.p[i];
		size_t b = i + 1;
		if (c == '*') { i++; continue; }
		if (c == '.' || c == '#' || isalpha((unsigned char)c)) {
			size_t e = c == '.' || c == '#' ? b : i;
			char want[256];
			size_t n = 0;
			while (e < s.n && (name_char(s.p[e]) || s.p[e] == '\\') && n < sizeof(want) - 1) {
				if (s.p[e] == '\\' && e + 1 < s.n) e++;
				want[n++] = s.p[e++];
			}
			struct str w = { want, n };
			i = e;
			if (c == '.') {
				if (!vars->attribute(vars->pw, which, "class", 5, have, sizeof(have)))
					return -1;
				struct str list = { have, strlen(have) }, one;
				bool found = false;
				while (next_part(&list, ' ', &one)) found |= same(one, w);
				if (!found)
					return -1;
				rank += 100;
			} else {
				if (!vars->attribute(vars->pw, which, c == '#' ? "id" : "", c == '#' ? 2 : 0, have, sizeof(have)) || !is(w, have))
					return -1;
				rank += c == '#' ? 10000 : 1;
			}
		} else if (c == '[') {
			size_t e = skip(s.p, s.n, i);
			struct str in = trim((struct str){ s.p + b, e - b - 1 });
			size_t n = 0;
			while (n < in.n && name_char(in.p[n])) n++;
			if (!vars->attribute(vars->pw, which, in.p, n, have, sizeof(have)))
				return -1;
			struct str v = trim(from(in, n));
			if (v.n > 0) {
				char kind = v.p[0];
				while (v.n > 0 && v.p[0] != '=') v = from(v, 1);
				v = trim(from(v, v.n > 0));
				if (v.n >= 2 && (v.p[0] == '"' || v.p[0] == '\'')) v = (struct str){ v.p + 1, v.n - 2 };
				struct str h = { have, strlen(have) };
				if (kind == '^' ? !(h.n >= v.n && memcmp(h.p, v.p, v.n) == 0) : kind == '=' ? !same(h, v) : !contains(h, v.n < 200 ? keep((struct arena *)&vars->arena, v.p, v.n).p : ""))
					return -1;
			}
			rank += 100;
			i = e;
		} else if (c == ':') {
			size_t e = b;
			while (e < s.n && name_char(s.p[e])) e++;
			struct str name = { s.p + b, e - b };
			if (is(name, "root")) {
				if (which != 0)
					return -1;
				rank += 100;
				i = e;
			} else if (is(name, "not") && e < s.n && s.p[e] == '(') {
				size_t end = skip(s.p, s.n, e);
				if (matches(vars, trim((struct str){ s.p + e + 1, end - e - 2 }), which) >= 0)
					return -1;
				rank += 100;
				i = end;
			} else {
				return -1;
			}
		} else {
			return -1;
		}
	}
	return rank;
}

static bool single(struct str s)
{
	for (size_t i = 0; i < s.n; i = s.p[i] == '\\' ? i + 2 : skip(s.p, s.n, i))
		if (space(s.p[i]) || s.p[i] == '>' || s.p[i] == '+' || s.p[i] == '~')
			return false;
	return true;
}

/* how strongly a selector sets something for the whole page, -1 = only for a part of it */
static int page_rank(const struct myos_vars *vars, struct str s)
{
	if (is(s, "*") || is(s, ":before") || is(s, ":after") || is(s, "::before") || is(s, "::after"))
		return 0;
	if (!single(s)) {
		/* "html.dark body": every part must fit */
		size_t cut = 0;
		for (size_t i = 0; i < s.n; i = s.p[i] == '\\' ? i + 2 : skip(s.p, s.n, i))
			if (space(s.p[i])) cut = i;
		struct str a = trim((struct str){ s.p, cut }), b = trim(from(s, cut));
		if (cut == 0 || !single(a) || !single(b))
			return -1;
		int x = matches(vars, a, 0), y = matches(vars, b, 1);
		return x < 0 || y < 0 ? -1 : 1000000 + x + y;
	}
	int body = matches(vars, s, 1); /* what <body> sets wins over what it inherits from <html> */
	if (body >= 0)
		return 1000000 + body;
	return matches(vars, s, 0);
}

void myos_vars_add(struct myos_vars *vars, const struct myos_css *css)
{
	struct arena *a = &vars->arena;
	for (const struct rule *r = css->properties; r != NULL; r = r->next)
		for (int i = 0; i < r->decl_count; i++)
			if (is(r->decls[i].name, "initial-value")) {
				struct def *d = find(vars, r->selectors[0], a);
				if (d != NULL && d->rank < 0) d->value = r->decls[i].value, d->rank = 0;
			}
	for (const struct rule *r = css->first; r != NULL; r = r->next) {
		int rank = -1;
		bool elsewhere = false;
		if (!r->defines) {
			/* html { font-size: 62.5% } decides how long 1rem is */
			for (int i = 0; i < r->decl_count; i++) {
				struct num num;
				if (!is(r->decls[i].name, "font-size") || !parse_num(r->decls[i].value, &num, false) || num.kind != LENGTH || !media_now(r->media)) continue;
				for (int k = 0; k < r->selector_count; k++)
					if (single(r->selectors[k]) && matches(vars, r->selectors[k], 0) >= 0) {
						double px = num.px + num.pct * 0.16 + num.em * 16;
						if (px >= 4 && px <= 64) root_px = px;
					}
			}
			continue;
		}
		for (int k = 0; k < r->selector_count; k++) {
			int one = page_rank(vars, r->selectors[k]);
			if (one > rank) rank = one;
			if (one < 0) elsewhere = true;
		}
		bool now = media_now(r->media);
		for (int i = 0; i < r->decl_count; i++) {
			if (!starts(r->decls[i].name, "--"))
				continue;
			struct def *d = find(vars, r->decls[i].name, a);
			if (d == NULL)
				return;
			int strong = rank + (r->decls[i].important ? 10000000 : 0);
			if (rank >= 0 && now && strong >= d->rank) {
				d->value = r->decls[i].value;
				d->rank = strong;
			}
			if (elsewhere && r->decl_count <= 48) { /* more = a theme for the whole page that is not in use */
				struct place_def *p = take(a, sizeof(*p));
				if (p == NULL)
					return;
				/* later rules first: they win, and only some are used */
				*p = (struct place_def){ d->places, r };
				d->places = p;
			}
		}
	}
}

void myos_vars_settle(struct myos_vars *vars)
{
	for (int i = 0; i < BUCKETS; i++)
		for (struct def *d = vars->buckets[i]; d != NULL; d = d->next) {
			d->name = keep(&vars->arena, d->name.p, d->name.n);
			if (d->value.p != NULL) d->value = keep(&vars->arena, d->value.p, d->value.n);
			d->places = NULL;
		}
}

/* what a rule itself says about --name */
static bool own_value(const struct rule *r, struct str name, struct str *out)
{
	bool found = false;
	for (int i = 0; r != NULL && i < r->decl_count; i++)
		if (same(r->decls[i].name, name)) *out = r->decls[i].value, found = true;
	return found;
}

/* replaces var(). near = the rule whose own custom properties come first */
static bool replace(struct buf *b, struct str v, const struct myos_vars *vars, const struct rule *near, const struct rule *self, int depth)
{
	size_t i = 0;
	if (depth > 20 || b->n > 200000)
		return false;
	while (i < v.n) {
		char c = v.p[i];
		if (c == '"' || c == '\'') {
			size_t e = skip(v.p, v.n, i);
			put(b, v.p + i, e - i);
			i = e;
			continue;
		}
		if ((c == 'v' || c == 'V') && starts(from(v, i), "var(") && (i == 0 || !name_char(v.p[i - 1]))) {
			size_t e = skip(v.p, v.n, i + 3), before = b->n;
			struct str in = trim((struct str){ v.p + i + 4, e - i >= 5 ? e - i - 5 : 0 }), name, got;
			bool fallback = false;
			size_t comma = 0;
			while (comma < in.n && in.p[comma] != ',') comma = skip(in.p, in.n, comma);
			name = trim((struct str){ in.p, comma });
			i = e;
			if (comma < in.n) fallback = true;
			struct def *d = vars != NULL ? find(vars, name, NULL) : NULL;
			bool ok = false;
			if (own_value(near, name, &got) || own_value(self, name, &got) || (d != NULL && d->value.p != NULL && (got = d->value, true)))
				ok = !is(got, "initial") && replace(b, got, vars, near, self, depth + 1);
			if (!ok) {
				if (b->p != NULL) b->n = before;
				if (!fallback || !replace(b, trim(from(in, comma + 1)), vars, near, self, depth + 1))
					return false;
			}
			continue;
		}
		put(b, &c, 1);
		i++;
	}
	return !b->bad;
}

/* ---------- writing declarations ---------- */

struct out {
	struct buf *b;
	bool important;
	bool hidden_box;	/* what the rule looks like so far: see finish() */
	struct str mask;
	bool absolute, tiny, clipped, masked, invisible, moved_away, shown, animated, no_events;
	struct str column_start, column_end, row_start, row_end;
};

static void emit(struct out *o, const char *name, struct str v)
{
	if (v.n == 0)
		return;
	puts_(o->b, name);
	puts_(o->b, ":");
	put_str(o->b, v);
	puts_(o->b, o->important ? "!important;" : ";");
}

static void emit_text(struct out *o, const char *name, struct str v)
{
	struct buf b = { 0 };
	puts_(&b, "\"");
	for (size_t i = 0; i < v.n; i++) {
		char c = v.p[i];
		if (c == '"') c = '\'';
		if (c == '\\') continue;
		if (space(c)) c = ' ';
		put(&b, &c, 1);
	}
	puts_(&b, "\"");
	emit(o, name, (struct str){ b.p, b.n });
	free(b.p);
}

static bool wide_keyword(struct str v)
{
	return is(v, "inherit") || is(v, "initial") || is(v, "unset") || is(v, "revert") || is(v, "revert-layer");
}

static struct str plain_keyword(struct str v) { return is(v, "revert-layer") ? S("revert") : v; }

/* up to four values: top right bottom left */
static int four(struct str v, struct str out[4])
{
	int n = 0;
	while (n < 4 && next_part(&v, ' ', &out[n])) n++;
	if (n == 0)
		return 0;
	if (n < 2) out[1] = out[0];
	if (n < 3) out[2] = out[0];
	if (n < 4) out[3] = out[1];
	return n;
}

static struct str alignment(struct str v)
{
	if (starts(v, "safe ") || starts(v, "unsafe ") || starts(v, "first ") || starts(v, "last ")) {
		while (v.n > 0 && !space(v.p[0])) v = from(v, 1);
		v = trim(v);
	}
	if (is(v, "start") || is(v, "self-start") || is(v, "left")) return S("flex-start");
	if (is(v, "end") || is(v, "self-end") || is(v, "right")) return S("flex-end");
	if (is(v, "normal")) return S("stretch");
	return v;
}

/* linear-gradient(...) -> "ANGLE COLOUR POS COLOUR POS ..." (POS in %); also gives the average colour */
static bool gradient(struct str v, struct buf *text, struct color *average)
{
	struct str in, part;
	bool radial = false;
	if (starts(v, "-webkit-")) v = from(v, 8);
	if (starts(v, "repeating-")) return false;
	if (function(v, "radial-gradient", &in) || function(v, "conic-gradient", &in)) radial = true;
	else if (!function(v, "linear-gradient", &in)) return false;
	double angle = 180, pos[16], total = 0;
	struct color c[16], sum_c = { 0, 0, 0, 0 };
	int n = 0;
	bool first = true;
	while (n < 16 && next_part(&in, ',', &part)) {
		struct str one, rest = part;
		struct num num;
		if (first) {
			first = false;
			if (radial && next_part(&rest, ' ', &one) && !parse_color(one, &c[0], 0)) continue;
			if (starts(part, "to ")) {
				bool t = contains(part, "top"), b = contains(part, "bottom"), l = contains(part, "left"), r = contains(part, "right");
				angle = t ? (l ? 315 : r ? 45 : 0) : b ? (l ? 225 : r ? 135 : 180) : l ? 270 : 90;
				continue;
			}
			if (!radial && parse_num(part, &num, false)) { angle = num.n; continue; }
			if (starts(part, "in ")) continue;
			rest = part;
		}
		bool got = false;
		double p = -1;
		while (next_part(&rest, ' ', &one)) {
			if (parse_num(one, &num, false)) { if (p < 0) p = num.kind == LENGTH ? num.pct + num.px * 100 / 600 : num.n; }
			else if (parse_color(one, &c[n], 0)) got = true;
			else if (is(one, "currentcolor")) return false;
		}
		if (got) pos[n++] = p;
	}
	if (n == 0)
		return false;
	if (pos[0] < 0) pos[0] = 0;
	if (pos[n - 1] < 0) pos[n - 1] = 100;
	for (int i = 1; i < n; i++) {
		if (pos[i] >= 0) { if (pos[i] < pos[i - 1]) pos[i] = pos[i - 1]; continue; }
		int k = i;
		while (pos[k] < 0) k++;
		for (int q = i; q < k; q++) pos[q] = pos[i - 1] + (pos[k] - pos[i - 1]) * (q - i + 1) / (k - i + 1);
	}
	for (int i = 0; i < n; i++) sum_c.r += c[i].r * c[i].a, sum_c.g += c[i].g * c[i].a, sum_c.b += c[i].b * c[i].a, sum_c.a += c[i].a, total++;
	*average = sum_c.a > 0 ? (struct color){ sum_c.r / sum_c.a, sum_c.g / sum_c.a, sum_c.b / sum_c.a, sum_c.a / total } : sum_c;
	if (radial)
		return true;
	char num[64];
	snprintf(num, sizeof(num), "%.1f", angle);
	puts_(text, num);
	for (int i = 0; i < n; i++) {
		snprintf(num, sizeof(num), " %02x%02x%02x%02x %.2f", (int)(c[i].r * 255 + .5), (int)(c[i].g * 255 + .5), (int)(c[i].b * 255 + .5), (int)(c[i].a * 255 + .5), pos[i]);
		puts_(text, num);
	}
	return true;
}

static void background(struct out *o, struct str v, bool shorthand)
{
	struct str layer, part, color = NONE, image = NONE, repeat = NONE, x = NONE, y = NONE, size = NONE;
	struct buf grad = { 0 }, avg = { 0 };
	struct color average;
	bool have_gradient = false;
	if (wide_keyword(v)) {
		emit(o, shorthand ? "background" : "background-image", plain_keyword(v));
		return;
	}
	while (next_part(&v, ',', &layer)) {
		bool after_slash = false, first_image = image.p == NULL && !have_gradient;
		while (next_part(&layer, ' ', &part)) {
			struct color c;
			if (is(part, "/")) { after_slash = true; continue; }
			if (starts(part, "url(")) { if (image.p == NULL) image = part; }
			else if (contains(part, "-gradient(")) {
				if (image.p == NULL && !have_gradient && gradient(part, &grad, &average)) {
					have_gradient = true;
					if (grad.n == 0) put_color(&avg, average);
				}
			}
			else if (starts(part, "image-set(") || starts(part, "-webkit-image-set(")) {
				size_t k = 0;
				while (k < part.n && !starts(from(part, k), "url(")) k++;
				if (k < part.n && image.p == NULL) image = (struct str){ part.p + k, skip(part.p, part.n, k + 3) - k };
			}
			else if (starts(part, "repeat") || is(part, "no-repeat") || is(part, "space") || is(part, "round")) { if (first_image) repeat = part; }
			else if (is(part, "fixed") || is(part, "scroll") || is(part, "local") || ends(part, "-box") || is(part, "text") || is(part, "none")) ;
			else if (after_slash && (is(part, "cover") || is(part, "contain") || is(part, "auto") || part.p[0] == '.' || isdigit((unsigned char)part.p[0]))) { if (size.p == NULL) size = part; }
			else if (is(part, "currentcolor") || parse_color(part, &c, 0)) color = part;
			else if (isalpha((unsigned char)part.p[0]) && !is(part, "left") && !is(part, "right") && !is(part, "top") && !is(part, "bottom") && !is(part, "center")) color = part;
			else if (first_image) { if (x.p == NULL) x = part; else if (y.p == NULL) y = part; }
		}
	}
	if (shorthand) emit(o, "background-color", color.p != NULL ? color : have_gradient && avg.n > 0 ? (struct str){ avg.p, avg.n } : S("transparent"));
	else if (have_gradient && avg.n > 0) emit(o, "background-color", (struct str){ avg.p, avg.n });
	emit(o, "background-image", image.p != NULL ? image : S("none"));
	if (have_gradient && grad.n > 0) emit_text(o, "-myos-gradient", (struct str){ grad.p, grad.n });
	else emit(o, "-myos-gradient", S("none"));
	if (shorthand && image.p != NULL) {
		emit(o, "background-repeat", repeat.p != NULL ? repeat : S("repeat"));
		struct buf b = { 0 };
		if (x.p != NULL) {
			put_str(&b, x);
			if (y.p != NULL) puts_(&b, " "), put_str(&b, y);
		} else {
			puts_(&b, "0% 0%");
		}
		emit(o, "background-position", (struct str){ b.p, b.n });
		free(b.p);
		if (size.p != NULL) emit_text(o, "-myos-object-fit", size);
	}
	free(grad.p);
	free(avg.p);
}

static void grid_lines(struct out *o, const char *name, struct str start, struct str end)
{
	struct buf b = { 0 };
	if (start.n == 0 && end.n == 0)
		return;
	put_str(&b, start.n > 0 ? start : S("auto"));
	if (end.n > 0) puts_(&b, " / "), put_str(&b, end);
	emit_text(o, name, (struct str){ b.p, b.n });
	free(b.p);
}

/* one declaration whose value has no var(), calc() or new colour left */
static void write_decl(struct out *o, struct str name, struct str v)
{
	struct str part, part2, f[4];
	if (name.n > 60 || v.n == 0)
		return;
	char n[64];
	memcpy(n, name.p, name.n);
	n[name.n] = 0;
	/* never understood below, and there is a lot of it */
	static const char *ignored[] = { "transition", "-webkit-", "-moz-", "-ms-", "-o-", "will-change", "scroll", "touch-action",
		"user-select", "contain", "font-feature", "font-variation", "font-smooth", "text-rendering", "text-size", "appearance", "accent-color", "caret-" };
	if (starts(name, "-webkit-line-clamp")) return;
	for (size_t i = 0; i < sizeof(ignored) / sizeof(ignored[0]); i++)
		if (starts(name, ignored[i]) && !is(name, "-webkit-mask-image") && !is(name, "-webkit-mask") && !is(name, "content"))
			return;

	if (is(name, "content")) { /* "x" / "what it means for people who cannot see it" */
		for (size_t i = 0; i < v.n; i = skip(v.p, v.n, i))
			if (v.p[i] == '/') {
				v = trim((struct str){ v.p, i });
				break;
			}
	}
	if (starts(name, "animation")) {
		if (!is(v, "none")) o->animated = true;
		return;
	}
	if (is(name, "background") || is(name, "background-image")) return background(o, v, is(name, "background"));
	if (is(name, "background-size")) return emit_text(o, "-myos-object-fit", v);
	if (is(name, "background-position") || is(name, "background-repeat")) {
		if (next_part(&v, ',', &part)) emit(o, n, part); /* the first layer */
		return;
	}
	if (is(name, "mask") || is(name, "mask-image") || is(name, "-webkit-mask") || is(name, "-webkit-mask-image")) {
		while (next_part(&v, ' ', &part))
			if (starts(part, "url(")) o->masked = true, o->mask = part;
			else if (starts(part, "none")) o->masked = false;
		return;
	}
	if (is(name, "opacity")) {
		struct num num;
		if (parse_num(v, &num, false)) {
			double a = num.kind == LENGTH ? num.pct / 100 : num.n;
			if (a <= 0.01) o->invisible = true;
			else o->shown = true;
		}
		return emit(o, "opacity", v);
	}
	if (is(name, "pointer-events")) {
		o->no_events = is(v, "none");
		return emit_text(o, "-myos-pointer", o->no_events ? S("none") : S("auto"));
	}
	if (is(name, "transform") || is(name, "translate")) {
		struct num num;
		if (is(v, "none") || is(v, "0")) { o->shown = true; return; }
		size_t open = 0;
		while (open < v.n && v.p[open] != '(') open++;
		struct str in = is(name, "translate") || open == v.n ? v : (struct str){ v.p + open + 1, skip(v.p, v.n, open) - open - 2 };
		if (starts(v, "scale")) {
			if (next_part(&in, ',', &part) && parse_num(part, &num, false) && num.kind == PLAIN && num.n == 0) o->moved_away = true;
			return;
		}
		if (!starts(v, "translate") && !is(name, "translate")) return;
		bool away = false, zero = true;
		while (next_part(&in, is(name, "translate") ? ' ' : ',', &part))
			if (parse_num(part, &num, false)) {
				if (fabs(num.pct) >= 100 || fabs(num.px) >= 1000) away = true;
				if (num.pct != 0 || num.px != 0 || num.em != 0) zero = false;
			}
		if (away) o->moved_away = true;
		else if (zero) o->shown = true;
		return;
	}
	if (is(name, "clip-path")) {
		if (contains(v, "inset(50%") || contains(v, "inset(100%") || contains(v, "circle(0")) o->clipped = o->tiny = true;
		return;
	}
	if (is(name, "clip")) {
		o->clipped = true;
		return;
	}
	if (is(name, "display")) {
		if (is(v, "flow-root") || is(v, "block flow-root") || is(v, "-webkit-box") || is(v, "block flow")) v = S("block");
		else if (is(v, "inline flow-root") || is(v, "inline flow")) v = S("inline-block");
		else if (is(v, "block flex")) v = S("flex");
		else if (is(v, "block grid")) v = S("grid");
		if (is(v, "contents")) { /* no box of its own, but its children are shown: see box_construct.c */
			emit_text(o, "-myos-object-fit", v);
			v = S("none");
		}
		return emit(o, "display", v);
	}
	if (is(name, "position")) {
		if (is(v, "sticky") || is(v, "-webkit-sticky")) v = S("static");
		o->absolute = is(v, "absolute") || is(v, "fixed");
		return emit(o, "position", v);
	}
	if (is(name, "inset")) {
		if (four(v, f) > 0) emit(o, "top", f[0]), emit(o, "right", f[1]), emit(o, "bottom", f[2]), emit(o, "left", f[3]);
		return;
	}
	static const struct { const char *from, *first, *second; } pairs[] = {
		{ "margin-inline", "margin-left", "margin-right" }, { "margin-block", "margin-top", "margin-bottom" },
		{ "padding-inline", "padding-left", "padding-right" }, { "padding-block", "padding-top", "padding-bottom" },
		{ "inset-inline", "left", "right" }, { "inset-block", "top", "bottom" },
		{ "border-inline-width", "border-left-width", "border-right-width" }, { "border-block-width", "border-top-width", "border-bottom-width" },
		{ "border-inline-color", "border-left-color", "border-right-color" }, { "border-block-color", "border-top-color", "border-bottom-color" },
		{ "border-inline-style", "border-left-style", "border-right-style" }, { "border-block-style", "border-top-style", "border-bottom-style" },
	};
	for (size_t i = 0; i < sizeof(pairs) / sizeof(pairs[0]); i++)
		if (is(name, pairs[i].from)) {
			if (four(v, f) > 0) emit(o, pairs[i].first, f[0]), emit(o, pairs[i].second, f[1]);
			return;
		}
	if (is(name, "border-inline") || is(name, "border-block")) {
		emit(o, tolower(n[7]) == 'i' ? "border-left" : "border-top", v);
		return emit(o, tolower(n[7]) == 'i' ? "border-right" : "border-bottom", v);
	}
	static const struct { const char *from, *to; } sides[] = { { "-inline-start", "-left" }, { "-inline-end", "-right" }, { "-block-start", "-top" }, { "-block-end", "-bottom" } };
	for (int i = 0; i < 4; i++) {
		char *at = strstr(n, sides[i].from);
		if (at == NULL) continue;
		char better[80];
		snprintf(better, sizeof(better), "%.*s%s%s", (int)(at - n), n, sides[i].to, at + strlen(sides[i].from));
		char *use = strncmp(better, "inset-", 6) == 0 ? better + 6 : better;
		return emit(o, use, v);
	}
	if (is(name, "inline-size")) strcpy(n, "width");
	else if (is(name, "block-size")) strcpy(n, "height");
	else if (is(name, "min-inline-size")) strcpy(n, "min-width");
	else if (is(name, "max-inline-size")) strcpy(n, "max-width");
	else if (is(name, "min-block-size")) strcpy(n, "min-height");
	else if (is(name, "max-block-size")) strcpy(n, "max-height");
	size_t len = strlen(n);
	if ((len >= 5 && strcmp(n + len - 5, "width") == 0 && strncmp(n, "border", 6) != 0 && strncmp(n, "outline", 7) != 0 && strncmp(n, "column", 6) != 0) || (len >= 6 && strcmp(n + len - 6, "height") == 0 && strcmp(n, "line-height") != 0)) {
		struct num num;
		if (contains(v, "-content") || contains(v, "fill-available") || is(v, "stretch") || is(v, "content")) v = strncmp(n, "max", 3) == 0 ? S("none") : strncmp(n, "min", 3) == 0 ? S("0") : S("auto");
		if ((n[0] == 'w' || n[0] == 'h') && parse_num(v, &num, false) && num.pct == 0 && num.em == 0 && num.px >= 0 && num.px <= 1) {
			if (n[0] == 'w') o->tiny = true;
		}
		return emit(o, n, v);
	}
	if (is(name, "overflow") || is(name, "overflow-x") || is(name, "overflow-y")) {
		if (contains(v, "hidden") || contains(v, "clip")) o->hidden_box = true;
		if (is(v, "clip")) v = S("hidden");
		else if (is(v, "overlay")) v = S("auto");
		else if (next_part(&v, ' ', &part) && next_part(&v, ' ', &part2)) {
			emit(o, "overflow-x", is(part, "clip") ? S("hidden") : part);
			return emit(o, "overflow-y", is(part2, "clip") ? S("hidden") : part2);
		} else v = part;
		return emit(o, n, v);
	}
	if (is(name, "text-align")) return emit(o, n, is(v, "start") || is(v, "match-parent") ? S("left") : is(v, "end") ? S("right") : v);
	if (is(name, "float") || is(name, "clear")) return emit(o, n, is(v, "inline-start") ? S("left") : is(v, "inline-end") ? S("right") : v);
	if (is(name, "white-space")) return emit(o, n, is(v, "break-spaces") ? S("pre-wrap") : v);
	if (is(name, "text-decoration")) {
		/* underline dotted 2px red: LibCSS knows only the lines */
		struct str rest = v;
		while (next_part(&rest, ' ', &part))
			if (is(part, "none") || is(part, "underline") || is(part, "line-through") || is(part, "overline") || wide_keyword(part)) return emit(o, n, plain_keyword(part));
		return;
	}
	if (is(name, "text-decoration-line")) return emit(o, "text-decoration", v);
	if (is(name, "border-radius")) {
		size_t slash = 0;
		while (slash < v.n && v.p[slash] != '/') slash++;
		return emit_text(o, "-myos-corner-radius", trim((struct str){ v.p, slash }));
	}
	if (is(name, "box-shadow")) return is(v, "none") ? emit(o, "-myos-box-shadow", v) : emit_text(o, "-myos-box-shadow", v);
	if (is(name, "aspect-ratio")) return emit_text(o, "-myos-shape-ratio", v);
	if (is(name, "object-fit")) return emit_text(o, "-myos-object-fit", v);
	if (is(name, "text-overflow")) return emit_text(o, "-myos-text-overflow", v);

	/* grid */
	if (is(name, "grid-template-columns")) return emit_text(o, "-myos-grid-columns", v);
	if (is(name, "grid-template-rows")) return emit_text(o, "-myos-grid-rows", v);
	if (is(name, "grid-template-areas")) return emit_text(o, "-myos-grid-areas", v);
	if (is(name, "grid-template") || is(name, "grid")) {
		if (is(v, "none") || wide_keyword(v)) {
			emit(o, "-myos-grid-columns", S("none"));
			emit(o, "-myos-grid-rows", S("none"));
			return emit(o, "-myos-grid-areas", S("none"));
		}
		size_t slash = 0;
		while (slash < v.n && v.p[slash] != '/') slash = skip(v.p, v.n, slash);
		struct str rows = trim((struct str){ v.p, slash }), columns = slash < v.n ? trim(from(v, slash + 1)) : NONE;
		if (contains(rows, "\"") || contains(rows, "'")) {
			struct buf areas = { 0 }, sizes = { 0 };
			bool open = false;
			while (next_part(&rows, ' ', &part)) {
				if (part.p[0] == '"' || part.p[0] == '\'') {
					if (open) puts_(&sizes, " auto");
					put_str(&areas, part), puts_(&areas, " ");
					open = true;
				} else if (part.p[0] != '[') {
					puts_(&sizes, " "), put_str(&sizes, part);
					open = false;
				}
			}
			if (open) puts_(&sizes, " auto");
			emit_text(o, "-myos-grid-areas", trim((struct str){ areas.p, areas.n }));
			emit_text(o, "-myos-grid-rows", trim((struct str){ sizes.p, sizes.n }));
			free(areas.p), free(sizes.p);
		} else if (starts(rows, "auto-flow")) {
			emit(o, "-myos-grid-rows", S("none"));
		} else {
			emit_text(o, "-myos-grid-rows", rows);
		}
		if (columns.n > 0 && !starts(columns, "auto-flow")) emit_text(o, "-myos-grid-columns", columns);
		else if (starts(columns, "auto-flow")) emit_text(o, "-myos-grid-auto", S("column"));
		return;
	}
	if (is(name, "grid-auto-flow")) return emit_text(o, "-myos-grid-auto", v);
	if (is(name, "grid-column")) return emit_text(o, "-myos-grid-column", v);
	if (is(name, "grid-row")) return emit_text(o, "-myos-grid-row", v);
	if (is(name, "grid-column-start")) { o->column_start = v; return grid_lines(o, "-myos-grid-column", o->column_start, o->column_end); }
	if (is(name, "grid-column-end")) { o->column_end = v; return grid_lines(o, "-myos-grid-column", o->column_start, o->column_end); }
	if (is(name, "grid-row-start")) { o->row_start = v; return grid_lines(o, "-myos-grid-row", o->row_start, o->row_end); }
	if (is(name, "grid-row-end")) { o->row_end = v; return grid_lines(o, "-myos-grid-row", o->row_start, o->row_end); }
	if (is(name, "grid-area")) {
		struct str p[4] = { NONE, NONE, NONE, NONE };
		for (int i = 0; i < 4 && next_part(&v, '/', &p[i]); i++) ;
		if (p[1].n == 0 && p[0].n > 0 && !isdigit((unsigned char)p[0].p[0]) && !starts(p[0], "span") && p[0].p[0] != '-') p[1] = p[2] = p[3] = p[0];
		grid_lines(o, "-myos-grid-row", p[0], p[2]);
		return grid_lines(o, "-myos-grid-column", p[1], p[3]);
	}
	if (is(name, "gap") || is(name, "grid-gap")) {
		if (four(v, f) > 0) emit_text(o, "-myos-row-gap", is(f[0], "normal") ? S("0") : f[0]), emit(o, "column-gap", f[1]);
		return;
	}
	if (is(name, "row-gap") || is(name, "grid-row-gap")) return emit_text(o, "-myos-row-gap", is(v, "normal") ? S("0") : v);
	if (is(name, "column-gap") || is(name, "grid-column-gap")) return emit(o, "column-gap", v);
	if (is(name, "align-items") || is(name, "align-self") || is(name, "align-content") || is(name, "justify-content")) {
		v = alignment(v);
		if (is(name, "justify-content") && is(v, "stretch")) v = S("flex-start");
		return emit(o, n, v);
	}
	if (is(name, "justify-items")) return emit_text(o, "-myos-justify-items", alignment(v));
	if (is(name, "justify-self")) return emit_text(o, "-myos-justify-self", alignment(v));
	if (starts(name, "place-")) {
		struct str a, b;
		if (!next_part(&v, ' ', &a)) return;
		if (!next_part(&v, ' ', &b)) b = a;
		write_decl(o, name.p[6] == 'i' ? S("align-items") : name.p[6] == 'c' ? S("align-content") : S("align-self"), a);
		return write_decl(o, name.p[6] == 'i' ? S("justify-items") : name.p[6] == 'c' ? S("justify-content") : S("justify-self"), b);
	}
	if (is(name, "all")) return;
	emit(o, n, plain_keyword(v));
}

/* tricks that hide things in ways LibCSS and NetSurf cannot draw */
static void finish(struct out *o)
{
	o->important = false;
	/* text only for screen readers */
	if (o->absolute && o->tiny && (o->hidden_box || o->clipped)) puts_(o->b, "display:none;");
	/* an icon cut out of a colour: without the cutting it would be a coloured box */
	if (o->masked) {
		puts_(o->b, "background-color:transparent!important;background-image:"), put_str(o->b, o->mask);
		puts_(o->b, "!important;background-repeat:no-repeat;background-position:center;-myos-object-fit:\"contain\";");
	}
	/* menus and dialogs that wait outside the window or faded out */
	if ((o->moved_away && (o->absolute || o->invisible || o->no_events)) || (o->invisible && (o->absolute || o->no_events) && !o->animated)) puts_(o->b, "visibility:hidden;");
	else if (o->shown && !o->invisible && !o->moved_away) puts_(o->b, "visibility:inherit;");
}

/* ---------- writing rules ---------- */

static bool vertical_name(struct str name)
{
	return contains(name, "height") || contains(name, "top") || contains(name, "bottom") || contains(name, "block");
}

/* the declarations of a rule. only = just those that use one of the custom properties set by near */
static void write_body(struct buf *b, const struct rule *r, const struct myos_vars *vars, const struct rule *near)
{
	struct out o = { .b = b };
	for (int i = 0; i < r->decl_count; i++) {
		struct decl d = r->decls[i];
		if (starts(d.name, "--"))
			continue;
		struct buf full = { 0 }, done = { 0 };
		struct str v = d.value;
		bool ok = true;
		if (contains(v, "var(")) {
			ok = replace(&full, v, vars, near, r, 0);
			v = trim((struct str){ full.p != NULL ? full.p : "", full.n });
		} else if (near != NULL) {
			continue;
		}
		o.important = d.important;
		if (ok && simplify(&done, v, vertical_name(d.name)) && done.p != NULL)
			write_decl(&o, d.name, trim((struct str){ done.p, done.n }));
		free(full.p);
		free(done.p);
	}
	finish(&o);
}

/* "a.x:hover" + ".y" = "a.x.y:hover" as far as the last element goes. false = cannot be the same element */
static bool join(struct buf *b, struct str rule, struct str place)
{
	size_t cut = 0, own = 0;
	bool single_rule = single(rule), single_place = single(place);
	if (!single_rule && !single_place)
		return false;
	for (size_t i = 0; i < rule.n; i = rule.p[i] == '\\' ? i + 2 : skip(rule.p, rule.n, i))
		if (space(rule.p[i]) || rule.p[i] == '>' || rule.p[i] == '+' || rule.p[i] == '~') cut = i + 1;
	for (size_t i = 0; i < place.n; i = place.p[i] == '\\' ? i + 2 : skip(place.p, place.n, i))
		if (space(place.p[i]) || place.p[i] == '>' || place.p[i] == '+' || place.p[i] == '~') own = i + 1;
	struct str before = { rule.p, cut }, mine = from(rule, cut), front = { place.p, own }, theirs = from(place, own);
	if (contains(theirs, "::") || ends(theirs, ":before") || ends(theirs, ":after"))
		return false;
	bool my_tag = mine.n > 0 && isalpha((unsigned char)mine.p[0]), their_tag = theirs.n > 0 && isalpha((unsigned char)theirs.p[0]);
	if (my_tag && their_tag)
		return false;
	if (theirs.n > 0 && theirs.p[0] == '*') theirs = from(theirs, 1);
	size_t pseudo = 0;
	while (pseudo < mine.n && mine.p[pseudo] != ':') pseudo = mine.p[pseudo] == '\\' ? pseudo + 2 : skip(mine.p, mine.n, pseudo);
	if (pseudo > mine.n) pseudo = mine.n;
	put_str(b, before);
	put_str(b, front);
	if (their_tag) put_str(b, theirs), put(b, mine.p, pseudo);
	else put(b, mine.p, pseudo), put_str(b, theirs);
	put_str(b, from(mine, pseudo));
	return true;
}

static void write_places(struct buf *b, const struct rule *r, const struct myos_vars *vars)
{
	const struct rule *seen[24];
	int count = 0;
	for (int i = 0; i < r->decl_count; i++) {
		struct str v = r->decls[i].value;
		if (starts(r->decls[i].name, "--"))
			continue;
		for (size_t k = 0; k + 4 < v.n; k++) {
			if (!starts(from(v, k), "var("))
				continue;
			struct str name = trim(from(v, k + 4));
			size_t e = 0;
			while (e < name.n && (name_char(name.p[e]) || name.p[e] == '\\')) e++;
			name.n = e;
			struct def *d = find(vars, name, NULL);
			for (struct place_def *p = d != NULL ? d->places : NULL; p != NULL && count < 24; p = p->next) {
				bool known = p->rule == r;
				for (int q = 0; q < count; q++) known |= seen[q] == p->rule;
				if (!known) seen[count++] = p->rule;
			}
		}
	}
	while (count-- > 0) { /* in the order of the sheet */
		const struct rule *place = seen[count];
		struct buf sel = { 0 };
		int written = 0;
		for (int i = 0; i < r->selector_count && written < 24; i++)
			for (int k = 0; k < place->selector_count && written < 24; k++) {
				struct buf one = { 0 };
				if (page_rank(vars, place->selectors[k]) >= 0)
					continue;
				if (join(&one, r->selectors[i], place->selectors[k])) {
					if (written++) puts_(&sel, ",");
					put(&sel, one.p, one.n);
				}
				free(one.p);
				if (contains(place->selectors[k], "::") || same(place->selectors[k], r->selectors[i]))
					continue;
				if (written++) puts_(&sel, ",");
				put_str(&sel, place->selectors[k]), puts_(&sel, " "), put_str(&sel, r->selectors[i]);
			}
		if (written > 0) {
			bool m = place->media.n > 0;
			if (m) puts_(b, "@media "), put_str(b, place->media), puts_(b, "{");
			put(b, sel.p, sel.n);
			puts_(b, "{");
			write_body(b, r, vars, place);
			puts_(b, m ? "}}\n" : "}\n");
		}
		free(sel.p);
	}
}

char *myos_css_write(const struct myos_css *css, const struct myos_vars *vars, size_t *length)
{
	struct buf b = { 0 };
	struct str open = S("");
	put(&b, css->imports.p != NULL ? css->imports.p : "", css->imports.n);
	for (const struct rule *r = css->first; r != NULL && !b.bad; r = r->next) {
		bool something = false;
		for (int i = 0; i < r->decl_count && !something; i++) something = !starts(r->decls[i].name, "--");
		if (!something)
			continue;
		if (!same(open, r->media)) {
			if (open.n > 0) puts_(&b, "}\n");
			if (r->media.n > 0) puts_(&b, "@media "), put_str(&b, r->media), puts_(&b, "{\n");
			open = r->media;
		}
		for (int i = 0; i < r->selector_count; i++) {
			if (i > 0) puts_(&b, ",");
			put_str(&b, r->selectors[i]);
		}
		puts_(&b, "{");
		write_body(&b, r, vars, NULL);
		puts_(&b, "}\n");
		if (r->uses && vars != NULL && b.n < MAX_OUTPUT / 6 * 5)
			write_places(&b, r, vars);
	}
	if (open.n > 0) puts_(&b, "}\n");
	if (b.p == NULL)
		put(&b, "", 0);
	*length = b.p != NULL ? b.n : 0;
	return b.p;
}

char *myos_css_inline(const char *text, size_t length, const struct myos_vars *vars, size_t *out_length)
{
	struct myos_css *css = calloc(1, sizeof(*css));
	struct buf b = { 0 };
	*out_length = 0;
	if (css == NULL)
		return NULL;
	css->last = &css->first;
	css->last_face = &css->faces;
	struct str copy = keep(&css->arena, text, length);
	struct place top = { S(""), NULL, 0, 20 }; /* no nested rules in here */
	if (copy.p != NULL) {
		read_block(css, copy, NULL, 0, &top);
		if (css->first != NULL)
			write_body(&b, css->first, vars, NULL);
	}
	myos_css_free(css);
	if (b.p == NULL)
		put(&b, "", 0);
	*out_length = b.p != NULL ? b.n : 0;
	return b.p;
}

/* ---------- questions from scripts ---------- */

bool myos_css_media(const char *query, size_t length)
{
	struct arena a = { 0 };
	struct str out = NONE;
	bool r = media(&a, (struct str){ query, length }, NONE, &out) && media_now(out);
	arena_free(&a);
	return r;
}

bool myos_css_supports(const char *text, size_t length)
{
	struct buf b = { 0 };
	int r = condition((struct str){ text, length }, &b, 0, supported);
	free(b.p);
	return r == 1;
}

/* the value of a custom property, free() it. NULL = not set */
char *myos_css_variable(const char *name, size_t length, const struct myos_vars *vars)
{
	struct buf use = { 0 }, full = { 0 };
	struct rule none = { 0 };
	puts_(&use, "var("), put(&use, name, length), puts_(&use, ")");
	bool ok = vars != NULL && replace(&full, (struct str){ use.p, use.n }, vars, NULL, &none, 0);
	free(use.p);
	if (!ok) {
		free(full.p);
		return NULL;
	}
	put(&full, "", 1); /* the 0 at the end */
	return full.p;
}

/* a number that changes when any custom property does, or what they are calculated with */
unsigned long long myos_vars_hash(const struct myos_vars *vars)
{
	unsigned long long all = 0;
	double with[3] = { view_w, view_h, root_px };
#define EAT(p_, n_) for (size_t e_ = 0; e_ < (n_); e_++) h = (h ^ ((const unsigned char *)(p_))[e_]) * 1099511628211u
	for (int i = 0; vars != NULL && i < BUCKETS; i++)
		for (const struct def *d = vars->buckets[i]; d != NULL; d = d->next) {
			unsigned long long h = 14695981039346656037u;
			EAT(d->name.p, d->name.n);
			h = h * 31 + d->value.n;
			if (d->value.p != NULL) EAT(d->value.p, d->value.n);
			for (const struct place_def *p = d->places; p != NULL; p = p->next) {
				for (int k = 0; k < p->rule->selector_count; k++) EAT(p->rule->selectors[k].p, p->rule->selectors[k].n);
				for (int k = 0; k < p->rule->decl_count; k++) { h = h * 31 + k; EAT(p->rule->decls[k].value.p, p->rule->decls[k].value.n); }
				EAT(p->rule->media.p, p->rule->media.n);
			}
			all += h; /* the order in the buckets does not matter */
		}
	unsigned long long h = all;
	EAT(with, sizeof(with));
	return h;
#undef EAT
}

/* every @font-face, see webfonts_myos.h */
void myos_css_faces(const struct myos_css *css, const char *base, void (*found)(void *pw, const struct myos_face_rule *rule), void *pw)
{
	static const char *names[5] = { "font-family", "src", "font-weight", "font-style", "unicode-range" };
	for (const struct rule *r = css->faces; r != NULL; r = r->next) {
		struct myos_face_rule out = { .base = base };
		for (int i = 0; i < r->decl_count; i++)
			for (int k = 0; k < 5; k++)
				if (is(r->decls[i].name, names[k]) && !(k == 1 && !contains(r->decls[i].value, "url(")))
					out.text[k] = r->decls[i].value.p, out.length[k] = r->decls[i].value.n;
		found(pw, &out);
	}
}

/* Everything that looks different under the pointer: tells found() the part of the selector that has :hover, without it
   (".menu:hover .list" -> ".menu"). shows = it may make things appear, not only change colours. kind = 0 :hover, 1 :focus */
void myos_css_live(const struct myos_css *css, void (*found)(void *pw, const char *text, size_t length, bool shows, int kind), void *pw)
{
	static const char *moving[] = { "display", "visibility", "opacity", "height", "max-height", "width", "max-width", "transform", "translate", "scale",
		"left", "right", "top", "bottom", "clip", "clip-path", "overflow", "margin", "margin-top", "margin-left", "position", "z-index" };
	for (const struct rule *r = css->first; r != NULL; r = r->next) {
		int shows = -1;
		for (int k = 0; k < r->selector_count; k++) {
			struct str s = r->selectors[k];
			if (memchr(s.p, ':', s.n) == NULL || (!contains(s, ":hover") && !contains(s, ":focus")))
				continue;
			size_t start = 0;
			for (size_t i = 0; i <= s.n;) { /* one compound after the other */
				bool end = i == s.n || space(s.p[i]) || s.p[i] == '>' || s.p[i] == '+' || s.p[i] == '~';
				if (!end) {
					i = s.p[i] == '\\' ? i + 2 : skip(s.p, s.n, i);
					continue;
				}
				struct str one = { s.p + start, i - start };
				for (int kind = 0; kind < 2; kind++) {
					const char *word = kind == 0 ? ":hover" : ":focus";
					struct buf b = { 0 };
					bool has = false;
					for (size_t q = 0; q < one.n;) {
						if (starts(from(one, q), word) && !starts(from(one, q), ":focus-w")) {
							has = true;
							q += 6;
							if (starts(from(one, q), "-visible")) q += 8;
						} else {
							put(&b, one.p + q, 1);
							q++;
						}
					}
					if (has) {
						if (shows < 0) {
							shows = 0;
							for (int d = 0; d < r->decl_count; d++)
								for (size_t m = 0; m < sizeof(moving) / sizeof(moving[0]); m++)
									if (is(r->decls[d].name, moving[m])) shows = 1;
						}
						if (b.n == 0) puts_(&b, "*");
						if (b.p != NULL) found(pw, b.p, b.n, shows, kind);
					}
					free(b.p);
				}
				i++;
				start = i;
			}
		}
	}
}
