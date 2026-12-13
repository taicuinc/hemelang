#include <cstdint>
#include <cstdlib>
#include <vector>

static uint32_t sum_slice(const std::vector<int32_t> &xs) {
    uint32_t acc = 0;
    for (int32_t v : xs) {
        acc += static_cast<uint32_t>(v);
    }
    return acc;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    int32_t n = std::atoi(argv[1]);
    std::vector<int32_t> xs(static_cast<size_t>(n), 0);
    for (int32_t i = 0; i < n; i++) {
        xs[static_cast<size_t>(i)] = (i & 7) + 1;
    }
    return static_cast<int>(sum_slice(xs) & 127u);
}
