/* lock.h - locks used inside the C library, and the data each thread owns (not for programs) */
#ifndef LIBC_LOCK_H
#define LIBC_LOCK_H
#include <myos.h>

#define PTHREAD_KEYS 64

/* Thread control block. Register fs points at it, so %fs:0 (the first field) is "my own data".
   __thread variables lie right below it (the layout the x86-64 ABI asks for). */
struct __thread_data {
    struct __thread_data *self;
    int errno_value;
    volatile int alive;          /* the kernel writes 0 here and wakes us when the thread has ended */
    volatile int state;          /* 0 joinable, 1 detached, 2 being joined */
    int tid;
    void *(*start)(void *);
    void *argument, *result;
    void *block;                 /* stack + TLS + this struct, one malloc block (0 for the first thread) */
    struct __thread_data *next;  /* list of detached threads whose memory can be freed once they ended */
    void *keys[PTHREAD_KEYS];
};

static inline struct __thread_data *__self(void) {
    struct __thread_data *t;
    __asm__("mov %%fs:0, %0" : "=r"(t));
    return t;
}

/* futex lock: 0 free, 1 taken, 2 taken and somebody sleeps. No system call unless threads really collide. */
static inline void __lock_wait(volatile int *l, int c) {
    /* the owner may be running on another core and about to finish: look for a moment before sleeping */
    for (int i = 0; i < 100 && c == 1; i++) {
        __builtin_ia32_pause();
        c = 0;
        if (__atomic_compare_exchange_n(l, &c, 1, 0, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED)) return;
    }
    if (c != 2) c = __atomic_exchange_n(l, 2, __ATOMIC_ACQUIRE);
    while (c != 0) {
        __syscall(SYS_FUTEX_WAIT, (long)l, 2, -1, 0);
        c = __atomic_exchange_n(l, 2, __ATOMIC_ACQUIRE);
    }
}
static inline void __lock(volatile int *l) {
    int c = 0;
    if (!__atomic_compare_exchange_n(l, &c, 1, 0, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED)) __lock_wait(l, c);
}
static inline void __unlock(volatile int *l) {
    if (__atomic_exchange_n(l, 0, __ATOMIC_RELEASE) == 2) __syscall(SYS_FUTEX_WAKE, (long)l, 1, 0, 0);
}
void __init_first_thread(void);
#endif
