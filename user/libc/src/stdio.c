/* stdio.c - FILE: a buffer on top of a file descriptor (fd).
   Reading takes a big piece from the kernel at once; getc then just takes the next byte from the buffer.
   Writing collects bytes and sends them in one system call (stdout: at every newline, stderr: right away). */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <myos.h>
#include "lock.h"

#define F_READ 1
#define F_WRITE 2
#define F_EOF 4
#define F_ERR 8

struct FILE {
    int fd;
    int flags;
    int mode;            /* _IOFBF, _IOLBF, _IONBF */
    int ungot;           /* byte pushed back by ungetc, or EOF */
    unsigned char *buf;
    size_t size;
    size_t rpos, rlen;   /* reading: next byte, bytes in the buffer */
    size_t wlen;         /* writing: bytes waiting in the buffer */
    unsigned char own[BUFSIZ];
    struct FILE *next;   /* all open files (exit flushes them) */
    volatile int lock;   /* one thread at a time; the owner may lock it again (depth) */
    struct __thread_data *owner;
    int depth;
};

void flockfile(FILE *f) {
    struct __thread_data *me = __self();
    if (__atomic_load_n(&f->owner, __ATOMIC_RELAXED) != me) {
        __lock(&f->lock);
        __atomic_store_n(&f->owner, me, __ATOMIC_RELAXED);
    }
    f->depth++;
}
void funlockfile(FILE *f) {
    if (--f->depth) return;
    __atomic_store_n(&f->owner, 0, __ATOMIC_RELAXED);
    __unlock(&f->lock);
}
/* LOCKED(f): hold the file until the end of the function, whichever way it returns */
static inline void unlock_later(FILE **f) { funlockfile(*f); }
#define LOCKED(f) flockfile(f); __attribute__((cleanup(unlock_later))) FILE *locked_file = (f); (void)locked_file
static volatile int list_lock; /* for the list of open files */

static FILE std_in = { 0, F_READ, _IOLBF, EOF, std_in.own, BUFSIZ, 0, 0, 0, {0}, 0 };
static FILE std_out = { 1, F_WRITE, _IOLBF, EOF, std_out.own, BUFSIZ, 0, 0, 0, {0}, &std_in };
static FILE std_err = { 2, F_WRITE, _IONBF, EOF, std_err.own, BUFSIZ, 0, 0, 0, {0}, &std_out };
FILE *stdin = &std_in, *stdout = &std_out, *stderr = &std_err;
static FILE *files = &std_err;

static int flush_write(FILE *f) {
    size_t done = 0;
    while (done < f->wlen) {
        long n = write(f->fd, f->buf + done, f->wlen - done);
        if (n <= 0) { f->flags |= F_ERR; f->wlen = 0; return EOF; }
        done += (size_t)n;
    }
    f->wlen = 0;
    return 0;
}

/* stop reading: give back what is still in the buffer by moving the file position back */
static void drop_read(FILE *f) {
    if (f->rlen > f->rpos && f->fd > 2) lseek(f->fd, -(long)(f->rlen - f->rpos), SEEK_CUR);
    f->rpos = f->rlen = 0;
    f->ungot = EOF;
}

int fflush(FILE *f) {
    if (!f) {
        /* exit() lands here: do not wait forever for a file some other thread holds */
        for (FILE *g = files; g; g = g->next) {
            int c = 0;
            if (g->owner == __self() || __atomic_compare_exchange_n(&g->lock, &c, 1, 0, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED)) {
                if (g->wlen) flush_write(g);
                if (g->owner != __self()) __unlock(&g->lock);
            }
        }
        return 0;
    }
    LOCKED(f);
    if (f->wlen) return flush_write(f);
    return 0;
}

void __stdio_flush_all(void) { fflush(0); }

FILE *fopen(const char *path, const char *mode) {
    int flags, plus = strchr(mode, '+') != 0;
    switch (mode[0]) {
    case 'r': flags = plus ? O_RDWR : O_RDONLY; break;
    case 'w': flags = (plus ? O_RDWR : O_WRONLY) | O_CREAT | O_TRUNC; break;
    case 'a': flags = (plus ? O_RDWR : O_WRONLY) | O_CREAT | O_APPEND; break;
    default: errno = EINVAL; return 0;
    }
    int fd = open(path, flags);
    if (fd < 0) return 0;
    FILE *f = calloc(1, sizeof(FILE));
    if (!f) { close(fd); errno = ENOMEM; return 0; }
    f->fd = fd;
    f->flags = (mode[0] == 'r' || plus ? F_READ : 0) | (mode[0] != 'r' || plus ? F_WRITE : 0);
    f->mode = _IOFBF;
    f->ungot = EOF;
    f->buf = f->own;
    f->size = BUFSIZ;
    __lock(&list_lock);
    f->next = files;
    files = f;
    __unlock(&list_lock);
    return f;
}

int fclose(FILE *f) {
    int r = fflush(f);
    if (f->fd > 2 && close(f->fd) < 0) r = EOF;
    if (f == stdin || f == stdout || f == stderr) return r;
    __lock(&list_lock);
    for (FILE **link = &files; *link; link = &(*link)->next)
        if (*link == f) { *link = f->next; break; }
    __unlock(&list_lock);
    free(f);
    return r;
}

FILE *freopen(const char *path, const char *mode, FILE *f) {
    if (!path) return f; /* only "change mode" was asked: nothing to change here */
    FILE *g = fopen(path, mode);
    if (!g) return 0;
    fflush(f);
    if (f->fd > 2) close(f->fd);
    __lock(&list_lock);
    FILE *keep = f->next == g ? g->next : f->next;
    for (FILE **link = &files; *link; link = &(*link)->next)
        if (*link == g) { *link = g->next; break; }
    *f = *g;
    f->buf = f->own;
    f->next = keep;
    __unlock(&list_lock);
    free(g);
    return f;
}

int setvbuf(FILE *f, char *buf, int mode, size_t size) {
    LOCKED(f);
    (void)buf; (void)size; /* we keep our own buffer */
    fflush(f);
    f->mode = mode;
    return 0;
}

int fgetc(FILE *f) {
    LOCKED(f);
    if (f->ungot != EOF) { int c = f->ungot; f->ungot = EOF; return c; }
    if (f->rpos >= f->rlen) {
        if (f->wlen) flush_write(f);
        if (f == stdin) fflush(stdout); /* show the prompt before waiting for the user */
        long n = read(f->fd, f->buf, f->size);
        if (n <= 0) { f->flags |= n == 0 ? F_EOF : F_ERR; return EOF; }
        f->rpos = 0;
        f->rlen = (size_t)n;
    }
    return f->buf[f->rpos++];
}
int getc(FILE *f) { return fgetc(f); }
int getchar(void) { return fgetc(stdin); }
int ungetc(int c, FILE *f) {
    if (c == EOF) return EOF;
    LOCKED(f);
    f->ungot = (unsigned char)c;
    f->flags &= ~F_EOF;
    return c;
}

char *fgets(char *s, int n, FILE *f) {
    LOCKED(f);
    int i = 0;
    while (i < n - 1) {
        int c = fgetc(f);
        if (c == EOF) break;
        s[i++] = (char)c;
        if (c == '\n') break;
    }
    if (i == 0) return 0;
    s[i] = 0;
    return s;
}

size_t fread(void *p, size_t size, size_t n, FILE *f) {
    size_t total = size * n, got = 0;
    unsigned char *out = p;
    if (!total) return 0;
    LOCKED(f);
    while (got < total) {
        if (f->ungot == EOF && f->rpos >= f->rlen && total - got >= f->size && f != stdin) {
            /* big read: straight into the caller's memory, no buffer */
            if (f->wlen) flush_write(f);
            long r = read(f->fd, out + got, total - got);
            if (r <= 0) { f->flags |= r == 0 ? F_EOF : F_ERR; break; }
            got += (size_t)r;
            continue;
        }
        int c = fgetc(f);
        if (c == EOF) break;
        out[got++] = (unsigned char)c;
        size_t avail = f->rlen - f->rpos, want = total - got;
        size_t k = avail < want ? avail : want;
        memcpy(out + got, f->buf + f->rpos, k);
        f->rpos += k;
        got += k;
    }
    return got / size;
}

size_t fwrite(const void *p, size_t size, size_t n, FILE *f) {
    size_t total = size * n;
    const unsigned char *in = p;
    if (!total) return 0;
    LOCKED(f);
    if (f->rlen || f->ungot != EOF) drop_read(f);
    for (size_t i = 0; i < total; i++) {
        f->buf[f->wlen++] = in[i];
        if (f->wlen == f->size || (f->mode == _IOLBF && in[i] == '\n'))
            if (flush_write(f)) return i / size;
    }
    if (f->mode == _IONBF && flush_write(f)) return 0;
    return n;
}

int fputc(int c, FILE *f) { unsigned char b = (unsigned char)c; return fwrite(&b, 1, 1, f) ? b : EOF; }
int putc(int c, FILE *f) { return fputc(c, f); }
int putchar(int c) { return fputc(c, stdout); }
int fputs(const char *s, FILE *f) { size_t n = strlen(s); return fwrite(s, 1, n, f) == n ? 0 : EOF; }
int puts(const char *s) { LOCKED(stdout); return fputs(s, stdout) == 0 && fputc('\n', stdout) != EOF ? 0 : EOF; }

int fseek(FILE *f, long off, int whence) {
    LOCKED(f);
    if (fflush(f)) return -1;
    if (whence == SEEK_CUR) off -= (long)(f->rlen - f->rpos) + (f->ungot != EOF);
    f->rpos = f->rlen = 0;
    f->ungot = EOF;
    if (lseek(f->fd, off, whence) < 0) return -1;
    f->flags &= ~F_EOF;
    return 0;
}
long ftell(FILE *f) {
    LOCKED(f);
    long pos = lseek(f->fd, 0, SEEK_CUR);
    if (pos < 0) return -1;
    return pos - (long)(f->rlen - f->rpos) - (f->ungot != EOF) + (long)f->wlen;
}
void rewind(FILE *f) { fseek(f, 0, SEEK_SET); clearerr(f); }
int feof(FILE *f) { return (f->flags & F_EOF) != 0; }
int ferror(FILE *f) { return (f->flags & F_ERR) != 0; }
void clearerr(FILE *f) { f->flags &= ~(F_EOF | F_ERR); }

char *tmpnam(char *s) {
    static char name[L_tmpnam];
    static int counter;
    char *out = s ? s : name;
    snprintf(out, L_tmpnam, "tmp%lu_%d", myos_uptime_ms(), ++counter);
    return out;
}
FILE *tmpfile(void) { return fopen(tmpnam(0), "w+"); }
void perror(const char *s) {
    if (s && *s) fprintf(stderr, "%s: ", s);
    fprintf(stderr, "%s\n", strerror(errno));
}

/* ---- POSIX extras ---- */
int fileno(FILE *f) { return f->fd; }

FILE *fdopen(int fd, const char *mode) {
    FILE *f = calloc(1, sizeof(FILE));
    if (!f) { errno = ENOMEM; return 0; }
    int plus = strchr(mode, '+') != 0;
    f->fd = fd;
    f->flags = (mode[0] == 'r' || plus ? F_READ : 0) | (mode[0] != 'r' || plus ? F_WRITE : 0);
    f->mode = _IOFBF;
    f->ungot = EOF;
    f->buf = f->own;
    f->size = BUFSIZ;
    __lock(&list_lock);
    f->next = files;
    files = f;
    __unlock(&list_lock);
    return f;
}

int vasprintf(char **out, const char *fmt, va_list ap) {
    va_list copy;
    va_copy(copy, ap);
    int n = vsnprintf(0, 0, fmt, copy);
    va_end(copy);
    if (n < 0 || !(*out = malloc((size_t)n + 1))) return -1;
    return vsnprintf(*out, (size_t)n + 1, fmt, ap);
}
int asprintf(char **out, const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int r = vasprintf(out, fmt, ap);
    va_end(ap);
    return r;
}

long getdelim(char **line, size_t *cap, int delim, FILE *f) {
    size_t n = 0;
    int c;
    if (!*line || !*cap) { *cap = 128; *line = malloc(*cap); if (!*line) return -1; }
    while ((c = fgetc(f)) != EOF) {
        if (n + 2 > *cap) {
            char *bigger = realloc(*line, *cap * 2);
            if (!bigger) return -1;
            *line = bigger;
            *cap *= 2;
        }
        (*line)[n++] = (char)c;
        if (c == delim) break;
    }
    (*line)[n] = 0;
    return n ? (long)n : -1;
}
long getline(char **line, size_t *cap, FILE *f) { return getdelim(line, cap, '\n', f); }

int fscanf(FILE *f, const char *fmt, ...) {
    /* reads one line and scans it: enough for the simple config files programs read with fscanf */
    char line[1024];
    if (!fgets(line, sizeof line, f)) return EOF;
    va_list ap;
    va_start(ap, fmt);
    int r = vsscanf(line, fmt, ap);
    va_end(ap);
    return r;
}

void setbuf(FILE *f, char *buf) { setvbuf(f, buf, buf ? _IOFBF : _IONBF, BUFSIZ); }
