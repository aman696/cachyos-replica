#include <dlfcn.h>
#include <stdio.h>
int main(int argc, char **argv) {
    FILE *f = fopen(argv[1], "r"); char so[128]; FILE *o = fopen("result.txt", "w");
    while (fscanf(f, "%127s", so) == 1) {
        void *h = dlopen(so, RTLD_NOW);
        if (!h) { fprintf(stderr, "dlopen Error: %s\n", dlerror()); return 1; }
        fprintf(o, "%s loaded\n", so); dlclose(h);
    }
    fclose(o); return 0;
}
