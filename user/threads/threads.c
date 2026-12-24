/* threads.c - tests for pthread on My Rust OS.
   threads          run every test
   threads crash    one thread reads address 0: the whole program must end, the OS must not
   threads badptr   one thread gives the kernel a bad address: same
   threads exit     a thread calls exit(5) while others work and sleep
   threads hang     never ends (try Ctrl+C)
   threads speed    the same work with 1, 2, 4 ... threads: shows what more CPU cores bring */
#include <errno.h>
#include <math.h>
#include <pthread.h>
#include <semaphore.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <myos.h>

#define N 8
static int failures;
static void check(const char *name, int ok) {
    printf("%s  %s\n", ok ? "PASS" : "FAIL", name);
    if (!ok) failures++;
}
static void run(void *(*f)(void *), int n) {
    pthread_t t[64];
    for (int i = 0; i < n; i++)
        if (pthread_create(&t[i], 0, f, (void *)(long)i)) { printf("FAIL  pthread_create\n"); exit(1); }
    for (int i = 0; i < n; i++) pthread_join(t[i], 0);
}

/* 1. all threads add to one number */
#define ADDS 1000000
static pthread_mutex_t mutex = PTHREAD_MUTEX_INITIALIZER;
static volatile long with_mutex, no_lock;
static long atomic_sum;
static void *add_mutex(void *a) { for (int i = 0; i < ADDS; i++) { pthread_mutex_lock(&mutex); with_mutex++; pthread_mutex_unlock(&mutex); } return a; }
static void *add_atomic(void *a) { for (int i = 0; i < ADDS; i++) __atomic_fetch_add(&atomic_sum, 1, __ATOMIC_RELAXED); return a; }
static void *add_wrong(void *a) { for (int i = 0; i < ADDS; i++) { long v = no_lock; for (volatile int k = 0; k < 20; k++) {} no_lock = v + 1; } return a; }

/* 2. what each thread owns: errno, __thread variables, floating point registers */
static __thread int zeroed;
static __thread long preset = 1234;
static __thread char big[300];
static int private_bad;
static void *private_data(void *a) {
    long id = (long)a + 1;
    int bad = zeroed != 0 || preset != 1234 || big[299] != 0;
    double sum = 0, expect = 0;
    for (int i = 0; i < 300; i++) {
        zeroed = (int)id * 7; preset = id * 11; errno = (int)id; big[i] = (char)id;
        sum = 0;
        for (int k = 1; k < 500; k++) sum += sin(k * (double)id) / k;
        if (i == 0) expect = sum;
        if (i % 20 == 0) sched_yield();
        bad |= zeroed != id * 7 || preset != id * 11 || errno != id || big[i] != (char)id || sum != expect;
    }
    if (bad) __atomic_fetch_add(&private_bad, 1, __ATOMIC_RELAXED);
    return 0;
}

/* 3. queue: producers and consumers with condition variables */
#define ITEMS 20000
static pthread_cond_t not_empty = PTHREAD_COND_INITIALIZER, not_full = PTHREAD_COND_INITIALIZER;
static int queue[16], queued, head, taken;
static long queue_sum;
static void *producer(void *a) {
    for (int i = 1; i <= ITEMS; i++) {
        pthread_mutex_lock(&mutex);
        while (queued == 16) pthread_cond_wait(&not_full, &mutex);
        queue[(head + queued++) % 16] = i;
        pthread_cond_signal(&not_empty);
        pthread_mutex_unlock(&mutex);
    }
    return a;
}
static void *consumer(void *a) {
    for (;;) {
        pthread_mutex_lock(&mutex);
        while (!queued && taken < 4 * ITEMS) pthread_cond_wait(&not_empty, &mutex);
        if (taken == 4 * ITEMS) { pthread_mutex_unlock(&mutex); return a; }
        queue_sum += queue[head];
        head = (head + 1) % 16;
        queued--;
        if (++taken == 4 * ITEMS) pthread_cond_broadcast(&not_empty);
        pthread_cond_signal(&not_full);
        pthread_mutex_unlock(&mutex);
    }
}
static void *queue_worker(void *a) { return (long)a % 2 ? consumer(a) : producer(a); }

/* 4. barrier, read/write lock, semaphore */
static pthread_barrier_t barrier;
static int stage[N], barrier_bad, serial;
static void *barrier_test(void *a) {
    long id = (long)a;
    for (int r = 1; r <= 500; r++) {
        stage[id] = r;
        if (pthread_barrier_wait(&barrier) == PTHREAD_BARRIER_SERIAL_THREAD) __atomic_fetch_add(&serial, 1, __ATOMIC_RELAXED);
        for (int i = 0; i < N; i++) if (stage[i] != r) barrier_bad = 1;
        pthread_barrier_wait(&barrier);
    }
    return 0;
}
static pthread_rwlock_t rw = PTHREAD_RWLOCK_INITIALIZER;
static volatile long left, right;
static int rw_bad;
static void *rw_test(void *a) {
    for (int i = 0; i < 5000; i++) {
        if ((long)a % 4 == 0) { pthread_rwlock_wrlock(&rw); left++; if (i % 50 == 0) sched_yield(); right++; pthread_rwlock_unlock(&rw); }
        else { pthread_rwlock_rdlock(&rw); if (left != right) rw_bad = 1; pthread_rwlock_unlock(&rw); }
    }
    return 0;
}
static sem_t slots;
static int inside, most, sem_bad;
static void *sem_test(void *a) {
    for (int i = 0; i < 300; i++) {
        sem_wait(&slots);
        int now = __atomic_add_fetch(&inside, 1, __ATOMIC_SEQ_CST);
        if (now > 3) sem_bad = 1;
        if (now > most) most = now;
        sched_yield();
        __atomic_sub_fetch(&inside, 1, __ATOMIC_SEQ_CST);
        sem_post(&slots);
    }
    return a;
}

/* 5. malloc from all threads: nobody may get memory somebody else still uses */
static int malloc_bad;
static void *malloc_test(void *a) {
    unsigned seed = (unsigned)(long)a * 7919 + 1;
    unsigned char *p[64] = {0};
    size_t n[64] = {0};
    for (int i = 0; i < 20000; i++) {
        seed = seed * 1103515245 + 12345;
        int k = seed >> 16 & 63;
        for (size_t j = 0; j < n[k]; j += 61) if (p[k][j] != (unsigned char)((long)a * 16 + k)) malloc_bad = 1;
        n[k] = (seed >> 8) % (i % 10 ? 200 : 5000) + 1;
        p[k] = i % 3 ? (free(p[k]), malloc(n[k])) : realloc(p[k], n[k]);
        if (!p[k]) { malloc_bad = 1; return 0; }
        memset(p[k], (int)((long)a * 16 + k), n[k]);
    }
    for (int k = 0; k < 64; k++) free(p[k]);
    return 0;
}

/* 6. small things */
static pthread_once_t once = PTHREAD_ONCE_INIT;
static int once_count, destroyed;
static void once_work(void) { once_count++; myos_sleep_ms(20); }
static pthread_key_t key;
static void destroy(void *v) { __atomic_fetch_add(&destroyed, (int)(long)v, __ATOMIC_RELAXED); }
static void *small_things(void *a) {
    pthread_once(&once, once_work);
    if (once_count != 1) return (void *)1;
    pthread_setspecific(key, (void *)((long)a + 1));
    return pthread_getspecific(key) == (void *)((long)a + 1) ? 0 : (void *)1;
}
static void *square(void *a) { return (void *)((long)a * (long)a); }
static void *exits_early(void *a) { (void)a; pthread_exit((void *)77); }
static void *detached_work(void *a) { __atomic_fetch_add((int *)a, 1, __ATOMIC_SEQ_CST); return 0; }
static void *self_detach(void *a) { pthread_detach(pthread_self()); return detached_work(a); }
static void *write_file(void *a) {
    char name[24], text[24], back[24] = "";
    sprintf(name, "thr%ld.tmp", (long)a);
    for (int i = 0; i < 20; i++) {
        sprintf(text, "%ld-%d", (long)a, i);
        FILE *f = fopen(name, "w");
        if (!f) return (void *)1;
        fputs(text, f); fclose(f);
        f = fopen(name, "r");
        if (!f || !fgets(back, sizeof back, f) || strcmp(text, back)) return (void *)1;
        fclose(f);
    }
    remove(name);
    return 0;
}

/* programs that end in unusual ways */
static void *sleeper(void *a) { for (;;) myos_sleep_ms(1000); return a; }
static void *spinner(void *a) { for (;;) {} return a; }
static void *waiter(void *a) { static sem_t never; sem_wait(&never); return a; }
static void *crasher(void *a) { myos_sleep_ms(300); return (void *)(long)*(volatile int *)a; }
static void *bad_pointer(void *a) { myos_sleep_ms(300); return (void *)write(1, (void *)0x400030000000, 100); }
static void *exiter(void *a) { (void)a; myos_sleep_ms(300); exit(5); }

static int parts;
static long steps = 10000000;
static double part_sum[64];
static void *work(void *a) {
    double sum = 0;
    for (long i = (long)a; i < steps; i += parts) sum += 1.0 / ((double)i * i + 1);
    part_sum[(long)a] = sum;
    return 0;
}
static int speed(void) {
    long cores = sysconf(_SC_NPROCESSORS_ONLN);
    unsigned long one = 0;
    printf("%ld CPU cores\n", cores);
    /* our clock moves in 10 ms steps: make the work long enough (over half a second) to measure */
    for (parts = 1; one < 600; steps *= 2) {
        unsigned long start = myos_uptime_ms();
        run(work, 1);
        one = myos_uptime_ms() - start;
    }
    for (parts = 1; parts <= 2 * cores && parts <= 32; parts *= 2) {
        unsigned long start = myos_uptime_ms();
        run(work, parts);
        unsigned long ms = myos_uptime_ms() - start;
        double sum = 0;
        for (int i = 0; i < parts; i++) sum += part_sum[i];
        if (parts == 1) one = ms;
        printf("%2d threads: %5lu ms  %.2fx  (sum %.9f)\n", parts, ms, (double)one / (ms ? ms : 1), sum);
    }
    return 0;
}

int main(int argc, char **argv) {
    if (argc > 1 && !strcmp(argv[1], "speed")) return speed();
    if (argc > 1) {
        void *(*last)(void *) = !strcmp(argv[1], "crash") ? crasher : !strcmp(argv[1], "badptr") ? bad_pointer
                              : !strcmp(argv[1], "exit") ? exiter : sleeper;
        void *(*all[])(void *) = { sleeper, spinner, waiter, spinner, last };
        pthread_t t[5];
        for (int i = 0; i < 5; i++) pthread_create(&t[i], 0, all[i], 0);
        printf("5 threads started\n");
        pthread_join(t[4], 0);
        return 0;
    }
    unsigned long start = myos_uptime_ms();
    run(add_mutex, N);
    printf("      %d threads x %d: %ld in %lu ms\n", N, ADDS, with_mutex, myos_uptime_ms() - start);
    check("mutex: no addition lost", with_mutex == (long)N * ADDS);
    run(add_atomic, N);
    check("atomic add", atomic_sum == (long)N * ADDS);
    run(add_wrong, N);
    printf("      without a lock: %ld of %ld (losing some is expected)\n", no_lock, (long)N * ADDS);
    run(private_data, N);
    check("errno, __thread and floating point are private", !private_bad);
    run(queue_worker, N);
    check("condition variables: queue", queue_sum == 4L * ITEMS * (ITEMS + 1) / 2 && taken == 4 * ITEMS);
    pthread_barrier_init(&barrier, 0, N);
    run(barrier_test, N);
    check("barrier", !barrier_bad && serial >= 500);
    run(rw_test, N);
    check("read/write lock", !rw_bad && left == 10000);
    sem_init(&slots, 0, 3);
    run(sem_test, N);
    check("semaphore: 3 at a time", !sem_bad && most > 1 && inside == 0);
    run(malloc_test, N);
    check("malloc/realloc/free from all threads", !malloc_bad);

    pthread_t t[N];
    void *r;
    long bad = 0;
    pthread_key_create(&key, destroy);
    for (long i = 0; i < N; i++) pthread_create(&t[i], 0, small_things, (void *)i);
    for (int i = 0; i < N; i++) { pthread_join(t[i], &r); bad |= (long)r; }
    check("pthread_once, keys and destructors", !bad && destroyed == N * (N + 1) / 2);
    for (long i = 0; i < 3000; i++) {
        if (pthread_create(&t[0], 0, i % 100 ? square : exits_early, (void *)i)) { bad = 1; printf("create %ld failed\n", i); break; }
        pthread_join(t[0], &r);
        if ((long)r != (i % 100 ? i * i : 77)) bad = 1;
    }
    check("3000 threads one after another", !bad);
    int count = 0, wanted = 0;
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
    for (int i = 0; i < 500; i++) {
        int e;
        while ((e = pthread_create(&t[0], i % 2 ? &attr : 0, i % 2 ? detached_work : self_detach, &count)) == EAGAIN) myos_sleep_ms(10);
        wanted += !e;
    }
    for (int i = 0; i < 200 && __atomic_load_n(&count, __ATOMIC_SEQ_CST) < wanted; i++) myos_sleep_ms(10);
    check("500 detached threads", count == 500);
    static pthread_t many[1024];
    int made = 0;
    static sem_t go;
    while (made < 1024 && !pthread_create(&many[made], 0, (void *(*)(void *))sem_wait, &go)) made++;
    int over = made == 1024 ? 0 : pthread_create(&t[0], 0, square, 0);
    for (int i = 0; i < made; i++) sem_post(&go);
    for (int i = 0; i < made; i++) pthread_join(many[i], 0);
    printf("      %d threads at the same time, one more: %s\n", made, over ? strerror(over) : "ok");
    check("thread limit gives an error, not a crash", made == 767 && over == EAGAIN);

    pthread_mutexattr_t ma;
    pthread_mutex_t rec, chk;
    pthread_mutexattr_init(&ma);
    pthread_mutexattr_settype(&ma, PTHREAD_MUTEX_RECURSIVE);
    pthread_mutex_init(&rec, &ma);
    pthread_mutexattr_settype(&ma, PTHREAD_MUTEX_ERRORCHECK);
    pthread_mutex_init(&chk, &ma);
    bad = pthread_mutex_lock(&rec) || pthread_mutex_lock(&rec) || pthread_mutex_unlock(&rec) || pthread_mutex_unlock(&rec) || pthread_mutex_unlock(&rec) != EPERM;
    bad |= pthread_mutex_lock(&chk) || pthread_mutex_lock(&chk) != EDEADLK || pthread_mutex_trylock(&chk) != EBUSY || pthread_mutex_unlock(&chk);
    check("recursive and error checking mutex", !bad);
    struct timespec until;
    pthread_cond_t never = PTHREAD_COND_INITIALIZER;
    clock_gettime(CLOCK_REALTIME, &until);
    until.tv_nsec += 250000000;
    if (until.tv_nsec >= 1000000000) { until.tv_nsec -= 1000000000; until.tv_sec++; }
    start = myos_uptime_ms();
    pthread_mutex_lock(&mutex);
    int e = pthread_cond_timedwait(&never, &mutex, &until);
    pthread_mutex_unlock(&mutex);
    unsigned long waited = myos_uptime_ms() - start;
    printf("      timed wait of 250 ms took %lu ms\n", waited);
    check("pthread_cond_timedwait", e == ETIMEDOUT && waited >= 240 && waited <= 400);
    for (long i = 0; i < N; i++) pthread_create(&t[i], 0, write_file, (void *)i);
    for (bad = 0, e = 0; e < N; e++) { pthread_join(t[e], &r); bad |= (long)r; }
    check("files from all threads", !bad);
    printf(failures ? "%d TESTS FAILED\n" : "all tests passed\n", failures);
    return failures != 0;
}
