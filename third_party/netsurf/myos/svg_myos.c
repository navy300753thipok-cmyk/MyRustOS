/*
 * My Rust OS: SVG pictures in NetSurf.
 * Part of our NetSurf port, GPL version 2 like NetSurf itself.
 *
 * Two ways in: a file (<img src="logo.svg">, background-image) and <svg> written in the page itself, which is
 * turned back into text and loaded as a data: address, so the rest of NetSurf sees an ordinary picture.
 * svgdraw_myos.c does the drawing; it runs again for every size, that is what keeps the picture sharp.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>

#include "utils/utils.h"
#include "utils/nsurl.h"
#include "utils/corestrings.h"
#include "netsurf/bitmap.h"
#include "netsurf/content.h"
#include "netsurf/plotters.h"
#include "netsurf/css.h"
#include "content/llcache.h"
#include "content/content_protected.h"
#include "content/content_factory.h"
#include "desktop/gui_internal.h"
#include "desktop/bitmap.h"
#include "html/html.h"
#include "html/private.h"
#include "html/box.h"

#include "myos/svg_myos.h"
#include "myos/svgdraw_myos.h"

/* ---------- pictures ---------- */

struct svg_content {
	struct content base;
	struct myos_svg *svg;
	struct bitmap *bitmap[2];	/* the sizes drawn last (a picture is often shown in two) */
	int width[2], height[2], turn;
};

static nserror svg_create(const content_handler *handler, lwc_string *imime_type, const struct http_parameter *params,
		llcache_handle *llcache, const char *fallback_charset, bool quirks, struct content **c)
{
	struct svg_content *s = calloc(1, sizeof(*s));
	nserror res;

	if (s == NULL)
		return NSERROR_NOMEM;
	res = content__init(&s->base, handler, imime_type, params, llcache, fallback_charset, quirks);
	if (res != NSERROR_OK) {
		free(s);
		return res;
	}
	*c = &s->base;
	return NSERROR_OK;
}

static bool svg_convert(struct content *c)
{
	struct svg_content *s = (struct svg_content *)c;
	size_t size;
	const uint8_t *data = content__get_source_data(c, &size);
	float w, h;

	s->svg = data != NULL ? myos_svg_parse((const char *)data, size) : NULL;
	if (s->svg == NULL) {
		content_broadcast_error(c, NSERROR_INVALID, "not an SVG picture");
		return false;
	}
	myos_svg_size(s->svg, &w, &h);
	c->width = w + 0.5f < 1 ? 1 : (int)(w + 0.5f);
	c->height = h + 0.5f < 1 ? 1 : (int)(h + 0.5f);
	c->size += size * 3;
	content_set_ready(c);
	content_set_done(c);
	content_set_status(c, "");
	return true;
}

static struct bitmap *svg_bitmap(struct svg_content *s, int w, int h)
{
	struct bitmap *b;
	bitmap_fmt_t fmt = { .layout = BITMAP_LAYOUT_R8G8B8A8, .pma = bitmap_fmt.pma };

	for (int i = 0; i < 2; i++)
		if (s->bitmap[i] != NULL && s->width[i] == w && s->height[i] == h)
			return s->bitmap[i];
	b = guit->bitmap->create(w, h, BITMAP_NONE);
	if (b == NULL)
		return NULL;
	myos_svg_draw(s->svg, guit->bitmap->get_buffer(b), w, h, guit->bitmap->get_rowstride(b));
	bitmap_format_to_client(b, &fmt);
	guit->bitmap->modified(b);
	s->turn = !s->turn;
	if (s->bitmap[s->turn] != NULL)
		guit->bitmap->destroy(s->bitmap[s->turn]);
	s->bitmap[s->turn] = b;
	s->width[s->turn] = w, s->height[s->turn] = h;
	return b;
}

static bool svg_redraw(struct content *c, struct content_redraw_data *data, const struct rect *clip, const struct redraw_context *ctx)
{
	struct svg_content *s = (struct svg_content *)c;
	int w = data->width, h = data->height;
	struct bitmap *b;
	bitmap_flags_t flags = BITMAPF_NONE;

	if (w <= 0 || h <= 0)
		return true;
	while ((long)w * h > 6000000L) w = (w + 1) / 2, h = (h + 1) / 2; /* huge: draw smaller and stretch */
	b = svg_bitmap(s, w, h);
	if (b == NULL)
		return true;
	if (data->repeat_x) flags |= BITMAPF_REPEAT_X;
	if (data->repeat_y) flags |= BITMAPF_REPEAT_Y;
	return ctx->plot->bitmap(ctx, b, data->x, data->y, data->width, data->height, data->background_colour, flags) == NSERROR_OK;
}

static void svg_destroy(struct content *c)
{
	struct svg_content *s = (struct svg_content *)c;

	for (int i = 0; i < 2; i++)
		if (s->bitmap[i] != NULL)
			guit->bitmap->destroy(s->bitmap[i]);
	myos_svg_free(s->svg);
}

static nserror svg_clone(const struct content *old, struct content **new_c)
{
	struct svg_content *s = calloc(1, sizeof(*s));
	nserror res;

	if (s == NULL)
		return NSERROR_NOMEM;
	res = content__clone(old, &s->base);
	if (res != NSERROR_OK) {
		content_destroy(&s->base);
		return res;
	}
	if ((old->status == CONTENT_STATUS_READY || old->status == CONTENT_STATUS_DONE) && !svg_convert(&s->base)) {
		content_destroy(&s->base);
		return NSERROR_CLONE_FAILED;
	}
	*new_c = &s->base;
	return NSERROR_OK;
}

static content_type svg_type(void)
{
	return CONTENT_IMAGE;
}

static bool svg_opaque(struct content *c)
{
	return false;
}

static const content_handler svg_handler = {
	.create = svg_create,
	.data_complete = svg_convert,
	.destroy = svg_destroy,
	.redraw = svg_redraw,
	.clone = svg_clone,
	.type = svg_type,
	.is_opaque = svg_opaque,
	.no_share = false,
};

static const char *svg_types[] = { "image/svg", "image/svg+xml" };

CONTENT_FACTORY_REGISTER_TYPES(svg_content_type, svg_types, svg_handler);

nserror myos_svg_init(void)
{
	return svg_content_type_init();
}

/* ---------- <svg> in the page ---------- */

struct text { char *p; size_t n, room; bool bad; int elements; };

static void put(struct text *t, const char *s, size_t n)
{
	if (t->bad || t->n + n > 400000) {
		t->bad = true;
		return;
	}
	if (t->n + n + 1 > t->room) {
		size_t room = (t->n + n + 1) * 2;
		char *p = realloc(t->p, room);
		if (p == NULL) {
			t->bad = true;
			return;
		}
		t->p = p, t->room = room;
	}
	memcpy(t->p + t->n, s, n);
	t->n += n;
	t->p[t->n] = 0;
}

static void puts_(struct text *t, const char *s) { put(t, s, strlen(s)); }

/* for a data: address: everything special as %xx; quote = also escape for an attribute */
static void put_escaped(struct text *t, const char *s, size_t n, bool quote)
{
	static const char hex[] = "0123456789ABCDEF";
	for (size_t i = 0; i < n; i++) {
		unsigned char c = s[i];
		if (quote && c == '&') { puts_(t, "%26amp;"); continue; }
		if (quote && c == '"') { puts_(t, "%26quot;"); continue; }
		if (quote && c == '<') { puts_(t, "%26lt;"); continue; }
		if (c == '\n' || c == '\r' || c == '\t') c = ' ';
		if (c <= ' ' || c >= 127 || strchr("%\"<>#&?\\^`{|}[]", c) != NULL) {
			char e[3] = { '%', hex[c >> 4], hex[c & 15] };
			put(t, e, 3);
		} else {
			put(t, (char *)&c, 1);
		}
	}
}

static bool name_is(dom_node *n, const char *want)
{
	dom_string *name = NULL;
	bool r;
	if (dom_node_get_node_name(n, &name) != DOM_NO_ERR || name == NULL)
		return false;
	r = strcasecmp(dom_string_data(name), want) == 0;
	dom_string_unref(name);
	return r;
}

bool myos_svg_is(dom_node *n)
{
	return name_is(n, "svg");
}

static void write_node(struct text *t, dom_node *n, int depth, struct dom_document *doc, struct text *wanted);

static void write_children(struct text *t, dom_node *n, int depth, struct dom_document *doc, struct text *wanted)
{
	dom_node *c = NULL, *next;
	dom_node_get_first_child(n, &c);
	while (c != NULL) {
		write_node(t, c, depth + 1, doc, wanted);
		next = NULL;
		dom_node_get_next_sibling(c, &next);
		dom_node_unref(c);
		c = next;
	}
}

static void write_node(struct text *t, dom_node *n, int depth, struct dom_document *doc, struct text *wanted)
{
	dom_node_type type = 0;
	dom_string *name = NULL;
	dom_namednodemap *map = NULL;
	dom_ulong count = 0;
	bool use;

	dom_node_get_node_type(n, &type);
	if (type == DOM_TEXT_NODE || type == DOM_CDATA_SECTION_NODE) {
		dom_string *s = NULL;
		if (dom_node_get_text_content(n, &s) == DOM_NO_ERR && s != NULL) {
			put_escaped(t, dom_string_data(s), dom_string_byte_length(s), true);
			dom_string_unref(s);
		}
		return;
	}
	if (type != DOM_ELEMENT_NODE || depth > 60 || ++t->elements > 5000)
		return;
	if (dom_node_get_node_name(n, &name) != DOM_NO_ERR || name == NULL)
		return;
	use = strcasecmp(dom_string_data(name), "use") == 0;
	puts_(t, "%3C");
	put_escaped(t, dom_string_data(name), dom_string_byte_length(name), false);
	if (dom_node_get_attributes(n, &map) == DOM_NO_ERR && map != NULL) {
		dom_namednodemap_get_length(map, &count);
		for (dom_ulong i = 0; i < count; i++) {
			dom_attr *a = NULL;
			dom_string *key = NULL, *value = NULL;
			if (dom_namednodemap_item(map, i, (void *)&a) != DOM_NO_ERR || a == NULL)
				continue;
			dom_attr_get_name(a, &key);
			dom_attr_get_value(a, &value);
			if (key != NULL && value != NULL && strncmp(dom_string_data(key), "data-", 5) != 0 && strncmp(dom_string_data(key), "aria-", 5) != 0) {
				puts_(t, "%20");
				put_escaped(t, dom_string_data(key), dom_string_byte_length(key), false);
				puts_(t, "=%22");
				put_escaped(t, dom_string_data(value), dom_string_byte_length(value), true);
				puts_(t, "%22");
				/* <use href="#icon">: the icon is often somewhere else in the page */
				if (use && wanted != NULL && dom_string_byte_length(value) > 1 && dom_string_data(value)[0] == '#' && strstr(dom_string_data(key), "href") != NULL) {
					put(wanted, dom_string_data(value) + 1, dom_string_byte_length(value) - 1);
					put(wanted, "\n", 1);
				}
			}
			if (key != NULL) dom_string_unref(key);
			if (value != NULL) dom_string_unref(value);
			dom_node_unref(a);
		}
		dom_namednodemap_unref(map);
	}
	puts_(t, "%3E");
	write_children(t, n, depth, doc, wanted);
	puts_(t, "%3C/");
	put_escaped(t, dom_string_data(name), dom_string_byte_length(name), false);
	puts_(t, "%3E");
	dom_string_unref(name);
}

static bool has_attribute(dom_node *n, const char *name)
{
	dom_string *key = NULL;
	bool has = false;
	if (dom_string_create((const uint8_t *)name, strlen(name), &key) != DOM_NO_ERR)
		return false;
	dom_element_has_attribute((dom_element *)n, key, &has);
	dom_string_unref(key);
	return has;
}

struct nsurl *myos_svg_url(dom_node *n, const struct box *box)
{
	struct text t = { 0 }, wanted = { 0 };
	struct dom_document *doc = NULL;
	nsurl *url = NULL;
	css_color color = 0xff000000;
	char head[160];

	/* the colour of the text around it: icons are made to follow that */
	if (box->style != NULL)
		css_computed_color(box->style, &color);
	dom_node_get_owner_document(n, &doc);
	puts_(&t, "data:image/svg+xml,%3Csvg%20");
	snprintf(head, sizeof(head), "color=%%22%%23%06x%%22", (unsigned)(color & 0xffffff));
	puts_(&t, head);
	/* style sheets usually say fill: currentColor, which LibCSS does not know */
	if (!has_attribute(n, "fill"))
		puts_(&t, "%20fill=%22currentColor%22");
	{
		/* the attributes of the element itself, without the tag that write_node() makes */
		struct text own = { 0 };
		const char *from;
		write_node(&own, n, 0, doc, &wanted);
		from = own.p != NULL ? strstr(own.p, "%20") : NULL;
		if (own.bad || own.p == NULL)
			t.bad = true;
		else if (from != NULL && strstr(own.p, "%3E") > from)
			puts_(&t, from);
		else
			puts_(&t, strstr(own.p, "%3E"));
		free(own.p);
	}
	if (wanted.p != NULL && !t.bad && doc != NULL) {
		/* put what <use> points at in front of the last tag */
		size_t end = strlen("%3C/svg%3E");
		char *line = wanted.p;
		if (t.n > end) t.n -= end, t.p[t.n] = 0;
		for (int i = 0; i < 50 && line != NULL && *line != 0; i++) {
			char *stop = strchr(line, '\n');
			dom_string *id = NULL;
			dom_element *e = NULL;
			if (stop != NULL) *stop = 0;
			if (dom_string_create((const uint8_t *)line, strlen(line), &id) == DOM_NO_ERR) {
				dom_document_get_element_by_id(doc, id, &e);
				dom_string_unref(id);
			}
			if (e != NULL) {
				puts_(&t, "%3Cdefs%3E");
				write_node(&t, (dom_node *)e, 0, doc, NULL);
				puts_(&t, "%3C/defs%3E");
				dom_node_unref(e);
			}
			line = stop != NULL ? stop + 1 : NULL;
		}
		puts_(&t, "%3C/svg%3E");
	}
	if (!t.bad && t.p != NULL && nsurl_create(t.p, &url) != NSERROR_OK)
		url = NULL;
	free(t.p), free(wanted.p);
	if (doc != NULL)
		dom_node_unref(doc);
	return url;
}
