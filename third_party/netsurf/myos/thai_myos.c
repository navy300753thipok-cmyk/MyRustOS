/*
 * thai_myos.c - where may a line of Thai end? (My Rust OS port of NetSurf; GPL v2 like NetSurf)
 *
 * The right answer needs a dictionary. We only use rules that are (nearly) always the edge of a syllable:
 * - before a vowel that is written in front of its consonant
 * - after sara a, sara am, mai yamok, paiyannoi and thanthakhat, which end a syllable
 * - between Thai and Latin letters or digits
 */
#include "thai_myos.h"
#include "utils/utf8.h"

static bool thai(uint32_t u) { return u >= 0x0e01 && u <= 0x0e5b; }
static bool consonant(uint32_t u) { return u >= 0x0e01 && u <= 0x0e2e; }
static bool leading(uint32_t u) { return u >= 0x0e40 && u <= 0x0e44; }
static bool latin(uint32_t u)
{
	return (u >= '0' && u <= '9') || (u >= 'A' && u <= 'Z') || (u >= 'a' && u <= 'z');
}

/* the characters on both sides of byte i; false = i is not between two characters */
static bool around(const char *text, size_t length, size_t i, uint32_t *before, uint32_t *after)
{
	if (i == 0 || i >= length || ((unsigned char)text[i] & 0xc0) == 0x80)
		return false;
	/* cheap test first: nearly all text on the web is not Thai (Thai starts with the byte E0) */
	size_t p = utf8_prev(text, i);
	if ((unsigned char)text[i] != 0xe0 && (unsigned char)text[p] != 0xe0)
		return false;
	*before = utf8_to_ucs4(text + p, i - p);
	*after = utf8_to_ucs4(text + i, length - i);
	return true;
}

bool thai_break(const char *text, size_t length, size_t i)
{
	uint32_t a, b;
	if (!around(text, length, i, &a, &b) || leading(a))
		return false;
	if (thai(a) && leading(b))
		return true;
	if ((a == 0x0e2f || a == 0x0e30 || a == 0x0e33 || a == 0x0e46 || a == 0x0e4c) && consonant(b))
		return true;
	return (thai(a) && (latin(b) || b == '(')) || (latin(a) && (consonant(b) || leading(b)));
}

bool thai_cluster(const char *text, size_t length, size_t i)
{
	uint32_t a, b;
	return around(text, length, i, &a, &b) && !leading(a) && (consonant(b) || leading(b));
}
