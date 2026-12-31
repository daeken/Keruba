// SPDX-License-Identifier: MIT

typedef unsigned int u32;
typedef unsigned long u64;
typedef long i64;

static i64 sys(long n, long a, long b, long c, long d, long e, long f) {
    register long x8 __asm__("x8") = n;
    register long x0 __asm__("x0") = a;
    register long x1 __asm__("x1") = b;
    register long x2 __asm__("x2") = c;
    register long x3 __asm__("x3") = d;
    register long x4 __asm__("x4") = e;
    register long x5 __asm__("x5") = f;
    __asm__ volatile("svc #0" : "+r"(x0) : "r"(x8), "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5) : "memory");
    return x0;
}
#define S(n,a,b,c,d,e,f) sys(n,(long)(a),(long)(b),(long)(c),(long)(d),(long)(e),(long)(f))
#define S3(n,a,b,c) S(n,a,b,c,0,0,0)
#define S2(n,a,b) S3(n,a,b,0)
#define S1(n,a) S3(n,a,0,0)
static u64 length(const char *s) { const char *p=s; while (*p) ++p; return p-s; }
static void show(const char *s) { S3(64,1,s,length(s)); }
static void num(long n) {
    char digits[24];
    u64 i = sizeof digits;
    if (n < 0) { show("-"); n=-n; }
    do { digits[--i]='0'+n%10; n/=10; } while(n);
    S3(64,1,digits+i,sizeof digits-i);
}
static void eq(const char *label, long got, long expected) {
    if (got == expected) return;
    show("UNIX-FAIL "); show(label); show(" got="); num(got); show(" expected="); num(expected); show("\n");
    S1(93,2);
    for (;;) {}
}
static long ok(const char *label, long value) {
    if (value < 0) eq(label,value,0);
    return value;
}
struct addr { unsigned short family; char name[108]; };
struct vec { void *base; u64 len; };
struct msg { void *name; u32 namelen; u32 pad0; struct vec *iov; u64 iovlen; void *control; u64 controllen; u32 flags; u32 pad1; };
struct cred { int pid; u32 uid; u32 gid; };
struct cmsg { u64 len; u32 level, type; struct cred cred; u32 pad; };
struct ev { u32 events, pad; u64 data; };
static struct addr path = {1, "/run/keruba-unix-probe"};
static const struct addr from = {1, "\0keruba-unix-src\0exact"};
static const struct addr to = {1, "\0keruba-unix-dst\0exact"};
enum { STREAM=1, DGRAM=2, SEQ=5, NONBLOCK=0x800, CLOEXEC=0x80000 };
static int socket(int type) { return ok("socket",S3(198,1,type|NONBLOCK|CLOEXEC,0)); }
struct rights_cmsg { u64 len; u32 level, type; int fd; u32 pad; };
struct pollfd { int fd; unsigned short events, revents; };
struct timespec { long seconds, nsecs; };

static void send_fd(int socket, int fd) {
    struct rights_cmsg rights = {20,1,1,fd,0};
    struct vec iov = {"f",1};
    struct msg msg = {0,0,0,&iov,1,&rights,sizeof rights,0,0};
    eq("send sole right",S3(211,socket,&msg,0),1);
}

static int receive_fd(int socket, u32 flags) {
    char transferred = 0;
    struct rights_cmsg rights = {0,0,0,-1,0};
    struct vec iov = {&transferred,1};
    struct msg msg = {0,0,0,&iov,1,&rights,sizeof rights,0,0};
    eq("receive sole right",S3(212,socket,&msg,flags),1);
    eq("right marker",transferred,'f');
    eq("right cmsg type",rights.type,1);
    eq("right cmsg len",rights.len,20);
    eq("right flags",S3(25,rights.fd,1,0),(flags&0x40000000)?1:0);
    return rights.fd;
}

static void check_rights(void) {
    int transport[2], connection[2], pipe[2];
    char byte=0;
    eq("transport pair",S(199,1,DGRAM|NONBLOCK,0,transport,0,0),0);
    const int source=ok("open source",S(56,-100,"/etc/os-release",0,0,0,0));
    send_fd(transport[0],source);
    const int peek=receive_fd(transport[1],0x40000002);
    const int consumed=receive_fd(transport[1],0);
    eq("peek read",S3(63,peek,&byte,1),1); eq("peek data",byte,'P');
    eq("source read",S3(63,source,&byte,1),1); eq("source sees shared offset",byte,'R');
    eq("close first file copy",S1(57,source),0);
    eq("close peeked file copy",S1(57,peek),0);
    eq("received read",S3(63,consumed,&byte,1),1); eq("received sees shared offset",byte,'E');
    eq("close received file copy",S1(57,consumed),0);

    eq("stream pair handoff",S(199,1,STREAM|NONBLOCK,0,connection,0,0),0);
    send_fd(transport[0],connection[0]);
    eq("close original stream",S1(57,connection[0]),0);
    eq("write while peer queued",S3(64,connection[1],"k",1),1);
    const int peer=receive_fd(transport[1],0x40000000);
    eq("read from received stream",S3(63,peer,&byte,1),1);
    eq("stream data",byte,'k');
    eq("close received stream",S1(57,peer),0);
    eq("close stream peer",S1(57,connection[1]),0);

    eq("pipe for truncation",S2(59,pipe,NONBLOCK),0);
    send_fd(transport[0],pipe[0]);
    eq("close original pipe reader",S1(57,pipe[0]),0);
    struct pollfd poll={pipe[1],4,0};
    struct timespec immediate={0,0};
    eq("poll pipe while reader queued",S(73,&poll,1,&immediate,0,0,0),1);
    eq("queued reader has no hup",poll.revents&8,0);
    struct vec iov={&byte,1};
    struct msg discard={0,0,0,&iov,1,0,0,0,0};
    eq("discard queued right",S3(212,transport[1],&discard,0),1);
    eq("discard flag",discard.flags&8,8);
    eq("poll pipe after discard",S(73,&poll,1,&immediate,0,0,0),1);
    eq("pipe reader released",poll.revents&8,8);
    eq("close pipe writer",S1(57,pipe[1]),0);

    eq("pipe for socket close",S2(59,pipe,NONBLOCK),0);
    send_fd(transport[0],pipe[0]);
    eq("close queued pipe reader",S1(57,pipe[0]),0);
    eq("close socket with a queued right",S1(57,transport[1]),0);
    poll.fd=pipe[1]; poll.revents=0;
    eq("poll pipe after socket close",S(73,&poll,1,&immediate,0,0,0),1);
    eq("pipe reader released on socket close",poll.revents&8,8);
    eq("close remaining pipe",S1(57,pipe[1]),0);
    eq("close remaining transport",S1(57,transport[0]),0);
}

void _start(void) {
    const long pid=S1(172,0);
    const int listener=socket(STREAM);
    const int client=socket(STREAM);
    int pathlen=3+length(path.name);
    int reuse=1;
    u32 reuse_len=sizeof reuse;
    eq("set-reuseaddr",S(208,listener,1,2,&reuse,sizeof reuse,0),0);
    reuse=0;
    eq("get-reuseaddr",S(209,listener,1,2,&reuse,&reuse_len,0),0);
    eq("reuseaddr-value",reuse,1);
    eq("bind-path",S3(200,listener,&path,pathlen),0);
    eq("listen",S2(201,listener,1),0);
    eq("empty-accept",S3(202,listener,0,0),-11);
    eq("connect",S3(203,client,&path,pathlen),0);
    struct cred cred={0,7,8};
    u32 len=sizeof cred;
    eq("peercred",S(209,client,1,17,&cred,&len,0),0);
    eq("peercred-len",len,12); eq("peercred-pid",cred.pid,pid);
    eq("peercred-uid",cred.uid,0); eq("peercred-gid",cred.gid,0);
    const int server=ok("accept4",S(242,listener,0,0,NONBLOCK|CLOEXEC,0,0));
    const int cloned=ok("dup",S1(23,client));
    eq("close-original",S1(57,client),0);
    eq("write",S3(64,cloned,"one",3),3);
    char data[16]={0};
    eq("read",S3(63,server,data,sizeof data),3);
    eq("payload",data[2],'e');
    const int ep=ok("epoll-create",S1(20,0));
    struct ev event={0x2001,0,0x1234}, out={0,0,0};
    eq("epoll-add",S(21,ep,1,server,&event,0,0),0);
    eq("epoll-empty",S(22,ep,&out,1,0,0,0),0);
    eq("shutdown",S2(210,cloned,1),0);
    eq("epoll-read-close",S(22,ep,&out,1,0,0,0),1);
    eq("epoll-rdhup",out.events,0x2001);
    eq("epoll-data",out.data,0x1234);
    eq("read-eof",S3(63,server,data,sizeof data),0);
    eq("write-other-direction",S3(64,server,"two",3),3);
    eq("read-other-direction",S3(63,cloned,data,sizeof data),3);
    eq("close-epoll",S1(57,ep),0);
    eq("close-listener",S1(57,listener),0);
    eq("path-still-exists",S3(203,client,&path,pathlen),-9);
    const int after_close=socket(STREAM);
    eq("closed-path",S3(203,after_close,&path,pathlen),-111);
    eq("unlink",S3(35,-100,path.name,0),0);
    eq("unlinked-path",S3(203,after_close,&path,pathlen),-2);
    eq("close-server",S1(57,server),0);
    eq("close-clone",S1(57,cloned),0);
    eq("close-failed-client",S1(57,after_close),0);

    const int a=socket(DGRAM);
    const int b=socket(DGRAM);
    const int addrlen=2+22;
    eq("bind-source",S3(200,a,&from,addrlen),0);
    eq("bind-destination",S3(200,b,&to,addrlen),0);
    int enable=1;
    eq("passcred",S(208,b,1,16,&enable,4,0),0);
    struct vec txvec[2]={{"hel",3},{"lo",2}}, rxvec[2]={{data,2},{data+2,1}};
    struct cmsg txc={28,1,2,{pid,0,0},0}, rxc={0,0,0,{0,0,0},0};
    struct msg tx={(void *)&to,addrlen,0,txvec,2,&txc,sizeof txc,0,0};
    struct addr received={0,{0}};
    struct msg rx={&received,sizeof received,0,rxvec,2,&rxc,sizeof rxc,0,0};
    eq("sendmsg",S3(211,a,&tx,0),5);
    eq("recvmsg-trunc",S3(212,b,&rx,0x20),5);
    eq("recvmsg-flags",rx.flags,0x20);
    eq("recvmsg-data",data[2],'l');
    eq("recvmsg-name-len",rx.namelen,addrlen);
    eq("recvmsg-name",received.name[14],'r');
    eq("recvmsg-control-len",rx.controllen,32);
    eq("recvmsg-cred-type",rxc.type,2);
    eq("recvmsg-cred-pid",rxc.cred.pid,pid);
    eq("recvmsg-cred-uid",rxc.cred.uid,0);

    int fd[2]={-1,-1};
    eq("seqpair",S(199,1,SEQ|NONBLOCK|CLOEXEC,0,fd,0,0),0);
    eq("seq-write-1",S3(64,fd[0],"first",5),5);
    eq("seq-write-2",S3(64,fd[0],"last",4),4);
    eq("seq-read-short",S3(63,fd[1],data,2),2);
    eq("seq-read-next",S3(63,fd[1],data,16),4);
    eq("seq-read-first-byte",data[0],'l');
    eq("seq-peer-close",S1(57,fd[0]),0);
    eq("seq-read-eof",S3(63,fd[1],data,16),0);
    check_rights();
    show("UNIX-GUEST-PASS\n");
    S1(93,0);
    for (;;) {}
}
