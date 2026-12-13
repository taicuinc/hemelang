#include <cstdint>
#include <cstdlib>

static uint32_t sum_below(uint32_t n) {
    uint32_t acc = 0;
    for (uint32_t i = 0; i < n; i++) {
        acc += i;
    }
    return acc;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    return static_cast<int>(sum_below(static_cast<uint32_t>(std::atoi(argv[1]))) & 127u);
}
