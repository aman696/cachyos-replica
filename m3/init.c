/* M3 PID 1 (initramfs). Read-only ext4 base on /dev/vda + disposable tmpfs upper -> overlay root.
   The initramfs /work (project, restored state, staged repo, test script) is bind-mounted into the new root.
   Runs /work/test.sh in a chroot, reports writable-layer growth, powers off. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

static void die(const char *what) { dprintf(1, "INIT FAIL %s: %s\nVM_TEST_FAIL\n", what, strerror(errno)); sync(); reboot(RB_POWER_OFF); for (;;) pause(); }
static long long used(const char *p) { struct statfs s; if (statfs(p, &s)) return -1; return (long long)(s.f_blocks - s.f_bfree) * s.f_bsize; }

int main(void) {
    if (getpid() != 1) return 2;
    mount("devtmpfs", "/dev", "devtmpfs", 0, NULL);
    int fd = open("/dev/console", O_RDWR); if (fd < 0) fd = open("/dev/ttyS0", O_RDWR);
    if (fd >= 0) for (int i = 0; i < 3; i++) dup2(fd, i);
    if (mount("proc", "/proc", "proc", 0, NULL)) die("mount /proc");
    sethostname("cachy-guest", 11);
    int m = open("/overlay.ko.zst", O_RDONLY | O_CLOEXEC);
    if (m < 0 || syscall(SYS_finit_module, m, "", 4 /* MODULE_INIT_COMPRESSED_FILE */)) die("load overlay module");
    close(m);
    mkdir("/lower", 0755); mkdir("/rw", 0755); mkdir("/newroot", 0755);
    if (mount("/dev/vda", "/lower", "ext4", MS_RDONLY | MS_NOATIME, NULL)) die("mount base /dev/vda read-only");
    if (mount("tmpfs", "/rw", "tmpfs", 0, "size=1024m,mode=0755")) die("mount upper tmpfs");
    mkdir("/rw/upper", 0755); mkdir("/rw/work", 0755);
    if (mount("overlay", "/newroot", "overlay", 0, "lowerdir=/lower,upperdir=/rw/upper,workdir=/rw/work")) die("mount overlay");
    if (mount("/work", "/newroot/work", NULL, MS_BIND, NULL)) die("bind /work");
    struct stat vb;   /* optional second read-only disk (M4: Pi) */
    if (stat("/dev/vdb", &vb) == 0) {
        mkdir("/newroot/opt", 0755); mkdir("/newroot/opt/pi", 0755);
        if (mount("/dev/vdb", "/newroot/opt/pi", "ext4", MS_RDONLY | MS_NOATIME, NULL)) die("mount /dev/vdb read-only");
    }
    if (mount("proc", "/newroot/proc", "proc", 0, NULL)) die("proc in new root");
    if (mount("sysfs", "/newroot/sys", "sysfs", 0, NULL)) die("sysfs in new root");
    if (mount("devtmpfs", "/newroot/dev", "devtmpfs", 0, NULL)) die("devtmpfs in new root");
    if (mount("tmpfs", "/newroot/tmp", "tmpfs", 0, "size=512m,mode=1777")) die("tmp in new root");
    long long up0 = used("/rw"), wk0 = used("/");
    pid_t c = fork();
    if (!c) {
        if (chroot("/newroot") || chdir("/work")) _exit(126);
        char *const a[] = {"/usr/bin/bash", "--noprofile", "--norc", "/work/test.sh", NULL};
        char *const e[] = {"PATH=/usr/bin", "HOME=/root", "LANG=C.UTF-8", "LC_ALL=C", "TERM=dumb", NULL};
        execve(a[0], a, e); _exit(127);
    }
    int s = 0, ok = c > 0 && waitpid(c, &s, 0) == c && WIFEXITED(s) && WEXITSTATUS(s) == 0;
    dprintf(1, "GROWTH overlay_upper_bytes=%lld initramfs_work_bytes=%lld guest_tmp_bytes=%lld\n",
            used("/rw") - up0, used("/") - wk0, used("/newroot/tmp"));
    dprintf(1, "VM_TEST_%s\n", ok ? "PASS" : "FAIL");
    sync(); reboot(RB_POWER_OFF);
    for (;;) pause();
}
