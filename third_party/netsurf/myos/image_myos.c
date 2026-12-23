/*
 * image_myos.c - PNG, JPEG and WebP pictures in NetSurf, decoded by the My Rust OS kernel.
 *
 * Part of the My Rust OS port of NetSurf; licensed like NetSurf (GPL v2).
 *
 * The kernel already has its own PNG / JPEG / WebP / BMP decoder (src/image.rs, src/webp.rs). Rather than carrying
 * libpng and libjpeg, NetSurf asks it: system call 29 reads the picture size from the header,
 * system call 30 decodes into our memory. The work runs in NetSurf's own task, so the desktop
 * stays smooth. Built with -DWITH_PNG -DWITH_JPEG -DWITH_WEBP, so image.c calls nspng_init / nsjpeg_init / nswebp_init,
 * which this file defines.
 */
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <myos.h>

#include "utils/utils.h"
#include "utils/log.h"
#include "netsurf/bitmap.h"
#include "content/llcache.h"
#include "content/content_protected.h"
#include "content/content_factory.h"
#include "desktop/gui_internal.h"
#include "desktop/bitmap.h"

#include "image/image_cache.h"

static nserror myos_image_create(const content_handler *handler, lwc_string *imime_type,
		const struct http_parameter *params, llcache_handle *llcache,
		const char *fallback_charset, bool quirks, struct content **c)
{
	struct content *image = calloc(1, sizeof(struct content));
	if (image == NULL) return NSERROR_NOMEM;
	nserror res = content__init(image, handler, imime_type, params, llcache, fallback_charset, quirks);
	if (res != NSERROR_OK) {
		free(image);
		return res;
	}
	*c = image;
	return NSERROR_OK;
}

/* called by the image cache when the picture is about to be drawn */
static struct bitmap *myos_image_cache_convert(struct content *c)
{
	size_t size;
	const uint8_t *data = content__get_source_data(c, &size);
	unsigned long pixels = (unsigned long)c->width * c->height;
	unsigned *decoded = malloc(pixels * 4);
	if (decoded == NULL) return NULL;
	long r = myos_image_decode_clear(data, size, decoded, pixels * 4);
	if (r < 0 || (int)(r & 0xffffffff) != c->width || (int)(r >> 32) != c->height) {
		free(decoded);
		return NULL;
	}
	unsigned clear = 0;
	for (unsigned long i = 0; i < pixels; i++) clear |= decoded[i] >> 24;
	struct bitmap *bitmap = guit->bitmap->create(c->width, c->height, clear ? BITMAP_NONE : BITMAP_OPAQUE);
	if (bitmap == NULL) {
		free(decoded);
		return NULL;
	}
	uint8_t *out = guit->bitmap->get_buffer(bitmap);
	size_t stride = guit->bitmap->get_rowstride(bitmap);
	for (int y = 0; y < c->height; y++) {
		uint8_t *row = out + y * stride;
		const unsigned *in = decoded + (size_t)y * c->width;
		for (int x = 0; x < c->width; x++) {
			row[x * 4 + 0] = in[x] >> 16;  /* R */
			row[x * 4 + 1] = in[x] >> 8;   /* G */
			row[x * 4 + 2] = in[x];        /* B */
			row[x * 4 + 3] = 255 - (in[x] >> 24); /* A */
		}
	}
	free(decoded);
	bitmap_fmt_t fmt = { .layout = BITMAP_LAYOUT_R8G8B8A8, .pma = bitmap_fmt.pma };
	bitmap_format_to_client(bitmap, &fmt);
	guit->bitmap->modified(bitmap);
	return bitmap;
}

static bool myos_image_convert(struct content *c)
{
	size_t size;
	const uint8_t *data = content__get_source_data(c, &size);
	long r = myos_image_size(data, size);
	if (r <= 0) {
		content_broadcast_error(c, NSERROR_INVALID, "not a picture the kernel can decode");
		return false;
	}
	c->width = (int)(r & 0xffffffff);
	c->height = (int)(r >> 32);
	if ((long)c->width * c->height > 4096L * 4096 / 4) {
		content_broadcast_error(c, NSERROR_INVALID, "picture is too big");
		return false;
	}
	c->size = c->width * c->height * 4;
	image_cache_add(c, NULL, myos_image_cache_convert);
	content_set_ready(c);
	content_set_done(c);
	content_set_status(c, "");
	return true;
}

static nserror myos_image_clone(const struct content *old, struct content **new_c)
{
	struct content *image = calloc(1, sizeof(struct content));
	if (image == NULL) return NSERROR_NOMEM;
	nserror res = content__clone(old, image);
	if (res != NSERROR_OK) {
		content_destroy(image);
		return res;
	}
	if ((old->status == CONTENT_STATUS_READY || old->status == CONTENT_STATUS_DONE) &&
	    !myos_image_convert(image)) {
		content_destroy(image);
		return NSERROR_CLONE_FAILED;
	}
	*new_c = image;
	return NSERROR_OK;
}

static const content_handler myos_image_handler = {
	.create = myos_image_create,
	.data_complete = myos_image_convert,
	.destroy = image_cache_destroy,
	.redraw = image_cache_redraw,
	.clone = myos_image_clone,
	.get_internal = image_cache_get_internal,
	.type = image_cache_content_type,
	.is_opaque = image_cache_is_opaque,
	.no_share = false,
};

static const char *png_types[] = { "image/png", "image/x-png" };
static const char *jpeg_types[] = { "image/jpeg", "image/jpg", "image/pjpeg" };

CONTENT_FACTORY_REGISTER_TYPES(nspng, png_types, myos_image_handler);
static const char *webp_types[] = { "image/webp" };

CONTENT_FACTORY_REGISTER_TYPES(nsjpeg, jpeg_types, myos_image_handler);
CONTENT_FACTORY_REGISTER_TYPES(nswebp, webp_types, myos_image_handler);
