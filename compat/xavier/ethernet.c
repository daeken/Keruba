// SPDX-License-Identifier: MIT
/* Optional wired Ethernet acceptance client for ethernet_peer.py. */
#define _POSIX_C_SOURCE 200809L

#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

enum {
    UDP_PORT = 18457,
    TCP_PORT = 18458,
    UDP_MAX = 1472,
    UDP_MS = 10000,
    RETRY_MS = 750,
    TCP_MS = 60000,
    TCP_BYTES = 2 * 1024 * 1024,
    CHUNK = 16384
};

static const size_t udp_lengths[] = {1, 61, UDP_MAX};

static void fail(const char *what)
{
    fprintf(stderr, "ethernet: %s\n", what);
    exit(EXIT_FAILURE);
}

static void socket_error(const char *what)
{
    perror(what);
    exit(EXIT_FAILURE);
}

static int64_t now_ms(void)
{
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) < 0)
        socket_error("clock_gettime");
    return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

static int wait_for(int fd, short events, int64_t deadline)
{
    struct pollfd pfd = {.fd = fd, .events = events};
    for (;;) {
        int64_t remaining = deadline - now_ms();
        if (remaining <= 0)
            return 0;
        int n = poll(&pfd, 1, (int)remaining);
        if (n < 0 && errno == EINTR)
            continue;
        if (n < 0)
            socket_error("poll");
        if (pfd.revents & POLLNVAL)
            fail("poll found an invalid descriptor");
        if (pfd.revents & (events | POLLERR | POLLHUP))
            return 1;
    }
}

static void nonblocking(int fd)
{
    int flags = fcntl(fd, F_GETFL);
    if (flags < 0 || fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0)
        socket_error("fcntl O_NONBLOCK");
}

static unsigned char pattern(size_t position, unsigned seed)
{
    return (unsigned char)(position * 17 + (position >> 8) * 29 +
                           (position >> 16) * 43 + seed);
}

static void fill(unsigned char *buf, size_t len, size_t offset, unsigned seed)
{
    for (size_t i = 0; i < len; ++i)
        buf[i] = pattern(offset + i, seed);
}

static int matches(const unsigned char *buf, size_t len, size_t offset, unsigned seed)
{
    for (size_t i = 0; i < len; ++i)
        if (buf[i] != pattern(offset + i, seed))
            return 0;
    return 1;
}

static int again(void)
{
    return errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK;
}

static void send_datagram(int fd, const struct sockaddr_in *peer,
                          const unsigned char *data, size_t len, int64_t deadline)
{
    while (wait_for(fd, POLLOUT, deadline)) {
        ssize_t n = sendto(fd, data, len, 0,
                           (const struct sockaddr *)peer, sizeof *peer);
        if (n < 0 && again())
            continue;
        if (n < 0)
            socket_error("UDP sendto");
        if ((size_t)n != len)
            fail("short UDP sendto");
        return;
    }
    fail("UDP send deadline");
}

static void udp_case(int fd, const struct sockaddr_in *peer, unsigned test)
{
    unsigned char tx[UDP_MAX], rx[UDP_MAX + 1];
    size_t want = udp_lengths[test];
    int64_t start = now_ms();
    int64_t deadline = start + UDP_MS;
    fill(tx, want, 0, 25 + 7 * test);

    while (now_ms() < deadline) {
        send_datagram(fd, peer, tx, want, deadline);
        int64_t retry = now_ms() + RETRY_MS;
        if (retry > deadline)
            retry = deadline;
        while (wait_for(fd, POLLIN, retry)) {
            struct sockaddr_in from = {0};
            socklen_t size = sizeof from;
            ssize_t n = recvfrom(fd, rx, sizeof rx, 0, (struct sockaddr *)&from, &size);
            if (n < 0 && again())
                continue;
            if (n < 0)
                socket_error("UDP recvfrom");
            if (size != sizeof from || from.sin_family != AF_INET ||
                from.sin_port != peer->sin_port ||
                from.sin_addr.s_addr != peer->sin_addr.s_addr)
                continue;
            if ((size_t)n == want) {
                if (!matches(rx, want, 0, 129 + 7 * test))
                    fail("UDP reply payload mismatch");
                printf("udp bytes=%zu elapsed_ms=%" PRId64 " ok\n", want, now_ms() - start);
                fflush(stdout);
                return;
            }
            // A retransmitted request can leave a delayed reply from a prior case.
            unsigned previous;
            for (previous = 0; previous < test; ++previous)
                if ((size_t)n == udp_lengths[previous] &&
                    matches(rx, (size_t)n, 0, 129 + 7 * previous))
                    break;
            if (previous == test)
                fail("unexpected UDP reply length");
        }
    }
    fprintf(stderr, "ethernet: UDP reply deadline for %zu bytes\n", want);
    exit(EXIT_FAILURE);
}

static void tcp_send(int fd)
{
    unsigned char buf[CHUNK];
    int64_t start = now_ms();
    int64_t deadline = start + TCP_MS;
    for (size_t offset = 0; offset < TCP_BYTES;) {
        size_t len = TCP_BYTES - offset;
        if (len > sizeof buf)
            len = sizeof buf;
        fill(buf, len, offset, 55);
        for (size_t sent = 0; sent < len;) {
            if (!wait_for(fd, POLLOUT, deadline))
                fail("TCP upload deadline");
            ssize_t n = write(fd, buf + sent, len - sent);
            if (n < 0 && again())
                continue;
            if (n < 0)
                socket_error("TCP write");
            if (n == 0)
                fail("zero-length TCP write");
            sent += (size_t)n;
        }
        offset += len;
    }
    printf("tcp sent_bytes=%d elapsed_ms=%" PRId64 " ok\n", TCP_BYTES, now_ms() - start);
    fflush(stdout);
}

static void tcp_receive(int fd)
{
    unsigned char buf[CHUNK];
    int64_t start = now_ms();
    int64_t deadline = start + TCP_MS;
    for (size_t offset = 0;;) {
        if (!wait_for(fd, POLLIN, deadline))
            fail("TCP download deadline");
        ssize_t n = read(fd, buf, sizeof buf);
        if (n < 0 && again())
            continue;
        if (n < 0)
            socket_error("TCP read");
        if (n == 0) {
            if (offset != TCP_BYTES)
                fail("short TCP reply");
            break;
        }
        if ((size_t)n > TCP_BYTES - offset)
            fail("extra TCP reply data");
        if (!matches(buf, (size_t)n, offset, 178)) {
            fprintf(stderr, "ethernet: TCP reply payload mismatch in chunk at byte %zu\n", offset);
            exit(EXIT_FAILURE);
        }
        offset += (size_t)n;
    }
    printf("tcp received_bytes=%d elapsed_ms=%" PRId64 " ok\n", TCP_BYTES, now_ms() - start);
    fflush(stdout);
}

int main(int argc, char **argv)
{
    struct sockaddr_in peer = {.sin_family = AF_INET};
    if (argc != 2 || inet_pton(AF_INET, argv[1], &peer.sin_addr) != 1 ||
        (ntohl(peer.sin_addr.s_addr) >> 24) == 0 ||
        (ntohl(peer.sin_addr.s_addr) >> 24) >= 224) {
        fprintf(stderr, "usage: %s PEER_IPV4 (numeric unicast address)\n", argv[0]);
        return EXIT_FAILURE;
    }

    int udp = socket(AF_INET, SOCK_DGRAM, 0);
    if (udp < 0)
        socket_error("UDP socket");
    nonblocking(udp);
    peer.sin_port = htons(UDP_PORT);
    for (unsigned i = 0; i < sizeof udp_lengths / sizeof udp_lengths[0]; ++i)
        udp_case(udp, &peer, i);
    close(udp);

    int tcp = socket(AF_INET, SOCK_STREAM, 0);
    if (tcp < 0)
        socket_error("TCP socket");
    peer.sin_port = htons(TCP_PORT);
    // The UDP exchange confirms the one-shot peer has already bound both ports.
    if (connect(tcp, (const struct sockaddr *)&peer, sizeof peer) < 0)
        socket_error("TCP connect");
    nonblocking(tcp);
    if (signal(SIGPIPE, SIG_IGN) == SIG_ERR)
        socket_error("signal SIGPIPE");
    tcp_send(tcp);
    if (shutdown(tcp, SHUT_WR) < 0)
        socket_error("TCP shutdown");
    tcp_receive(tcp);
    close(tcp);
    puts("ethernet ok");
    return EXIT_SUCCESS;
}
