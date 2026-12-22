/* font_myos.h - smooth text for web pages (My Rust OS port of NetSurf; GPL v2 like NetSurf) */
#ifndef MYOS_FONT_H
#define MYOS_FONT_H

#include <stdbool.h>
#include <stddef.h>
#include "netsurf/plot_style.h"

/* read the choice of the user (Settings > Personalization > Text) */
void smooth_init(void);
/* is this text drawn with the smooth font? (not monospace: its columns have to line up) */
bool smooth_font(const plot_font_style_t *fstyle);

int smooth_width(const plot_font_style_t *fstyle, const char *text, size_t length);
void smooth_position(const plot_font_style_t *fstyle, const char *text, size_t length, int x, size_t *offset, int *actual_x);
void smooth_split(const plot_font_style_t *fstyle, const char *text, size_t length, int x, size_t *offset, int *actual_x);
/* y is the line the letters stand on */
void smooth_plot(struct nsfb_s *surface, const plot_font_style_t *fstyle, int x, int y, const char *text, size_t length);

#endif
