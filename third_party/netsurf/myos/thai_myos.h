/*
 * thai_myos.h - Thai text for the framebuffer frontend (My Rust OS port of NetSurf; GPL v2 like NetSurf).
 *
 * Thai marks (vowels above and below, tones) sit on the letter before them and take no width of their own.
 * Thai is written without spaces between words, so lines need other places to break: see thai_myos.c.
 */
#ifndef THAI_MYOS_H
#define THAI_MYOS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

static inline bool thai_mark(uint32_t u)
{
	return u == 0x0e31 || (u >= 0x0e34 && u <= 0x0e3a) || (u >= 0x0e47 && u <= 0x0e4e);
}

/* may a line end just before byte i of this text? (only the places without a space) */
bool thai_break(const char *text, size_t length, size_t i);

/* last resort when a long word does not fit: byte i starts a letter that can begin a line */
bool thai_cluster(const char *text, size_t length, size_t i);

#endif
