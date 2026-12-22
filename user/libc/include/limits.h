#ifndef _MYOS_LIMITS_H
#define _MYOS_LIMITS_H
#include_next <limits.h>
#define PATH_MAX 256
#define NAME_MAX 64
#define SSIZE_MAX LONG_MAX
#define IOV_MAX 16
#endif
