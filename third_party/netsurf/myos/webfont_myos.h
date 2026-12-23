/* webfont_myos.h - font files of web pages (My Rust OS port of NetSurf; GPL v2 like NetSurf) */
#ifndef MYOS_WEBFONT_H
#define MYOS_WEBFONT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

struct webfont;

/* NULL = not a font we can read. The data is not needed afterwards */
struct webfont *webfont_open(const uint8_t *data, size_t length);
void webfont_free(struct webfont *f);
/* the number of the letter for a character, 0 = the font does not have it */
int webfont_letter(const struct webfont *f, uint32_t character);
/* the first letters become one picture: its number and how many letters it stands for. 0 = no */
bool webfont_joins(const struct webfont *f);
int webfont_join(const struct webfont *f, const int *letters, int count, int *used);
/* 1 = as wide as the font size */
float webfont_width(const struct webfont *f, int letter);
int webfont_weight(const struct webfont *f);
/* 256 greys, *x and *y from the place on the line where the letter stands. NULL = nothing to see */
uint8_t *webfont_picture(const struct webfont *f, int letter, float px, float shift, float slant, float bold, int *x, int *y, int *w, int *h);

/* unpacks Brotli (RFC 7932), NULL = broken or more than most bytes. free() it */
uint8_t *myos_brotli(const uint8_t *data, size_t length, size_t most, size_t *size);

#endif
