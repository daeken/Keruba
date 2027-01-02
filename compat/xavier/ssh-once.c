// SPDX-License-Identifier: MIT
// Run the pinned public-key-only Dropbear once in inetd mode. No sshd
// at boot. The listening socket is closed before executing the server.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <poll.h>
#include <stdio.h>
#include <string.h>
#include <sys/auxv.h>
#include <sys/random.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <unistd.h>

#define RAM "/run/board"
#define HOST RAM "/host"
#define AUTH RAM "/authorized_keys"
#define PORT 18459
#define TMPFS_MAGIC 0x01021994

static int private_file(const char *file) {
    struct stat st;
    return lstat(file, &st) == 0 && S_ISREG(st.st_mode)
        && st.st_uid == 0 && (st.st_mode & 0777) == 0600 && st.st_size > 0;
}

static int random_ready(void) {
    unsigned char a[32], b[32];
    if (!getauxval(AT_RANDOM) || getrandom(a, sizeof a, 0) != sizeof a ||
        getrandom(b, sizeof b, GRND_NONBLOCK) != sizeof b)
        return 0;
    return memcmp(a, b, sizeof a) != 0;
}

static int address(const char *arg, struct in_addr *ip) {
    if (inet_pton(AF_INET, arg, ip) != 1)
        return 0;
    unsigned first = ntohl(ip->s_addr) >> 24;
    return first > 0 && first < 224;
}

int main(int argc, char **argv) {
    struct sockaddr_in local = {.sin_family = AF_INET, .sin_port = htons(PORT)};
    struct sockaddr_in remote = {0};
    struct in_addr peer;
    socklen_t len = sizeof remote;
    // The display streams up to 30 minutes of camera frames. Keep the
    // short smoke-test deadline unless the operator opts into a session.
    int display = argc == 4 && !strcmp(argv[3], "--display");
    if ((argc != 3 && !display) || !address(argv[1], &local.sin_addr) ||
        !address(argv[2], &peer) || local.sin_addr.s_addr == peer.s_addr) {
        fputs("usage: ssh-once BOARD_IPV4 PEER_IPV4 [--display]\n", stderr);
        return 2;
    }

    struct statfs fs;
    struct stat dir;
    if (statfs(RAM, &fs) || fs.f_type != TMPFS_MAGIC || lstat(RAM, &dir)
        || !S_ISDIR(dir.st_mode) || dir.st_uid || (dir.st_mode & 0777) != 0700
        || !private_file(HOST) || !private_file(AUTH)) {
        fputs("expected private tmpfs directory and test files\n", stderr);
        return 1;
    }
    if (!random_ready()) {
        fputs("random-byte checks failed\n", stderr);
        return 1;
    }
    fprintf(stderr, "AT_RANDOM and getrandom (blocking and nonblocking) passed\n");

    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0 || bind(fd, (struct sockaddr *)&local, sizeof local) || listen(fd, 1)) {
        perror("ssh-once listen");
        return 1;
    }
    struct pollfd p = {.fd = fd, .events = POLLIN};
    fprintf(stderr, "ssh-once ready for one connection on port %d\n", PORT);
    if (poll(&p, 1, 60000) != 1 || !(p.revents & POLLIN)) {
        fputs("no connection within one minute\n", stderr);
        return 1;
    }
    int client = accept(fd, (struct sockaddr *)&remote, &len);
    close(fd);
    if (client < 0 || len != sizeof remote || remote.sin_family != AF_INET ||
        remote.sin_addr.s_addr != peer.s_addr) {
        fputs("missing expected peer\n", stderr);
        return 1;
    }
    if (dup2(client, STDIN_FILENO) < 0 || dup2(client, STDOUT_FILENO) < 0) {
        perror("ssh-once dup2");
        return 1;
    }
    if (client > STDOUT_FILENO)
        close(client);
    execl("/usr/local/bin/dropbear", "dropbear", "-i", "-m", "-r", HOST,
          "-D", RAM, "-I", "45", "-M", display ? "2100" : "120", (char *)0);
    perror("ssh-once dropbear");
    return 1;
}
