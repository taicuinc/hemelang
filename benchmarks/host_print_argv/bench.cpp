#include <stdint.h>
#include <stdlib.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    int32_t n = atoi(argv[1]);
    for (int32_t i = 0; i < n; i++) {
        (void)!write(1, "x", 1);
    }
    return n & 127;
}
