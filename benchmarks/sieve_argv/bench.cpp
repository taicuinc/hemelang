#include <cstdint>
#include <cstdlib>
#include <vector>

static int32_t count_primes(int32_t n) {
    if (n < 2) return 0;
    std::vector<int32_t> is_prime(static_cast<size_t>(n), 1);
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
    return count;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    return count_primes(std::atoi(argv[1])) & 127;
}
