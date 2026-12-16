/* Used only as PID 1 in the proposed throwaway QEMU guest, without a data disk. */
#include <sys/mount.h>
#include <sys/wait.h>
#include <fcntl.h>
#include <stdio.h>
#include <unistd.h>
#include <stdlib.h>
int main(void) {
    if (getpid()!=1) return 2;
    mount("devtmpfs","/dev","devtmpfs",0,NULL);
    int fd=open("/dev/console",O_RDWR);
    if(fd<0) fd=open("/dev/ttyS0",O_RDWR);
    if(fd>=0) for(int i=0;i<3;i++) dup2(fd,i);
    if (mount("proc","/proc","proc",0,NULL)) {perror("proc"); for (;;) pause();}
    sethostname("cachy-guest",11);
    pid_t child=fork();
    if (!child) {
        char *const args[]={"/bin/bash","--noprofile","--norc","/test.sh",NULL};
        char *const env[]={"PATH=/usr/bin","LC_ALL=C",NULL};
        execve(args[0],args,env);
        _exit(127);
    }
    int s=0;
    int ok=child>0 && waitpid(child,&s,0)==child && WIFEXITED(s) && WEXITSTATUS(s)==0;
    dprintf(1,"VM_TEST_%s\n",ok?"PASS":"FAIL");
    for (;;) pause();
}
