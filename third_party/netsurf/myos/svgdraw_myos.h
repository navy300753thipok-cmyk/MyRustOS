/* svgdraw_myos.h - reads and draws SVG pictures (see svgdraw_myos.c) */
#ifndef SVGDRAW_MYOS_H
#define SVGDRAW_MYOS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

struct myos_svg;

struct myos_svg *myos_svg_parse(const char *text, size_t length);
void myos_svg_free(struct myos_svg *svg);
/* the size the picture asks for */
void myos_svg_size(const struct myos_svg *svg, float *width, float *height);
/* draws into width x height pixels: R, G, B, A bytes, not premultiplied; everything not drawn on becomes clear */
bool myos_svg_draw(struct myos_svg *svg, uint8_t *pixels, int width, int height, size_t stride);

#endif
