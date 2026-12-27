#include <pthread.h>
#include <stdint.h>
#include <unistd.h>
#include "lib.h"

static int job;
static pthread_mutex_t ready_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t ready_cond = PTHREAD_COND_INITIALIZER;
static int ready;

static void *pool_thread(void *unused) {
#if !defined(NO_SPREAD)
    if (job == 1) tz_spread(4);
#endif
    if (job == 2) tz_bump(41);
    pthread_mutex_lock(&ready_lock);
    ready = 1;
    pthread_cond_signal(&ready_cond);
    pthread_mutex_unlock(&ready_lock);
    for (;;) pause();
    return unused;
}

int main(int argc, char **argv) {
    pthread_t thread;
    job = argv[argc - 1][0] - '0';
    pthread_create(&thread, NULL, pool_thread, NULL);
    pthread_mutex_lock(&ready_lock);
    while (!ready) pthread_cond_wait(&ready_cond, &ready_lock);
    pthread_mutex_unlock(&ready_lock);
    return (int)tz_stuck();
}
