#ifndef _STRINGS_H
#define _STRINGS_H
#include <stddef.h>
int strcasecmp(const char *a, const char *b);
int strncasecmp(const char *a, const char *b, size_t n);
#define bzero(p, n) ((void)__builtin_memset((p), 0, (n)))
#define bcopy(s, d, n) ((void)__builtin_memmove((d), (s), (n)))
int ffs(int x);
#endif
