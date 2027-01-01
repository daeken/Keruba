#define _POSIX_C_SOURCE 200809L
#define _FILE_OFFSET_BITS 64

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#ifdef __linux__
#include <sys/ioctl.h>
#include <sys/sysmacros.h>
/* Linux block ioctls. No separate Linux kernel headers are required. */
#define STORAGE_BLKROGET _IO(0x12, 94)
#define STORAGE_BLKSSZGET _IO(0x12, 104)
#define STORAGE_BLKGETSIZE64 _IOR(0x12, 114, size_t)
#endif

enum { SECTOR = 512, ENTRY = 128, HEADER = 92, WINDOW = 43, TAIL = 11 };

struct device {
    int fd;
    uint64_t bytes;
    dev_t number;
    int readonly;
};

struct gpt {
    uint64_t first_usable, last_usable;
    uint64_t first_lba, last_lba;
    uint32_t entry_count, entry_size, array_crc, sector_crc;
    unsigned char disk_guid[16], first_entry[ENTRY];
};

struct ext4 {
    uint32_t block_size, inodes;
    uint64_t blocks;
};

static void require(int condition, const char *what)
{
    if (!condition) {
        fprintf(stderr, "storage-read: %s\n", what);
        exit(EXIT_FAILURE);
    }
}

static void system_error(const char *what)
{
    perror(what);
    exit(EXIT_FAILURE);
}

static uint32_t le32(const unsigned char *p)
{
    return (uint32_t)p[0] | (uint32_t)p[1] << 8 |
           (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

static uint64_t le64(const unsigned char *p)
{
    return le32(p) | (uint64_t)le32(p + 4) << 32;
}

static uint32_t crc_update(uint32_t state, const unsigned char *p, size_t len)
{
    while (len--) {
        state ^= *p++;
        for (unsigned bit = 0; bit < 8; ++bit)
            state = (state >> 1) ^ ((state & 1) ? UINT32_C(0xedb88320) : 0);
    }
    return state;
}

static uint32_t crc32(const unsigned char *p, size_t len)
{
    return ~crc_update(UINT32_MAX, p, len);
}

static ssize_t positioned(int fd, uint64_t off, void *buf, size_t len)
{
    ssize_t n;
    require(off <= INT64_MAX, "offset exceeds off_t");
    do {
        n = pread(fd, buf, len, (off_t)off);
    } while (n < 0 && errno == EINTR);
    if (n < 0)
        system_error("pread");
    return n;
}

static ssize_t sequential(int fd, void *buf, size_t len)
{
    ssize_t n;
    do {
        n = read(fd, buf, len);
    } while (n < 0 && errno == EINTR);
    if (n < 0)
        system_error("read");
    return n;
}

static void fetch(int fd, uint64_t off, unsigned char *buf, size_t len)
{
    while (len) {
        ssize_t n = positioned(fd, off, buf, len);
        require(n > 0, "short metadata read");
        off += (uint64_t)n;
        buf += n;
        len -= (size_t)n;
    }
}

static struct device open_device(const char *path, int fixture)
{
    struct device dev = {0};
    struct stat st;
    dev.fd = open(path, O_RDONLY);
    if (dev.fd < 0)
        system_error("open O_RDONLY");
    if (fstat(dev.fd, &st) < 0)
        system_error("fstat");
    if (fixture) {
        require(S_ISREG(st.st_mode) && st.st_size > 0,
                "fixture must be a nonempty regular file");
        dev.bytes = (uint64_t)st.st_size;
    } else {
#ifdef __linux__
        int sector_size = -1;
        int read_only = -1;
        require(S_ISBLK(st.st_mode) && major(st.st_rdev) != 0,
                "expected a block device with a nonzero major");
        dev.number = st.st_rdev;
        if (ioctl(dev.fd, STORAGE_BLKGETSIZE64, &dev.bytes) < 0)
            system_error("BLKGETSIZE64");
        if (ioctl(dev.fd, STORAGE_BLKSSZGET, &sector_size) < 0)
            system_error("BLKSSZGET");
        if (ioctl(dev.fd, STORAGE_BLKROGET, &read_only) < 0)
            system_error("BLKROGET");
        require(sector_size == SECTOR, "BLKSSZGET must report 512 bytes");
        require(read_only == 0 || read_only == 1, "invalid BLKROGET value");
        dev.readonly = read_only;
#else
        require(0, "use --fixture on a non-Linux host");
#endif
    }
    require(dev.bytes >= 4 * SECTOR && dev.bytes <= INT64_MAX &&
            dev.bytes % SECTOR == 0, "invalid device size");
    return dev;
}

static struct gpt check_gpt(struct device dev, int backup)
{
    uint64_t end_lba = dev.bytes / SECTOR - 1;
    uint64_t here = backup ? end_lba : 1;
    unsigned char sector[SECTOR];
    struct gpt gpt = {0};
    fetch(dev.fd, here * SECTOR, sector, sizeof sector);
    require(!memcmp(sector, "EFI PART", 8) && le32(sector + 8) == 0x10000 &&
            le32(sector + 20) == 0 && le64(sector + 24) == here &&
            le64(sector + 32) == (backup ? 1 : end_lba), "invalid GPT header");

    uint32_t header_size = le32(sector + 12);
    uint32_t header_crc = le32(sector + 16);
    require(header_size >= HEADER && header_size <= SECTOR, "invalid GPT header size");
    gpt.sector_crc = crc32(sector, sizeof sector);
    memset(sector + 16, 0, 4);
    require(crc32(sector, header_size) == header_crc, "GPT header checksum");

    gpt.first_usable = le64(sector + 40);
    gpt.last_usable = le64(sector + 48);
    memcpy(gpt.disk_guid, sector + 56, sizeof gpt.disk_guid);
    uint64_t entries = le64(sector + 72);
    gpt.entry_count = le32(sector + 80);
    gpt.entry_size = le32(sector + 84);
    gpt.array_crc = le32(sector + 88);
    require(gpt.entry_count && gpt.entry_size >= ENTRY &&
            !(gpt.entry_size & (gpt.entry_size - 1)), "invalid GPT entry geometry");
    require(gpt.first_usable >= 2 && gpt.first_usable <= gpt.last_usable &&
            gpt.last_usable < end_lba, "invalid GPT usable range");

    uint64_t bytes = (uint64_t)gpt.entry_count * gpt.entry_size;
    uint64_t sectors = (bytes + SECTOR - 1) / SECTOR;
    /* The Xavier eMMC headers include the first backup array sector in
       LastUsableLBA. Reserve it before checking every used entry. */
    require(sectors < end_lba && gpt.last_usable <= end_lba - sectors,
            "GPT advertises metadata as data");
    uint64_t usable_end = gpt.last_usable;
    if (usable_end == end_lba - sectors)
        --usable_end;
    require(backup ? entries > usable_end && entries < end_lba &&
                     sectors <= end_lba - entries
                   : entries >= 2 && entries < gpt.first_usable &&
                     sectors <= gpt.first_usable - entries, "GPT array outside its reserved range");

    const unsigned char zero[16] = {0};
    uint32_t sum = UINT32_MAX;
    for (uint64_t i = 0; bytes; ++i) {
        size_t used = bytes < SECTOR ? (size_t)bytes : SECTOR;
        fetch(dev.fd, (entries + i) * SECTOR, sector, sizeof sector);
        if (!i)
            memcpy(gpt.first_entry, sector, ENTRY);
        for (size_t j = 0; j < used; j += ENTRY) {
            if ((i * SECTOR + j) % gpt.entry_size != 0 || !memcmp(sector + j, zero, 16))
                continue;
            uint64_t lo = le64(sector + j + 32), hi = le64(sector + j + 40);
            require(lo >= gpt.first_usable && lo <= hi && hi <= usable_end,
                    "GPT entry overlaps metadata");
        }
        sum = crc_update(sum, sector, used);
        bytes -= used;
    }
    require(~sum == gpt.array_crc, "GPT array checksum");

    require(memcmp(gpt.first_entry, zero, sizeof zero) != 0,
            "GPT slot one is unused");
    gpt.first_lba = le64(gpt.first_entry + 32);
    gpt.last_lba = le64(gpt.first_entry + 40);
    require(gpt.first_lba >= gpt.first_usable && gpt.first_lba <= gpt.last_lba &&
            gpt.last_lba <= gpt.last_usable, "invalid GPT slot one bounds");
    return gpt;
}

static struct ext4 check_ext4(const unsigned char *sb, uint64_t limit)
{
    struct ext4 fs;
    uint32_t log = le32(sb + 24);
    require(sb[56] == 0x53 && sb[57] == 0xef && log <= 6, "invalid ext4 superblock");
    fs.block_size = 1024U << log;
    fs.inodes = le32(sb);
    fs.blocks = le32(sb + 4);
    if (le32(sb + 96) & 0x80)
        fs.blocks |= (uint64_t)le32(sb + 0x150) << 32;
    uint32_t first = le32(sb + 20);
    uint32_t bpg = le32(sb + 32);
    uint32_t ipg = le32(sb + 40);
    require(first == (fs.block_size == 1024 ? 1U : 0U) && fs.blocks > first &&
            fs.blocks <= limit / fs.block_size && bpg && ipg && fs.inodes,
            "invalid ext4 geometry");
    uint64_t groups = 1 + (fs.blocks - first - 1) / bpg;
    require(groups <= UINT32_MAX / ipg && groups * ipg == fs.inodes,
            "ext4 group and inode counts disagree");
    return fs;
}

static void check_window(int fd, uint64_t start, unsigned char out[WINDOW])
{
    unsigned char scan[WINDOW];
    require(lseek(fd, (off_t)start, SEEK_SET) == (off_t)start, "lseek SEEK_SET");
    fetch(fd, start, out, WINDOW);
    require(lseek(fd, 0, SEEK_CUR) == (off_t)start, "pread changed file offset");
    require(sequential(fd, scan, WINDOW) == WINDOW && !memcmp(out, scan, WINDOW),
            "unaligned read disagrees with pread");
    require(lseek(fd, 0, SEEK_CUR) == (off_t)(start + WINDOW), "read did not advance offset");
}

static uint32_t check_eof(struct device dev)
{
    unsigned char a[WINDOW], b[WINDOW];
    uint64_t start = dev.bytes - TAIL;
    require(lseek(dev.fd, -TAIL, SEEK_END) == (off_t)start, "lseek SEEK_END");
    require(positioned(dev.fd, start, a, sizeof a) == TAIL, "pread near EOF was not short");
    require(lseek(dev.fd, 0, SEEK_CUR) == (off_t)start, "EOF pread changed offset");
    require(sequential(dev.fd, b, sizeof b) == TAIL && !memcmp(a, b, TAIL),
            "read near EOF did not return the remaining bytes");
    require(lseek(dev.fd, 0, SEEK_CUR) == (off_t)dev.bytes, "short read did not reach EOF");
    require(sequential(dev.fd, b, sizeof b) == 0 &&
            positioned(dev.fd, dev.bytes, b, sizeof b) == 0, "EOF did not return zero");
    return crc32(a, TAIL);
}

int main(int argc, char **argv)
{
    int fixture = argc == 4 && !strcmp(argv[1], "--fixture");
    if ((!fixture && argc != 3) || (!fixture && !strcmp(argv[1], "--fixture"))) {
        fprintf(stderr, "usage: %s [--fixture] WHOLE PARTITION1\n", argv[0]);
        return EXIT_FAILURE;
    }
    struct device whole = open_device(argv[1 + fixture], fixture);
    struct device part = open_device(argv[2 + fixture], fixture);
#ifdef __linux__
    if (!fixture)
        require(major(whole.number) == major(part.number) &&
                minor(whole.number) != minor(part.number), "whole and partition device numbers");
#endif
    struct gpt primary = check_gpt(whole, 0);
    struct gpt backup = check_gpt(whole, 1);
    require(primary.first_usable == backup.first_usable &&
            primary.last_usable == backup.last_usable &&
            primary.entry_count == backup.entry_count &&
            primary.entry_size == backup.entry_size &&
            primary.array_crc == backup.array_crc &&
            !memcmp(primary.disk_guid, backup.disk_guid, sizeof primary.disk_guid) &&
            !memcmp(primary.first_entry, backup.first_entry, ENTRY), "GPT copies disagree");

    uint64_t partition_start = primary.first_lba * SECTOR;
    require(part.bytes == (primary.last_lba - primary.first_lba + 1) * SECTOR,
            "partition node size disagrees with GPT slot one");
    unsigned char sb[1024], whole_sb[1024], lba_zero[SECTOR], a[WINDOW], b[WINDOW];
    fetch(whole.fd, 0, lba_zero, sizeof lba_zero);
    fetch(part.fd, 1024, sb, sizeof sb);
    fetch(whole.fd, partition_start + 1024, whole_sb, sizeof whole_sb);
    require(!memcmp(sb, whole_sb, sizeof sb), "partition superblock disagrees with whole device");
    struct ext4 fs = check_ext4(sb, part.bytes);

    check_window(whole.fd, partition_start + SECTOR - 1, a);
    check_window(part.fd, SECTOR - 1, b);
    require(!memcmp(a, b, WINDOW), "partition window disagrees with whole device");
    uint32_t whole_tail = check_eof(whole);
    uint32_t part_tail = check_eof(part);

    printf("block read_only=%d/%d sector_bytes=512\n", whole.readonly, part.readonly);
    printf("storage ok bytes=%" PRIu64 "/%" PRIu64
           " ext4=%" PRIu32 "x%" PRIu64 " inodes=%" PRIu32 "\n",
           whole.bytes, part.bytes, fs.block_size, fs.blocks, fs.inodes);
    printf("crc32 lba0=%08" PRIx32 " gpt=%08" PRIx32 "/%08" PRIx32
           " entries=%08" PRIx32 " ext4=%08" PRIx32 " window=%08" PRIx32
           " eof=%08" PRIx32 "/%08" PRIx32 "\n",
           crc32(lba_zero, sizeof lba_zero), primary.sector_crc, backup.sector_crc,
           primary.array_crc, crc32(sb, sizeof sb), crc32(a, sizeof a),
           whole_tail, part_tail);
    close(part.fd);
    close(whole.fd);
    return EXIT_SUCCESS;
}
