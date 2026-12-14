#include <stdint.h>
#include <stdlib.h>

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    int64_t n = atoll(argv[1]);
    int32_t *xs = (int32_t *)malloc((size_t)n * sizeof(int32_t));
    if (!xs) return 2;
    xs[0] = 7;
    xs[n - 1] = 9;
    return xs[0] + xs[n - 1];
}
