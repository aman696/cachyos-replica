#include <math.h>
#include <stdio.h>
#include <string.h>
#include <zlib.h>
int main(int argc, char **argv) {
    const char *s = argc > 1 ? argv[1] : "cachy";
    printf("%lu %.3f\n", crc32(0L, (const unsigned char *)s, strlen(s)), sqrt((double)strlen(s)));
    return 0;
}
