#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static char *build_text(size_t *out_len) {
    const char *seed = "heme-lang-012345";
    size_t len = strlen(seed);
    char *s = (char *)malloc(len + 1);
    memcpy(s, seed, len + 1);
    for (int k = 0; k < 6; k++) {
        char *next = (char *)malloc(len * 2 + 1);
        memcpy(next, s, len);
        memcpy(next + len, s, len);
        next[len * 2] = '\0';
        free(s);
        s = next;
        len *= 2;
    }
    *out_len = len;
    return s;
}

static uint32_t scan_passes(int32_t n) {
    size_t m = 0;
    char *s = build_text(&m);
    uint32_t acc = 0;
    for (int32_t p = 0; p < n; p++) {
        for (size_t i = 0; i < m; i++) {
            acc = acc * 31u + (uint32_t)(unsigned char)s[i];
        }
        if ((p & 15) == 0) {
            char sub[5];
            memcpy(sub, s, 4);
            sub[4] = '\0';
            if (memcmp(sub, "heme", 4) == 0) {
                acc += 1u;
            }
        }
    }
    free(s);
    return acc;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    return (int)(scan_passes(atoi(argv[1])) & 127u);
}
