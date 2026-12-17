// Exercise the actual POSIX worker runtime, including nested dispatch and
// completion while an ordinary parallel epoch also needs every worker.
#include "../../src/runtime/posix_threads.c"
#include <sched.h>
#include <time.h>

struct Signal { _Atomic int started, ack; };
static void handshake(int start, int end, void *arg) {
    struct Signal *s = arg;
    if (start != 0 || end != 1) _exit(2);
    atomic_store(&s->started, 1);
    while (!atomic_load(&s->ack)) sched_yield();
}

static void fill(int start, int end, void *arg) {
    int *a = arg;
    for (int i = start; i < end; i++) a[i] = i + 1;
}

static void nested(int start, int end, void *arg) {
    if (start != 0 || end != 1) _exit(3);
    heme_rt_par_dispatch(0, 8, fill, arg);
}

int main(void) {
    alarm(20);
    int data[64][8], epoch[129];
    void *jobs[64];
    heme_rt_par_dispatch(0, 129, fill, epoch);
    if (pool.threads) {
        struct Signal s = {0};
        void *job = heme_rt_async_start(handshake, &s);
        if (!job) return 4;
        while (!atomic_load(&s.started)) sched_yield();
        atomic_store(&s.ack, 1);
        heme_rt_async_join(job);
    }
    for (int i = 0; i < 256; ++i) {
        for (int j = 0; j < 64; ++j) {
            for (int k = 0; k < 8; ++k) data[j][k] = 0;
            jobs[j] = heme_rt_async_start(nested, data[j]);
        }
        heme_rt_par_dispatch(0, 129, fill, epoch);
        for (int j = 63; j >= 0; --j) {
            heme_rt_async_join(jobs[j]);
            for (int k = 0; k < 8; ++k)
                if (data[j][k] != k+1) return 5;
        }
        for (int k = 0; k < 129; ++k) {
            if (epoch[k] != k+1) return 6;
            epoch[k] = 0;
        }
    }
    return 0;
}
