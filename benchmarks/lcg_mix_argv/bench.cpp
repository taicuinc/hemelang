#include <cstdint>
#include <cstdlib>

static uint32_t lcg_mix(uint32_t n) {
    uint32_t state = 123456789u;
    uint32_t acc = 0;
    for (uint32_t i = 0; i < n; i++) {
        state = state * 1664525u + 1013904223u;
        acc ^= (state ^ ((state >> 16) & 65535u));
    }
    return acc;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    return static_cast<int>(lcg_mix(static_cast<uint32_t>(std::atoi(argv[1]))) & 127u);
}
