/* zlib.h - just what NetSurf uses, for My Rust OS (MIT).
   gz* read plain (uncompressed) files: NetSurf only reads its own Messages/Choices files with them.
   inflate is not provided (the kernel asks servers for uncompressed pages): it reports an error. */
#ifndef MYOS_ZLIB_H
#define MYOS_ZLIB_H
#include <stddef.h>
#define Z_OK 0
#define Z_STREAM_END 1
#define Z_NEED_DICT 2
#define Z_ERRNO (-1)
#define Z_STREAM_ERROR (-2)
#define Z_DATA_ERROR (-3)
#define Z_MEM_ERROR (-4)
#define Z_BUF_ERROR (-5)
#define Z_NO_FLUSH 0
#define Z_FINISH 4
#define MAX_WBITS 15
typedef unsigned char Bytef;
typedef unsigned int uInt;
typedef unsigned long uLong;
typedef struct z_stream_s {
    const Bytef *next_in; uInt avail_in; uLong total_in;
    Bytef *next_out; uInt avail_out; uLong total_out;
    const char *msg; void *state; void *zalloc, *zfree, *opaque;
    int data_type; uLong adler, reserved;
} z_stream;
typedef z_stream *z_streamp;
#define Z_NULL 0
int inflateInit2(z_streamp s, int bits);
int inflate(z_streamp s, int flush);
int inflateEnd(z_streamp s);
typedef struct gzFile_s *gzFile;
gzFile gzopen(const char *path, const char *mode);
char *gzgets(gzFile f, char *buf, int len);
int gzread(gzFile f, void *buf, unsigned len);
int gzwrite(gzFile f, const void *buf, unsigned len);
int gzputs(gzFile f, const char *s);
int gzclose(gzFile f);
int gzeof(gzFile f);
#endif
