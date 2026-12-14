#include <stdint.h>
#include <stdlib.h>
#include <time.h>

static int64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000000000ll + ts.tv_nsec;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    int32_t n = atoi(argv[1]);
    int64_t prev = 0;
    int32_t ok = 0;
    for (int32_t i = 0; i < n; i++) {
        int64_t cur = now_ns();
        if (cur >= prev) ok += 1;
        prev = cur;
    }
    return ok & 127;
}
