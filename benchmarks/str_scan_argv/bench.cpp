#include <cstdint>
#include <cstdlib>
#include <string>

static std::string build_text() {
    std::string s = "heme-lang-012345";
    for (int k = 0; k < 6; k++) {
        s = s + s;
    }
    return s;
}

static uint32_t scan_passes(int32_t n) {
    std::string s = build_text();
    size_t m = s.size();
    uint32_t acc = 0;
    for (int32_t p = 0; p < n; p++) {
        for (size_t i = 0; i < m; i++) {
            acc = acc * 31u + static_cast<uint32_t>(static_cast<unsigned char>(s[i]));
        }
        if ((p & 15) == 0) {
            if (s.substr(0, 4) == "heme") {
                acc += 1u;
            }
        }
    }
    return acc;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    return static_cast<int>(scan_passes(std::atoi(argv[1])) & 127u);
}
