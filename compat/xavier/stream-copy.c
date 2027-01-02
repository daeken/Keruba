/* SPDX-License-Identifier: MIT */
/* Verify pipe and local socket transfers using the same binary on Linux and Keruba. */
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <unistd.h>

#define PAYLOAD_BYTES 893976u
#define BURST_MAX 32771u
#define READ_MAX 16385u

enum reader_mode { SCALAR, VECTORED, STDIO };
static const char *const mode_names[] = {"read", "readv", "fread"};

struct counts {
    size_t calls;
    size_t bytes;
    size_t short_io;
    size_t again;
};

static unsigned char sample(size_t offset)
{
    uint32_t index = (uint32_t)offset;
    return (unsigned char)(1 + ((index * 37u ^ (index >> 8) ^ (index >> 13)) % 255u));
}

static int would_block(int error)
{
    return error == EAGAIN || error == EWOULDBLOCK;
}

static int ready(int fd, short events)
{
    struct pollfd p = {.fd = fd, .events = events};
    int rc;
    do {
        rc = poll(&p, 1, -1);
    } while (rc < 0 && errno == EINTR);
    if (rc < 0)
        return -1;
    if (p.revents & POLLNVAL) {
        errno = EBADF;
        return -1;
    }
    /* Retry the I/O itself to observe EOF or a write error after hangup. */
    return 0;
}

static int nonblock(int fd)
{
    int flags = fcntl(fd, F_GETFL);
    return flags < 0 ? -1 : fcntl(fd, F_SETFL, flags | O_NONBLOCK);
}

static int produce(int fd, const char *channel, const char *mode, int blocking)
{
    const size_t bursts[] = {32771, 8191, 17, 16384, 8193, 4097};
    unsigned char buffer[BURST_MAX];
    struct counts c = {0};
    for (size_t cycle = 0; c.bytes < PAYLOAD_BYTES; ++cycle) {
        size_t n = blocking ? 16384 : bursts[cycle % (sizeof bursts / sizeof *bursts)];
        if (n > PAYLOAD_BYTES - c.bytes)
            n = PAYLOAD_BYTES - c.bytes;
        for (size_t i = 0; i < n; ++i)
            buffer[i] = sample(c.bytes + i);
        for (size_t sent = 0; sent < n;) {
            ssize_t result = write(fd, buffer + sent, n - sent);
            ++c.calls;
            if (result > 0) {
                size_t step = (size_t)result;
                c.short_io += step < n - sent;
                sent += step;
                c.bytes += step;
            } else if (result < 0 && errno == EINTR) {
                continue;
            } else {
                if (result < 0 && would_block(errno)) {
                    ++c.again;
                    if (ready(fd, POLLOUT) == 0)
                        continue;
                } else if (result == 0) {
                    errno = EIO;
                }
                fprintf(stderr, "%s %s write failed at offset %zu: errno=%d\n",
                        channel, mode, c.bytes, errno);
                return 1;
            }
        }
    }
    if (close(fd) < 0) {
        perror("close writer");
        return 1;
    }
    if (blocking && c.short_io) {
        fprintf(stderr, "blocking stream split %zu writes of at most 16 KiB\n", c.short_io);
        return 1;
    }
    return dprintf(STDOUT_FILENO, "%s %s writer bytes=%zu calls=%zu short=%zu eagain=%zu\n",
                   channel, mode, c.bytes, c.calls, c.short_io, c.again) < 0;
}

static int compare(const unsigned char *data, size_t length, size_t offset,
                   const char *channel, const char *mode)
{
    if (offset > PAYLOAD_BYTES || length > PAYLOAD_BYTES - offset) {
        fprintf(stderr, "%s %s unexpected data beyond offset %u\n",
                channel, mode, PAYLOAD_BYTES);
        return -1;
    }
    for (size_t i = 0; i < length; ++i) {
        unsigned char expected = sample(offset + i);
        if (data[i] != expected) {
            fprintf(stderr, "%s %s mismatch at offset %zu: expected=%02x actual=%02x\n",
                    channel, mode, offset + i, (unsigned)expected, (unsigned)data[i]);
            return -1;
        }
    }
    return 0;
}

static int consume(int fd, FILE *stream, enum reader_mode mode, const char *channel)
{
    const size_t requests[] = {16385, 4097, 1, 8193, 1023, 8191};
    unsigned char first[READ_MAX + 3], second[READ_MAX + 11];
    struct counts c = {0};
    const char *name = mode_names[mode];
    for (size_t cycle = 0;; ++cycle) {
        size_t want = requests[cycle % (sizeof requests / sizeof *requests)];
        size_t split = mode == VECTORED ? (want + 1) / 2 : want;
        struct iovec iov[] = {{first + 3, split}, {second + 11, want - split}};
        ssize_t result;
        int error = 0;
        int eof;
        errno = 0;
        if (stream) {
            result = (ssize_t)fread(first + 3, 1, want, stream);
            int saved = errno;
            eof = feof(stream);
            if (ferror(stream)) {
                error = saved ? saved : EIO;
                clearerr(stream);
            }
        } else {
            result = mode == VECTORED ? readv(fd, iov, 2) : read(fd, first + 3, want);
            if (result < 0)
                error = errno;
            eof = result == 0;
        }
        ++c.calls;

        if (result > 0) {
            size_t step = (size_t)result;
            size_t leading = step < split ? step : split;
            if (step > want) {
                fprintf(stderr, "%s %s returned %zu for a %zu-byte request at offset %zu\n",
                        channel, name, step, want, c.bytes);
                return 1;
            }
            if (compare(first + 3, leading, c.bytes, channel, name) < 0 ||
                compare(second + 11, step - leading, c.bytes + leading, channel, name) < 0)
                return 1;
            c.bytes += step;
            c.short_io += step < want;
        }
        if (error == EINTR)
            continue;
        if (would_block(error)) {
            ++c.again;
            if (ready(fd, POLLIN) == 0)
                continue;
            error = errno;
        }
        if (error || (!eof && result <= 0)) {
            fprintf(stderr, "%s %s read failed at offset %zu: errno=%d\n",
                    channel, name, c.bytes, error ? error : EIO);
            return 1;
        }
        if (eof)
            break;
    }
    if (c.bytes != PAYLOAD_BYTES) {
        fprintf(stderr, "%s %s early EOF at offset %zu of %u\n",
                channel, name, c.bytes, PAYLOAD_BYTES);
        return 1;
    }
    printf("%s %s reader bytes=%zu calls=%zu short=%zu eagain=%zu eof=ok\n",
           channel, name, c.bytes, c.calls, c.short_io, c.again);
    return 0;
}

static int exercise(int socket, enum reader_mode mode, int blocking)
{
    int ends[2];
    const char *channel = blocking ? "blocking" : socket ? "unix" : "pipe";
    if ((socket ? socketpair(AF_UNIX, SOCK_STREAM, 0, ends) : pipe(ends)) < 0) {
        perror(channel);
        return 1;
    }
    /* Keep the stream writer's buffer bounded on Linux and Keruba alike. */
    int size = 8192;
    if (nonblock(ends[0]) < 0 || (!blocking && nonblock(ends[1]) < 0) ||
        (socket && !blocking && setsockopt(ends[1], SOL_SOCKET, SO_SNDBUF, &size, sizeof size) < 0)) {
        perror("stream setup");
        close(ends[0]);
        close(ends[1]);
        return 1;
    }
    fflush(stdout);
    pid_t child = fork();
    if (child < 0) {
        perror("fork");
        close(ends[0]);
        close(ends[1]);
        return 1;
    }
    if (child == 0) {
        close(ends[0]);
        _exit(produce(ends[1], channel, mode_names[mode], blocking));
    }
    close(ends[1]);
    FILE *stream = mode == STDIO ? fdopen(ends[0], "r") : NULL;
    int result = 1;
    if (mode == STDIO && stream == NULL)
        perror("fdopen");
    else
        result = consume(ends[0], stream, mode, channel);
    if (stream ? fclose(stream) < 0 : close(ends[0]) < 0) {
        perror("close reader");
        result = 1;
    }
    int status;
    pid_t waited;
    do {
        waited = waitpid(child, &status, 0);
    } while (waited < 0 && errno == EINTR);
    if (waited != child || !WIFEXITED(status) || WEXITSTATUS(status) != 0) {
        fprintf(stderr, "%s %s writer did not finish successfully\n", channel, mode_names[mode]);
        result = 1;
    }
    return result;
}

int main(void)
{
    for (int socket = 0; socket <= 1; ++socket)
        for (enum reader_mode mode = SCALAR; mode <= STDIO; ++mode)
            if (exercise(socket, mode, 0) != 0)
                return EXIT_FAILURE;
    /* A blocking producer writes one 16 KiB chunk at a time to a
       nonblocking stdio reader, as in Alpine's HTTPS download helper.
       The full write is a Linux compatibility observation under these
       conditions. We handle short writes in every case. */
    if (exercise(1, STDIO, 1) != 0)
        return EXIT_FAILURE;
    puts("stream-copy: PASS");
    return EXIT_SUCCESS;
}
