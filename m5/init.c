/* M5 PID 1 (initramfs) for long-running sessions.
   Disks are found by virtio serial: "base" = read-only OS image (overlay lower), "work" = persistent workspace (ext4, rw),
   "ro-<name>" = extra trusted read-only image at /opt/<name>. OS changes go to a tmpfs upper and vanish at power-off.
   Runs /cachy/agent.sh in a chroot, reaps every orphan, and on exit: TERM/KILL all, sync, unmount the workspace, power off. */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static void die(const char *what) { dprintf(1, "INIT FAIL %s: %s\n", what, strerror(errno)); sync(); reboot(RB_POWER_OFF); for (;;) pause(); }

static int readfile(const char *p, char *buf, size_t n) {
    int fd = open(p, O_RDONLY | O_CLOEXEC); if (fd < 0) return -1;
    ssize_t r = read(fd, buf, n - 1); close(fd); if (r < 0) return -1;
    buf[r] = 0; while (r > 0 && (buf[r - 1] == '\n' || buf[r - 1] == ' ')) buf[--r] = 0; return 0;
}

static int cmdline_get(const char *key, char *out, size_t n) {   /* cachy.key=value */
    char c[4096]; if (readfile("/proc/cmdline", c, sizeof c)) return -1;
    size_t kl = strlen(key);
    for (char *t = strtok(c, " "); t; t = strtok(NULL, " "))
        if (!strncmp(t, key, kl) && t[kl] == '=') { snprintf(out, n, "%s", t + kl + 1); return 0; }
    return -1;
}

static int safe_name(const char *s) {
    if (!*s || strlen(s) > 32 || s[0] == '.') return 0;
    for (; *s; s++) if (!(('a' <= *s && *s <= 'z') || ('0' <= *s && *s <= '9') || *s == '-' || *s == '.' || *s == '_')) return 0;
    return 1;
}

int main(void) {
    if (getpid() != 1) return 2;
    if (mount("devtmpfs", "/dev", "devtmpfs", 0, NULL)) die("mount /dev");
    int fd = open("/dev/console", O_RDWR | O_CLOEXEC); if (fd < 0) fd = open("/dev/ttyS0", O_RDWR | O_CLOEXEC);
    if (fd >= 0) { for (int i = 0; i < 3; i++) dup2(fd, i); if (fd > 2) close(fd); }
    if (mount("proc", "/proc", "proc", 0, NULL)) die("mount /proc");
    mkdir("/sys", 0755);
    if (mount("sysfs", "/sys", "sysfs", 0, NULL)) die("mount /sys");
    int m = open("/overlay.ko.zst", O_RDONLY | O_CLOEXEC);
    if (m < 0 || syscall(SYS_finit_module, m, "", 4 /* MODULE_INIT_COMPRESSED_FILE */)) die("load overlay module");
    close(m);

    char base[64] = "", work[64] = "", ro[8][64], roname[8][40], layers[8][64]; int nro = 0;
    for (int i = 0; i < 8; i++) layers[i][0] = 0;
    DIR *d = opendir("/sys/block"); if (!d) die("open /sys/block");
    for (struct dirent *e; (e = readdir(d));) {
        if (strncmp(e->d_name, "vd", 2)) continue;
        char p[128], serial[64]; snprintf(p, sizeof p, "/sys/block/%s/serial", e->d_name);
        if (readfile(p, serial, sizeof serial)) continue;
        if (!strcmp(serial, "base")) snprintf(base, sizeof base, "/dev/%s", e->d_name);
        else if (!strcmp(serial, "work")) snprintf(work, sizeof work, "/dev/%s", e->d_name);
        else if (!strncmp(serial, "layer-", 6) && serial[6] >= '1' && serial[6] <= '8' && serial[7] == 0) {
            snprintf(layers[serial[6] - '1'], 64, "/dev/%s", e->d_name);
        }
        else if (!strncmp(serial, "ro-", 3) && nro < 8 && safe_name(serial + 3)) {
            snprintf(ro[nro], 64, "/dev/%s", e->d_name); snprintf(roname[nro], 40, "%s", serial + 3); nro++;
        }
    }
    closedir(d);
    if (!*base) { errno = ENODEV; die("no disk with serial 'base'"); }

    char overlay[32] = "1024m", opts[96], host[64] = "cachy-guest";
    cmdline_get("cachy.overlay", overlay, sizeof overlay);
    for (char *p = overlay; *p; p++) if (!strchr("0123456789kmgKMG", *p)) { errno = EINVAL; die("bad cachy.overlay"); }
    if (!cmdline_get("cachy.name", host + 6, sizeof host - 6) && safe_name(host + 6)) memcpy(host, "cachy-", 6); else strcpy(host, "cachy-guest");
    sethostname(host, strlen(host));

    mkdir("/lower", 0755); mkdir("/rw", 0755); mkdir("/newroot", 0755);
    if (mount(base, "/lower", "ext4", MS_RDONLY | MS_NOATIME, NULL)) die("mount base read-only");
    char lowerdir[256] = "";
    for (int i = 7; i >= 0; i--) {
        if (!layers[i][0]) continue;
        char lp[32]; snprintf(lp, sizeof lp, "/layer-%d", i + 1);
        mkdir(lp, 0755);
        if (mount(layers[i], lp, "ext4", MS_RDONLY | MS_NOATIME, NULL)) die("mount layer read-only");
        size_t cur = strlen(lowerdir);
        snprintf(lowerdir + cur, sizeof lowerdir - cur, "%s%s", cur ? ":" : "", lp);
    }
    size_t lcur = strlen(lowerdir);
    snprintf(lowerdir + lcur, sizeof lowerdir - lcur, "%s/lower", lcur ? ":" : "");
    char ovopts[384];
    snprintf(ovopts, sizeof ovopts, "lowerdir=%s,upperdir=/rw/upper,workdir=/rw/work", lowerdir);
    snprintf(opts, sizeof opts, "size=%s,mode=0755", overlay);
    if (mount("tmpfs", "/rw", "tmpfs", 0, opts)) die("mount upper tmpfs");
    mkdir("/rw/upper", 0755); mkdir("/rw/work", 0755);
    if (mount("overlay", "/newroot", "overlay", 0, ovopts)) die("mount overlay");
    mkdir("/newroot/cachy", 0755);
    if (mount("/cachy", "/newroot/cachy", NULL, MS_BIND, NULL)) die("bind /cachy");
    int have_work = 0;
    if (*work) {
        mkdir("/newroot/workspace", 0755);
        char wro[8] = "0"; cmdline_get("cachy.workro", wro, sizeof wro);
        unsigned long wf = MS_NOATIME | (wro[0] == '1' ? MS_RDONLY : 0);
        if (mount(work, "/newroot/workspace", "ext4", wf, wro[0] == '1' ? "noload" : "errors=remount-ro")) die("mount workspace");
        have_work = 1;
    }
    for (int i = 0; i < nro; i++) {
        char p[96]; mkdir("/newroot/opt", 0755); snprintf(p, sizeof p, "/newroot/opt/%s", roname[i]); mkdir(p, 0755);
        if (mount(ro[i], p, "ext4", MS_RDONLY | MS_NOATIME, NULL)) die("mount extra read-only disk");
    }
    if (mount("proc", "/newroot/proc", "proc", 0, NULL)) die("proc in new root");
    if (mount("sysfs", "/newroot/sys", "sysfs", 0, NULL)) die("sysfs in new root");
    if (mount("devtmpfs", "/newroot/dev", "devtmpfs", 0, NULL)) die("devtmpfs in new root");
    mkdir("/newroot/dev/pts", 0755);
    if (mount("devpts", "/newroot/dev/pts", "devpts", 0, "newinstance,ptmxmode=0666,mode=0620")) die("devpts");
    if (mount("tmpfs", "/newroot/tmp", "tmpfs", 0, "size=512m,mode=1777")) die("tmp in new root");

    pid_t c = fork();
    if (c < 0) die("fork agent");
    if (!c) {
        if (chroot("/newroot") || chdir("/")) _exit(126);
        setsid();
        char *const a[] = {"/usr/bin/bash", "--noprofile", "--norc", "/cachy/agent.sh", NULL};
        char *const e[] = {"PATH=/usr/local/bin:/usr/bin", "HOME=/root", "LANG=C.UTF-8", "TERM=dumb", NULL};
        execve(a[0], a, e); _exit(127);
    }
    int st = 0, main_status = -1;
    for (;;) {                                   /* reap everything; stop when the agent exits */
        pid_t w = wait(&st);
        if (w == c) { main_status = WIFEXITED(st) ? WEXITSTATUS(st) : 128 + WTERMSIG(st); break; }
        if (w < 0 && errno == ECHILD) break;
    }
    kill(-1, SIGTERM);
    for (int i = 0; i < 20; i++) {
        pid_t r;
        while ((r = waitpid(-1, NULL, WNOHANG)) > 0) ;
        if (r < 0 && errno == ECHILD) break;          /* exit immediately instead of sleeping full 2s */
        struct timespec t = {0, 100000000}; nanosleep(&t, NULL);
    }
    kill(-1, SIGKILL);
    while (wait(NULL) > 0) ;
    sync();
    int clean = !have_work || umount("/newroot/workspace") == 0;
    if (!clean) { mount(NULL, "/newroot/workspace", NULL, MS_REMOUNT | MS_RDONLY, NULL); sync(); }
    dprintf(1, "CACHY_POWEROFF agent_status=%d workspace_unmounted=%d\n", main_status, clean);
    sync(); reboot(RB_POWER_OFF);
    for (;;) pause();
}
