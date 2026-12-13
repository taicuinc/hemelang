#include <cstdlib>

static int fib(int n) {
    return n < 2 ? n : fib(n - 1) + fib(n - 2);
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    return fib(std::atoi(argv[1])) & 127;
}
