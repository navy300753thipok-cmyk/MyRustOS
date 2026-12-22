/* sys.c - system call wrappers, program start/exit, and small parts of the C library
   that have little to do on My Rust OS (environment, signals, locale). */
#include <myos.h>
#include <errno.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <signal.h>
#include <locale.h>
#include "lock.h"

/* The kernel returns -errno on failure; C programs expect -1 with errno set. */
static long check(long r) {
    if (r < 0) {
        errno = (int)-r;
        return -1;
    }
    return r;
}

int open(const char *path, int flags, ...) { return (int)check(__syscall(SYS_OPEN, (long)path, (long)strlen(path), flags, 0)); }
int close(int fd) { return (int)check(__syscall(SYS_CLOSE, fd, 0, 0, 0)); }
long read(int fd, void *buf, size_t n) { return check(__syscall(SYS_READ, fd, (long)buf, (long)n, 0)); }
long write(int fd, const void *buf, size_t n) { return check(__syscall(SYS_WRITE_FD, fd, (long)buf, (long)n, 0)); }
long lseek(int fd, long offset, int whence) {
    if (fd <= 2) { errno = ESPIPE; return -1; }
    return check(__syscall(SYS_LSEEK, fd, offset, whence, 0));
}
int isatty(int fd) { return fd <= 2; }
unsigned long myos_uptime_ms(void) { return (unsigned long)__syscall(SYS_UPTIME, 0, 0, 0, 0); }
void myos_sleep_ms(unsigned long ms) { __syscall(SYS_SLEEP, (long)ms, 0, 0, 0); }

/* sbrk: grow the heap. The kernel maps the new pages right away. */
void *sbrk(long increment) {
    static unsigned long end;
    if (!end) end = (unsigned long)__syscall(SYS_BRK, 0, 0, 0, 0);
    unsigned long old = end;
    if (increment == 0) return (void *)old;
    unsigned long want = old + (unsigned long)increment;
    unsigned long got = (unsigned long)__syscall(SYS_BRK, (long)want, 0, 0, 0);
    if (got != want) { errno = ENOMEM; return (void *)-1; }
    end = got;
    return (void *)old;
}

int remove(const char *path) { return (int)check(__syscall(SYS_REMOVE, (long)path, (long)strlen(path), 0, 0)); }
int rename(const char *a, const char *b) {
    return (int)check(__syscall(SYS_RENAME, (long)a, (long)strlen(a), (long)b, (long)strlen(b)));
}

/* ---- start and exit ---- */
int main(int argc, char **argv);
void __stdio_flush_all(void);

static void (*exit_handlers[32])(void);
static int exit_count;
static volatile int exit_lock;

int atexit(void (*f)(void)) {
    __lock(&exit_lock);
    int full = exit_count >= 32;
    if (!full) exit_handlers[exit_count++] = f;
    __unlock(&exit_lock);
    return full ? -1 : 0;
}

_Noreturn void exit(int code) {
    /* two threads in exit: the first one does it, the others wait to be ended (a handler may call exit again) */
    static volatile int exiting;
    int nobody = 0, me = (int)__syscall(SYS_GETTID, 0, 0, 0, 0);
    if (!__atomic_compare_exchange_n(&exiting, &nobody, me, 0, __ATOMIC_ACQUIRE, __ATOMIC_ACQUIRE) && nobody != me)
        for (;;) myos_sleep_ms(1000);
    while (exit_count > 0) exit_handlers[--exit_count]();
    __stdio_flush_all();
    for (int fd = 3; fd < 32; fd++) __syscall(SYS_CLOSE, fd, 0, 0, 0); /* saves files the program left open */
    __syscall(SYS_EXIT, code, 0, 0, 0);
    for (;;) {}
}

_Noreturn void abort(void) {
    fputs("abort() called\n", stderr);
    exit(134);
}

void __assert_fail(const char *expr, const char *file, int line) {
    fprintf(stderr, "assertion failed: %s (%s:%d)\n", expr, file, line);
    abort();
}

/* The kernel gives the whole command line ("lua test.lua 1 2"); split it at spaces.
   "double quotes" keep spaces inside one argument. */
extern unsigned long __program_start_ms;

_Noreturn void __libc_start_main(void) {
    __init_first_thread(); /* before anything that could touch errno */
    static char line[1024];
    __program_start_ms = myos_uptime_ms();
    static char *argv[64];
    long n = __syscall(SYS_ARGS, (long)line, sizeof line - 1, 0, 0);
    if (n < 0) n = 0;
    if (n > (long)sizeof line - 1) n = sizeof line - 1;
    line[n] = 0;
    int argc = 0;
    char *p = line;
    while (*p && argc < 63) {
        while (*p == ' ') p++;
        if (!*p) break;
        if (*p == '"') {
            argv[argc++] = ++p;
            while (*p && *p != '"') p++;
        } else {
            argv[argc++] = p;
            while (*p && *p != ' ') p++;
        }
        if (*p) *p++ = 0;
    }
    if (argc == 0) argv[argc++] = "program";
    argv[argc] = 0;
    /* constructors (C __attribute__((constructor)), C++ globals): user.ld collects them in .init_array */
    extern void (*__init_array_start[])(void), (*__init_array_end[])(void);
    for (void (**f)(void) = __init_array_start; f < __init_array_end; f++) (*f)();
    exit(main(argc, argv));
}

/* ---- things this OS does not have (yet) ---- */
/* the only environment there is: who runs the program and where that person's files are,
   plus what the program itself sets with setenv */
static struct { char name[32], value[256]; } vars[16];
static int find_var(const char *name) {
    for (int i = 0; i < 16; i++) if (vars[i].name[0] && !strcmp(vars[i].name, name)) return i;
    return -1;
}
int setenv(const char *name, const char *value, int overwrite) {
    int i = find_var(name);
    if (i >= 0 && !overwrite) return 0;
    if (!*name || strlen(name) > 31 || strlen(value) > 255) { errno = EINVAL; return -1; }
    for (int k = 0; i < 0 && k < 16; k++) if (!vars[k].name[0]) i = k;
    if (i < 0) { errno = ENOMEM; return -1; }
    strcpy(vars[i].value, value);
    strcpy(vars[i].name, name);
    return 0;
}
int unsetenv(const char *name) { int i = find_var(name); if (i >= 0) vars[i].name[0] = 0; return 0; }
char *getenv(const char *name) {
    static int asked;
    if (!asked) {
        asked = 1;
        char who[300]; /* "tom" 0 "/home/tom" */
        long n = __syscall(SYS_USER, (long)who, sizeof who - 1, 0, 0);
        if (n > 0) {
            who[n] = 0;
            setenv("USER", who, 0);
            setenv("HOME", who + strlen(who) + 1, 0);
        }
    }
    int i = find_var(name);
    return i >= 0 ? vars[i].value : 0;
}
int system(const char *cmd) { return cmd ? -1 : 0; } /* system(NULL) = 0 means "no shell" */
sighandler_t signal(int sig, sighandler_t handler) { (void)sig; (void)handler; return SIG_DFL; }
int raise(int sig) { if (sig == SIGABRT) abort(); return 0; }

static struct lconv c_locale = { ".", "", "" };
char *setlocale(int category, const char *locale) {
    (void)category;
    if (!locale || !*locale || !strcmp(locale, "C") || !strcmp(locale, "POSIX")) return "C";
    return 0;
}
struct lconv *localeconv(void) { return &c_locale; }

/* ---- random numbers (xorshift, not for cryptography) ---- */
static unsigned long rand_state = 88172645463325252UL;
void srand(unsigned seed) { rand_state = seed ? seed : 1; }
int rand(void) {
    unsigned long x = rand_state; /* threads may mix here: still random, and never stuck at 0 */
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    rand_state = x;
    return (int)(x & RAND_MAX);
}
