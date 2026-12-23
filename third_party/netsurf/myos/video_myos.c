/*
 * video_myos.c - <video> and <audio> in pages (My Rust OS port of NetSurf; GPL v2 like NetSurf)
 *
 * The kernel does the work (src/media.rs: loading, H.264, AAC, sound card); modern.js is what scripts of the page see.
 * This file shows the pictures: to the rest of NetSurf a video is a picture with the address "data:image/x-myos-video,
 * NUMBER,WIDTH,HEIGHT,CONTROLS". Every few milliseconds we ask for the number of the newest picture and draw it when
 * it is another one. Scripts never get at the pictures, so a page cannot read a video of another site.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <myos.h>

#include "utils/utils.h"
#include "utils/nsurl.h"
#include "utils/corestrings.h"
#include "netsurf/bitmap.h"
#include "netsurf/content.h"
#include "netsurf/misc.h"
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
#include "html/box_inspect.h"
#include "html/box_construct.h"

#include "myos/video_myos.h"

#define EACH_MS 15

struct video {
	struct video *next;
	struct html_content *c;
	dom_node *node;
	int id;
	long serial, second;	/* what is on the screen */
	int w, h;		/* of the video, 0 = not known yet */
	int box_w, box_h;
	struct bitmap *bitmap;
	int bitmap_w, bitmap_h;
	long bitmap_serial;
	long status[10];
};
static struct video *videos;

static struct video *by_node(dom_node *n)
{
	struct video *v = videos;
	while (v != NULL && v->node != n)
		v = v->next;
	return v;
}
static struct video *by_id(int id)
{
	struct video *v = videos;
	while (v != NULL && v->id != id)
		v = v->next;
	return v;
}

static bool named(dom_node *n, const char *tag)
{
	dom_string *name = NULL;
	bool yes;
	if (dom_node_get_node_name(n, &name) != DOM_NO_ERR || name == NULL)
		return false;
	yes = dom_string_byte_length(name) == strlen(tag) && strncasecmp(dom_string_data(name), tag, strlen(tag)) == 0;
	dom_string_unref(name);
	return yes;
}

/* -1 = not there; 0 = there, no number */
static int number(dom_node *n, const char *name)
{
	dom_string *key = NULL, *value = NULL;
	int v = -1;
	if (dom_string_create((const uint8_t *)name, strlen(name), &key) != DOM_NO_ERR)
		return -1;
	if (dom_element_get_attribute(n, key, &value) == DOM_NO_ERR && value != NULL) {
		v = atoi(dom_string_data(value));
		v = v < 0 ? 0 : v > 10000 ? 10000 : v;
		dom_string_unref(value);
	}
	dom_string_unref(key);
	return v;
}

bool myos_video_is(dom_node *n) { return named(n, "video") || (named(n, "audio") && number(n, "controls") >= 0); }

nsurl *myos_video_url(dom_node *n)
{
	struct video *v = by_node(n);
	int w = number(n, "width"), h = number(n, "height"), nw = v != NULL && v->w > 0 ? v->w : 300, nh = v != NULL && v->w > 0 ? v->h : 150;
	char text[100];
	nsurl *url;

	if (named(n, "audio"))
		nw = 300, nh = 40;
	if (w > 0 && h <= 0) h = w * nh / nw;
	else if (h > 0 && w <= 0) w = h * nw / nh;
	if (w <= 0) w = nw;
	if (h <= 0) h = nh;
	snprintf(text, sizeof(text), "data:image/x-myos-video,%d,%d,%d,%d", v != NULL ? v->id : 0, w, h > 0 ? h : 1, number(n, "controls") >= 0);
	return nsurl_create(text, &url) == NSERROR_OK ? url : NULL;
}

static void drop(struct video *v)
{
	for (struct video **at = &videos; *at != NULL; at = &(*at)->next)
		if (*at == v) {
			*at = v->next;
			break;
		}
	if (v->id != 0)
		myos_media(MYOS_MEDIA_CLOSE, v->id, 0, 0, 0);
	if (v->bitmap != NULL)
		guit->bitmap->destroy(v->bitmap);
	dom_node_unref(v->node);
	free(v);
}

static void look(void *unused)
{
	for (struct video *v = videos; v != NULL; v = v->next) {
		struct box *box = box_for_node(v->node);
		if (v->id == 0 || myos_media(MYOS_MEDIA_STATUS, v->id, (long)v->status, 0, 0) != 0)
			continue;
		if (v->status[1] > 0 && (v->status[1] != v->w || v->status[2] != v->h)) {
			v->w = v->status[1], v->h = v->status[2];
			html_relayout_request(v->c);
		}
		if (box == NULL || box->object == NULL)
			continue;
		if (v->status[0] != v->serial || (v->status[3] / 250000 != v->second && number(v->node, "controls") >= 0)) {
			v->serial = v->status[0];
			v->second = v->status[3] / 250000;
			html__redraw_a_box(v->c, box);
		}
	}
	if (videos != NULL)
		guit->misc->schedule(EACH_MS, look, NULL);
}

void myos_video_attach(struct html_content *c, dom_node *n, int id)
{
	struct video *v = by_node(n);

	if (v != NULL)
		drop(v);
	if (id != 0) {
		v = calloc(1, sizeof(*v));
		if (v == NULL) {
			myos_media(MYOS_MEDIA_CLOSE, id, 0, 0, 0);
			return;
		}
		v->c = c;
		v->node = dom_node_ref(n);
		v->id = id;
		v->next = videos;
		videos = v;
		guit->misc->schedule(EACH_MS, look, NULL);
	}
	html_relayout_request(c);
}

void myos_video_leave(struct html_content *c)
{
	for (struct video *v = videos, *next; v != NULL; v = next) {
		next = v->next;
		if (v->c == c)
			drop(v);
	}
}

/* ---------- the picture ---------- */

struct shown { struct content base; int id; bool controls; };

static nserror video_create(const content_handler *handler, lwc_string *imime_type, const struct http_parameter *params,
		llcache_handle *llcache, const char *fallback_charset, bool quirks, struct content **c)
{
	struct shown *s = calloc(1, sizeof(*s));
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

static bool video_convert(struct content *c)
{
	struct shown *s = (struct shown *)c;
	size_t size;
	const uint8_t *data = content__get_source_data(c, &size);
	char text[64] = "";
	int w = 300, h = 150, controls = 0;

	memcpy(text, data, data == NULL ? 0 : size < 63 ? size : 63);
	sscanf(text, "%d,%d,%d,%d", &s->id, &w, &h, &controls);
	c->width = w < 1 ? 1 : w > 10000 ? 10000 : w;
	c->height = h < 1 ? 1 : h > 10000 ? 10000 : h;
	s->controls = controls != 0;
	content_set_ready(c);
	content_set_done(c);
	content_set_status(c, "");
	return true;
}

/* the newest picture as a bitmap; NULL = none yet */
static struct bitmap *newest(struct video *v)
{
	unsigned room = (unsigned)v->box_w * v->box_h, *pixels;
	long size;
	int w, h;

	if (v->bitmap != NULL && v->bitmap_serial == v->serial && v->serial != 0)
		return v->bitmap;
	if (room == 0 || (pixels = malloc(room * 4)) == NULL)
		return v->bitmap;
	size = myos_media(MYOS_MEDIA_FRAME, v->id, (long)pixels, room * 4L, 0);
	w = size > 0 ? (int)(size >> 32) : 0, h = size > 0 ? (int)(size & 0xffffffff) : 0;
	if (w > 0 && h > 0) {
		bitmap_fmt_t fmt = { .layout = BITMAP_LAYOUT_R8G8B8A8, .pma = bitmap_fmt.pma };
		if (v->bitmap == NULL || v->bitmap_w != w || v->bitmap_h != h) {
			if (v->bitmap != NULL)
				guit->bitmap->destroy(v->bitmap);
			v->bitmap = guit->bitmap->create(w, h, BITMAP_OPAQUE);
			v->bitmap_w = w, v->bitmap_h = h;
		}
		if (v->bitmap != NULL) {
			unsigned char *to = guit->bitmap->get_buffer(v->bitmap);
			size_t stride = guit->bitmap->get_rowstride(v->bitmap);
			for (int y = 0; y < h; y++) {
				uint32_t *row = (uint32_t *)(to + y * stride);
				const unsigned *from = pixels + (size_t)y * w;
				for (int x = 0; x < w; x++) {
					unsigned p = from[x];
					row[x] = 0xff000000 | (p & 0xff) << 16 | (p & 0xff00) | (p >> 16 & 0xff);
				}
			}
			bitmap_format_to_client(v->bitmap, &fmt);
			guit->bitmap->modified(v->bitmap);
			v->bitmap_serial = v->serial;
		}
	}
	free(pixels);
	return v->bitmap;
}

static void block(const struct redraw_context *ctx, int x, int y, int w, int h, colour color)
{
	plot_style_t style = { .stroke_type = PLOT_OP_TYPE_NONE, .fill_type = PLOT_OP_TYPE_SOLID, .fill_colour = color };
	struct rect r = { x, y, x + w, y + h };
	if (w > 0 && h > 0)
		ctx->plot->rectangle(ctx, &style, &r);
}

/* the places are known to modern.js too ("press") */
static void controls(const struct redraw_context *ctx, const struct video *v, int x, int y, int w)
{
	static const long none[10];
	const long *s = v != NULL ? v->status : none;
	int line = w - 130, now = (int)(s[3] / 1000000), all = (int)(s[4] / 1000000), done = s[4] > 0 && line > 0 ? (int)(s[3] * line / s[4]) : 0;
	plot_font_style_t font = { .family = PLOT_FONT_FAMILY_SANS_SERIF, .size = plot_style_int_to_fixed(9), .weight = 400, .background = 0x1c1c20, .foreground = 0xffffff };
	char text[40];

	block(ctx, x, y, w, 36, 0x201c1c);
	if (s[5] & MYOS_MEDIA_PLAYING) {
		block(ctx, x + 14, y + 11, 4, 14, 0xffffff);
		block(ctx, x + 22, y + 11, 4, 14, 0xffffff);
	} else {
		for (int i = 0; i < 12; i++)
			block(ctx, x + 14 + i, y + 18 - (12 - i) * 8 / 12, 1, (12 - i) * 16 / 12, 0xffffff);
	}
	block(ctx, x + 40, y + 16, line, 4, 0x64605c);
	block(ctx, x + 40, y + 16, done > line ? line : done, 4, 0xff840a);
	block(ctx, x + 36 + (done > line ? line : done), y + 12, 8, 12, 0xffffff);
	snprintf(text, sizeof(text), "%d:%02d / %d:%02d", now / 60, now % 60, all / 60, all % 60);
	ctx->plot->text(ctx, &font, x + w - 82, y + 22, text, strlen(text));
}

static bool video_redraw(struct content *c, struct content_redraw_data *data, const struct rect *clip, const struct redraw_context *ctx)
{
	struct shown *s = (struct shown *)c;
	struct video *v = s->id > 0 ? by_id(s->id) : NULL;
	int w = data->width, h = data->height;
	struct bitmap *b;
	bool sound = v != NULL ? named(v->node, "audio") : h <= 40;

	if (w <= 0 || h <= 0)
		return true;
	if (v != NULL && !sound) {
		if (v->box_w != w || v->box_h != h) {
			v->box_w = w > 4096 ? 4096 : w, v->box_h = h > 4096 ? 4096 : h;
			myos_media(MYOS_MEDIA_BOX, v->id, v->box_w, v->box_h, 0);
		}
		b = newest(v);
		if (b != NULL) {
			/* the size may just have changed: stretch the old picture until the new one is there */
			int bw = v->bitmap_w, bh = v->bitmap_h;
			if (bw > w || bh > h || (bw != w && bh != h)) {
				if ((long)bw * h > (long)bh * w) bh = (int)((long)bh * w / bw), bw = w;
				else bw = (int)((long)bw * h / bh), bh = h;
			}
			int x = data->x + (w - bw) / 2, y = data->y + (h - bh) / 2;
			block(ctx, data->x, data->y, w, y - data->y, 0);
			block(ctx, data->x, y + bh, w, data->y + h - y - bh, 0);
			block(ctx, data->x, y, x - data->x, bh, 0);
			block(ctx, x + bw, y, data->x + w - x - bw, bh, 0);
			ctx->plot->bitmap(ctx, b, x, y, bw, bh, 0, BITMAPF_NONE);
		} else if (s->controls || (v->status[5] & MYOS_MEDIA_PLAYING)) {
			block(ctx, data->x, data->y, w, h, 0);
		}
	} else if (s->controls && !sound) {
		block(ctx, data->x, data->y, w, h, 0);
	}
	if (s->controls && w > 150)
		controls(ctx, v, data->x, data->y + h - 36, w);
	return true;
}

static void video_destroy(struct content *c) { }

static nserror video_clone(const struct content *old, struct content **new_c)
{
	struct shown *s = calloc(1, sizeof(*s));
	nserror res;

	if (s == NULL)
		return NSERROR_NOMEM;
	res = content__clone(old, &s->base);
	if (res != NSERROR_OK) {
		content_destroy(&s->base);
		return res;
	}
	if (old->status == CONTENT_STATUS_READY || old->status == CONTENT_STATUS_DONE)
		video_convert(&s->base);
	*new_c = &s->base;
	return NSERROR_OK;
}

static content_type video_type(void) { return CONTENT_IMAGE; }
static bool video_opaque(struct content *c) { return false; }

static const content_handler video_handler = {
	.create = video_create,
	.data_complete = video_convert,
	.destroy = video_destroy,
	.redraw = video_redraw,
	.clone = video_clone,
	.type = video_type,
	.is_opaque = video_opaque,
	.no_share = false,
};
static const char *video_types[] = { "image/x-myos-video" };
CONTENT_FACTORY_REGISTER_TYPES(video_content_type, video_types, video_handler);

nserror myos_video_init(void) { return video_content_type_init(); }
