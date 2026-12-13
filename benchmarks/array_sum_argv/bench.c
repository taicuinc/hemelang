#include <stdint.h>
#include <stdlib.h>

static uint32_t sum_slice(const int32_t *xs, int32_t n) {
    uint32_t acc = 0;
    for (int32_t i = 0; i < n; i++) {
        acc += (uint32_t)xs[i];
    }
    return acc;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    int32_t n = atoi(argv[1]);
    int32_t *xs = (int32_t *)malloc((size_t)n * sizeof(int32_t));
    if (!xs) return 1;
    for (int32_t i = 0; i < n; i++) {
        xs[i] = (i & 7) + 1;
    }
    uint32_t acc = sum_slice(xs, n);
    free(xs);
    return (int)(acc & 127u);
}
