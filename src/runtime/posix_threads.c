// Parallel work shared by Darwin and hosted x86-64 Linux.
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <sys/types.h>
#include <unistd.h>

typedef void (*Worker)(int, int, void *);
struct Work {
    _Atomic int64_t next;
    int64_t end, chunk;
    Worker run;
    void *env;
};

// A slot belongs to one lexical task from publication until its matching
// await. The caller owns the capture frame and keeps it live through join.
// All slot transitions are under the pool mutex.
struct Task {
    Worker run;
    void *env;
    struct Task *next;
    int done;
};

// Parallel Heme bodies are pure. Only the calling thread can start a new
// epoch, and recursive par_map calls execute inline on the current worker.
// Keep workers and their thread-local allocators alive between epochs.
// Some default pthread stacks are too small for deep Heme recursion.
static struct {
    pthread_mutex_t mutex;
    pthread_cond_t ready, done;
    struct Work *work;
    struct Task slots[32], *queue;
    uint64_t epoch;
    pid_t owner;
    int threads, pending;
} pool = {
    .mutex = PTHREAD_MUTEX_INITIALIZER,
    .ready = PTHREAD_COND_INITIALIZER,
    .done = PTHREAD_COND_INITIALIZER
};
static _Thread_local int inside_dispatch;

static void run_chunks(struct Work *work) {
    inside_dispatch = 1;
    for (;;) {
        int64_t start = atomic_fetch_add_explicit(&work->next, work->chunk, memory_order_relaxed);
        if (start >= work->end) break;
        int64_t end = start + work->chunk;
        work->run(start, end < work->end ? end : work->end, work->env);
    }
    inside_dispatch = 0;
}

static void *worker_main(void *unused) {
    (void)unused;
    uint64_t seen = 0;
    pthread_mutex_lock(&pool.mutex);
    for (;;) {
        while (pool.epoch == seen && !pool.queue)
            pthread_cond_wait(&pool.ready, &pool.mutex);
        // An epoch needs all workers to acknowledge it before the caller
        // can release its frame. Give that barrier priority over queued jobs.
        if (pool.epoch == seen) {
            struct Task *job = pool.queue;
            pool.queue = job->next;
            pthread_mutex_unlock(&pool.mutex);
            inside_dispatch = 1;
            job->run(0, 1, job->env);
            inside_dispatch = 0;
            pthread_mutex_lock(&pool.mutex);
            job->done = 1;
            pthread_cond_signal(&pool.done);
            continue;
        }
        seen = pool.epoch;
        struct Work *work = pool.work;
        pthread_mutex_unlock(&pool.mutex);
        run_chunks(work);
        pthread_mutex_lock(&pool.mutex);
        if (--pool.pending == 0) pthread_cond_signal(&pool.done);
    }
}

int heme_rt_detect_cpus(void) {
    long cores = sysconf(_SC_NPROCESSORS_ONLN);
    return cores < 1 ? 1 : cores > 32 ? 32 : (int)cores;
}

static void start_workers(void) {
    pool.owner = getpid();
    int cores = heme_rt_detect_cpus();
    if (cores <= 1) return;
    pthread_attr_t attr;
    if (pthread_attr_init(&attr)) return;
    if (!pthread_attr_setstacksize(&attr, 8 * 1024 * 1024) &&
        !pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED)) {
        while (pool.threads + 1 < cores) {
            pthread_t worker;
            if (pthread_create(&worker, &attr, worker_main, NULL)) break;
            ++pool.threads;
        }
    }
    pthread_attr_destroy(&attr);
}

void *heme_rt_async_start(Worker fn, void *env) {
    if (!inside_dispatch) {
        if (!pool.owner) start_workers();
        if (pool.threads && pool.owner == getpid()) {
            pthread_mutex_lock(&pool.mutex);
            for (int i = 0; i < pool.threads; ++i) {
                struct Task *job = &pool.slots[i];
                if (job->run) continue;
                *job = (struct Task){fn, env, pool.queue, 0};
                pool.queue = job;
                pthread_cond_signal(&pool.ready);
                pthread_mutex_unlock(&pool.mutex);
                return job;
            }
            pthread_mutex_unlock(&pool.mutex);
        }
    }
    // Nested calls, saturation, a fork or no workers. Make progress locally.
    fn(0, 1, env);
    return NULL;
}

void heme_rt_async_join(void *opaque) {
    struct Task *job = opaque;
    if (!job) return;
    pthread_mutex_lock(&pool.mutex);
    while (!job->done) pthread_cond_wait(&pool.done, &pool.mutex);
    *job = (struct Task){0};
    pthread_mutex_unlock(&pool.mutex);
}

void heme_rt_par_dispatch(int start, int end, Worker fn, void *env) {
    int64_t n = (int64_t)end - start;
    if (n <= 0) return;
    if (inside_dispatch || n == 1) { fn(start, end, env); return; }
    if (!pool.owner) start_workers();
    // A forked child inherits no worker threads. Never wait for them.
    if (!pool.threads || pool.owner != getpid()) { fn(start, end, env); return; }
    int64_t chunks = (pool.threads + 1) * 8;
    struct Work work = {start, end, (n + chunks - 1) / chunks, fn, env};
    pthread_mutex_lock(&pool.mutex);
    pool.work = &work;
    pool.pending = pool.threads;
    ++pool.epoch;
    pthread_cond_broadcast(&pool.ready);
    pthread_mutex_unlock(&pool.mutex);
    run_chunks(&work);
    pthread_mutex_lock(&pool.mutex);
    while (pool.pending) pthread_cond_wait(&pool.done, &pool.mutex);
    pool.work = NULL;
    pthread_mutex_unlock(&pool.mutex);
}
