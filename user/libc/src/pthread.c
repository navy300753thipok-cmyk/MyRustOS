/* pthread.c - threads for C programs on My Rust OS.

   The kernel only knows three things: start a thread, end it, and "futex": sleep while a number in
   memory has a given value / wake whoever sleeps on that address. Everything else is built from that here.

   Memory of one thread, one malloc block:   [ stack ......... | __thread variables | struct __thread_data ]
                                               grows down <--                         ^ register fs         */
#include <errno.h>
#include <pthread.h>
#include <semaphore.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include "lock.h"

#define DEFAULT_STACK (256 * 1024)
#define TLS_ALIGN 64UL

/* user.ld: start of the __thread variables with a value, their size, size of the zeroed ones */
extern const unsigned long __tls_info[3];

static size_t tls_size(void) {
    size_t data = (__tls_info[1] + TLS_ALIGN - 1) & -TLS_ALIGN;
    return (data + __tls_info[2] + TLS_ALIGN - 1) & -TLS_ALIGN;
}

/* put a thread's __thread variables and control block at the end of a zeroed area; end is 64-byte aligned */
static struct __thread_data *lay_out(char *end) {
    struct __thread_data *t = (void *)(((uintptr_t)end - sizeof *t) & -TLS_ALIGN);
    if (__tls_info[1]) memcpy((char *)t - tls_size(), (const void *)__tls_info[0], __tls_info[1]);
    t->self = t;
    return t;
}

void __init_first_thread(void) {
    /* malloc may set errno, which already needs fs: start with a plain control block */
    static struct __thread_data early;
    early.self = &early;
    __syscall(SYS_SET_TLS, (long)&early, 0, 0, 0);
    size_t n = (tls_size() + sizeof(struct __thread_data) + 2 * TLS_ALIGN) & -TLS_ALIGN;
    char *area = aligned_alloc(TLS_ALIGN, n);
    if (!area) abort();
    memset(area, 0, n);
    struct __thread_data *t = lay_out(area + n);
    t->alive = 1;
    t->tid = (int)__syscall(SYS_GETTID, 0, 0, 0, 0);
    __syscall(SYS_SET_TLS, (long)t, 0, 0, 0);
}

int *__errno_location(void) { return &__self()->errno_value; }

/* ---- start and end ---- */

static volatile int dead_lock;
static struct __thread_data *dead; /* detached threads: may still be running their last instructions */

static void free_dead(void) {
    __lock(&dead_lock);
    struct __thread_data **link = &dead, *t;
    while ((t = *link)) {
        if (__atomic_load_n(&t->alive, __ATOMIC_ACQUIRE)) { link = &t->next; continue; }
        *link = t->next;
        free(t->block);
    }
    __unlock(&dead_lock);
}

static void add_dead(struct __thread_data *t) {
    __lock(&dead_lock);
    t->next = dead;
    dead = t;
    __unlock(&dead_lock);
}

static void (*key_destructors[PTHREAD_KEYS])(void *);
static unsigned char key_used[PTHREAD_KEYS];
static volatile int key_lock;

static void run_destructors(struct __thread_data *t) {
    for (int round = 0; round < 4; round++) { /* a destructor may set another key: a few rounds, like POSIX says */
        int again = 0;
        for (int i = 0; i < PTHREAD_KEYS; i++) {
            void *value = t->keys[i];
            if (!value || !key_destructors[i]) continue;
            t->keys[i] = 0;
            key_destructors[i](value);
            again = 1;
        }
        if (!again) break;
    }
}

_Noreturn void pthread_exit(void *result) {
    struct __thread_data *t = __self();
    t->result = result;
    run_destructors(t);
    if (!t->block) {
        /* the first thread: the program goes on until the last other thread is gone */
        while (__syscall(SYS_THREAD_COUNT, 0, 0, 0, 0) > 1) myos_sleep_ms(10);
        exit(0);
    }
    for (;;) __syscall(SYS_THREAD_EXIT, 0, 0, 0, 0);
}

static _Noreturn void thread_main(struct __thread_data *t) {
    t->tid = (int)__syscall(SYS_GETTID, 0, 0, 0, 0);
    pthread_exit(t->start(t->argument));
}

int pthread_create(pthread_t *out, const pthread_attr_t *a, void *(*start)(void *), void *arg) {
    free_dead();
    size_t stack = a && a->stack ? a->stack : DEFAULT_STACK;
    size_t rest = tls_size() + sizeof(struct __thread_data) + 2 * TLS_ALIGN;
    /* plain malloc: lay_out does the 64-byte alignment itself (aligned_alloc would leave a small
       piece behind every time, and thousands of threads would use up the memory) */
    size_t n = (stack + rest + 15) & -16UL;
    char *block = malloc(n);
    if (!block) return EAGAIN;
    memset(block + n - rest, 0, rest);
    struct __thread_data *t = lay_out(block + n);
    t->block = block;
    t->start = start;
    t->argument = arg;
    t->state = a && a->detached;
    /* rsp must be 8 (mod 16) at the first instruction of a function, as if it had just been called */
    unsigned long top = (((unsigned long)t - tls_size()) & -16UL) - 8;
    unsigned long table[5] = { (unsigned long)thread_main, top, (unsigned long)t, (unsigned long)t, (unsigned long)&t->alive };
    int detached = t->state;
    long id = __syscall(SYS_THREAD_CREATE, (long)table, 0, 0, 0);
    if (id < 0) { free(block); return id == -ENOMEM ? EAGAIN : (int)-id; }
    /* do not touch *t from here on: a thread that detached itself may already be gone, memory and all */
    if (out) *out = t;
    if (detached) add_dead(t);
    return 0;
}

int pthread_join(pthread_t t, void **result) {
    if (t == __self()) return EDEADLK;
    int joinable = 0;
    if (!__atomic_compare_exchange_n(&t->state, &joinable, 2, 0, __ATOMIC_ACQ_REL, __ATOMIC_RELAXED)) return EINVAL;
    int alive;
    while ((alive = __atomic_load_n(&t->alive, __ATOMIC_ACQUIRE))) __syscall(SYS_FUTEX_WAIT, (long)&t->alive, alive, -1, 0);
    if (result) *result = t->result;
    free(t->block);
    return 0;
}

int pthread_detach(pthread_t t) {
    int joinable = 0;
    if (!__atomic_compare_exchange_n(&t->state, &joinable, 1, 0, __ATOMIC_ACQ_REL, __ATOMIC_RELAXED)) return EINVAL;
    if (t->block) add_dead(t);
    return 0;
}

pthread_t pthread_self(void) { return __self(); }
int pthread_equal(pthread_t a, pthread_t b) { return a == b; }
int sched_yield(void) { __syscall(SYS_YIELD, 0, 0, 0, 0); return 0; }

int pthread_attr_init(pthread_attr_t *a) { a->stack = DEFAULT_STACK; a->detached = 0; return 0; }
int pthread_attr_destroy(pthread_attr_t *a) { (void)a; return 0; }
int pthread_attr_setstacksize(pthread_attr_t *a, size_t n) { if (n < PTHREAD_STACK_MIN) return EINVAL; a->stack = n; return 0; }
int pthread_attr_getstacksize(const pthread_attr_t *a, size_t *n) { *n = a->stack; return 0; }
int pthread_attr_setdetachstate(pthread_attr_t *a, int d) { a->detached = d != 0; return 0; }
int pthread_attr_getdetachstate(const pthread_attr_t *a, int *d) { *d = a->detached; return 0; }

/* ---- waiting with a deadline ---- */

/* milliseconds left until an absolute time, rounded up; 0 = already over */
static long ms_left(const struct timespec *until, clockid_t clock) {
    struct timespec now;
    clock_gettime(clock, &now);
    long long ns = (long long)(until->tv_sec - now.tv_sec) * 1000000000LL + (until->tv_nsec - now.tv_nsec);
    return ns <= 0 ? 0 : (long)((ns + 999999) / 1000000);
}
static int bad_time(const struct timespec *t) { return t->tv_nsec < 0 || t->tv_nsec >= 1000000000L; }

/* ---- mutex ---- */

int pthread_mutexattr_init(pthread_mutexattr_t *a) { a->type = 0; return 0; }
int pthread_mutexattr_destroy(pthread_mutexattr_t *a) { (void)a; return 0; }
int pthread_mutexattr_settype(pthread_mutexattr_t *a, int type) { if (type < 0 || type > 2) return EINVAL; a->type = type; return 0; }
int pthread_mutexattr_gettype(const pthread_mutexattr_t *a, int *type) { *type = a->type; return 0; }
int pthread_mutex_init(pthread_mutex_t *m, const pthread_mutexattr_t *a) {
    m->lock = 0; m->type = a ? a->type : 0; m->owner = 0; m->count = 0;
    return 0;
}
int pthread_mutex_destroy(pthread_mutex_t *m) { return m->lock ? EBUSY : 0; }

/* recursive / error checking: do we hold it already? (only we can write our own name there, so no race) */
static int held(pthread_mutex_t *m, int *answer, int busy) {
    if (m->type == PTHREAD_MUTEX_NORMAL || __atomic_load_n(&m->owner, __ATOMIC_RELAXED) != __self()) return 0;
    if (m->type == PTHREAD_MUTEX_RECURSIVE) { m->count++; *answer = 0; } else *answer = busy;
    return 1;
}
static int taken(pthread_mutex_t *m) {
    if (m->type != PTHREAD_MUTEX_NORMAL) { __atomic_store_n(&m->owner, __self(), __ATOMIC_RELAXED); m->count = 1; }
    return 0;
}
int pthread_mutex_lock(pthread_mutex_t *m) {
    int r;
    if (held(m, &r, EDEADLK)) return r;
    __lock(&m->lock);
    return taken(m);
}
int pthread_mutex_trylock(pthread_mutex_t *m) {
    int r, c = 0;
    if (held(m, &r, EBUSY)) return r;
    if (!__atomic_compare_exchange_n(&m->lock, &c, 1, 0, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED)) return EBUSY;
    return taken(m);
}
int pthread_mutex_timedlock(pthread_mutex_t *m, const struct timespec *until) {
    int r = pthread_mutex_trylock(m);
    if (r != EBUSY) return r;
    if (held(m, &r, EDEADLK)) return r;
    if (bad_time(until)) return EINVAL;
    while (__atomic_exchange_n(&m->lock, 2, __ATOMIC_ACQUIRE) != 0) {
        long ms = ms_left(until, CLOCK_REALTIME);
        if (!ms) return ETIMEDOUT;
        __syscall(SYS_FUTEX_WAIT, (long)&m->lock, 2, ms, 0);
    }
    return taken(m);
}
int pthread_mutex_unlock(pthread_mutex_t *m) {
    if (m->type != PTHREAD_MUTEX_NORMAL) {
        if (__atomic_load_n(&m->owner, __ATOMIC_RELAXED) != __self()) return EPERM;
        if (--m->count) return 0;
        __atomic_store_n(&m->owner, 0, __ATOMIC_RELAXED);
    }
    __unlock(&m->lock);
    return 0;
}

/* ---- condition variable: sequence changes at every signal, waiters sleep while it is unchanged ---- */

int pthread_condattr_init(pthread_condattr_t *a) { a->clock = CLOCK_REALTIME; return 0; }
int pthread_condattr_destroy(pthread_condattr_t *a) { (void)a; return 0; }
int pthread_condattr_setclock(pthread_condattr_t *a, clockid_t clock) { a->clock = (int)clock; return 0; }
int pthread_cond_init(pthread_cond_t *c, const pthread_condattr_t *a) {
    c->sequence = c->waiters = 0; c->clock = a ? a->clock : CLOCK_REALTIME;
    return 0;
}
int pthread_cond_destroy(pthread_cond_t *c) { (void)c; return 0; }

static int cond_wait(pthread_cond_t *c, pthread_mutex_t *m, long ms) {
    if (m->type != PTHREAD_MUTEX_NORMAL && m->owner != __self()) return EPERM;
    __atomic_fetch_add(&c->waiters, 1, __ATOMIC_SEQ_CST);
    int seen = __atomic_load_n(&c->sequence, __ATOMIC_SEQ_CST); /* read while we still hold the mutex */
    int depth = m->count;                                     /* recursive: give it up completely */
    if (m->type != PTHREAD_MUTEX_NORMAL) m->count = 1;
    pthread_mutex_unlock(m);
    long r = __syscall(SYS_FUTEX_WAIT, (long)&c->sequence, seen, ms, 0);
    __atomic_fetch_sub(&c->waiters, 1, __ATOMIC_SEQ_CST);
    pthread_mutex_lock(m);
    if (m->type != PTHREAD_MUTEX_NORMAL) m->count = depth;
    return r == -ETIMEDOUT ? ETIMEDOUT : 0;
}
int pthread_cond_wait(pthread_cond_t *c, pthread_mutex_t *m) { return cond_wait(c, m, -1); }
int pthread_cond_timedwait(pthread_cond_t *c, pthread_mutex_t *m, const struct timespec *until) {
    if (bad_time(until)) return EINVAL;
    long ms = ms_left(until, (clockid_t)c->clock);
    return ms ? cond_wait(c, m, ms) : ETIMEDOUT;
}
static int cond_wake(pthread_cond_t *c, long n) {
    __atomic_fetch_add(&c->sequence, 1, __ATOMIC_SEQ_CST);
    if (__atomic_load_n(&c->waiters, __ATOMIC_SEQ_CST)) __syscall(SYS_FUTEX_WAKE, (long)&c->sequence, n, 0, 0);
    return 0;
}
int pthread_cond_signal(pthread_cond_t *c) { return cond_wake(c, 1); }
int pthread_cond_broadcast(pthread_cond_t *c) { return cond_wake(c, 0x7fffffff); }

/* ---- read/write lock: many readers or one writer; a waiting writer goes before new readers ---- */

int pthread_rwlock_init(pthread_rwlock_t *l, const pthread_rwlockattr_t *a) { (void)a; memset(l, 0, sizeof *l); return 0; }
int pthread_rwlock_destroy(pthread_rwlock_t *l) { return l->readers || l->writer ? EBUSY : 0; }
int pthread_rwlock_rdlock(pthread_rwlock_t *l) {
    pthread_mutex_lock(&l->lock);
    while (l->writer || l->writers_waiting) pthread_cond_wait(&l->changed, &l->lock);
    l->readers++;
    return pthread_mutex_unlock(&l->lock);
}
int pthread_rwlock_tryrdlock(pthread_rwlock_t *l) {
    pthread_mutex_lock(&l->lock);
    int busy = l->writer || l->writers_waiting;
    if (!busy) l->readers++;
    pthread_mutex_unlock(&l->lock);
    return busy ? EBUSY : 0;
}
int pthread_rwlock_wrlock(pthread_rwlock_t *l) {
    pthread_mutex_lock(&l->lock);
    l->writers_waiting++;
    while (l->writer || l->readers) pthread_cond_wait(&l->changed, &l->lock);
    l->writers_waiting--;
    l->writer = 1;
    return pthread_mutex_unlock(&l->lock);
}
int pthread_rwlock_trywrlock(pthread_rwlock_t *l) {
    pthread_mutex_lock(&l->lock);
    int busy = l->writer || l->readers;
    if (!busy) l->writer = 1;
    pthread_mutex_unlock(&l->lock);
    return busy ? EBUSY : 0;
}
int pthread_rwlock_unlock(pthread_rwlock_t *l) {
    pthread_mutex_lock(&l->lock);
    if (l->writer) l->writer = 0; else if (l->readers) l->readers--;
    if (!l->readers) pthread_cond_broadcast(&l->changed);
    return pthread_mutex_unlock(&l->lock);
}

/* ---- barrier: everybody waits until the last one arrives ---- */

int pthread_barrier_init(pthread_barrier_t *b, const pthread_barrierattr_t *a, unsigned n) {
    (void)a;
    if (!n) return EINVAL;
    memset(b, 0, sizeof *b);
    b->needed = n;
    return 0;
}
int pthread_barrier_destroy(pthread_barrier_t *b) {
    pthread_mutex_lock(&b->lock); /* wait for the last thread to leave pthread_barrier_wait */
    pthread_mutex_unlock(&b->lock);
    return 0;
}
int pthread_barrier_wait(pthread_barrier_t *b) {
    pthread_mutex_lock(&b->lock);
    unsigned round = b->round;
    int last = ++b->arrived == b->needed;
    if (last) {
        b->arrived = 0;
        b->round++;
        pthread_cond_broadcast(&b->changed);
    } else {
        while (round == b->round) pthread_cond_wait(&b->changed, &b->lock);
    }
    pthread_mutex_unlock(&b->lock);
    return last ? PTHREAD_BARRIER_SERIAL_THREAD : 0;
}

/* ---- spin lock (sleeps when it has to wait: with one CPU, spinning only delays the owner) ---- */

int pthread_spin_init(pthread_spinlock_t *l, int shared) { (void)shared; *l = 0; return 0; }
int pthread_spin_destroy(pthread_spinlock_t *l) { (void)l; return 0; }
int pthread_spin_lock(pthread_spinlock_t *l) { __lock(l); return 0; }
int pthread_spin_unlock(pthread_spinlock_t *l) { __unlock(l); return 0; }
int pthread_spin_trylock(pthread_spinlock_t *l) {
    int c = 0;
    return __atomic_compare_exchange_n(l, &c, 1, 0, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED) ? 0 : EBUSY;
}

/* ---- once and per-thread keys ---- */

int pthread_once(pthread_once_t *once, void (*f)(void)) { /* 0 never, 1 running, 2 done */
    int c = 0;
    if (__atomic_load_n(once, __ATOMIC_ACQUIRE) == 2) return 0;
    if (__atomic_compare_exchange_n(once, &c, 1, 0, __ATOMIC_ACQUIRE, __ATOMIC_ACQUIRE)) {
        f();
        __atomic_store_n(once, 2, __ATOMIC_RELEASE);
        __syscall(SYS_FUTEX_WAKE, (long)once, 0x7fffffff, 0, 0);
        return 0;
    }
    while (__atomic_load_n(once, __ATOMIC_ACQUIRE) != 2) __syscall(SYS_FUTEX_WAIT, (long)once, 1, -1, 0);
    return 0;
}
int pthread_key_create(pthread_key_t *key, void (*destructor)(void *)) {
    int r = EAGAIN;
    __lock(&key_lock);
    for (unsigned i = 0; i < PTHREAD_KEYS; i++)
        if (!key_used[i]) { key_used[i] = 1; key_destructors[i] = destructor; *key = i; r = 0; break; }
    __unlock(&key_lock);
    return r;
}
int pthread_key_delete(pthread_key_t key) {
    if (key >= PTHREAD_KEYS || !key_used[key]) return EINVAL;
    __lock(&key_lock);
    key_used[key] = 0;
    key_destructors[key] = 0;
    __unlock(&key_lock);
    return 0;
}
void *pthread_getspecific(pthread_key_t key) { return key < PTHREAD_KEYS ? __self()->keys[key] : 0; }
int pthread_setspecific(pthread_key_t key, const void *value) {
    if (key >= PTHREAD_KEYS || !key_used[key]) return EINVAL;
    __self()->keys[key] = (void *)value;
    return 0;
}

/* ---- semaphore: a counter that never goes below zero ---- */

int sem_init(sem_t *s, int shared, unsigned value) { (void)shared; s->value = (int)value; s->waiters = 0; return 0; }
int sem_destroy(sem_t *s) { (void)s; return 0; }
int sem_getvalue(sem_t *s, int *value) { *value = s->value; return 0; }
int sem_trywait(sem_t *s) {
    int v = __atomic_load_n(&s->value, __ATOMIC_RELAXED);
    while (v > 0)
        if (__atomic_compare_exchange_n(&s->value, &v, v - 1, 0, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED)) return 0;
    errno = EAGAIN;
    return -1;
}
static int sem_block(sem_t *s, const struct timespec *until) {
    while (sem_trywait(s)) {
        long ms = until ? ms_left(until, CLOCK_REALTIME) : -1;
        if (!ms) { errno = ETIMEDOUT; return -1; }
        __atomic_fetch_add(&s->waiters, 1, __ATOMIC_SEQ_CST);
        __syscall(SYS_FUTEX_WAIT, (long)&s->value, 0, ms, 0);
        __atomic_fetch_sub(&s->waiters, 1, __ATOMIC_SEQ_CST);
    }
    return 0;
}
int sem_wait(sem_t *s) { return sem_block(s, 0); }
int sem_timedwait(sem_t *s, const struct timespec *until) {
    if (bad_time(until)) { errno = EINVAL; return -1; }
    return sem_block(s, until);
}
int sem_post(sem_t *s) {
    __atomic_fetch_add(&s->value, 1, __ATOMIC_SEQ_CST);
    if (__atomic_load_n(&s->waiters, __ATOMIC_SEQ_CST)) __syscall(SYS_FUTEX_WAKE, (long)&s->value, 1, 0, 0);
    return 0;
}
