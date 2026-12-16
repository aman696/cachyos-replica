#include "fnv.h"
uint32_t fnv1a32(const unsigned char *p, size_t n, uint32_t h) {
    for (size_t i = 0; i < n; i++) { h ^= p[i]; h *= 16777619u; }
    return h;
}
