/* M6.1 pre-M6.2 check: which fanotify marks see file accesses made through OverlayFS?
 * Runs inside a cachy guest as root. Never run on the host.
 * Usage: fanotify_probe LOWER_MNT OUTDIR -- CMD [ARGS...]
 * Groups: g1 = FAN_MARK_FILESYSTEM on LOWER_MNT (same ext4 superblock as the overlay lower layer)
 *         g2 = FAN_MARK_FILESYSTEM on "/" (overlay superblock)
 *         g3 = FAN_MARK_MOUNT on "/" (overlay mount)
 * Events: FAN_OPEN | FAN_OPEN_EXEC | FAN_ACCESS. Writes OUTDIR/gN.txt lines "FLAGS PATH" (O=open X=exec A=access),
 * unique per group, events from the probe itself excluded. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/fanotify.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define NG 3
#define MAXP 20000
static char *paths[NG][MAXP];
static int flags[NG][MAXP], np[NG];
static long events[NG], overflow[NG];

static void add(int g, const char *p, int f) {
    for (int i = 0; i < np[g]; i++) if (!strcmp(paths[g][i], p)) { flags[g][i] |= f; return; }
    if (np[g] < MAXP) { paths[g][np[g]] = strdup(p); flags[g][np[g]++] = f; }
}

static void drain(int g, int fd, pid_t self) {
    char buf[65536] __attribute__((aligned(8)));
    for (;;) {
        ssize_t n = read(fd, buf, sizeof buf);
        if (n <= 0) return;
        for (struct fanotify_event_metadata *m = (void *)buf; FAN_EVENT_OK(m, n); m = FAN_EVENT_NEXT(m, n)) {
            events[g]++;
            if (m->mask & FAN_Q_OVERFLOW) { overflow[g]++; continue; }
            if (m->fd >= 0) {
                if (m->pid != self) {
                    char l[64], p[PATH_MAX]; snprintf(l, sizeof l, "/proc/self/fd/%d", m->fd);
                    ssize_t k = readlink(l, p, sizeof p - 1);
                    if (k > 0) { p[k] = 0; add(g, p, (m->mask & FAN_OPEN ? 1 : 0) | (m->mask & FAN_OPEN_EXEC ? 2 : 0) | (m->mask & FAN_ACCESS ? 4 : 0)); }
                }
                close(m->fd);
            }
        }
    }
}

int main(int argc, char **argv) {
    if (argc < 5 || strcmp(argv[3], "--")) { fprintf(stderr, "usage: %s LOWER_MNT OUTDIR -- CMD...\n", argv[0]); return 2; }
    unsigned mask = FAN_OPEN | FAN_OPEN_EXEC | FAN_ACCESS;
    struct { unsigned int how; const char *path; const char *name; } mk[NG] = {
        {FAN_MARK_FILESYSTEM, argv[1], "lower-filesystem"}, {FAN_MARK_FILESYSTEM, "/", "overlay-filesystem"},
        {FAN_MARK_MOUNT, "/", "overlay-mount"}};
    int fd[NG];
    for (int g = 0; g < NG; g++) {
        fd[g] = fanotify_init(FAN_CLASS_NOTIF | FAN_CLOEXEC | FAN_NONBLOCK | FAN_UNLIMITED_QUEUE, O_RDONLY | O_LARGEFILE);
        if (fd[g] < 0) { printf("PROBE g%d init failed: %s\n", g + 1, strerror(errno)); return 1; }
        if (fanotify_mark(fd[g], FAN_MARK_ADD | mk[g].how, mask, AT_FDCWD, mk[g].path)) {
            printf("PROBE g%d %s mark failed: %s\n", g + 1, mk[g].name, strerror(errno)); close(fd[g]); fd[g] = -1;
        } else printf("PROBE g%d %s mark ok\n", g + 1, mk[g].name);
    }
    fflush(stdout);
    pid_t self = getpid(), c = fork();
    if (c == 0) { execvp(argv[4], argv + 4); _exit(127); }
    struct pollfd pf[NG]; int status = 0, done = 0;
    for (int g = 0; g < NG; g++) { pf[g].fd = fd[g]; pf[g].events = POLLIN; }
    struct timespec t0; clock_gettime(CLOCK_MONOTONIC, &t0);
    for (;;) {
        poll(pf, NG, 100);
        for (int g = 0; g < NG; g++) if (fd[g] >= 0) drain(g, fd[g], self);
        if (!done && waitpid(c, &status, WNOHANG) == c) { done = 1; clock_gettime(CLOCK_MONOTONIC, &t0); }
        if (done) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t);
            if ((t.tv_sec - t0.tv_sec) * 1000 + (t.tv_nsec - t0.tv_nsec) / 1000000 > 300) break; }
    }
    for (int g = 0; g < NG; g++) {
        char p[PATH_MAX]; snprintf(p, sizeof p, "%s/g%d.txt", argv[2], g + 1);
        FILE *f = fopen(p, "w"); if (!f) { perror(p); return 1; }
        for (int i = 0; i < np[g]; i++)
            fprintf(f, "%c%c%c %s\n", flags[g][i] & 1 ? 'O' : '-', flags[g][i] & 2 ? 'X' : '-', flags[g][i] & 4 ? 'A' : '-', paths[g][i]);
        fclose(f);
        printf("PROBE g%d %s: %ld events, %d unique paths, %ld overflows\n", g + 1, mk[g].name, events[g], np[g], overflow[g]);
    }
    printf("PROBE workload exit %d\n", WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status));
    return 0;
}
