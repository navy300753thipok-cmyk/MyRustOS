/* malloc.c - memory allocator for user programs.
   Memory comes from the kernel in big pieces with sbrk (system call brk).
   - Small blocks (up to 1 KiB) use 64 size classes of 16 bytes: freeing puts the block on the list of its class,
     the next malloc of that size takes it back right away (Lua makes many small objects, this keeps it fast).
   - Bigger blocks use one free list sorted by address; neighbours are merged when freed.
   Every block has a 16-byte header in front with its size, so free() knows how big it is. */
#include <stdlib.h>
#include <string.h>
#include <myos.h>
#include <stdint.h>
#include "lock.h"

/* one lock for the whole allocator: the public functions take it, take()/give() below expect it to be held */
static volatile int heap_lock;

typedef struct Block {
    size_t size;          /* bytes after the header */
    struct Block *next;   /* next free block (only while free) */
} Block;

#define HEADER 16
#define SMALL_LIMIT 1024
#define CLASSES (SMALL_LIMIT / 16)

static Block *small[CLASSES + 1];
static Block *large;      /* sorted by address */
static char *top, *limit; /* unused rest of the last piece from sbrk */

static size_t round16(size_t n) { return (n + 15) & ~(size_t)15; }

static Block *carve(size_t size) {
    if ((size_t)(limit - top) < size + HEADER) {
        size_t want = size + HEADER > 256 * 1024 ? size + HEADER : 256 * 1024;
        char *p = sbrk((long)round16(want));
        if (p == (char *)-1) return 0;
        if (p != limit) top = p; /* not next to the old piece: start fresh (old rest is lost, rare) */
        limit = p + round16(want);
    }
    Block *b = (Block *)top;
    b->size = size;
    top += size + HEADER;
    return b;
}

static void *take(size_t n) {
    if (n == 0) n = 1;
    if (n > (size_t)1 << 40) return 0;
    size_t size = round16(n);
    Block *b;
    if (size <= SMALL_LIMIT) {
        size_t c = size / 16;
        if ((b = small[c])) {
            small[c] = b->next;
            return (char *)b + HEADER;
        }
    } else {
        Block **link = &large;
        for (; *link; link = &(*link)->next) {
            b = *link;
            if (b->size < size) continue;
            if (b->size >= size + HEADER + SMALL_LIMIT) {
                /* big enough to split: the rest stays in the list */
                Block *rest = (Block *)((char *)b + HEADER + size);
                rest->size = b->size - size - HEADER;
                rest->next = b->next;
                *link = rest;
                b->size = size;
            } else {
                *link = b->next;
            }
            return (char *)b + HEADER;
        }
    }
    b = carve(size);
    return b ? (char *)b + HEADER : 0;
}

static void give(void *p) {
    Block *b = (Block *)((char *)p - HEADER);
    if (b->size <= SMALL_LIMIT) {
        b->next = small[b->size / 16];
        small[b->size / 16] = b;
        return;
    }
    Block *prev = 0, *cur = large;
    while (cur && cur < b) prev = cur, cur = cur->next;
    b->next = cur;
    if (prev) prev->next = b; else large = b;
    if (cur && (char *)b + HEADER + b->size == (char *)cur) { /* merge with the block after */
        b->size += HEADER + cur->size;
        b->next = cur->next;
    }
    if (prev && (char *)prev + HEADER + prev->size == (char *)b) { /* and with the block before */
        prev->size += HEADER + b->size;
        prev->next = b->next;
    }
}

void *malloc(size_t n) {
    __lock(&heap_lock);
    void *p = take(n);
    __unlock(&heap_lock);
    return p;
}

void free(void *p) {
    if (!p) return;
    __lock(&heap_lock);
    give(p);
    __unlock(&heap_lock);
}

void *calloc(size_t n, size_t size) {
    if (size && n > (size_t)-1 / size) return 0;
    void *p = malloc(n * size);
    if (p) memset(p, 0, n * size);
    return p;
}

void *realloc(void *p, size_t n) {
    if (!p) return malloc(n);
    if (n == 0) { free(p); return 0; }
    Block *b = (Block *)((char *)p - HEADER);
    if (b->size >= n) return p; /* already big enough */
    void *q = malloc(n);
    if (!q) return 0;
    memcpy(q, p, b->size);
    free(p);
    return q;
}

/* aligned_alloc: blocks are already 16-byte aligned; for more, take a bigger block and split off the
   front part as its own free block, so the aligned part is a normal block that free() understands. */
void *aligned_alloc(size_t align, size_t n) {
    if (align <= 16) return malloc(n);
    size_t size = round16(n ? n : 1);
    __lock(&heap_lock);
    char *p = take(size + align + HEADER + 16);
    if (!p) { __unlock(&heap_lock); return 0; }
    Block *b = (Block *)(p - HEADER);
    size_t total = b->size;
    uintptr_t at = ((uintptr_t)p + HEADER + 16 + align - 1) & ~(uintptr_t)(align - 1);
    size_t gap = at - (uintptr_t)p;              /* >= HEADER + 16, a multiple of 16 */
    Block *front = b;
    front->size = gap - HEADER;                  /* front part: data from p to the new header */
    Block *aligned = (Block *)(at - HEADER);
    aligned->size = total - gap;
    give(p);                                     /* give the front part back */
    __unlock(&heap_lock);
    return (void *)at;
}
