/* tally FILE: prints "lines words bytes fnv1a32-hex" */
#include <ctype.h>
#include <stdio.h>
#include <string.h>
#include "fnv.h"
int main(int argc, char **argv) {
    if (argc != 2) { fprintf(stderr, "usage: tally FILE\n"); return 2; }
    FILE *f = fopen(argv[1], "rb");
    if (!f) { perror(argv[1]); return 1; }
    unsigned char buf[4096]; size_t n; long lines = 0, words = 0, bytes = 0; int inword = 0;
    uint32_t h = 2166136261u;
    while ((n = fread(buf, 1, sizeof buf, f)) > 0) {
        h = fnv1a32(buf, n, h); bytes += (long)n;
        for (size_t i = 0; i < n; i++) {
            if (buf[i] == '\n') lines++;
            if (isspace(buf[i])) inword = 0; else if (!inword) { inword = 1; words++; }
        }
    }
    fclose(f);
    printf("%ld %ld %ld %08x\n", lines, words, bytes, h);
    return 0;
}
