#include <cstdint>
#include <cstdlib>
#include <string>

static uint32_t concat_work(int32_t n) {
    const std::string prefix = "heme::";
    const std::string even = "bench-even";
    const std::string odd = "bench-odd!";
    uint32_t acc = 0;
    for (int32_t i = 0; i < n; i++) {
        const std::string &suffix = ((i & 1) == 0) ? even : odd;
        std::string joined = prefix + suffix;
        std::string mid = joined.substr(6, 5);
        if (mid == "bench") {
            acc += static_cast<uint32_t>(static_cast<unsigned char>(joined[static_cast<size_t>(i & 15)]));
        }
    }
    return acc;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    return static_cast<int>(concat_work(std::atoi(argv[1])) & 127u);
}
