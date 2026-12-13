#include <stdint.h>
#include <stdlib.h>

static int32_t count_primes(int32_t n) {
    if (n < 2) return 0;
    int32_t *is_prime = (int32_t *)malloc((size_t)n * sizeof(int32_t));
    if (!is_prime) return 0;
    for (int32_t i = 0; i < n; i++) is_prime[i] = 1;
    is_prime[0] = 0;
    is_prime[1] = 0;
    for (int32_t p = 2; p * p < n; p++) {
        if (is_prime[p] == 1) {
            for (int32_t m = p * p; m < n; m += p) {
                is_prime[m] = 0;
            }
        }
    }
    int32_t count = 0;
    for (int32_t i = 2; i < n; i++) {
        count += is_prime[i];
    }
    free(is_prime);
    return count;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    return count_primes(atoi(argv[1])) & 127;
}
