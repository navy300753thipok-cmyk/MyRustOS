/* svgdraw_myos.c - reads and draws SVG pictures
 *
 * An SVG picture is a text: a tree of shapes (<path>, <circle>, <rect> ...) with colours, not pixels. So it stays
 * sharp at every size. Drawing one shape:
 *
 *   curves -> many short straight lines ("flatten") -> for every row of pixels: where do the lines cross it? ->
 *   between two crossings we are inside the shape -> how much of each pixel is covered -> mix in the colour
 *
 * A line (stroke) is turned into an area first: a thin rectangle per piece, plus the joints between them.
 *
 * Known: path rect circle ellipse line polyline polygon g use symbol svg a switch, transforms, fill and stroke with
 * colours and gradients, opacity, dashes, <style> with simple selectors. Not known: text, filters, masks, clip paths,
 * patterns, pictures inside pictures, animation.
 * It does not depend on NetSurf: tools/svgtest runs it on the PC.
 */
#include <ctype.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>

#include "css_myos.h"
#include "svgdraw_myos.h"

#define PI 3.14159265358979f
#define MAX_EDGES 600000
#define MAX_SHAPES 60000

/* ---------- the tree ---------- */

struct attr { struct attr *next; const char *name, *value; };
struct node { const char *name; struct attr *attrs; struct node *parent, *first, *last, *next; const char *text; };
struct rule { struct rule *next; const char *tag, *id, *class, *decls; };

struct piece { struct piece *next; size_t used, room; char data[]; };

struct myos_svg {
	struct piece *memory;
	struct node *root;
	struct rule *rules, **last_rule;
	int nodes;
	/* drawing */
	uint8_t *pixels;
	int width, height;
	size_t stride;
	struct edge { float x0, y0, x1, y1; int dir; } *edges;
	int edge_count, edge_room, shapes;
	float *cover;
	int uses;
};

static void *take(struct myos_svg *s, size_t n)
{
	n = (n + 7) & ~(size_t)7;
	if (s->memory == NULL || s->memory->room - s->memory->used < n) {
		size_t room = n > 16000 ? n : 16000;
		struct piece *p = malloc(sizeof(*p) + room);
		if (p == NULL)
			return NULL;
		p->next = s->memory, p->used = 0, p->room = room;
		s->memory = p;
	}
	void *r = s->memory->data + s->memory->used;
	s->memory->used += n;
	return r;
}

/* copies text, turning &amp; and friends back */
static const char *keep(struct myos_svg *s, const char *p, size_t n, bool lower)
{
	char *q = take(s, n + 1), *w = q;
	if (q == NULL)
		return "";
	for (size_t i = 0; i < n; i++) {
		if (p[i] == '&') {
			static const struct { const char *name; char c; } all[] = { { "&amp;", '&' }, { "&lt;", '<' }, { "&gt;", '>' }, { "&quot;", '"' }, { "&apos;", '\'' }, { "&#39;", '\'' }, { "&#34;", '"' } };
			size_t k = 0;
			while (k < 7 && !(strlen(all[k].name) <= n - i && strncmp(p + i, all[k].name, strlen(all[k].name)) == 0)) k++;
			if (k < 7) {
				*w++ = all[k].c;
				i += strlen(all[k].name) - 1;
				continue;
			}
		}
		*w++ = lower ? tolower((unsigned char)p[i]) : p[i] == 0 ? ' ' : p[i];
	}
	*w = 0;
	return q;
}

static bool space(char c) { return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\f'; }

static const char *attribute(const struct node *n, const char *name)
{
	for (const struct attr *a = n->attrs; a != NULL; a = a->next)
		if (strcmp(a->name, name) == 0)
			return a->value;
	return NULL;
}

static void read_rules(struct myos_svg *s, const char *p)
{
	while (*p != 0) {
		const char *open = strchr(p, '{'), *close = open != NULL ? strchr(open, '}') : NULL;
		if (close == NULL)
			return;
		const char *decls = keep(s, open + 1, close - open - 1, false);
		while (p < open) { /* .a, #b, path.c */
			while (p < open && (space(*p) || *p == ',')) p++;
			const char *start = p;
			while (p < open && *p != ',' && !space(*p)) p++;
			struct rule *r = p > start ? take(s, sizeof(*r)) : NULL;
			if (r == NULL)
				break;
			memset(r, 0, sizeof(*r));
			r->decls = decls;
			for (const char *q = start; q < p;) {
				char kind = *q == '.' || *q == '#' ? *q++ : 0;
				const char *b = q;
				while (q < p && *q != '.' && *q != '#') q++;
				const char *text = keep(s, b, q - b, kind == 0);
				if (kind == '.') r->class = text;
				else if (kind == '#') r->id = text;
				else r->tag = text;
			}
			*s->last_rule = r;
			s->last_rule = &r->next;
			while (p < open && *p != ',') p++;
		}
		p = close + 1;
	}
}

struct myos_svg *myos_svg_parse(const char *t, size_t n)
{
	struct myos_svg *s = calloc(1, sizeof(*s));
	struct node *at = NULL;
	size_t i = 0;
	int depth = 0;

	if (s == NULL)
		return NULL;
	s->last_rule = &s->rules;
	while (i < n) {
		if (t[i] != '<') {
			size_t b = i;
			while (i < n && t[i] != '<') i++;
			if (at != NULL && strcmp(at->name, "style") == 0) at->text = keep(s, t + b, i - b, false), read_rules(s, at->text);
			continue;
		}
		if (n - i >= 4 && memcmp(t + i, "<!--", 4) == 0) {
			for (i += 4; i + 3 <= n && memcmp(t + i, "-->", 3) != 0; i++) ;
			i += 3;
			continue;
		}
		if (n - i >= 9 && memcmp(t + i, "<![CDATA[", 9) == 0) {
			size_t b = i += 9;
			while (i + 3 <= n && memcmp(t + i, "]]>", 3) != 0) i++;
			if (at != NULL && strcmp(at->name, "style") == 0 && i <= n) read_rules(s, keep(s, t + b, i - b, false));
			i += 3;
			continue;
		}
		if (i + 1 < n && (t[i + 1] == '!' || t[i + 1] == '?')) {
			int brackets = 0; /* <!DOCTYPE svg [ ... ]> */
			for (; i < n && !(t[i] == '>' && brackets <= 0); i++) brackets += t[i] == '[' ? 1 : t[i] == ']' ? -1 : 0;
			i++;
			continue;
		}
		if (i + 1 < n && t[i + 1] == '/') {
			while (i < n && t[i] != '>') i++;
			i++;
			if (at != NULL) at = at->parent, depth--;
			if (at == NULL && s->root != NULL)
				break;
			continue;
		}
		size_t b = ++i;
		while (i < n && !space(t[i]) && t[i] != '>' && t[i] != '/') i++;
		struct node *e = take(s, sizeof(*e));
		if (e == NULL || ++s->nodes > 200000 || depth > 200)
			break;
		memset(e, 0, sizeof(*e));
		size_t colon = b;
		for (size_t k = b; k < i; k++) if (t[k] == ':') colon = k + 1; /* svg:path */
		e->name = keep(s, t + colon, i - colon, true);
		e->parent = at;
		bool closed = false;
		while (i < n && t[i] != '>') {
			while (i < n && (space(t[i]) || t[i] == '/')) closed = t[i] == '/' ? true : closed, i++;
			if (i >= n || t[i] == '>')
				break;
			closed = false;
			size_t name = i;
			while (i < n && !space(t[i]) && t[i] != '=' && t[i] != '>' && t[i] != '/') i++;
			size_t name_end = i;
			while (i < n && space(t[i])) i++;
			size_t v = i, v_end = i;
			if (i < n && t[i] == '=') {
				i++;
				while (i < n && space(t[i])) i++;
				if (i < n && (t[i] == '"' || t[i] == '\'')) {
					char q = t[i++];
					v = i;
					while (i < n && t[i] != q) i++;
					v_end = i++;
				} else {
					v = i;
					while (i < n && !space(t[i]) && t[i] != '>') i++;
					v_end = i;
				}
				if (v_end > n) v_end = n;
			}
			if (name_end == name) { i++; continue; }
			struct attr *a = take(s, sizeof(*a));
			if (a == NULL)
				break;
			if (name_end - name == 10 && memcmp(t + name, "xlink:href", 10) == 0) name += 6;
			a->name = keep(s, t + name, name_end - name, true);
			a->value = keep(s, t + v, v_end - v, false);
			a->next = e->attrs;
			e->attrs = a;
		}
		i++;
		if (at != NULL) {
			if (at->last != NULL) at->last->next = e;
			else at->first = e;
			at->last = e;
		} else if (s->root == NULL) {
			s->root = e;
		}
		if (!closed) at = e, depth++;
		else if (at == NULL) break;
	}
	if (s->root == NULL || strcmp(s->root->name, "svg") != 0) {
		myos_svg_free(s);
		return NULL;
	}
	return s;
}

void myos_svg_free(struct myos_svg *s)
{
	if (s == NULL)
		return;
	while (s->memory != NULL) {
		struct piece *p = s->memory;
		s->memory = p->next;
		free(p);
	}
	free(s->edges);
	free(s->cover);
	free(s);
}

/* ---------- numbers ---------- */

static bool number(const char **text, float *out)
{
	const char *p = *text;
	double v = 0, scale = 1;
	bool neg = false, any = false;

	while (space(*p) || *p == ',') p++;
	if (*p == '-' || *p == '+') neg = *p++ == '-';
	while (isdigit((unsigned char)*p)) v = v * 10 + (*p++ - '0'), any = true;
	if (*p == '.')
		for (p++; isdigit((unsigned char)*p); p++) scale /= 10, v += (*p - '0') * scale, any = true;
	if (!any)
		return false;
	if ((*p == 'e' || *p == 'E') && (isdigit((unsigned char)p[1]) || ((p[1] == '-' || p[1] == '+') && isdigit((unsigned char)p[2])))) {
		bool down = p[1] == '-';
		int e = 0;
		for (p += isdigit((unsigned char)p[1]) ? 1 : 2; isdigit((unsigned char)*p); p++) if (e < 40) e = e * 10 + (*p - '0');
		while (e-- > 0) v = down ? v / 10 : v * 10;
	}
	if (v > 1e7) v = 1e7;
	*out = neg ? -v : v;
	*text = p;
	return true;
}

/* a length; whole = what 100% is */
static float length(const char *p, float whole, float otherwise)
{
	float v;
	if (p == NULL || !number(&p, &v))
		return otherwise;
	if (*p == '%') return v * whole / 100;
	if (strncmp(p, "em", 2) == 0 || strncmp(p, "rem", 3) == 0) return v * 16;
	if (strncmp(p, "pt", 2) == 0) return v * 4 / 3;
	if (strncmp(p, "mm", 2) == 0) return v * 96 / 25.4f;
	if (strncmp(p, "cm", 2) == 0) return v * 96 / 2.54f;
	if (strncmp(p, "in", 2) == 0) return v * 96;
	return v;
}

/* x' = a x + c y + e, y' = b x + d y + f */
struct matrix { float a, b, c, d, e, f; };
static const struct matrix same = { 1, 0, 0, 1, 0, 0 };

static struct matrix times(struct matrix m, struct matrix n) /* first n, then m */
{
	return (struct matrix){ m.a * n.a + m.c * n.b, m.b * n.a + m.d * n.b, m.a * n.c + m.c * n.d, m.b * n.c + m.d * n.d, m.a * n.e + m.c * n.f + m.e, m.b * n.e + m.d * n.f + m.f };
}

static bool invert(struct matrix m, struct matrix *out)
{
	float det = m.a * m.d - m.b * m.c;
	if (!(fabsf(det) > 1e-12f))
		return false;
	*out = (struct matrix){ m.d / det, -m.b / det, -m.c / det, m.a / det, (m.c * m.f - m.d * m.e) / det, (m.b * m.e - m.a * m.f) / det };
	return true;
}

static struct matrix read_transform(const char *p)
{
	struct matrix m = same;
	while (p != NULL && *p != 0) {
		while (space(*p) || *p == ',' || *p == ')') p++;
		const char *name = p;
		float v[6] = { 0 };
		int n = 0;
		while (*p != 0 && *p != '(') p++;
		if (*p == 0)
			break;
		p++;
		while (n < 6 && number(&p, &v[n])) {
			n++;
			while (isalpha((unsigned char)*p)) p++; /* deg, px */
		}
		while (*p != 0 && *p != ')') p++;
		if (strncmp(name, "matrix", 6) == 0 && n == 6) m = times(m, (struct matrix){ v[0], v[1], v[2], v[3], v[4], v[5] });
		else if (strncmp(name, "translate", 9) == 0) m = times(m, (struct matrix){ 1, 0, 0, 1, name[9] == 'Y' ? 0 : v[0], name[9] == 'Y' ? v[0] : v[1] });
		else if (strncmp(name, "scale", 5) == 0) m = times(m, (struct matrix){ v[0], 0, 0, n > 1 ? v[1] : v[0], 0, 0 });
		else if (strncmp(name, "rotate", 6) == 0) {
			float s = sin(v[0] * PI / 180), c = cos(v[0] * PI / 180);
			m = times(m, (struct matrix){ 1, 0, 0, 1, v[1], v[2] });
			m = times(m, (struct matrix){ c, s, -s, c, 0, 0 });
			m = times(m, (struct matrix){ 1, 0, 0, 1, -v[1], -v[2] });
		} else if (strncmp(name, "skewX", 5) == 0) m = times(m, (struct matrix){ 1, 0, tan(v[0] * PI / 180), 1, 0, 0 });
		else if (strncmp(name, "skewY", 5) == 0) m = times(m, (struct matrix){ 1, tan(v[0] * PI / 180), 0, 1, 0, 0 });
	}
	return m;
}

/* ---------- styles ---------- */

/* the value of name in "a: b; c: d" */
static bool in_decls(const char *p, const char *name, char *out, size_t room)
{
	bool found = false;
	size_t n = strlen(name);
	while (p != NULL && *p != 0) {
		while (space(*p) || *p == ';') p++;
		const char *b = p;
		while (*p != 0 && *p != ':' && *p != ';') p++;
		size_t len = p - b;
		while (len > 0 && space(b[len - 1])) len--;
		if (*p != ':')
			continue;
		const char *v = ++p;
		int depth = 0;
		while (*p != 0 && (*p != ';' || depth > 0)) depth += *p == '(' ? 1 : *p == ')' ? -1 : 0, p++;
		if (len == n && strncasecmp(b, name, n) == 0) {
			while (space(*v)) v++;
			size_t k = p - v;
			while (k > 0 && space(v[k - 1])) k--;
			for (size_t i = 0; i + 1 < k; i++) if (v[i] == '!') { k = i; break; }
			if (k >= room) k = room - 1;
			memcpy(out, v, k);
			out[k] = 0;
			found = true;
		}
	}
	return found;
}

static bool has_class(const struct node *n, const char *want)
{
	const char *p = attribute(n, "class");
	size_t k = strlen(want);
	while (p != NULL && *p != 0) {
		while (space(*p)) p++;
		const char *b = p;
		while (*p != 0 && !space(*p)) p++;
		if ((size_t)(p - b) == k && memcmp(b, want, k) == 0)
			return true;
	}
	return false;
}

static bool property(const struct myos_svg *s, const struct node *n, const char *name, char *out, size_t room)
{
	const char *v = attribute(n, "style");
	bool found = false;

	if (v != NULL && in_decls(v, name, out, room))
		return true;
	for (const struct rule *r = s->rules; r != NULL; r = r->next) {
		if ((r->tag != NULL && strcmp(r->tag, n->name) != 0 && strcmp(r->tag, "*") != 0) || (r->class != NULL && !has_class(n, r->class))) continue;
		if (r->id != NULL && ((v = attribute(n, "id")) == NULL || strcmp(v, r->id) != 0)) continue;
		if (in_decls(r->decls, name, out, room)) found = true;
	}
	if (found)
		return true;
	v = attribute(n, name);
	if (v == NULL)
		return false;
	strncpy(out, v, room - 1);
	out[room - 1] = 0;
	return true;
}

struct paint { enum { NOTHING, COLOR, GRADIENT } kind; unsigned argb; const struct node *gradient; };
struct state {
	struct matrix m;
	struct paint fill, stroke;
	unsigned current;	/* currentColor */
	float opacity, fill_opacity, stroke_opacity, width, miter, dash[8], dash_offset;
	int dashes;
	bool even_odd, hidden;
	char cap, join;	/* b r s, m r b */
	float view_w, view_h;
};

static const struct node *find_id(const struct node *n, const char *id, size_t len)
{
	/* without recursion: the tree may be deep */
	const struct node *root = n;
	while (n != NULL) {
		const char *v = attribute(n, "id");
		if (v != NULL && strlen(v) == len && memcmp(v, id, len) == 0)
			return n;
		if (n->first != NULL) { n = n->first; continue; }
		while (n != root && n->next == NULL) n = n->parent;
		if (n == root) break;
		n = n->next;
	}
	return NULL;
}

static void read_paint(const struct myos_svg *s, const char *v, struct paint *p, unsigned current)
{
	unsigned c;
	while (space(*v)) v++;
	if (strcasecmp(v, "none") == 0 || strcasecmp(v, "transparent") == 0) p->kind = NOTHING;
	else if (strcasecmp(v, "currentcolor") == 0 || strncasecmp(v, "context-", 8) == 0) p->kind = COLOR, p->argb = current;
	else if (strncasecmp(v, "url(", 4) == 0) {
		const char *b = strchr(v, '#'), *e = strchr(v, ')');
		size_t n = b != NULL && e != NULL && e > b ? strcspn(b + 1, ")\"' ") : 0;
		const struct node *g = n > 0 ? find_id(s->root, b + 1, n) : NULL;
		if (g != NULL && (strcmp(g->name, "lineargradient") == 0 || strcmp(g->name, "radialgradient") == 0)) p->kind = GRADIENT, p->gradient = g;
		else if (e != NULL && e[1] != 0) read_paint(s, e + 1, p, current); /* url(#x) red */
		else p->kind = NOTHING;
	} else if (strncmp(v, "var(", 4) == 0) {
		const char *comma = strchr(v, ',');
		p->kind = COLOR, p->argb = current;
		if (comma != NULL && myos_css_color(comma + 1, strcspn(comma + 1, ")"), &c)) p->argb = c;
	} else if (myos_css_color(v, strlen(v), &c)) p->kind = COLOR, p->argb = c;
}

static float fraction(const char *v)
{
	float f = 1;
	if (number(&v, &f) && *v == '%') f /= 100;
	return f < 0 ? 0 : f > 1 ? 1 : f;
}

static void read_state(const struct myos_svg *s, const struct node *n, struct state *t)
{
	char v[256];
	if (property(s, n, "color", v, sizeof(v)) && strcasecmp(v, "currentcolor") != 0 && strcasecmp(v, "inherit") != 0) myos_css_color(v, strlen(v), &t->current);
	if (property(s, n, "fill", v, sizeof(v)) && strcmp(v, "inherit") != 0) read_paint(s, v, &t->fill, t->current);
	if (property(s, n, "stroke", v, sizeof(v)) && strcmp(v, "inherit") != 0) read_paint(s, v, &t->stroke, t->current);
	if (property(s, n, "opacity", v, sizeof(v))) t->opacity *= fraction(v);
	if (property(s, n, "fill-opacity", v, sizeof(v))) t->fill_opacity = fraction(v);
	if (property(s, n, "stroke-opacity", v, sizeof(v))) t->stroke_opacity = fraction(v);
	if (property(s, n, "stroke-width", v, sizeof(v))) t->width = length(v, t->view_w, t->width);
	if (property(s, n, "stroke-miterlimit", v, sizeof(v))) t->miter = length(v, 1, t->miter);
	if (property(s, n, "stroke-linecap", v, sizeof(v))) t->cap = v[0];
	if (property(s, n, "stroke-linejoin", v, sizeof(v))) t->join = v[0];
	if (property(s, n, "fill-rule", v, sizeof(v))) t->even_odd = v[0] == 'e';
	if (property(s, n, "visibility", v, sizeof(v))) t->hidden = v[0] == 'h';
	if (property(s, n, "stroke-dashoffset", v, sizeof(v))) t->dash_offset = length(v, t->view_w, 0);
	if (property(s, n, "stroke-dasharray", v, sizeof(v))) {
		const char *p = v;
		float sum = 0;
		t->dashes = 0;
		while (t->dashes < 8 && number(&p, &t->dash[t->dashes])) { sum += t->dash[t->dashes] < 0 ? 0 : t->dash[t->dashes]; t->dashes++; while (*p == '%' || isalpha((unsigned char)*p)) p++; }
		if (t->dashes % 2 == 1 && t->dashes <= 4) { memcpy(t->dash + t->dashes, t->dash, sizeof(float) * t->dashes); t->dashes *= 2; }
		if (!(sum > 0.01f)) t->dashes = 0;
	}
	const char *m = attribute(n, "transform");
	if (m != NULL) t->m = times(t->m, read_transform(m));
	else if (property(s, n, "transform", v, sizeof(v))) t->m = times(t->m, read_transform(v));
}

/* ---------- filling ---------- */

static void edge(struct myos_svg *s, float x0, float y0, float x1, float y1)
{
	if (!(fabsf(x0) < 1e6f && fabsf(x1) < 1e6f && fabsf(y0) < 1e6f && fabsf(y1) < 1e6f) || y0 == y1)
		return;
	if (s->edge_count == s->edge_room) {
		int room = s->edge_room * 2 + 256;
		struct edge *more = room > MAX_EDGES ? NULL : realloc(s->edges, sizeof(*more) * room);
		if (more == NULL)
			return;
		s->edges = more, s->edge_room = room;
	}
	s->edges[s->edge_count++] = y0 < y1 ? (struct edge){ x0, y0, x1, y1, 1 } : (struct edge){ x1, y1, x0, y0, -1 };
}

static int by_top(const void *a, const void *b)
{
	float x = ((const struct edge *)a)->y0, y = ((const struct edge *)b)->y0;
	return (x > y) - (x < y);
}

struct ramp { bool radial; struct matrix back; float x1, y1, x2, y2, r; int n; float at[24]; unsigned argb[24]; char spread; };

static unsigned mix(unsigned a, unsigned b, float k)
{
	unsigned r = 0;
	for (int i = 0; i < 32; i += 8) {
		float x = (a >> i & 255) + ((float)(b >> i & 255) - (float)(a >> i & 255)) * k;
		r |= (unsigned)(x + 0.5f) << i;
	}
	return r;
}

static unsigned ramp_at(const struct ramp *g, float px, float py)
{
	float x = g->back.a * px + g->back.c * py + g->back.e, y = g->back.b * px + g->back.d * py + g->back.f, t;
	int i = 0;
	if (g->radial) {
		float dx = x - g->x1, dy = y - g->y1;
		t = g->r > 0 ? sqrtf(dx * dx + dy * dy) / g->r : 1;
	} else {
		float dx = g->x2 - g->x1, dy = g->y2 - g->y1, len = dx * dx + dy * dy;
		t = len > 0 ? ((x - g->x1) * dx + (y - g->y1) * dy) / len : 1;
	}
	if (g->spread == 'r' && t > -1e5f && t < 1e5f) {
		t = t - floorf(t / 2) * 2; /* "reflect" and "repeat" both start with r: near enough */
		if (t > 1) t = 2 - t;
	}
	if (!(t > g->at[0])) return g->argb[0];
	while (i + 1 < g->n && t > g->at[i + 1]) i++;
	if (i + 1 >= g->n) return g->argb[g->n - 1];
	float span = g->at[i + 1] - g->at[i];
	return mix(g->argb[i], g->argb[i + 1], span > 0 ? (t - g->at[i]) / span : 1);
}

static bool read_ramp(const struct myos_svg *s, const struct node *g, struct ramp *r, const struct state *t, const float box[4])
{
	const struct node *chain[6], *stops = NULL;
	int links = 0;
	const char *v;
	char text[128];

	memset(r, 0, sizeof(*r));
	r->radial = g->name[0] == 'r';
	for (const struct node *k = g; k != NULL && links < 6;) { /* one gradient may build on another */
		chain[links++] = k;
		for (const struct node *c = k->first; c != NULL && stops == NULL; c = c->next) if (strcmp(c->name, "stop") == 0) stops = k;
		v = attribute(k, "href");
		k = v != NULL && v[0] == '#' ? find_id(s->root, v + 1, strlen(v + 1)) : NULL;
	}
#define FROM_CHAIN(name) (v = NULL, ({ for (int q = 0; q < links && v == NULL; q++) v = attribute(chain[q], name); v; }))
	bool whole = FROM_CHAIN("gradientunits") != NULL && strcmp(v, "userSpaceOnUse") == 0;
	float w = whole ? t->view_w : 1, h = whole ? t->view_h : 1;
	if (r->radial) {
		r->x1 = length(FROM_CHAIN("cx"), w, w / 2), r->y1 = length(FROM_CHAIN("cy"), h, h / 2);
		r->r = length(FROM_CHAIN("r"), whole ? sqrtf((w * w + h * h) / 2) : 1, whole ? w / 2 : 0.5f);
	} else {
		r->x1 = length(FROM_CHAIN("x1"), w, 0), r->y1 = length(FROM_CHAIN("y1"), h, 0);
		r->x2 = length(FROM_CHAIN("x2"), w, w), r->y2 = length(FROM_CHAIN("y2"), h, 0);
	}
	struct matrix m = t->m;
	if (!whole) m = times(m, (struct matrix){ box[2] - box[0], 0, 0, box[3] - box[1], box[0], box[1] });
	if (FROM_CHAIN("gradienttransform") != NULL) m = times(m, read_transform(v));
	if (FROM_CHAIN("spreadmethod") != NULL) r->spread = v[0];
	if (stops == NULL || !invert(m, &r->back))
		return false;
	for (const struct node *c = stops->first; c != NULL && r->n < 24; c = c->next) {
		if (strcmp(c->name, "stop") != 0) continue;
		struct paint p = { COLOR, 0xff000000, NULL };
		if (property(s, c, "stop-color", text, sizeof(text))) read_paint(s, text, &p, t->current);
		if (p.kind == NOTHING) p.argb = 0;
		if (property(s, c, "stop-opacity", text, sizeof(text))) p.argb = (p.argb & 0xffffff) | (unsigned)((p.argb >> 24) * fraction(text)) << 24;
		float at = attribute(c, "offset") != NULL ? fraction(attribute(c, "offset")) : 0;
		if (r->n > 0 && at < r->at[r->n - 1]) at = r->at[r->n - 1];
		r->at[r->n] = at, r->argb[r->n++] = p.argb;
	}
	return r->n > 0;
}

/* fills what the edges enclose and forgets them */
static void fill(struct myos_svg *s, const struct state *t, const struct paint *paint, float opacity, bool even_odd, const float box[4])
{
	struct ramp ramp;
	struct crossing { float x; int dir; } *hits;
	int *active, active_count = 0, next = 0, n = s->edge_count;
	float top = 1e9f, bottom = -1e9f;

	s->edge_count = 0;
	if (n == 0 || paint->kind == NOTHING || opacity <= 0 || ++s->shapes > MAX_SHAPES)
		return;
	if (paint->kind == GRADIENT && !read_ramp(s, paint->gradient, &ramp, t, box))
		return;
	qsort(s->edges, n, sizeof(*s->edges), by_top);
	for (int i = 0; i < n; i++) {
		if (s->edges[i].y0 < top) top = s->edges[i].y0;
		if (s->edges[i].y1 > bottom) bottom = s->edges[i].y1;
	}
	int y0 = top < 0 ? 0 : (int)top, y1 = bottom > s->height ? s->height : (int)ceilf(bottom);
	hits = malloc(sizeof(*hits) * n);
	active = malloc(sizeof(*active) * n);
	if (hits == NULL || active == NULL)
		goto out;
	int parts = bottom - top < 80 ? 8 : 4; /* rows inside one row of pixels: small shapes need more */
	for (int y = y0; y < y1; y++) {
		int left = s->width, right = 0;
		for (int k = 0; k < parts; k++) {
			float at = y + (k + 0.5f) / parts;
			int count = 0, wind = 0;
			while (next < n && s->edges[next].y0 <= at) active[active_count++] = next++;
			for (int i = 0; i < active_count;) {
				const struct edge *e = &s->edges[active[i]];
				if (e->y1 <= at) { active[i] = active[--active_count]; continue; }
				struct crossing c = { e->x0 + (at - e->y0) * (e->x1 - e->x0) / (e->y1 - e->y0), e->dir };
				int q = count++;
				while (q > 0 && hits[q - 1].x > c.x) hits[q] = hits[q - 1], q--;
				hits[q] = c;
				i++;
			}
			for (int i = 0; i + 1 < count; i++) {
				wind += hits[i].dir;
				if (even_odd ? (i & 1) != 0 : wind == 0) continue;
				float a = hits[i].x, b = hits[i + 1].x;
				if (a < 0) a = 0;
				if (b > s->width) b = s->width;
				if (b <= a) continue;
				int ia = (int)a, ib = (int)b;
				if (ia < left) left = ia;
				if (ib + 1 > right) right = ib + 1;
				if (ia == ib) { s->cover[ia] += b - a; continue; }
				s->cover[ia] += ia + 1 - a;
				for (int x = ia + 1; x < ib; x++) s->cover[x] += 1;
				if (ib < s->width) s->cover[ib] += b - ib;
			}
		}
		if (right > s->width) right = s->width;
		uint8_t *d = s->pixels + (size_t)y * s->stride + (size_t)left * 4;
		for (int x = left; x < right; x++, d += 4) {
			float c = s->cover[x] / parts * opacity;
			s->cover[x] = 0;
			if (c <= 0) continue;
			unsigned argb = paint->kind == GRADIENT ? ramp_at(&ramp, x + 0.5f, y + 0.5f) : paint->argb;
			float a = (c > 1 ? 1 : c) * (argb >> 24) / 255, under = d[3] / 255.0f * (1 - a), sum = a + under;
			if (sum <= 0) continue;
			d[0] = ((argb >> 16 & 255) * a + d[0] * under) / sum + 0.5f;
			d[1] = ((argb >> 8 & 255) * a + d[1] * under) / sum + 0.5f;
			d[2] = ((argb & 255) * a + d[2] * under) / sum + 0.5f;
			d[3] = sum * 255 + 0.5f;
		}
		s->cover[s->width] = 0;
	}
out:
	free(hits), free(active);
}

/* ---------- outlines ---------- */

struct point { float x, y; };
struct outline { struct point *p; int n, room; int *start; bool *closed; int subs, sub_room; bool bad; };

static void add(struct outline *o, float x, float y)
{
	if (o->n == o->room) {
		int room = o->room * 2 + 64;
		struct point *more = room > MAX_EDGES ? NULL : realloc(o->p, sizeof(*more) * room);
		if (more == NULL) { o->bad = true; return; }
		o->p = more, o->room = room;
	}
	o->p[o->n++] = (struct point){ x, y };
}

static void begin(struct outline *o)
{
	if (o->subs == o->sub_room) {
		int room = o->sub_room * 2 + 8;
		int *a = realloc(o->start, sizeof(int) * (room + 1));
		if (a != NULL) o->start = a;
		bool *b = realloc(o->closed, sizeof(bool) * room);
		if (b != NULL) o->closed = b;
		if (a == NULL || b == NULL) { o->bad = true; return; }
		o->sub_room = room;
	}
	o->start[o->subs] = o->n;
	o->closed[o->subs++] = false;
}

/* scale = pixels per unit: how finely a curve is cut */
static void cubic(struct outline *o, struct point a, struct point b, struct point c, struct point d, float scale)
{
	float size = (fabsf(b.x - a.x) + fabsf(b.y - a.y) + fabsf(c.x - b.x) + fabsf(c.y - b.y) + fabsf(d.x - c.x) + fabsf(d.y - c.y)) * scale;
	int n = (int)(sqrtf(size > 0 && size < 1e7f ? size : 0) * 1.2f) + 2;
	if (n > 200) n = 200;
	for (int i = 1; i <= n; i++) {
		float t = (float)i / n, u = 1 - t, p = u * u * u, q = 3 * u * u * t, r = 3 * u * t * t, s = t * t * t;
		add(o, p * a.x + q * b.x + r * c.x + s * d.x, p * a.y + q * b.y + r * c.y + s * d.y);
	}
}

static void arc(struct outline *o, struct point from, float rx, float ry, float turn, bool large, bool sweep, struct point to, float scale)
{
	rx = fabsf(rx), ry = fabsf(ry);
	if (rx < 1e-6f || ry < 1e-6f || (from.x == to.x && from.y == to.y)) { add(o, to.x, to.y); return; }
	float phi = turn * PI / 180, c = cos(phi), s = sin(phi), dx = (from.x - to.x) / 2, dy = (from.y - to.y) / 2;
	float x = c * dx + s * dy, y = -s * dx + c * dy, big = x * x / (rx * rx) + y * y / (ry * ry);
	if (big > 1) rx *= sqrtf(big), ry *= sqrtf(big);
	float top = rx * rx * ry * ry - rx * rx * y * y - ry * ry * x * x, low = rx * rx * y * y + ry * ry * x * x;
	float k = low > 0 && top > 0 ? sqrtf(top / low) : 0;
	if (large == sweep) k = -k;
	float cx = k * rx * y / ry, cy = -k * ry * x / rx, mx = c * cx - s * cy + (from.x + to.x) / 2, my = s * cx + c * cy + (from.y + to.y) / 2;
	float a0 = atan2((y - cy) / ry, (x - cx) / rx), a1 = atan2((-y - cy) / ry, (-x - cx) / rx), da = a1 - a0;
	if (sweep && da < 0) da += 2 * PI;
	if (!sweep && da > 0) da -= 2 * PI;
	int n = (int)(fabsf(da) * sqrtf((rx > ry ? rx : ry) * scale) * 0.8f) + 3;
	if (n > 300) n = 300;
	for (int i = 1; i < n; i++) {
		float t = a0 + da * i / n, ex = rx * cos(t), ey = ry * sin(t);
		add(o, c * ex - s * ey + mx, s * ex + c * ey + my);
	}
	add(o, to.x, to.y);
}

static bool flag(const char **text, bool *out)
{
	const char *p = *text;
	while (space(*p) || *p == ',') p++;
	if (*p != '0' && *p != '1')
		return false;
	*out = *p == '1';
	*text = p + 1;
	return true;
}

static void read_path(struct outline *o, const char *p, float scale)
{
	struct point at = { 0, 0 }, start = { 0, 0 }, control = { 0, 0 };
	char command = 0, last = 0;
	bool open = false;

	while (*p != 0 && !o->bad) {
		float v[7];
		while (space(*p) || *p == ',') p++;
		if (isalpha((unsigned char)*p)) command = *p++;
		else if (*p == 0 || command == 0 || command == 'z' || command == 'Z') break;
		char kind = toupper((unsigned char)command);
		bool rel = command != kind;
		float ox = rel ? at.x : 0, oy = rel ? at.y : 0;
		int need = kind == 'H' || kind == 'V' ? 1 : kind == 'C' ? 6 : kind == 'S' || kind == 'Q' ? 4 : kind == 'A' ? 3 : kind == 'Z' ? 0 : 2, got = 0;
		if (strchr("MLHVCSQTAZ", kind) == NULL)
			break;
		while (got < need && number(&p, &v[got])) got++;
		if (got < need)
			break;
		if (kind == 'Z') {
			if (o->subs > 0 && open) o->closed[o->subs - 1] = true;
			at = start;
			open = false;
			last = kind;
			continue;
		}
		if (kind == 'M') {
			at = start = (struct point){ v[0] + ox, v[1] + oy };
			begin(o);
			if (o->bad) break;
			add(o, at.x, at.y);
			open = true;
			command = rel ? 'l' : 'L';
			last = kind;
			continue;
		}
		if (!open) {
			begin(o);
			if (o->bad) break;
			add(o, at.x, at.y);
			open = true;
		}
		struct point a = at, b, c;
		switch (kind) {
		case 'L': at = (struct point){ v[0] + ox, v[1] + oy }; add(o, at.x, at.y); break;
		case 'H': at.x = v[0] + ox; add(o, at.x, at.y); break;
		case 'V': at.y = v[0] + oy; add(o, at.x, at.y); break;
		case 'C':
			b = (struct point){ v[0] + ox, v[1] + oy }, control = (struct point){ v[2] + ox, v[3] + oy }, at = (struct point){ v[4] + ox, v[5] + oy };
			cubic(o, a, b, control, at, scale);
			break;
		case 'S':
			b = last == 'C' || last == 'S' ? (struct point){ 2 * a.x - control.x, 2 * a.y - control.y } : a;
			control = (struct point){ v[0] + ox, v[1] + oy }, at = (struct point){ v[2] + ox, v[3] + oy };
			cubic(o, a, b, control, at, scale);
			break;
		case 'Q': case 'T':
			if (kind == 'Q') control = (struct point){ v[0] + ox, v[1] + oy }, at = (struct point){ v[2] + ox, v[3] + oy };
			else {
				control = last == 'Q' || last == 'T' ? (struct point){ 2 * a.x - control.x, 2 * a.y - control.y } : a;
				at = (struct point){ v[0] + ox, v[1] + oy };
			}
			b = (struct point){ a.x + (control.x - a.x) * 2 / 3, a.y + (control.y - a.y) * 2 / 3 }, c = (struct point){ at.x + (control.x - at.x) * 2 / 3, at.y + (control.y - at.y) * 2 / 3 };
			cubic(o, a, b, c, at, scale);
			break;
		case 'A': {
			bool large, sweep;
			float to[2];
			if (!flag(&p, &large) || !flag(&p, &sweep) || !number(&p, &to[0]) || !number(&p, &to[1])) return;
			at = (struct point){ to[0] + ox, to[1] + oy };
			arc(o, a, v[0], v[1], v[2], large, sweep, at, scale);
			break; }
		}
		last = kind;
	}
}

static void ellipse(struct outline *o, float cx, float cy, float rx, float ry, float scale)
{
	int n = (int)(sqrtf((rx > ry ? rx : ry) * scale) * 5) + 8;
	if (n > 400) n = 400;
	begin(o);
	if (o->bad) return;
	for (int i = 0; i < n; i++) add(o, cx + rx * cos(2 * PI * i / n), cy + ry * sin(2 * PI * i / n));
	o->closed[o->subs - 1] = true;
}

static struct point through(const struct matrix *m, struct point p) { return (struct point){ m->a * p.x + m->c * p.y + m->e, m->b * p.x + m->d * p.y + m->f }; }

/* one convex piece of a stroke, always the same way round so that pieces add up */
static void area(struct myos_svg *s, const struct matrix *m, const struct point *p, int n)
{
	struct point q[34];
	float twice = 0;
	if (n > 34) n = 34;
	for (int i = 0; i < n; i++) q[i] = through(m, p[i]);
	for (int i = 0; i < n; i++) twice += q[i].x * q[(i + 1) % n].y - q[(i + 1) % n].x * q[i].y;
	for (int i = 0; i < n; i++) {
		struct point a = q[i], b = q[(i + 1) % n];
		if (twice >= 0) edge(s, a.x, a.y, b.x, b.y);
		else edge(s, b.x, b.y, a.x, a.y);
	}
}

static void dot(struct myos_svg *s, const struct state *t, struct point c, float r)
{
	struct point p[16];
	for (int i = 0; i < 16; i++) p[i] = (struct point){ c.x + r * (float)cos(PI * i / 8), c.y + r * (float)sin(PI * i / 8) };
	area(s, &t->m, p, 16);
}

static void joint(struct myos_svg *s, const struct state *t, struct point a, struct point b, struct point c, float r)
{
	float ux = b.x - a.x, uy = b.y - a.y, vx = c.x - b.x, vy = c.y - b.y, lu = sqrtf(ux * ux + uy * uy), lv = sqrtf(vx * vx + vy * vy);
	if (lu < 1e-6f || lv < 1e-6f)
		return;
	if (t->join == 'r') { dot(s, t, b, r); return; }
	ux /= lu, uy /= lu, vx /= lv, vy /= lv;
	float cross = ux * vy - uy * vx, side = cross > 0 ? -1 : 1, cosine = ux * vx + uy * vy;
	struct point p[4] = { b, { b.x - uy * r * side, b.y + ux * r * side }, { 0, 0 }, { b.x - vy * r * side, b.y + vx * r * side } };
	float half = sqrtf((1 + cosine) / 2); /* cos of half the turn: length of the miter = 1 / half */
	if (t->join == 'm' && half > 1e-3f && 1 / half <= t->miter) {
		float nx = -(uy + vy) * side, ny = (ux + vx) * side, l = sqrtf(nx * nx + ny * ny);
		if (l > 1e-6f) {
			p[2] = (struct point){ b.x + nx / l * r / half, b.y + ny / l * r / half };
			area(s, &t->m, p, 4);
			return;
		}
	}
	p[2] = p[3];
	area(s, &t->m, p, 3);
}

static void stroke_run(struct myos_svg *s, const struct state *t, const struct point *p, int n, bool closed)
{
	float r = t->width / 2;
	if (n == 1 || (n == 2 && p[0].x == p[1].x && p[0].y == p[1].y)) {
		if (t->cap == 'r') dot(s, t, p[0], r);
		return;
	}
	int count = closed ? n : n - 1;
	for (int i = 0; i < count; i++) {
		struct point a = p[i], b = p[(i + 1) % n];
		float dx = b.x - a.x, dy = b.y - a.y, l = sqrtf(dx * dx + dy * dy);
		if (l < 1e-6f) continue;
		dx *= r / l, dy *= r / l;
		if (!closed && t->cap == 's') {
			if (i == 0) a.x -= dx, a.y -= dy;
			if (i == count - 1) b.x += dx, b.y += dy;
		}
		struct point q[4] = { { a.x - dy, a.y + dx }, { b.x - dy, b.y + dx }, { b.x + dy, b.y - dx }, { a.x + dy, a.y - dx } };
		area(s, &t->m, q, 4);
		if (closed || i + 1 < count) joint(s, t, p[i], p[(i + 1) % n], p[(i + 2) % n], r);
	}
	if (!closed && t->cap == 'r') dot(s, t, p[0], r), dot(s, t, p[n - 1], r);
}

static void stroke_sub(struct myos_svg *s, const struct state *t, struct point *p, int n, bool closed)
{
	/* points that are the same confuse the joints */
	int k = 1;
	for (int i = 1; i < n; i++) if (fabsf(p[i].x - p[k - 1].x) + fabsf(p[i].y - p[k - 1].y) > 1e-5f) p[k++] = p[i];
	n = k;
	if (closed && n > 1 && fabsf(p[0].x - p[n - 1].x) + fabsf(p[0].y - p[n - 1].y) < 1e-5f) n--;
	if (n < 3) closed = false;
	if (t->dashes == 0) {
		stroke_run(s, t, p, n, closed);
		return;
	}
	float left, total = 0, skip = t->dash_offset;
	int d = 0, pieces = 0;
	for (int i = 0; i < t->dashes; i++) total += t->dash[i];
	skip -= floorf(skip / total) * total;
	while (skip >= t->dash[d] && pieces++ < 64) skip -= t->dash[d], d = (d + 1) % t->dashes;
	left = t->dash[d] - skip;
	struct outline run = { 0 };
	add(&run, p[0].x, p[0].y);
	pieces = 0;
	for (int i = 0; i < (closed ? n : n - 1) && !run.bad; i++) {
		struct point a = p[i], b = p[(i + 1) % n];
		float l = sqrtf((b.x - a.x) * (b.x - a.x) + (b.y - a.y) * (b.y - a.y)), done = 0;
		while (l - done > left && pieces++ < 20000) {
			done += left;
			float x = a.x + (b.x - a.x) * done / l, y = a.y + (b.y - a.y) * done / l;
			if (d % 2 == 0) { add(&run, x, y); if (run.n > 0) stroke_run(s, t, run.p, run.n, false); }
			d = (d + 1) % t->dashes;
			left = t->dash[d];
			run.n = 0;
			add(&run, x, y);
		}
		left -= l - done;
		add(&run, b.x, b.y);
	}
	if (d % 2 == 0 && run.n > 1) stroke_run(s, t, run.p, run.n, false);
	free(run.p);
}

/* ---------- elements ---------- */

static void draw_shape(struct myos_svg *s, const struct node *n, struct state *t)
{
	struct outline o = { 0 };
	const char *v;
	float scale = sqrtf(fabsf(t->m.a * t->m.d - t->m.b * t->m.c)), w = t->view_w, h = t->view_h;
	float box[4] = { 1e9f, 1e9f, -1e9f, -1e9f };

	if (t->hidden || !(scale > 1e-6f))
		return;
	if (strcmp(n->name, "path") == 0) {
		char d[8192]; /* d: path("...") in CSS is rare, attributes are any length */
		v = attribute(n, "d");
		if (v == NULL && property(s, n, "d", d, sizeof(d)) && strncmp(d, "path(", 5) == 0) v = d + 6;
		if (v != NULL) read_path(&o, v, scale);
	} else if (strcmp(n->name, "rect") == 0) {
		float x = length(attribute(n, "x"), w, 0), y = length(attribute(n, "y"), h, 0), rw = length(attribute(n, "width"), w, 0), rh = length(attribute(n, "height"), h, 0);
		float rx = length(attribute(n, "rx"), w, -1), ry = length(attribute(n, "ry"), h, -1);
		if (rx < 0) rx = ry < 0 ? 0 : ry;
		if (ry < 0) ry = rx;
		if (rx > rw / 2) rx = rw / 2;
		if (ry > rh / 2) ry = rh / 2;
		if (rw > 0 && rh > 0) {
			begin(&o);
			if (rx > 0 && ry > 0) {
				struct point c[8] = { { x + rx, y }, { x + rw - rx, y }, { x + rw, y + ry }, { x + rw, y + rh - ry }, { x + rw - rx, y + rh }, { x + rx, y + rh }, { x, y + rh - ry }, { x, y + ry } };
				for (int i = 0; i < 8 && !o.bad; i += 2) {
					add(&o, c[i].x, c[i].y), add(&o, c[i + 1].x, c[i + 1].y);
					arc(&o, c[i + 1], rx, ry, 0, false, true, c[(i + 2) % 8], scale);
				}
			} else {
				add(&o, x, y), add(&o, x + rw, y), add(&o, x + rw, y + rh), add(&o, x, y + rh);
			}
			if (o.subs > 0) o.closed[0] = true;
		}
	} else if (strcmp(n->name, "circle") == 0 || strcmp(n->name, "ellipse") == 0) {
		float r = length(attribute(n, "r"), w, 0), rx = n->name[0] == 'c' ? r : length(attribute(n, "rx"), w, 0), ry = n->name[0] == 'c' ? r : length(attribute(n, "ry"), h, 0);
		if (rx > 0 && ry > 0) ellipse(&o, length(attribute(n, "cx"), w, 0), length(attribute(n, "cy"), h, 0), rx, ry, scale);
	} else if (strcmp(n->name, "line") == 0) {
		begin(&o);
		add(&o, length(attribute(n, "x1"), w, 0), length(attribute(n, "y1"), h, 0));
		add(&o, length(attribute(n, "x2"), w, 0), length(attribute(n, "y2"), h, 0));
	} else if ((v = attribute(n, "points")) != NULL) {
		float x, y;
		begin(&o);
		while (!o.bad && number(&v, &x) && number(&v, &y)) add(&o, x, y);
		if (o.subs > 0) o.closed[0] = strcmp(n->name, "polygon") == 0;
	}
	if (o.bad || o.n == 0 || o.subs == 0)
		goto out;
	o.start[o.subs] = o.n;
	for (int i = 0; i < o.n; i++) {
		if (o.p[i].x < box[0]) box[0] = o.p[i].x;
		if (o.p[i].y < box[1]) box[1] = o.p[i].y;
		if (o.p[i].x > box[2]) box[2] = o.p[i].x;
		if (o.p[i].y > box[3]) box[3] = o.p[i].y;
	}
	if (t->fill.kind != NOTHING) {
		for (int k = 0; k < o.subs; k++)
			for (int i = o.start[k], e = o.start[k + 1]; i < e && e - o.start[k] > 2; i++) {
				struct point a = through(&t->m, o.p[i]), b = through(&t->m, o.p[i + 1 < e ? i + 1 : o.start[k]]);
				edge(s, a.x, a.y, b.x, b.y);
			}
		fill(s, t, &t->fill, t->opacity * t->fill_opacity, t->even_odd, box);
	}
	if (t->stroke.kind != NOTHING && t->width > 0) {
		struct state thin = *t;
		float opacity = t->opacity * t->stroke_opacity;
		if (t->width * scale < 0.6f) opacity *= t->width * scale / 0.6f, thin.width = 0.6f / scale; /* hair lines fade instead of breaking up */
		for (int k = 0; k < o.subs; k++) if (o.start[k + 1] > o.start[k]) stroke_sub(s, &thin, o.p + o.start[k], o.start[k + 1] - o.start[k], o.closed[k]);
		fill(s, t, &t->stroke, opacity, false, box);
	}
out:
	free(o.p), free(o.start), free(o.closed);
}

/* viewBox + preserveAspectRatio: how the inside of an <svg> or <symbol> is placed in x, y, w, h */
static struct matrix view(const struct node *n, struct state *t, float x, float y, float w, float h)
{
	const char *v = attribute(n, "viewbox"), *keep_ratio = attribute(n, "preserveaspectratio");
	float b[4];
	struct matrix m = { 1, 0, 0, 1, x, y };

	t->view_w = w, t->view_h = h;
	if (v == NULL || !number(&v, &b[0]) || !number(&v, &b[1]) || !number(&v, &b[2]) || !number(&v, &b[3]) || b[2] <= 0 || b[3] <= 0)
		return m;
	float sx = w / b[2], sy = h / b[3], dx = 0, dy = 0;
	if (keep_ratio == NULL || strncmp(keep_ratio, "none", 4) != 0) {
		bool slice = keep_ratio != NULL && strstr(keep_ratio, "slice") != NULL;
		sx = sy = (sx < sy) != slice ? sx : sy;
		dx = (w - b[2] * sx) * (keep_ratio != NULL && strstr(keep_ratio, "xMin") ? 0 : keep_ratio != NULL && strstr(keep_ratio, "xMax") ? 1 : 0.5f);
		dy = (h - b[3] * sy) * (keep_ratio != NULL && strstr(keep_ratio, "YMin") ? 0 : keep_ratio != NULL && strstr(keep_ratio, "YMax") ? 1 : 0.5f);
	}
	t->view_w = b[2], t->view_h = b[3];
	return (struct matrix){ sx, 0, 0, sy, x + dx - b[0] * sx, y + dy - b[1] * sy };
}

static void draw_node(struct myos_svg *s, const struct node *n, struct state t, int depth, const struct node *from)
{
	static const char *skip[] = { "defs", "symbol", "lineargradient", "radialgradient", "clippath", "mask", "pattern", "marker", "filter", "style", "title", "desc", "metadata", "text", "image", "foreignobject", "script" };
	char v[64];

	if (depth > 60 || s->shapes > MAX_SHAPES)
		return;
	for (size_t i = 0; i < sizeof(skip) / sizeof(skip[0]); i++)
		if (strcmp(n->name, skip[i]) == 0 && !(from != NULL && i == 1))
			return;
	if (property(s, n, "display", v, sizeof(v)) && strcmp(v, "none") == 0)
		return;
	read_state(s, n, &t);
	if (t.opacity <= 0)
		return;
	if (strcmp(n->name, "use") == 0) {
		const char *href = attribute(n, "href");
		const struct node *target = href != NULL && href[0] == '#' ? find_id(s->root, href + 1, strlen(href + 1)) : NULL;
		for (const struct node *k = n; k != NULL; k = k->parent) if (k == target) return; /* it contains itself */
		if (target == NULL || ++s->uses > 4000)
			return;
		t.m = times(t.m, (struct matrix){ 1, 0, 0, 1, length(attribute(n, "x"), t.view_w, 0), length(attribute(n, "y"), t.view_h, 0) });
		draw_node(s, target, t, depth + 1, n);
		return;
	}
	if ((strcmp(n->name, "svg") == 0 && depth > 0) || strcmp(n->name, "symbol") == 0) {
		const char *w = from != NULL ? attribute(from, "width") : NULL, *h = from != NULL ? attribute(from, "height") : NULL;
		if (w == NULL) w = attribute(n, "width");
		if (h == NULL) h = attribute(n, "height");
		float x = length(attribute(n, "x"), t.view_w, 0), y = length(attribute(n, "y"), t.view_h, 0), pw = length(w, t.view_w, t.view_w), ph = length(h, t.view_h, t.view_h);
		struct matrix m = view(n, &t, x, y, pw, ph);
		t.m = times(t.m, m);
	}
	if (n->first != NULL) {
		if (strcmp(n->name, "g") != 0 && strcmp(n->name, "svg") != 0 && strcmp(n->name, "symbol") != 0 && strcmp(n->name, "a") != 0 && strcmp(n->name, "switch") != 0)
			draw_shape(s, n, &t); /* <path><title>..</title></path> */
		else
			for (const struct node *c = n->first; c != NULL; c = c->next) draw_node(s, c, t, depth + 1, NULL);
		return;
	}
	draw_shape(s, n, &t);
}

void myos_svg_size(const struct myos_svg *s, float *width, float *height)
{
	const char *w = attribute(s->root, "width"), *h = attribute(s->root, "height"), *v = attribute(s->root, "viewbox");
	float b[4] = { 0, 0, 0, 0 };

	if (v != NULL && !(number(&v, &b[0]) && number(&v, &b[1]) && number(&v, &b[2]) && number(&v, &b[3]))) b[2] = b[3] = 0;
	*width = w != NULL && strchr(w, '%') == NULL ? length(w, 0, 0) : 0;
	*height = h != NULL && strchr(h, '%') == NULL ? length(h, 0, 0) : 0;
	if (b[2] > 0 && b[3] > 0) {
		if (*width <= 0 && *height <= 0) *width = b[2], *height = b[3];
		else if (*width <= 0) *width = *height * b[2] / b[3];
		else if (*height <= 0) *height = *width * b[3] / b[2];
	}
	if (*width <= 0) *width = 300;
	if (*height <= 0) *height = 150;
	if (*width > 8000) *width = 8000;
	if (*height > 8000) *height = 8000;
}

bool myos_svg_draw(struct myos_svg *s, uint8_t *pixels, int width, int height, size_t stride)
{
	struct state t = { .m = same, .fill = { COLOR, 0xff000000, NULL }, .stroke = { NOTHING, 0, NULL }, .current = 0xff000000, .opacity = 1,
		.fill_opacity = 1, .stroke_opacity = 1, .width = 1, .miter = 4, .cap = 'b', .join = 'm' };

	if (width <= 0 || height <= 0)
		return false;
	free(s->cover);
	s->cover = calloc(width + 2, sizeof(float));
	if (s->cover == NULL)
		return false;
	s->pixels = pixels, s->width = width, s->height = height, s->stride = stride;
	s->shapes = s->uses = s->edge_count = 0;
	for (int y = 0; y < height; y++) memset(pixels + (size_t)y * stride, 0, (size_t)width * 4);
	if (attribute(s->root, "viewbox") != NULL) {
		t.m = view(s->root, &t, 0, 0, width, height);
	} else {
		float w, h;
		myos_svg_size(s, &w, &h);
		t.m = (struct matrix){ width / w, 0, 0, height / h, 0, 0 };
		t.view_w = w, t.view_h = h;
	}
	draw_node(s, s->root, t, 0, NULL);
	return true;
}
