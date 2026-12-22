#ifndef _FCNTL_H
#define _FCNTL_H
#include <sys/types.h>
#include <myos.h>
#define O_EXCL 0x80
#define O_NONBLOCK 0x800
#define O_CLOEXEC 0x80000
#define O_BINARY 0
#define F_GETFL 3
#define F_SETFL 4
int fcntl(int fd, int cmd, ...);
#endif
