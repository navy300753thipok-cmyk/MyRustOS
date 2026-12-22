/*
 * address_myos.c - the address bar of NetSurf on My Rust OS (GPL v2 like NetSurf)
 */
#include <ctype.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "address_myos.h"

/* What the user typed -> an address. Words that do not look like an address become a web search. */
char *myos_address(const char *text)
{
	while (*text == ' ')
		text++;
	size_t n = strlen(text);
	while (n > 0 && text[n - 1] == ' ')
		n--;
	bool space = memchr(text, ' ', n) != NULL;
	size_t host = 0;
	while (host < n && text[host] != '/' && text[host] != '?')
		host++;
	bool address = strstr(text, "://") != NULL || strncmp(text, "about:", 6) == 0 || strncmp(text, "file:", 5) == 0 ||
			strncmp(text, "data:", 5) == 0 ||
			(!space && (memchr(text, '.', host) != NULL || memchr(text, ':', host) != NULL || strncmp(text, "localhost", 9) == 0));
	static const char search[] = "http://frogfind.com/?q=";
	char *out = malloc(sizeof search + n * 3 + 1);
	if (out == NULL)
		return NULL;
	if (address || n == 0) {
		memcpy(out, text, n);
		out[n] = 0;
		return out;
	}
	char *p = out + sprintf(out, "%s", search);
	for (size_t i = 0; i < n; i++) {
		unsigned char c = (unsigned char)text[i];
		if (c == ' ')
			*p++ = '+';
		else if (c < 128 && isalnum(c))
			*p++ = (char)c;
		else
			p += sprintf(p, "%%%02X", c);
	}
	*p = 0;
	return out;
}

static int hex(char c)
{
	if (c >= '0' && c <= '9')
		return c - '0';
	c |= 32;
	return c >= 'a' && c <= 'f' ? c - 'a' + 10 : -1;
}

static int escaped(const char *s)
{
	if (s[0] != '%' || hex(s[1]) < 0 || hex(s[2]) < 0)
		return -1;
	return hex(s[1]) << 4 | hex(s[2]);
}

/* The address as people read it: Thai letters instead of %E0%B8.. (only Thai; anything else could hide a trick) */
char *myos_readable(const char *url)
{
	char *out = malloc(strlen(url) + 1), *p = out;
	if (out == NULL)
		return NULL;
	while (*url) {
		int a = escaped(url), b = a == 0xe0 ? escaped(url + 3) : -1, c = b >= 0xb8 && b <= 0xb9 ? escaped(url + 6) : -1;
		if (c >= 0x80 && c <= 0xbf) {
			*p++ = (char)a;
			*p++ = (char)b;
			*p++ = (char)c;
			url += 9;
		} else {
			*p++ = *url++;
		}
	}
	*p = 0;
	return out;
}
