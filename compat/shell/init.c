/* SPDX-License-Identifier: MIT */
/* Minimal freestanding PID 1 for a direct serial shell. */
typedef unsigned long usize;
enum {
    SYS_dup3=24, SYS_ioctl=29, SYS_mount=40, SYS_openat=56, SYS_close=57, SYS_write=64,
    SYS_exit=93, SYS_reboot=142, SYS_setsid=157, SYS_clone=220,
    SYS_execve=221, SYS_wait4=260,
    AT_FDCWD=-100, O_RDWR=2, SIGCHLD=17, EINTR=4, TIOCSCTTY=0x540e,
};
static long call(long nr,long a,long b,long c,long d,long e,long f)
{
    register long x0 __asm__("x0")=a; register long x1 __asm__("x1")=b;
    register long x2 __asm__("x2")=c; register long x3 __asm__("x3")=d;
    register long x4 __asm__("x4")=e; register long x5 __asm__("x5")=f;
    register long x8 __asm__("x8")=nr;
    __asm__ volatile("svc #0" : "+r"(x0) : "r"(x1),"r"(x2),"r"(x3),"r"(x4),"r"(x5),"r"(x8) : "memory","cc");
    return x0;
}
static void print(const char *s)
{
    usize len=0; while (s[len]) ++len;
    while (len) { long n=call(SYS_write,2,(long)s,len,0,0,0); if (n==-EINTR) continue; if(n<=0) return; s+=n; len-=(usize)n; }
}
__attribute__((noreturn)) static void exit_process(int status)
{
    call(SYS_exit,status,0,0,0,0,0);
    __builtin_trap();
}
__attribute__((noreturn)) static void poweroff(void)
{
    call(SYS_reboot,0xfee1dead,672274793,0x4321fedc,0,0,0);
    exit_process(125);
}
static void dup_or_exit(int oldfd,int newfd)
{
    if(oldfd!=newfd && call(SYS_dup3,oldfd,newfd,0,0,0,0)!=newfd) {
        print("shell-init: dup3 failed\n"); exit_process(126);
    }
}
__attribute__((noreturn)) void init_main(void)
{
    if(call(SYS_mount,(long)"proc",(long)"/proc",(long)"proc",0,0,0)<0) {
        print("shell-init: proc mount failed\n"); poweroff();
    }
    long pid=call(SYS_clone,SIGCHLD,0,0,0,0,0);
    if(pid<0) { print("shell-init: clone failed\n"); poweroff(); }
    if(pid==0) {
        if(call(SYS_setsid,0,0,0,0,0,0)<0) {print("shell-init: setsid failed\n");exit_process(126);}
        long tty=call(SYS_openat,AT_FDCWD,(long)"/dev/ttyAMA0",O_RDWR,0,0,0);
        if(tty<0 || call(SYS_ioctl,tty,TIOCSCTTY,0,0,0,0)!=0) {print("shell-init: controlling terminal failed\n");exit_process(126);}
        dup_or_exit((int)tty,0); dup_or_exit((int)tty,1); dup_or_exit((int)tty,2);
        if(tty>=3) call(SYS_close,tty,0,0,0,0,0);
        static const char *const argv[]={"sh","-i",0};
        static const char *const env[]={"HOME=/root","PATH=/bin","TERM=dumb","LC_ALL=C","TZ=UTC0",
                                 "PS1=keruba$ ","PS2=keruba> ","HISTFILE=/dev/null",0};
        call(SYS_execve,(long)"/bin/sh",(long)argv,(long)env,0,0,0);
        print("shell-init: execve failed\n");exit_process(126);
    }
    for (;;) {
        int status=0;
        long result=call(SYS_wait4,-1,(long)&status,0,0,0,0);
        if(result==-EINTR) continue;
        if(result==pid) break;
        if(result<0) {print("shell-init: wait4 failed\n");break;}
    }
    print("\nshell-init: shell exited; powering off\n");
    poweroff();
}
