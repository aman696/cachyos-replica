/* cachy-trace: record which files on read-only lower filesystems a command opens or executes.
 * Runs INSIDE the offline discovery guest only (needs CAP_SYS_ADMIN); never on the host.
 *
 * Usage: cachy-trace -m LOWER [-m LOWER2 ...] -o OUT [-t TIMEOUT_S] [--stall-ms N] -- CMD [ARGS...]
 *   One FAN_MARK_FILESYSTEM per LOWER (the superblock shared with the overlay's lower layer; ADR 0008).
 *   Events: FAN_OPEN | FAN_OPEN_EXEC. The kernel's bounded queue is kept (no FAN_UNLIMITED_QUEUE), so a
 *   FAN_Q_OVERFLOW event is possible and makes the whole trace INVALID.
 *   --stall-ms delays the first read (used only by the overflow self-test).
 *
 * OUT format (text, one record per line):
 *   CACHY-TRACE 1
 *   P <flags> <path>          flags: O (opened) X (executed); path as reported by the kernel (resolved)
 *   END status=VALID|INVALID reason=<word> events=N paths=M overflow=K dropped=D exit=E elapsed_ms=T
 * Paths containing a newline or not starting with '/' are counted in `dropped` (and make the trace INVALID).
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/fanotify.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define MAXLOWER 8
#define HBITS 18                       /* 262144 slots */
#define MAXPATHS 200000

static char *hpath[1 << HBITS];
static unsigned char hflag[1 << HBITS];
static long npaths, events, overflow, dropped;
static int full;

static uint64_t fnv(const char *s) { uint64_t h = 1469598103934665603ULL; while (*s) { h ^= (unsigned char)*s++; h *= 1099511628211ULL; } return h; }

static void add(const char *p, int f) {
    if (p[0] != '/' || strchr(p, '\n')) { dropped++; return; }
    uint64_t i = fnv(p) & ((1 << HBITS) - 1);
    while (hpath[i]) { if (!strcmp(hpath[i], p)) { hflag[i] |= f; return; } i = (i + 1) & ((1 << HBITS) - 1); }
    if (npaths >= MAXPATHS) { full = 1; return; }
    hpath[i] = strdup(p); hflag[i] = f; npaths++;
}

static long now_ms(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000 + t.tv_nsec / 1000000; }

static void drain(int fd, pid_t self) {
    char buf[1 << 16] __attribute__((aligned(8)));
    for (;;) {
        ssize_t n = read(fd, buf, sizeof buf);
        if (n <= 0) return;
        for (struct fanotify_event_metadata *m = (void *)buf; FAN_EVENT_OK(m, n); m = FAN_EVENT_NEXT(m, n)) {
            events++;
            if (m->mask & FAN_Q_OVERFLOW) { overflow++; continue; }
            if (m->fd < 0) continue;
            if (m->pid != self) {
                char l[64], p[PATH_MAX]; snprintf(l, sizeof l, "/proc/self/fd/%d", m->fd);
                ssize_t k = readlink(l, p, sizeof p - 1);
                if (k > 0) { p[k] = 0; add(p, (m->mask & FAN_OPEN ? 1 : 0) | (m->mask & FAN_OPEN_EXEC ? 2 : 0)); }
                else dropped++;
            }
            close(m->fd);
        }
    }
}

int main(int argc, char **argv) {
    const char *lower[MAXLOWER], *out = NULL; int nl = 0, timeout = 600, stall = 0, i;
    for (i = 1; i < argc && strcmp(argv[i], "--"); i++) {
        if (!strcmp(argv[i], "-m") && i + 1 < argc && nl < MAXLOWER) lower[nl++] = argv[++i];
        else if (!strcmp(argv[i], "-o") && i + 1 < argc) out = argv[++i];
        else if (!strcmp(argv[i], "-t") && i + 1 < argc) timeout = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--stall-ms") && i + 1 < argc) stall = atoi(argv[++i]);
        else { fprintf(stderr, "cachy-trace: bad argument %s\n", argv[i]); return 2; }
    }
    if (!nl || !out || i + 1 >= argc) { fprintf(stderr, "usage: cachy-trace -m LOWER... -o OUT [-t S] -- CMD...\n"); return 2; }
    char **cmd = argv + i + 1;
    FILE *o = fopen(out, "w"); if (!o) { perror(out); return 2; }
    int fd = fanotify_init(FAN_CLASS_NOTIF | FAN_CLOEXEC | FAN_NONBLOCK, O_RDONLY | O_LARGEFILE | O_NOATIME);
    if (fd < 0) { fprintf(o, "CACHY-TRACE 1\nEND status=INVALID reason=init_failed events=0 paths=0 overflow=0 dropped=0 exit=-1 elapsed_ms=0\n"); fclose(o); return 3; }
    for (int k = 0; k < nl; k++)
        if (fanotify_mark(fd, FAN_MARK_ADD | FAN_MARK_FILESYSTEM, FAN_OPEN | FAN_OPEN_EXEC, AT_FDCWD, lower[k])) {
            fprintf(o, "CACHY-TRACE 1\nEND status=INVALID reason=mark_failed events=0 paths=0 overflow=0 dropped=0 exit=-1 elapsed_ms=0\n");
            fclose(o); return 3;
        }
    pid_t self = getpid();
    long t0 = now_ms();
    pid_t c = fork();
    if (c == 0) { setpgid(0, 0); execvp(cmd[0], cmd); _exit(127); }
    setpgid(c, c);
    if (stall > 0) usleep((useconds_t)stall * 1000);
    struct pollfd pf = {fd, POLLIN, 0};
    int status = 0, done = 0, timed_out = 0; long tdone = 0, tlast = 0;
    for (;;) {
        poll(&pf, 1, done ? 10 : 50);
        long before = events;
        drain(fd, self);
        if (events != before) tlast = now_ms();
        if (!done) {
            pid_t w = waitpid(c, &status, WNOHANG);
            if (w == c) { done = 1; tdone = tlast = now_ms(); }
            else if (now_ms() - t0 > (long)timeout * 1000) { kill(-c, SIGKILL); timed_out = 1; }
        } else if (now_ms() - tlast > 50) break;     /* queue quiet for 50 ms after the workload ended */
    }
    drain(fd, self);
    int ex = WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
    const char *reason = overflow ? "queue_overflow" : timed_out ? "timeout" : full ? "too_many_paths" : dropped ? "unusable_paths" : "ok";
    fprintf(o, "CACHY-TRACE 1\n");
    for (long k = 0; k < (1 << HBITS); k++)
        if (hpath[k]) fprintf(o, "P %c%c %s\n", hflag[k] & 1 ? 'O' : '-', hflag[k] & 2 ? 'X' : '-', hpath[k]);
    fprintf(o, "END status=%s reason=%s events=%ld paths=%ld overflow=%ld dropped=%ld exit=%d elapsed_ms=%ld\n",
            strcmp(reason, "ok") ? "INVALID" : "VALID", reason, events, npaths, overflow, dropped, ex, tdone ? tdone - t0 : now_ms() - t0);
    if (fclose(o)) return 3;
    return strcmp(reason, "ok") ? 4 : 0;
}
