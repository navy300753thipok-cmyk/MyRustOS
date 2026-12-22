/* posix.c - the Unix (POSIX) functions programs like NetSurf expect, built on our system calls:
   stat/mkdir/opendir (25-27), files (9-17), time (5, 14). Things this OS does not have yet
   (users, permissions, environment variables) answer like a single-user system would. */
#include <myos.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <unistd.h>
#include <fcntl.h>
#include <dirent.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/select.h>
#include <time.h>
#include <limits.h>

static long check(long r) {
    if (r < 0) { errno = (int)-r; return -1; }
    return r;
}

/* ---- files and folders ---- */

int stat(const char *path, struct stat *st) {
    unsigned long info[5]; /* size, is a folder, mode, owner, group */
    if (check(__syscall(SYS_STAT_FULL, (long)path, (long)strlen(path), (long)info, 0)) < 0) return -1;
    memset(st, 0, sizeof *st);
    st->st_size = (off_t)info[0];
    st->st_mode = (info[1] ? S_IFDIR : S_IFREG) | (mode_t)info[2];
    st->st_uid = (uid_t)info[3];
    st->st_gid = (gid_t)info[4];
    st->st_nlink = 1;
    st->st_blksize = 4096;
    st->st_blocks = (st->st_size + 511) / 512;
    return 0;
}
int lstat(const char *path, struct stat *st) { return stat(path, st); }
int fstat(int fd, struct stat *st) {
    memset(st, 0, sizeof *st);
    long here = lseek(fd, 0, SEEK_CUR);
    if (here < 0) { st->st_mode = 0020000 | 0666; return 0; } /* keyboard/screen: a character device */
    st->st_size = lseek(fd, 0, SEEK_END);
    lseek(fd, here, SEEK_SET);
    st->st_mode = S_IFREG | 0644;
    st->st_nlink = 1;
    return 0;
}
int mkdir(const char *path, mode_t mode) { (void)mode; return (int)check(__syscall(SYS_MKDIR, (long)path, (long)strlen(path), 0, 0)); }
mode_t umask(mode_t mask) { (void)mask; return 022; }
int access(const char *path, int mode) {
    struct stat st;
    if (stat(path, &st) < 0) return -1;
    if (getuid() == 0) return 0;
    int shift = st.st_uid == getuid() ? 6 : st.st_gid == getgid() ? 3 : 0;
    if ((((int)st.st_mode >> shift) & mode & 7) == (mode & 7)) return 0;
    errno = EACCES;
    return -1;
}
int unlink(const char *path) { return remove(path); }
int rmdir(const char *path) { return remove(path); }
char *getcwd(char *buf, size_t size) {
    if (!buf) buf = malloc(size = size ? size : 2);
    if (!buf || size < 2) { errno = ERANGE; return 0; }
    strcpy(buf, "/"); /* the kernel resolves relative paths against the program's folder itself */
    return buf;
}
int chdir(const char *path) { struct stat st; if (stat(path, &st) < 0) return -1; errno = ENOSYS; return -1; }
int fsync(int fd) { (void)fd; return 0; }
int ftruncate(int fd, off_t length) { (void)fd; (void)length; errno = ENOSYS; return -1; }
int fcntl(int fd, int cmd, ...) { (void)fd; (void)cmd; return 0; }
char *realpath(const char *path, char *out) {
    if (!out) out = malloc(PATH_MAX);
    if (!out) return 0;
    strncpy(out, path, PATH_MAX - 1);
    out[PATH_MAX - 1] = 0;
    return out;
}
int mkstemp(char *tmpl) {
    size_t n = strlen(tmpl);
    for (int tries = 0; tries < 100; tries++) {
        unsigned long r = (unsigned long)rand() ^ myos_uptime_ms();
        for (size_t i = n; i > 0 && tmpl[i - 1] == 'X'; i--, r /= 26) tmpl[i - 1] = 'a' + r % 26;
        struct stat st;
        if (stat(tmpl, &st) < 0) return open(tmpl, O_RDWR | O_CREAT | O_TRUNC);
    }
    errno = EEXIST;
    return -1;
}

struct DIR { char *names; long length, at; struct dirent entry; };

DIR *opendir(const char *path) {
    long cap = 16384;
    for (;;) {
        char *buf = malloc(cap);
        if (!buf) { errno = ENOMEM; return 0; }
        long n = __syscall(SYS_LISTDIR, (long)path, (long)strlen(path), (long)buf, cap);
        if (n == -ERANGE) { free(buf); cap *= 4; continue; }
        if (n < 0) { free(buf); errno = (int)-n; return 0; }
        DIR *d = calloc(1, sizeof *d);
        if (!d) { free(buf); errno = ENOMEM; return 0; }
        d->names = buf;
        d->length = n;
        return d;
    }
}
struct dirent *readdir(DIR *d) {
    if (d->at >= d->length) return 0;
    char kind = d->names[d->at];
    const char *name = d->names + d->at + 1;
    size_t len = strlen(name);
    d->at += len + 2;
    d->entry.d_type = kind == 'd' ? DT_DIR : DT_REG;
    d->entry.d_ino = (ino_t)d->at;
    strncpy(d->entry.d_name, name, sizeof d->entry.d_name - 1);
    return &d->entry;
}
int closedir(DIR *d) { free(d->names); free(d); return 0; }
void rewinddir(DIR *d) { d->at = 0; }
int alphasort(const struct dirent **a, const struct dirent **b) { return strcmp((*a)->d_name, (*b)->d_name); }
int scandir(const char *dir, struct dirent ***list, int (*filter)(const struct dirent *),
            int (*compar)(const struct dirent **, const struct dirent **)) {
    DIR *d = opendir(dir);
    if (!d) return -1;
    struct dirent **out = 0, *e;
    int n = 0, cap = 0;
    while ((e = readdir(d))) {
        if (filter && !filter(e)) continue;
        if (n == cap) { cap = cap ? cap * 2 : 16; out = realloc(out, cap * sizeof *out); }
        out[n] = malloc(sizeof *e);
        memcpy(out[n++], e, sizeof *e);
    }
    closedir(d);
    if (compar && n > 1) qsort(out, n, sizeof *out, (int (*)(const void *, const void *))compar);
    *list = out;
    return n;
}

/* ---- time ---- */

int clock_gettime(clockid_t id, struct timespec *ts) {
    unsigned long ms = myos_uptime_ms();
    if (id == CLOCK_MONOTONIC) {
        ts->tv_sec = ms / 1000;
        ts->tv_nsec = (long)(ms % 1000) * 1000000;
    } else {
        /* wall clock = the RTC time at the moment the program first asked + time since then,
           so it never jumps (seconds from the RTC + milliseconds from uptime would not line up) */
        static long long offset_ms;
        if (!offset_ms) offset_ms = (long long)time(0) * 1000 - (long long)ms;
        long long now = offset_ms + (long long)ms;
        ts->tv_sec = now / 1000;
        ts->tv_nsec = (long)(now % 1000) * 1000000;
    }
    return 0;
}
int gettimeofday(struct timeval *tv, void *tz) {
    (void)tz;
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    tv->tv_sec = ts.tv_sec;
    tv->tv_usec = ts.tv_nsec / 1000;
    return 0;
}
int nanosleep(const struct timespec *req, struct timespec *rem) {
    myos_sleep_ms((unsigned long)req->tv_sec * 1000 + (unsigned long)req->tv_nsec / 1000000);
    if (rem) rem->tv_sec = rem->tv_nsec = 0;
    return 0;
}
unsigned sleep(unsigned seconds) { myos_sleep_ms(seconds * 1000UL); return 0; }
int usleep(useconds_t us) { myos_sleep_ms((us + 999) / 1000); return 0; }
time_t timegm(struct tm *tm) { return mktime(tm); } /* our clock has no time zones: local = UTC */
int select(int n, fd_set *r, fd_set *w, fd_set *e, struct timeval *timeout) {
    (void)n; (void)r; (void)w; (void)e;
    if (timeout) myos_sleep_ms((unsigned long)timeout->tv_sec * 1000 + (unsigned long)timeout->tv_usec / 1000);
    return 0;
}

/* ---- process ---- */

pid_t getpid(void) { return (pid_t)__syscall(SYS_GETPID, 0, 0, 0, 0); }
uid_t getuid(void) { return (uid_t)(__syscall(SYS_GETUID, 0, 0, 0, 0) & 0xffffffff); }
uid_t geteuid(void) { return getuid(); }
gid_t getgid(void) { return (gid_t)(__syscall(SYS_GETUID, 0, 0, 0, 0) >> 32); }
gid_t getegid(void) { return getgid(); }
int chmod(const char *path, mode_t mode) { return (int)check(__syscall(SYS_CHMOD, (long)path, (long)strlen(path), mode & 01777, 0)); }
int chown(const char *path, uid_t uid, gid_t gid) {
    return (int)check(__syscall(SYS_CHOWN, (long)path, (long)strlen(path), (long)((unsigned long)(unsigned)uid | (unsigned long)(unsigned)gid << 32), 0));
}
long sysconf(int name) {
    if (name == _SC_NPROCESSORS_ONLN || name == _SC_NPROCESSORS_CONF) return __syscall(SYS_CORES, 0, 0, 0, 0);
    return name == _SC_PAGESIZE ? 4096 : -1;
}
long random(void) { return rand(); }
void srandom(unsigned seed) { srand(seed); }
div_t div(int a, int b) { div_t r = { a / b, a % b }; return r; }
ldiv_t ldiv(long a, long b) { ldiv_t r = { a / b, a % b }; return r; }
int posix_memalign(void **out, size_t align, size_t n) {
    void *p = aligned_alloc(align, n);
    if (!p) return ENOMEM;
    *out = p;
    return 0;
}
ssize_t pread(int fd, void *buf, size_t n, off_t at) {
    long here = lseek(fd, 0, SEEK_CUR);
    if (here < 0 || lseek(fd, at, SEEK_SET) < 0) return -1;
    long r = read(fd, buf, n);
    lseek(fd, here, SEEK_SET);
    return r;
}
ssize_t pwrite(int fd, const void *buf, size_t n, off_t at) {
    long here = lseek(fd, 0, SEEK_CUR);
    if (here < 0 || lseek(fd, at, SEEK_SET) < 0) return -1;
    long r = write(fd, buf, n);
    lseek(fd, here, SEEK_SET);
    return r;
}

/* no system call copies a descriptor yet */
int dup(int fd) { (void)fd; errno = ENOSYS; return -1; }
int dup2(int fd, int to) { (void)fd; (void)to; errno = ENOSYS; return -1; }
