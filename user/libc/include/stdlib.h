#ifndef _STDLIB_H
#define _STDLIB_H
#include <stddef.h>
#define EXIT_SUCCESS 0
#define EXIT_FAILURE 1
#define RAND_MAX 0x7fffffff
void *malloc(size_t n); void *calloc(size_t n, size_t size); void *realloc(void *p, size_t n); void free(void *p);
_Noreturn void exit(int code); _Noreturn void abort(void); int atexit(void (*f)(void));
char *getenv(const char *name); int system(const char *cmd);
double strtod(const char *s, char **end); float strtof(const char *s, char **end);
long double strtold(const char *s, char **end);
long strtol(const char *s, char **end, int base); unsigned long strtoul(const char *s, char **end, int base);
long long strtoll(const char *s, char **end, int base); unsigned long long strtoull(const char *s, char **end, int base);
int atoi(const char *s); long atol(const char *s); double atof(const char *s);
int abs(int x); long labs(long x); long long llabs(long long x);
int rand(void); void srand(unsigned seed);
void qsort(void *base, size_t n, size_t size, int (*cmp)(const void *, const void *));
void *bsearch(const void *key, const void *base, size_t n, size_t size, int (*cmp)(const void *, const void *));
char *realpath(const char *path, char *resolved);
int setenv(const char *name, const char *value, int overwrite); int unsetenv(const char *name);
int mkstemp(char *tmpl); long random(void); void srandom(unsigned seed);
typedef struct { int quot, rem; } div_t; typedef struct { long quot, rem; } ldiv_t;
div_t div(int a, int b); ldiv_t ldiv(long a, long b);
int posix_memalign(void **out, size_t align, size_t n); void *aligned_alloc(size_t align, size_t n);
#endif
