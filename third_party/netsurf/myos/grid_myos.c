/*
 * My Rust OS: display: grid for NetSurf.
 * Part of our NetSurf port, GPL version 2 like NetSurf itself.
 *
 * A grid container is a BOX_FLEX (so the rest of NetSurf treats it as one), layout_flex() sends it here.
 *
 *   1. read grid-template-columns/-rows/-areas (strings, see css_myos.c)
 *   2. put every item in cells: the ones with a place first, the others in the next free cell
 *   3. width of the columns: fixed ones, then as wide as their content, then "fr" shares what is left
 *   4. lay out the items in their columns, the rows get as high as their highest item
 *   5. align
 *
 * Not here: subgrid, named lines, dense packing, baseline alignment, grid-auto-rows/-columns.
 */
#include <ctype.h>
#include <stdlib.h>
#include <string.h>

#include "utils/log.h"
#include "utils/utils.h"
#include "html/box.h"
#include "html/html.h"
#include "html/private.h"
#include "html/box_inspect.h"
#include "html/layout_internal.h"

#include "myos/grid_myos.h"

#define MAX_TRACKS 200
#define MAX_ROWS 1000

/* ---------- reading the strings ---------- */

const char *myos_text(const css_computed_style *style, enum css_properties_e property)
{
	lwc_string *s = style != NULL ? css_computed_myos_text(style, property) : NULL;
	return s != NULL ? lwc_string_data(s) : NULL;
}

static const char *blank(const char *p)
{
	while (*p == ' ') p++;
	return p;
}

bool myos_length(const char **text, const css_computed_style *style, const css_unit_ctx *ctx, int percent, int *px)
{
	static const struct { const char *name; css_unit unit; } units[] = {
		{ "px", CSS_UNIT_PX }, { "rem", CSS_UNIT_REM }, { "em", CSS_UNIT_EM }, { "ex", CSS_UNIT_EX }, { "ch", CSS_UNIT_CH },
		{ "pt", CSS_UNIT_PT }, { "pc", CSS_UNIT_PC }, { "in", CSS_UNIT_IN }, { "cm", CSS_UNIT_CM }, { "mm", CSS_UNIT_MM } };
	const char *p = blank(*text);
	char *end;
	double v;

	if (!isdigit((unsigned char)*p) && *p != '.' && *p != '-' && *p != '+')
		return false;
	v = strtod(p, &end);
	if (end == p)
		return false;
	if (v > 30000) v = 30000;
	if (v < -30000) v = -30000;
	if (*end == '%') {
		*px = percent > 0 ? (int)(v * percent / 100) : 0;
		*text = end + 1;
		return true;
	}
	for (size_t i = 0; i < sizeof(units) / sizeof(units[0]); i++) {
		size_t n = strlen(units[i].name);
		if (strncmp(end, units[i].name, n) == 0 && !isalpha((unsigned char)end[n])) {
			*px = FIXTOINT(css_unit_len2device_px(style, ctx, FLTTOFIX((float)v), units[i].unit));
			*text = end + n;
			return true;
		}
	}
	if (isalpha((unsigned char)*end))
		return false;
	*px = (int)v;
	*text = end;
	return true;
}

bool myos_radii(const css_computed_style *style, const css_unit_ctx *ctx, int width, int height, int radius[4])
{
	const char *p = myos_text(style, CSS_PROP_MYOS_CORNER_RADIUS);
	int n = 0, most = (width < height ? width : height) / 2;

	if (p == NULL || most <= 0)
		return false;
	while (n < 4 && myos_length(&p, style, ctx, width < height ? width : height, &radius[n])) n++;
	if (n == 0)
		return false;
	if (n < 2) radius[1] = radius[0];
	if (n < 3) radius[2] = radius[0];
	if (n < 4) radius[3] = radius[1];
	n = 0;
	for (int i = 0; i < 4; i++) {
		if (radius[i] < 0) radius[i] = 0;
		if (radius[i] > most) radius[i] = most;
		n |= radius[i];
	}
	return n != 0;
}

void myos_gaps(const css_computed_style *style, const css_unit_ctx *ctx, int width, int *row, int *column)
{
	const char *p = myos_text(style, CSS_PROP_MYOS_ROW_GAP);
	css_fixed length = 0;
	css_unit unit = CSS_UNIT_PX;

	*row = *column = 0;
	if (p != NULL)
		myos_length(&p, style, ctx, 0, row);
	if (css_computed_column_gap(style, &length, &unit) == CSS_COLUMN_GAP_SET)
		*column = unit == CSS_UNIT_PCT ? FPCT_OF_INT_TOINT(length, width) : FIXTOINT(css_unit_len2device_px(style, ctx, length, unit));
	if (*row < 0) *row = 0;
	if (*column < 0) *column = 0;
}

float myos_ratio(const css_computed_style *style)
{
	const char *p = myos_text(style, CSS_PROP_MYOS_SHAPE_RATIO);
	char *end;
	float a, b = 1;

	if (p == NULL)
		return 0;
	p = blank(p);
	if (strncmp(p, "auto", 4) == 0)
		p = blank(p + 4);
	a = strtof(p, &end);
	if (end == p)
		return 0;
	p = blank(end);
	if (*p == '/')
		b = strtof(p + 1, NULL);
	return a > 0 && b > 0 && a / b < 1000 && b / a < 1000 ? a / b : 0;
}

/* ---------- tracks ---------- */

enum kind { FIXED, CONTENT, SHARE };	/* px, as big as the content, fr */
struct track {
	enum kind low, high;
	int low_px, high_px;	/* high_px: -1 = no limit */
	float share;
	int base, limit;
};

struct reader { const css_computed_style *style; const css_unit_ctx *ctx; int available, gap; };

/* "1fr", "20px", "auto", "min-content", "minmax(a, b)", "fit-content(x)" */
static bool read_track(const char **text, struct track *t, const struct reader *r)
{
	const char *p = blank(*text);
	int px;

	*t = (struct track){ .low = CONTENT, .high = CONTENT, .high_px = -1 };
	if (strncmp(p, "minmax(", 7) == 0) {
		struct track a, b;
		p += 7;
		if (!read_track(&p, &a, r)) return false;
		p = blank(p);
		if (*p == ',') p++;
		if (!read_track(&p, &b, r)) return false;
		p = blank(p);
		if (*p == ')') p++;
		t->low = a.low == SHARE ? CONTENT : a.low;
		t->low_px = a.low_px;
		t->high = b.high, t->high_px = b.high_px, t->share = b.share;
	} else if (strncmp(p, "fit-content(", 12) == 0) {
		p += 12;
		if (myos_length(&p, r->style, r->ctx, r->available, &px)) t->high = FIXED, t->high_px = px;
		while (*p != 0 && *p != ')') p++;
		if (*p == ')') p++;
	} else if (isdigit((unsigned char)*p) || *p == '.') {
		char *end;
		float v = strtof(p, &end);
		if (strncmp(end, "fr", 2) == 0) {
			t->high = SHARE;
			t->share = v;
			p = end + 2;
		} else {
			bool percent = *end == '%';
			if (!myos_length(&p, r->style, r->ctx, r->available, &px)) return false;
			if (!percent || r->available > 0) t->low = t->high = FIXED, t->low_px = t->high_px = px;
		}
	} else if (isalpha((unsigned char)*p) || *p == '-') {
		bool least = strncmp(p, "min-content", 11) == 0;
		while (isalpha((unsigned char)*p) || *p == '-') p++;
		if (least) t->high_px = 0;
		if (*p == '(') return false;
	} else {
		return false;
	}
	*text = p;
	return true;
}

static int read_tracks(const char *p, struct track *out, const struct reader *r)
{
	int n = 0;

	while (p != NULL && n < MAX_TRACKS) {
		p = blank(p);
		if (*p == 0)
			break;
		if (*p == '[') {
			while (*p != 0 && *p != ']') p++;
			if (*p == ']') p++;
			continue;
		}
		if (strncmp(p, "repeat(", 7) == 0) {
			struct track part[32];
			int count, k = 0, fill = 0;
			p = blank(p + 7);
			if (strncmp(p, "auto-fi", 7) == 0) { fill = 1; count = 1; p += p[7] == 't' ? 8 : 9; }
			else count = atoi(p);
			while (*p != 0 && *p != ',') p++;
			if (*p == ',') p++;
			while (k < 32) {
				p = blank(p);
				if (*p == '[') { while (*p != 0 && *p != ']') p++; if (*p) p++; continue; }
				if (*p == ')' || *p == 0 || !read_track(&p, &part[k], r)) break;
				k++;
			}
			while (*p != 0 && *p != ')') p++;
			if (*p == ')') p++;
			if (k == 0)
				continue;
			if (fill) {
				int size = 0;
				for (int i = 0; i < k; i++) size += r->gap + (part[i].high == FIXED && part[i].high_px > part[i].low_px ? part[i].high_px : part[i].low == FIXED ? part[i].low_px : 0);
				if (size > 0 && r->available > 0) count = (r->available + r->gap) / size;
				if (count < 1) count = 1;
			}
			for (int i = 0; i < count && n < MAX_TRACKS; i++)
				for (int q = 0; q < k && n < MAX_TRACKS; q++) out[n++] = part[q];
			continue;
		}
		if (!read_track(&p, &out[n], r))
			break;
		n++;
	}
	return n;
}

/* ---------- items ---------- */

struct item {
	struct box *box;
	int column, columns, row, rows;	/* place (-1 = not yet) and span */
};

struct areas { const char *name[256]; int length[256], x0[256], y0[256], x1[256], y1[256]; int count, columns, rows; };

static void read_areas(const char *p, struct areas *a)
{
	memset(a, 0, sizeof(*a));
	while (p != NULL && (p = strchr(p, '\'')) != NULL) {
		int x = 0;
		for (p = blank(p + 1); *p != 0 && *p != '\''; p = blank(p), x++) {
			const char *s = p;
			int i;
			while (*p != 0 && *p != ' ' && *p != '\'') p++;
			if (*s == '.')
				continue;
			for (i = 0; i < a->count; i++)
				if (a->length[i] == p - s && strncmp(a->name[i], s, p - s) == 0) break;
			if (i == a->count) {
				if (a->count == 256)
					continue;
				a->name[i] = s, a->length[i] = p - s, a->count++;
				a->x0[i] = a->x1[i] = x, a->y0[i] = a->y1[i] = a->rows;
			}
			if (x < a->x0[i]) a->x0[i] = x;
			if (x > a->x1[i]) a->x1[i] = x;
			a->y1[i] = a->rows;
		}
		if (x > a->columns) a->columns = x;
		a->rows++;
		if (*p == '\'') p++;
	}
}

/* one side of "2 / span 3": gives a line (0 = first) or a span */
static const char *read_line(const char *p, const struct areas *a, bool column, bool end, int tracks, int *line, int *span)
{
	*line = -1;
	*span = 0;
	p = blank(p);
	if (strncmp(p, "span", 4) == 0) {
		*span = atoi(blank(p + 4));
		if (*span < 1) *span = 1;
	} else if (isdigit((unsigned char)*p) || *p == '-') {
		int v = atoi(p);
		if (v > 0) *line = v - 1;
		else if (v < 0) *line = tracks + 1 + v < 0 ? 0 : tracks + 1 + v;
	} else if (*p != 0 && *p != '/' && strncmp(p, "auto", 4) != 0) {
		const char *s = p;
		while (*p != 0 && *p != ' ' && *p != '/') p++;
		for (int i = 0; i < a->count; i++)
			if (a->length[i] == p - s && strncmp(a->name[i], s, p - s) == 0)
				*line = column ? (end ? a->x1[i] + 1 : a->x0[i]) : (end ? a->y1[i] + 1 : a->y0[i]);
	}
	while (*p != 0 && *p != '/') p++;
	return *p == '/' ? p + 1 : p;
}

static void read_place(const char *p, const struct areas *a, bool column, int tracks, int *start, int *count)
{
	int line0, span0, line1 = -1, span1 = 0;

	*start = -1;
	*count = 1;
	if (p == NULL)
		return;
	p = read_line(p, a, column, false, tracks, &line0, &span0);
	read_line(p, a, column, true, tracks, &line1, &span1);
	if (line0 >= 0 && line1 >= 0) {
		if (line1 < line0) { int t = line0; line0 = line1, line1 = t; }
		*start = line0, *count = line1 > line0 ? line1 - line0 : 1;
	} else if (line0 >= 0) {
		*start = line0, *count = span1 > 0 ? span1 : 1;
	} else if (line1 >= 0) {
		*count = span0 > 0 ? span0 : 1;
		*start = line1 - *count < 0 ? 0 : line1 - *count;
	} else {
		*count = span0 > 0 ? span0 : span1 > 0 ? span1 : 1;
	}
	if (*count > MAX_TRACKS) *count = MAX_TRACKS;
}

struct grid {
	struct item *items;
	int item_count;
	struct track *columns, *rows;
	int column_count, row_count, gap_x, gap_y;
	unsigned char *used;	/* MAX_ROWS x column_count */
};

static void grid_free(struct grid *g)
{
	free(g->items), free(g->columns), free(g->rows), free(g->used);
}

static bool fits(const struct grid *g, int x, int y, int w, int h)
{
	if (x + w > g->column_count || y + h > MAX_ROWS)
		return false;
	for (int j = y; j < y + h; j++)
		for (int i = x; i < x + w; i++)
			if (g->used[j * g->column_count + i]) return false;
	return true;
}

static void occupy(struct grid *g, struct item *it)
{
	for (int j = it->row; j < it->row + it->rows && j < MAX_ROWS; j++)
		for (int i = it->column; i < it->column + it->columns && i < g->column_count; i++) g->used[j * g->column_count + i] = 1;
	if (it->row + it->rows > g->row_count) g->row_count = it->row + it->rows;
}

static int by_order(const void *a, const void *b)
{
	const struct item *x = a, *y = b;
	int32_t p = 0, q = 0;
	css_computed_order(x->box->style, &p);
	css_computed_order(y->box->style, &q);
	return p != q ? (p > q) - (p < q) : x->column - y->column; /* column = place in the page, for now */
}

static bool grid_read(struct grid *g, struct box *box, int available, const css_unit_ctx *ctx)
{
	const css_computed_style *style = box->style;
	const char *flow = myos_text(style, CSS_PROP_MYOS_GRID_AUTO);
	struct areas *areas = malloc(sizeof(*areas));
	struct reader r = { style, ctx, available, 0 };
	int n = 0, x = 0, y = 0, implied;
	bool by_column = flow != NULL && strncmp(flow, "column", 6) == 0;

	memset(g, 0, sizeof(*g));
	myos_gaps(style, ctx, available, &g->gap_y, &g->gap_x);
	for (struct box *b = box->children; b != NULL; b = b->next) n++;
	g->items = calloc(n + 1, sizeof(*g->items));
	g->columns = calloc(MAX_TRACKS, sizeof(*g->columns));
	g->rows = calloc(MAX_ROWS, sizeof(*g->rows));
	if (areas == NULL || g->items == NULL || g->columns == NULL || g->rows == NULL) {
		free(areas);
		return false;
	}
	read_areas(myos_text(style, CSS_PROP_MYOS_GRID_AREAS), areas);
	r.gap = g->gap_x;
	g->column_count = read_tracks(myos_text(style, CSS_PROP_MYOS_GRID_COLUMNS), g->columns, &r);
	r.gap = g->gap_y;
	r.available = box->height != AUTO && box->height > 0 ? box->height : 0;
	struct track *fixed = calloc(MAX_TRACKS, sizeof(*fixed));
	int fixed_rows = fixed != NULL ? read_tracks(myos_text(style, CSS_PROP_MYOS_GRID_ROWS), fixed, &r) : 0;
	for (int i = 0; i < MAX_ROWS; i++)
		g->rows[i] = i < fixed_rows ? fixed[i] : (struct track){ .low = CONTENT, .high = CONTENT, .high_px = -1 };
	free(fixed);

	implied = g->column_count > areas->columns ? g->column_count : areas->columns;
	g->row_count = fixed_rows > areas->rows ? fixed_rows : areas->rows;
	for (struct box *b = box->children; b != NULL; b = b->next) {
		if (lh__box_is_absolute(b))
			continue;
		g->items[g->item_count] = (struct item){ .box = b, .column = g->item_count };
		g->item_count++;
	}
	qsort(g->items, g->item_count, sizeof(*g->items), by_order);
	for (int i = 0; i < g->item_count; i++) {
		struct item *it = &g->items[i];
		int tracks = implied > 0 ? implied : 1;
		read_place(myos_text(it->box->style, CSS_PROP_MYOS_GRID_COLUMN), areas, true, tracks, &it->column, &it->columns);
		read_place(myos_text(it->box->style, CSS_PROP_MYOS_GRID_ROW), areas, false, g->row_count > 0 ? g->row_count : 1, &it->row, &it->rows);
		if (it->column >= MAX_TRACKS) it->column = MAX_TRACKS - 1;
		if (it->row >= MAX_ROWS - it->rows) it->row = MAX_ROWS - it->rows - 1;
	}
	free(areas);
	if (implied == 0) implied = 1;
	for (int i = 0; i < g->item_count; i++) {
		struct item *it = &g->items[i];
		int end = (it->column > 0 ? it->column : 0) + it->columns;
		if (it->columns > implied && it->column < 0 && g->column_count > 0) it->columns = implied;
		else if (end > implied) implied = end;
	}
	if (by_column) {
		int rows = g->row_count > 0 ? g->row_count : 1, need = (g->item_count + rows - 1) / rows;
		if (need > implied) implied = need;
	}
	if (implied > MAX_TRACKS) implied = MAX_TRACKS;
	for (int i = g->column_count; i < implied; i++) g->columns[i] = (struct track){ .low = CONTENT, .high = CONTENT, .high_px = -1 };
	g->column_count = implied;
	g->used = calloc(MAX_ROWS, g->column_count);
	if (g->used == NULL)
		return false;

	for (int i = 0; i < g->item_count; i++) {
		struct item *it = &g->items[i];
		if (it->column + it->columns > g->column_count) it->columns = g->column_count - it->column;
		if (it->columns < 1) it->columns = 1;
		if (it->column >= 0 && it->row >= 0) occupy(g, it);
	}
	for (int i = 0; i < g->item_count; i++) { /* the row is known */
		struct item *it = &g->items[i];
		if (it->row < 0 || it->column >= 0) continue;
		int c = 0;
		while (c + it->columns <= g->column_count && !fits(g, c, it->row, it->columns, it->rows)) c++;
		it->column = c + it->columns <= g->column_count ? c : 0;
		occupy(g, it);
	}
	int wrap = by_column ? (g->row_count > 0 ? g->row_count : 1) : g->column_count;
	for (int i = 0; i < g->item_count; i++) {
		struct item *it = &g->items[i];
		if (it->row >= 0) continue;
		if (it->column >= 0) { /* the column is known */
			if (it->column < x) y++;
			x = it->column;
			while (y < MAX_ROWS - it->rows - 1 && !fits(g, x, y, it->columns, it->rows)) y++;
		} else if (by_column) {
			while (x < g->column_count && !fits(g, x, y, it->columns, it->rows))
				if (++y + it->rows > wrap) y = 0, x++;
			if (x >= g->column_count) x = g->column_count - 1, y = 0;
			it->column = x;
		} else {
			while (y < MAX_ROWS - it->rows - 1 && !fits(g, x, y, it->columns, it->rows))
				if (++x + it->columns > wrap) x = 0, y++;
			it->column = x;
		}
		it->row = y;
		occupy(g, it);
	}
	if (g->row_count > MAX_ROWS) g->row_count = MAX_ROWS;
	return true;
}

/* gives the tracks an item covers what is still missing */
static void widen(struct track *t, int count, int gap, int need, bool limit)
{
	int have = gap * (count - 1), open = 0;

	for (int i = 0; i < count; i++) {
		have += limit ? t[i].limit : t[i].base;
		if (limit ? t[i].high == CONTENT : t[i].low == CONTENT) open++;
	}
	need -= have;
	if (need <= 0 || open == 0)
		return;
	for (int i = 0; i < count; i++)
		if (limit ? t[i].high == CONTENT : t[i].low == CONTENT) {
			int part = need / open--;
			need -= part;
			if (limit) t[i].limit += part;
			else t[i].base += part;
		}
}

/* sizes that depend on the items only: base = the least, limit = as much as it wants */
static void measure_columns(struct grid *g)
{
	for (int i = 0; i < g->column_count; i++) {
		struct track *t = &g->columns[i];
		t->base = t->low == FIXED ? t->low_px : 0;
		t->limit = t->high == FIXED ? t->high_px : 0;
	}
	for (int span = 1; span <= g->column_count; span++)
		for (int i = 0; i < g->item_count; i++) {
			struct item *it = &g->items[i];
			if (it->columns != span) continue;
			widen(&g->columns[it->column], span, g->gap_x, it->box->min_width, false);
			widen(&g->columns[it->column], span, g->gap_x, it->box->max_width, true);
		}
	for (int i = 0; i < g->column_count; i++) {
		struct track *t = &g->columns[i];
		if (t->high == CONTENT && t->high_px == 0) t->limit = t->base; /* min-content */
		if (t->low == CONTENT && t->high == FIXED && t->high_px >= 0 && t->base > t->high_px) t->base = t->high_px;
		if (t->limit < t->base) t->limit = t->base;
	}
}

static int total(const struct track *t, int count, int gap)
{
	int sum = count > 0 ? gap * (count - 1) : 0;
	for (int i = 0; i < count; i++) sum += t[i].base;
	return sum;
}

/* shares free space: first up to what the content wants, then the fr tracks */
static void distribute(struct track *t, int count, int gap, int available, bool stretch)
{
	int left = available - total(t, count, gap);
	float shares = 0;

	for (int round = 0; round < 8 && left > 0; round++) {
		int open = 0;
		for (int i = 0; i < count; i++) open += t[i].high != SHARE && t[i].base < t[i].limit;
		if (open == 0) break;
		for (int i = 0; i < count && left > 0; i++)
			if (t[i].high != SHARE && t[i].base < t[i].limit) {
				int add = left / open--;
				if (add > t[i].limit - t[i].base) add = t[i].limit - t[i].base;
				if (add == 0) add = 1;
				t[i].base += add, left -= add;
			}
	}
	for (int i = 0; i < count; i++) if (t[i].high == SHARE) shares += t[i].share;
	if (shares > 0) {
		/* a track whose content needs more than its share keeps that, the others share the rest */
		bool keeps[MAX_ROWS] = { false };
		int space = available - gap * (count - 1);
		for (int i = 0; i < count; i++) if (t[i].high != SHARE) space -= t[i].base;
		for (bool again = true; again;) {
			again = false;
			for (int i = 0; i < count; i++)
				if (t[i].high == SHARE && !keeps[i] && t[i].base > space * t[i].share / (shares > 1 ? shares : 1) + 0.5f) {
					keeps[i] = again = true;
					space -= t[i].base;
					shares -= t[i].share;
				}
		}
		float part = space > 0 ? space / (shares > 1 ? shares : 1) : 0, rest = 0;
		for (int i = 0; i < count; i++)
			if (t[i].high == SHARE && !keeps[i]) {
				float want = part * t[i].share + rest;
				t[i].base = (int)(want + 0.01f);
				rest = want - t[i].base;
			}
	} else if (stretch && (left = available - total(t, count, gap)) > 0) {
		int open = 0;
		for (int i = 0; i < count; i++) open += t[i].high == CONTENT && t[i].high_px != 0;
		for (int i = 0; i < count; i++)
			if (t[i].high == CONTENT && t[i].high_px != 0) {
				int add = left / open--;
				t[i].base += add, left -= add;
			}
	}
}

bool myos_is_grid(const struct box *box)
{
	uint8_t d = box->style != NULL ? css_computed_display_static(box->style) : CSS_DISPLAY_NONE;
	return (box->type == BOX_FLEX || box->type == BOX_INLINE_FLEX) && (d == CSS_DISPLAY_GRID || d == CSS_DISPLAY_INLINE_GRID);
}

void myos_minmax_grid(struct box *grid, struct html_content *content, int *min, int *max)
{
	struct grid g;

	*min = *max = 0;
	if (grid_read(&g, grid, 0, &content->unit_len_ctx)) {
		measure_columns(&g);
		for (int i = 0; i < g.column_count; i++) {
			struct track *t = &g.columns[i];
			int most = t->limit;
			if (t->high == SHARE)
				for (int k = 0; k < g.item_count; k++) /* fr: as wide as the widest item wants */
					if (g.items[k].column == i && g.items[k].columns == 1 && g.items[k].box->max_width > most) most = g.items[k].box->max_width;
			*min += t->base;
			*max += most > t->base ? most : t->base;
		}
		*min += g.gap_x * (g.column_count - 1);
		*max += g.gap_x * (g.column_count - 1);
	}
	grid_free(&g);
}

enum where { START, CENTER, END, STRETCH };

static enum where justify(const struct box *grid, const struct box *b)
{
	const char *p = myos_text(b->style, CSS_PROP_MYOS_JUSTIFY_SELF);
	if (p == NULL || strcmp(p, "auto") == 0) p = myos_text(grid->style, CSS_PROP_MYOS_JUSTIFY_ITEMS);
	if (p == NULL) return STRETCH;
	return strcmp(p, "center") == 0 ? CENTER : strcmp(p, "flex-end") == 0 ? END : strcmp(p, "flex-start") == 0 ? START : STRETCH;
}

bool myos_layout_grid(struct box *grid, int available_width, struct html_content *content)
{
	const css_unit_ctx *ctx = &content->unit_len_ctx;
	int max_height, min_height, *x = NULL, *y = NULL, used, offset = 0, between = 0, given = AUTO;
	struct grid g;
	bool ok = false;

	layout_find_dimensions(ctx, available_width, -1, grid, grid->style, NULL, &grid->height, NULL, NULL, &max_height, &min_height,
			grid->margin, grid->padding, grid->border);
	given = grid->height;
	if (grid->width != AUTO && grid->width < available_width) available_width = grid->width;
	if (grid->width == AUTO || grid->width == UNKNOWN_WIDTH) grid->width = available_width;
	if (!grid_read(&g, grid, available_width, ctx))
		goto out;
	x = calloc(g.column_count + 1, sizeof(int));
	y = calloc(g.row_count + 1, sizeof(int));
	if (x == NULL || y == NULL)
		goto out;

	/* columns */
	uint8_t content_place = css_computed_justify_content(grid->style);
	measure_columns(&g);
	distribute(g.columns, g.column_count, g.gap_x, available_width, content_place == CSS_JUSTIFY_CONTENT_FLEX_START || content_place == CSS_JUSTIFY_CONTENT_INHERIT);
	used = total(g.columns, g.column_count, g.gap_x);
	if (used < available_width) {
		int left = available_width - used, n = g.column_count;
		if (content_place == CSS_JUSTIFY_CONTENT_CENTER) offset = left / 2;
		else if (content_place == CSS_JUSTIFY_CONTENT_FLEX_END) offset = left;
		else if (content_place == CSS_JUSTIFY_CONTENT_SPACE_BETWEEN && n > 1) between = left / (n - 1);
		else if (content_place == CSS_JUSTIFY_CONTENT_SPACE_AROUND) between = left / n, offset = between / 2;
		else if (content_place == CSS_JUSTIFY_CONTENT_SPACE_EVENLY) between = offset = left / (n + 1);
	}
	x[0] = grid->padding[LEFT] + offset;
	for (int i = 0; i < g.column_count; i++) x[i + 1] = x[i] + g.columns[i].base + g.gap_x + between;

	/* items, and how high they are */
	for (int i = 0; i < g.item_count; i++) {
		struct item *it = &g.items[i];
		struct box *b = it->box;
		int room = x[it->column + it->columns] - x[it->column] - g.gap_x - between, most, least;

		b->float_container = b->parent;
		layout_find_dimensions(ctx, room, -1, b, b->style, &b->width, &b->height, &most, &least, NULL, NULL, b->margin, b->padding, b->border);
		b->float_container = NULL;
		int inside = room - lh__delta_outer_width(b);
		if (b->width == AUTO) {
			bool free_side = b->margin[LEFT] == AUTO || b->margin[RIGHT] == AUTO;
			b->width = inside;
			if ((justify(grid, b) != STRETCH || free_side || (b->object != NULL && !(b->flags & REPLACE_DIM))) && b->max_width - lh__delta_outer_width(b) < inside) b->width = b->max_width - lh__delta_outer_width(b);
		}
		if (most >= 0 && b->width > most) b->width = most;
		if (b->width < least) b->width = least;
		if (b->width < 0) b->width = 0;
		if (b->height == AUTO && myos_ratio(b->style) > 0) b->height = b->width / myos_ratio(b->style);
		if (!myos_layout_item(b, b->width, content))
			goto out;
		if (b->height == AUTO) b->height = 0;
	}

	/* rows */
	for (int i = 0; i < g.row_count; i++) {
		struct track *t = &g.rows[i];
		t->base = t->low == FIXED ? t->low_px : 0;
		t->limit = 0;
		if (t->high == FIXED && t->low == CONTENT) t->high = CONTENT;
		if (t->high == SHARE && given == AUTO) t->low = CONTENT;
	}
	for (int span = 1; span <= g.row_count; span++) {
		bool more = false;
		for (int i = 0; i < g.item_count; i++) {
			struct item *it = &g.items[i];
			if (it->rows > span) more = true;
			if (it->rows != span) continue;
			widen(&g.rows[it->row], span, g.gap_y, it->box->height + lh__delta_outer_height(it->box), false);
		}
		if (!more) break;
	}
	for (int i = 0; i < g.row_count; i++) g.rows[i].limit = g.rows[i].base;
	used = total(g.rows, g.row_count, g.gap_y);
	int height = given != AUTO ? given : used;
	if (max_height >= 0 && height > max_height) height = max_height;
	if (height < min_height) height = min_height;
	int between_x = between;
	offset = between = 0;
	if (height > used) {
		uint8_t place = css_computed_align_content(grid->style);
		int left = height - used, n = g.row_count;
		bool stretch = place == CSS_ALIGN_CONTENT_STRETCH || place == CSS_ALIGN_CONTENT_INHERIT;
		distribute(g.rows, g.row_count, g.gap_y, height, stretch);
		left = height - total(g.rows, g.row_count, g.gap_y);
		if (place == CSS_ALIGN_CONTENT_CENTER) offset = left / 2;
		else if (place == CSS_ALIGN_CONTENT_FLEX_END) offset = left;
		else if (place == CSS_ALIGN_CONTENT_SPACE_BETWEEN && n > 1) between = left / (n - 1);
		else if (place == CSS_ALIGN_CONTENT_SPACE_AROUND && n > 0) between = left / n, offset = between / 2;
		else if (place == CSS_ALIGN_CONTENT_SPACE_EVENLY) between = offset = left / (n + 1);
	}
	y[0] = grid->padding[TOP] + offset;
	for (int i = 0; i < g.row_count; i++) y[i + 1] = y[i] + g.rows[i].base + g.gap_y + between;

	/* places */
	for (int i = 0; i < g.item_count; i++) {
		struct item *it = &g.items[i];
		struct box *b = it->box;
		int wide = x[it->column + it->columns] - x[it->column] - g.gap_x - between_x, high = y[it->row + it->rows] - y[it->row] - g.gap_y - between;
		css_fixed length = 0;
		css_unit unit = CSS_UNIT_PX;

		int left = wide - b->width - lh__delta_outer_width(b), above = high - b->height - lh__delta_outer_height(b);
		enum css_align_self_e align = lh__box_align_self(grid, b);
		bool auto_y = b->margin[TOP] == AUTO || b->margin[BOTTOM] == AUTO;
		if (align != CSS_ALIGN_SELF_CENTER && align != CSS_ALIGN_SELF_FLEX_END && align != CSS_ALIGN_SELF_FLEX_START && align != CSS_ALIGN_SELF_BASELINE &&
		    !auto_y && above > 0 && css_computed_height(b->style, &length, &unit) == CSS_HEIGHT_AUTO && b->object == NULL && myos_ratio(b->style) == 0) {
			b->height += above;
			above = 0;
			if (b->type == BOX_FLEX && !myos_layout_item(b, b->width, content))
				goto out;
		}
		int shift = 0, down = 0;
		if (left > 0) {
			enum where w = justify(grid, b);
			if (b->margin[LEFT] == AUTO) shift = b->margin[RIGHT] == AUTO ? left / 2 : left;
			else if (b->margin[RIGHT] != AUTO) shift = w == CENTER ? left / 2 : w == END ? left : 0;
		}
		if (above > 0) {
			if (b->margin[TOP] == AUTO) down = b->margin[BOTTOM] == AUTO ? above / 2 : above;
			else if (b->margin[BOTTOM] != AUTO) down = align == CSS_ALIGN_SELF_CENTER ? above / 2 : align == CSS_ALIGN_SELF_FLEX_END ? above : 0;
		}
		b->x = x[it->column] + shift + lh__non_auto_margin(b, LEFT) + b->border[LEFT].width;
		b->y = y[it->row] + down + lh__non_auto_margin(b, TOP) + b->border[TOP].width;
	}
	grid->height = height;
	/* items out of the flow start at the corner; layout_position_absolute() moves them */
	for (struct box *b = grid->children; b != NULL; b = b->next)
		if (lh__box_is_absolute(b)) {
			b->x = grid->padding[LEFT], b->y = grid->padding[TOP];
			layout_find_dimensions(ctx, available_width, -1, b, b->style, NULL, NULL, NULL, NULL, NULL, NULL, b->margin, b->padding, b->border);
		}
	ok = true;
out:
	free(x), free(y);
	grid_free(&g);
	return ok;
}
