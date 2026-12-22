#ifndef _ERRNO_H
#define _ERRNO_H
/* every thread has its own errno */
int *__errno_location(void) __attribute__((const));
#define errno (*__errno_location())
#define EDEADLK 35
#define EPERM 1
#define ENOENT 2
#define EIO 5
#define EBADF 9
#define ENOMEM 12
#define EACCES 13
#define EEXIST 17
#define EISDIR 21
#define EINVAL 22
#define EMFILE 24
#define EFBIG 27
#define ENOSPC 28
#define ESPIPE 29
#define EROFS 30
#define EDOM 33
#define ERANGE 34
#define ENOTEMPTY 39
#define ENOSYS 38
#define EAFNOSUPPORT 97
#define EAGAIN 11
#define EWOULDBLOCK EAGAIN
#define EINTR 4
#define E2BIG 7
#define ENOEXEC 8
#define EFAULT 14
#define EBUSY 16
#define ENOTDIR 20
#define ENFILE 23
#define EPIPE 32
#define ENAMETOOLONG 36
#define EILSEQ 84
#define ETIMEDOUT 110
#define ECONNREFUSED 111
#define EINPROGRESS 115
#define ENOTSUP 95
#define EOPNOTSUPP 95
#define EOVERFLOW 75
#endif
