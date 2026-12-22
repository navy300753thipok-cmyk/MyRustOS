#ifndef _SCHED_H
#define _SCHED_H
struct sched_param { int sched_priority; };
#define SCHED_OTHER 0
int sched_yield(void);
#endif
