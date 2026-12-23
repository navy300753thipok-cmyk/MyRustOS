/* paint_myos.h - corners, shadows, gradients and see-through colours (see paint_myos.c) */
#ifndef PAINT_MYOS_H
#define PAINT_MYOS_H

#include <stdbool.h>
#include <stdint.h>
#include <libnsfb.h>
#include <libcss/libcss.h>
#include "netsurf/types.h"

struct rect;
struct box;

/* framebuffer.c: where the page is drawn at the moment */
nsfb_t *framebuffer_target(void);

/* colours of NetSurf are (1-A)BGR */
colour myos_blend(colour over, colour under);
void myos_fill(nsfb_t *fb, int x0, int y0, int x1, int y1, colour c);

/* background colour of a box whose border edge is edge. true = done here, false = nothing special about it */
bool myos_paint_background(const css_computed_style *style, const css_unit_ctx *ctx, const struct rect *edge, const struct rect *clip,
		float scale, colour *background);
void myos_paint_shadow(const css_computed_style *style, const css_unit_ctx *ctx, const struct rect *edge, const struct rect *clip, float scale);
/* a border that is the same on all sides, around rounded corners */
bool myos_paint_border(const struct box *box, const css_unit_ctx *ctx, const struct rect *edge, const struct rect *clip, float scale);

/* cuts the corners off whatever is drawn between the two calls */
struct myos_corners;
struct myos_corners *myos_corners_begin(const css_computed_style *style, const css_unit_ctx *ctx, const struct rect *edge, const struct rect *clip, float scale);
void myos_corners_end(struct myos_corners *c);

/* background-size / object-fit: the size to draw a picture of w x h in a room of room_w x room_h. false = leave it */
bool myos_fit(const css_computed_style *style, const css_unit_ctx *ctx, bool background, int room_w, int room_h, int *w, int *h);

#endif
