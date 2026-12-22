#ifndef _UNISTD_H
#define _UNISTD_H
#include <sys/types.h>
#include <myos.h>
#include <getopt.h>
#define STDIN_FILENO 0
#define STDOUT_FILENO 1
#define STDERR_FILENO 2
#define F_OK 0
#define R_OK 4
#define W_OK 2
#define X_OK 1
#ifndef SEEK_SET
#define SEEK_SET 0
#define SEEK_CUR 1
#define SEEK_END 2
#endif
int access(const char *path, int mode);
int unlink(const char *path);
int rmdir(const char *path);
char *getcwd(char *buf, size_t size);
int chdir(const char *path);
unsigned sleep(unsigned seconds);
int usleep(useconds_t us);
pid_t getpid(void);
uid_t getuid(void);
uid_t geteuid(void); gid_t getgid(void); gid_t getegid(void);
int chown(const char *path, uid_t uid, gid_t gid);
long sysconf(int name);
#define _SC_PAGESIZE 30
#define _SC_PAGE_SIZE 30
#define _SC_NPROCESSORS_CONF 83
#define _SC_NPROCESSORS_ONLN 84
int fsync(int fd);
ssize_t pread(int fd, void *buf, size_t n, off_t at);
ssize_t pwrite(int fd, const void *buf, size_t n, off_t at);
int ftruncate(int fd, off_t length);
int isatty(int fd);
int dup(int fd);
int dup2(int fd, int to);
#endif
