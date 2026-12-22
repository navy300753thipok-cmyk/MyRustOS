#ifndef _ICONV_H
#define _ICONV_H
#include <stddef.h>
/* Small iconv: UTF-8, UTF-16LE/BE, UTF-32LE/BE (UCS-4), ISO-8859-1, US-ASCII, WINDOWS-1252, TIS-620 (Thai) */
typedef struct iconv_state *iconv_t;
iconv_t iconv_open(const char *to, const char *from);
size_t iconv(iconv_t cd, char **in, size_t *inleft, char **out, size_t *outleft);
int iconv_close(iconv_t cd);
#endif
