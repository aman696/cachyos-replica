#ifndef FNV_H
#define FNV_H
#include <stddef.h>
#include <stdint.h>
uint32_t fnv1a32(const unsigned char *p, size_t n, uint32_t h);
#endif
