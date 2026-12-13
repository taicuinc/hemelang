#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static uint32_t concat_work(int32_t n) {
    const char *prefix = "heme::";
    size_t plen = 6;
    uint32_t acc = 0;
    for (int32_t i = 0; i < n; i++) {
        const char *suffix = ((i & 1) == 0) ? "bench-even" : "bench-odd!";
        size_t slen = 10;
        char *joined = (char *)malloc(plen + slen + 1);
        memcpy(joined, prefix, plen);
        memcpy(joined + plen, suffix, slen);
        joined[plen + slen] = '\0';

        char *mid = (char *)malloc(6);
        memcpy(mid, joined + 6, 5);
        mid[5] = '\0';

        if (memcmp(mid, "bench", 5) == 0) {
            acc += (uint32_t)(unsigned char)joined[i & 15];
        }
        free(mid);
        free(joined);
    }
    return acc;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    return (int)(concat_work(atoi(argv[1])) & 127u);
}
