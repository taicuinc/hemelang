#include <cstdlib>

static int tak(int x, int y, int z) {
    if (y < x) {
        return tak(tak(x - 1, y, z), tak(y - 1, z, x), tak(z - 1, x, y));
    }
    return z;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    int n = std::atoi(argv[1]);
    return tak(n, n - 8, n - 16) & 127;
}
