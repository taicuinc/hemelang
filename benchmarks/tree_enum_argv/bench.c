#include <stdint.h>
#include <stdlib.h>

typedef struct Tree {
    int tag;
    int32_t leaf;
    struct Tree *left;
    struct Tree *right;
} Tree;

static Tree *build(int32_t depth) {
    Tree *t = (Tree *)malloc(sizeof(Tree));
    if (depth == 0) {
        t->tag = 0;
        t->leaf = 1;
        t->left = t->right = 0;
    } else {
        t->tag = 1;
        t->left = build(depth - 1);
        t->right = build(depth - 1);
    }
    return t;
}

static int32_t sum_tree(Tree *t) {
    if (t->tag == 0) return t->leaf;
    return sum_tree(t->left) + sum_tree(t->right);
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    int32_t depth = atoi(argv[1]);
    return sum_tree(build(depth)) & 127;
}
