/* zlib_myos.c - see include/zlib.h (MIT) */
#include <stdio.h>
#include <string.h>
#include "zlib.h"

int inflateInit2(z_streamp s, int bits) { (void)bits; s->msg = "no inflate"; return Z_OK; }
int inflate(z_streamp s, int flush) { (void)s; (void)flush; return Z_DATA_ERROR; }
int inflateEnd(z_streamp s) { (void)s; return Z_OK; }

gzFile gzopen(const char *path, const char *mode) { return (gzFile)fopen(path, mode[0] == 'w' ? "wb" : "rb"); }
char *gzgets(gzFile f, char *buf, int len) { return fgets(buf, len, (FILE *)f); }
int gzread(gzFile f, void *buf, unsigned len) { return (int)fread(buf, 1, len, (FILE *)f); }
int gzwrite(gzFile f, const void *buf, unsigned len) { return (int)fwrite(buf, 1, len, (FILE *)f); }
int gzputs(gzFile f, const char *s) { return fputs(s, (FILE *)f); }
int gzclose(gzFile f) { return f ? fclose((FILE *)f) : Z_STREAM_ERROR; }
int gzeof(gzFile f) { return feof((FILE *)f); }
