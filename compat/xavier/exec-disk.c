/* SPDX-License-Identifier: MIT */
/* Execute sparse files on a writable filesystem, such as a mounted ext4 volume. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

enum { FILE_SIZE = 145 * 1024 * 1024, ELF_STATUS = 73, SCRIPT_STATUS = 79,
       CLOEXEC_SCRIPT_STATUS = 67 };
static const char argument[] = "second * [argument]";
static const char environment[] = "EXEC_DISK_VALUE=exact value 123";
static volatile unsigned char bss[65536];

static char *scratch_dir;
static char *elf_path;
static char *script_path;
static int directory_created;

static void cleanup(void)
{
    if (elf_path)
        unlink(elf_path);
    if (script_path)
        unlink(script_path);
    if (directory_created)
        rmdir(scratch_dir);
    free(elf_path);
    free(script_path);
    free(scratch_dir);
}

static void check(int ok, const char *step)
{
    if (!ok) {
        fprintf(stderr, "exec-disk: FAIL step=%s errno=%d\n", step, errno);
        exit(1);
    }
}

static void write_all(int fd, const void *data, size_t length)
{
    const char *bytes = data;
    while (length) {
        ssize_t count = write(fd, bytes, length);
        if (count < 0 && errno == EINTR)
            continue;
        if (!count)
            errno = EIO;
        check(count > 0, "write");
        bytes += count;
        length -= (size_t)count;
    }
}

static void copy_self(int target, const char *invoked_as)
{
    int source = open("/proc/self/exe", O_RDONLY | O_CLOEXEC);
    if (source < 0)
        source = open(invoked_as, O_RDONLY | O_CLOEXEC);
    check(source >= 0, "open-self");

    struct stat st;
    check(fstat(source, &st) == 0, "stat-self");
    errno = EINVAL;
    check(S_ISREG(st.st_mode) && st.st_size > 0 && st.st_size < FILE_SIZE, "self-size");
    char buffer[4096];
    for (;;) {
        ssize_t count = read(source, buffer, sizeof buffer);
        if (count < 0 && errno == EINTR)
            continue;
        check(count >= 0, "read-self");
        if (!count)
            break;
        write_all(target, buffer, (size_t)count);
    }
    check(close(source) == 0, "close-self");
}

static void create_fixture(const char *path, const char *invoked_as)
{
    static const char script[] =
        "#!/bin/sh\n"
        "[ \"$#\" -eq 2 ] && [ \"$1\" = --exec-disk-child ] &&\n"
        "    [ \"$2\" = 'second * [argument]' ] &&\n"
        "    [ \"$EXEC_DISK_VALUE\" = 'exact value 123' ] || exit 1\n"
        "exit 79\n";
    int fd = open(path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0700);
    check(fd >= 0, "create-file");
    check(fchmod(fd, 0700) == 0, "make-executable");
    if (invoked_as)
        copy_self(fd, invoked_as);
    else
        write_all(fd, script, sizeof script - 1);
    check(ftruncate(fd, FILE_SIZE) == 0, "extend-file");
    struct stat st;
    check(fstat(fd, &st) == 0, "stat-fixture");
    errno = EIO;
    check(st.st_size == FILE_SIZE && st.st_blocks < FILE_SIZE / 512 / 2, "sparse-file");
    check(close(fd) == 0, "close-writer");
    printf("exec-disk: file=%s size=%ld blocks=%ld\n", path, (long)st.st_size, (long)st.st_blocks);
}

static int elf_child(int argc, char **argv, char **envp)
{
    errno = EINVAL;
    check((argc == 3 || argc == 4) && !strcmp(argv[0], "exec-disk-argv0") &&
          !strcmp(argv[2], argument), "child-argv");
    check(envp[0] && !strcmp(envp[0], environment) && !envp[1], "child-environment");
    for (size_t i = 0; i < sizeof bss; ++i)
        check(bss[i] == 0, "child-bss");
    if (argc == 4) {
        char *end;
        long fd = strtol(argv[3], &end, 10);
        check(end != argv[3] && !*end && fd >= 0 && fd <= INT_MAX, "child-fd-arg");
        check(fcntl((int)fd, F_GETFD) == -1 && errno == EBADF, "child-fd-closed");
    }
    return ELF_STATUS;
}

static void run_fixture(const char *path, const char *mode, int fd_flags, int expected)
{
    int fd = -1;
    char fd_arg[32];
    char *argv[] = {"exec-disk-argv0", "--exec-disk-child", (char *)argument, NULL, NULL};
    char *envp[] = {(char *)environment, NULL};
    if (fd_flags >= 0) {
        fd = open(path, O_RDONLY | fd_flags);
        check(fd >= 0, "open-executable");
        if (expected == ELF_STATUS) {
            snprintf(fd_arg, sizeof fd_arg, "%d", fd);
            argv[3] = fd_arg;
        }
    }

    pid_t child = fork();
    check(child >= 0, "fork");
    if (child == 0) {
        if (fd < 0)
            execve(path, argv, envp);
        else
            syscall(SYS_execveat, fd, "", argv, envp, AT_EMPTY_PATH);
        if (expected == CLOEXEC_SCRIPT_STATUS && errno == ENOENT)
            _exit(CLOEXEC_SCRIPT_STATUS);
        int error = errno;
        fprintf(stderr, "exec-disk: FAIL mode=%s errno=%d\n", mode, error);
        _exit(1);
    }
    if (fd >= 0)
        check(close(fd) == 0, "close-executable");
    int status;
    pid_t waited;
    do {
        waited = waitpid(child, &status, 0);
    } while (waited < 0 && errno == EINTR);
    check(waited == child, "waitpid");
    if (!WIFEXITED(status) || WEXITSTATUS(status) != expected) {
        fprintf(stderr, "exec-disk: FAIL mode=%s wait-status=%d expected-exit=%d\n",
                mode, status, expected);
        exit(1);
    }
    printf("exec-disk: mode=%s exit=%d\n", mode, expected);
}

int main(int argc, char **argv, char **envp)
{
    if (argc >= 2 && !strcmp(argv[1], "--exec-disk-child"))
        return elf_child(argc, argv, envp);
    if (argc != 2) {
        fprintf(stderr, "usage: %s DIRECTORY\n", argv[0]);
        return 2;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    check(atexit(cleanup) == 0, "register-cleanup");
    check(asprintf(&scratch_dir, "%s/exec-disk.XXXXXX", argv[1]) >= 0, "allocate-directory");
    check(mkdtemp(scratch_dir) != NULL, "mkdtemp");
    directory_created = 1;
    check(asprintf(&elf_path, "%s/elf", scratch_dir) >= 0, "allocate-elf-path");
    check(asprintf(&script_path, "%s/script", scratch_dir) >= 0, "allocate-script-path");

    create_fixture(elf_path, argv[0]);
    create_fixture(script_path, NULL);
    run_fixture(elf_path, "elf-path", -1, ELF_STATUS);
    run_fixture(elf_path, "elf-fd-cloexec", O_CLOEXEC, ELF_STATUS);
    run_fixture(script_path, "script-path", -1, SCRIPT_STATUS);
    run_fixture(script_path, "script-fd-cloexec", O_CLOEXEC, CLOEXEC_SCRIPT_STATUS);
    run_fixture(script_path, "script-fd-inherited", 0, SCRIPT_STATUS);

    check(unlink(elf_path) == 0, "unlink-elf");
    free(elf_path);
    elf_path = NULL;
    check(unlink(script_path) == 0, "unlink-script");
    free(script_path);
    script_path = NULL;
    check(rmdir(scratch_dir) == 0, "rmdir");
    directory_created = 0;
    puts("exec-disk: PASS");
    return 0;
}
