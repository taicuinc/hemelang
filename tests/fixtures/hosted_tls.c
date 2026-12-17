#include <stdio.h>
#include <stdlib.h>

static _Thread_local int calls;
static void finish(void) { puts("hosted exit"); }

int hosted_probe(void) {
    if (!calls && atexit(finish)) return -1;
    return ++calls;
}
