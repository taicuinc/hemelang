// Darwin ABI for the LLVM backend. Heme's typed OS primitives use Linux
// constants and return negative errno values. Keep the translations here,
// behind the shared LLVM runtime, so Heme source is platform-independent.
#if defined(__aarch64__)
#include <arm_neon.h>
#endif
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <sched.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/attr.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/vnode.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

typedef int64_t I64;
typedef uint8_t Byte;

static I64 failure(void) {
    switch (errno) {
    case EAGAIN: return -11;
    case EDEADLK: return -35;
    case ENAMETOOLONG: return -36;
    case ENOSYS: return -38;
    case ENOTEMPTY: return -39;
    case ELOOP: return -40;
    case EOVERFLOW: return -75;
    case ENOTSUP: case EOPNOTSUPP: return -95;
    case ETIMEDOUT: return -110;
    case ECANCELED: return -125;
    default: return -errno;
    }
}

static I64 result(I64 value) { return value == -1 ? failure() : value; }
static int dir_fd(int fd) { return fd == -100 ? AT_FDCWD : fd; }

static I64 open_at(int fd, const char *path, I64 flags, I64 mode, I64 resolve) {
    // Do not pass through unknown Linux bits as unrelated Darwin flags.
    int mac = flags & 3;
    flags &= ~3LL;
    static const struct { int linux, darwin; } bits[] = {
        {64, O_CREAT}, {128, O_EXCL}, {256, O_NOCTTY}, {512, O_TRUNC},
        {1024, O_APPEND}, {2048, O_NONBLOCK}, {4096, O_DSYNC},
        {32768, 0}, {65536, O_DIRECTORY}, {131072, O_NOFOLLOW},
        {524288, O_CLOEXEC}, {1048576, O_SYNC},
    };
    for (unsigned i = 0; i < sizeof(bits) / sizeof(bits[0]); ++i) {
        if (flags & bits[i].linux) {
            flags &= ~bits[i].linux;
            mac |= bits[i].darwin;
        }
    }
    if (flags) return -95;
    // Translate only constraints that Darwin can enforce in the kernel.
    // In particular a lexical path check cannot implement RESOLVE_BENEATH.
    if (resolve & ~12LL) return -95;
    if (resolve & 4) {
#ifdef O_NOFOLLOW_ANY
        if (__builtin_available(macOS 11.0, *)) mac |= O_NOFOLLOW_ANY;
        else return -95;
#else
        return -95;
#endif
    }
    if (resolve & 8) {
#if defined(O_RESOLVE_BENEATH) && defined(ENOTCAPABLE)
        if (__builtin_available(macOS 26.0, *)) mac |= O_RESOLVE_BENEATH;
        else return -95;
#else
        return -95;
#endif
    }
    int rc = openat(dir_fd(fd), path, mac, (int)mode);
#ifdef ENOTCAPABLE
    if (rc == -1 && (resolve & 8) && errno == ENOTCAPABLE) return -18;
#endif
    return result(rc);
}

// Output bytes read by heme_rt_sys_statx and heme_rt_sys_statx_ptr. Do
// not cast Darwin's struct stat to a Linux struct or assume equal offsets.
static I64 stat_at(int fd, const char *name, int flags, Byte *out) {
    struct stat st;
    if (flags & ~(256 | 2048 | 4096 | 0x6000)) return -22;
    int rc = (flags & 4096) && !*name && fd != -100
        ? fstat(fd, &st)
        : fstatat(dir_fd(fd), *name || !(flags & 4096) ? name : ".", &st,
                  flags & 256 ? AT_SYMLINK_NOFOLLOW : 0);
    if (rc < 0) return failure();
    uint32_t dev_major = major(st.st_dev), dev_minor = minor(st.st_dev);
    uint32_t links = st.st_nlink, mode = st.st_mode, nanos = st.st_mtimespec.tv_nsec;
    memcpy(out + 16, &links, 4);
    memcpy(out + 20, &st.st_uid, 4);
    memcpy(out + 24, &st.st_gid, 4);
    memcpy(out + 28, &mode, 4);
    memcpy(out + 32, &st.st_ino, 8);
    memcpy(out + 40, &st.st_size, 8);
    memcpy(out + 48, &st.st_blocks, 8);
    memcpy(out + 112, &st.st_mtimespec.tv_sec, 8);
    memcpy(out + 120, &nanos, 4);
    memcpy(out + 136, &dev_major, 4);
    memcpy(out + 140, &dev_minor, 4);
    return 0;
}

// readdir buffers entries, so keep its cursor (including any pending record)
// until the next read or close. The duplicated descriptor belongs to DIR.
struct Cursor { DIR *dir; struct dirent *pending; int eof; };
static struct Cursor *cursors;
static size_t cursor_count;

static void forget_dir(int fd) {
    if ((unsigned)fd < cursor_count && cursors[fd].dir) {
        closedir(cursors[fd].dir);
        cursors[fd] = (struct Cursor){0};
    }
}

static I64 read_dir(int fd, Byte *out, size_t size) {
    if (fd < 0) return -9;
    if ((size_t)fd >= cursor_count || !cursors[fd].dir) {
        int copy = fcntl(fd, F_DUPFD_CLOEXEC, 0);
        if (copy < 0) return failure();
        DIR *dir = fdopendir(copy);
        if (!dir) {
            I64 err = failure();
            close(copy);
            return err;
        }
        if ((size_t)fd >= cursor_count) {
            size_t n = 2 * (size_t)fd + 16;
            struct Cursor *mem = realloc(cursors, n * sizeof(*mem));
            if (!mem) { closedir(dir); return -12; }
            memset(mem + cursor_count, 0, (n - cursor_count) * sizeof(*mem));
            cursors = mem;
            cursor_count = n;
        }
        cursors[fd].dir = dir;
    }
    if (!size) return -22;
    struct Cursor *cursor = &cursors[fd];
    // If readdir already reached EOF after a nonempty batch, deliver
    // that result on the next getdents call without another kernel read.
    if (cursor->eof) { cursor->eof = 0; return 0; }
    size_t used = 0;
    while (used < size) {
        errno = 0;
        struct dirent *ent = cursor->pending ? cursor->pending : readdir(cursor->dir);
        if (!ent) {
            if (errno) return used ? (I64)used : failure();
            cursor->eof = used != 0;
            return (I64)used;
        }
        uint16_t rec = (19 + ent->d_namlen + 1 + 7) & ~7;
        if (rec > size - used) {
            cursor->pending = ent;
            return used ? (I64)used : -22;
        }
        cursor->pending = NULL;
        // The Heme string header shifts the buffer by four bytes. Use
        // memcpy rather than unaligned loads/stores of struct fields.
        Byte *p = out + used;
        memcpy(p, &ent->d_ino, 8);
        memcpy(p + 8, &ent->d_seekoff, 8);
        memcpy(p + 16, &rec, 2);
        p[18] = ent->d_type;
        memcpy(p + 19, ent->d_name, ent->d_namlen);
        memset(p + 19 + ent->d_namlen, 0, rec - 19 - ent->d_namlen);
        used += rec;
    }
    return used;
}

// getattrlistbulk packs requested attributes on 4-byte boundaries, in
// attribute order. Requesting the invalid slots keeps the offsets fixed
// on filesystems that cannot provide all the optional metadata.
struct __attribute__((packed, aligned(4))) BulkEntry {
    uint32_t length;
    attribute_set_t returned;
    uint32_t error;
    attrreference_t name;
    dev_t device;
    uint32_t type;
    uint64_t inode;
    uint32_t links;
    uint64_t allocated;
    uint64_t size;
};
_Static_assert(sizeof(struct BulkEntry) == 72, "Darwin bulk attribute ABI");

static int dirent_type(uint32_t type) {
    switch (type) {
    case VREG: return DT_REG;
    case VDIR: return DT_DIR;
    case VLNK: return DT_LNK;
    case VCHR: return DT_CHR;
    case VBLK: return DT_BLK;
    case VFIFO: return DT_FIFO;
    case VSOCK: return DT_SOCK;
    default: return DT_UNKNOWN;
    }
}

// sys_read_dir preserves the linux_dirent64 prefix. Bit 7 of d_type
// marks an optional trailing five-i64 snapshot. The Linux fallback just
// returns ordinary dirents. Never use cached attributes as a statx result.
static I64 read_dir_bulk(int fd, Byte *out, size_t size) {
    if (fd < 0) return -9;
    if (size < 4096 || ((size_t)fd < cursor_count && cursors[fd].dir))
        return read_dir(fd, out, size);
    struct attrlist attrs = {
        .bitmapcount = ATTR_BIT_MAP_COUNT,
        .commonattr = ATTR_CMN_NAME | ATTR_CMN_RETURNED_ATTRS | ATTR_CMN_ERROR |
                      ATTR_CMN_DEVID | ATTR_CMN_OBJTYPE | ATTR_CMN_FILEID,
        .dirattr = ATTR_DIR_LINKCOUNT | ATTR_DIR_ALLOCSIZE | ATTR_DIR_DATALENGTH,
        .fileattr = ATTR_FILE_LINKCOUNT | ATTR_FILE_ALLOCSIZE | ATTR_FILE_DATALENGTH
    };
    int n = getattrlistbulk(fd, &attrs, out, size, FSOPT_PACK_INVAL_ATTRS);
    if (n < 0) {
        if (errno == ENOTSUP || errno == EINVAL || errno == ENOSYS)
            return read_dir(fd, out, size);
        return failure();
    }

    // Translate in place. The compact records never overtake the next
    // kernel record. Save the header locally before moving a name.
    size_t pos = 0, used = 0;
    const size_t header = sizeof(struct BulkEntry);
    for (int i = 0; i < n; ++i) {
        if (size - pos < header) return -5;
        struct BulkEntry entry = {0};
        memcpy(&entry, out + pos, header);
        if (entry.length < header || entry.length > size - pos ||
            !(entry.returned.commonattr & ATTR_CMN_NAME)) return -5;
        I64 off = (I64)offsetof(struct BulkEntry, name) + entry.name.attr_dataoffset;
        size_t len = entry.name.attr_length;
        if (off < (I64)header || off > entry.length || !len ||
            len > entry.length - (size_t)off || out[pos + off + len - 1]) return -5;
        int kind = !entry.error && (entry.returned.commonattr & ATTR_CMN_OBJTYPE)
            ? dirent_type(entry.type) : DT_UNKNOWN;
        // Darwin reports a directory link count different from stat(2).
        // Leave directories to the caller's descriptor-relative stat path.
        int has_stat = !entry.error && (kind == DT_REG || kind == DT_LNK) &&
            (entry.returned.commonattr & attrs.commonattr) == attrs.commonattr &&
            (entry.returned.fileattr & attrs.fileattr) == attrs.fileattr;
        size_t base = (19 + len + 7) & ~(size_t)7;
        size_t rec = base + (has_stat ? 40 : 0);
        if (rec > UINT16_MAX || used + rec > pos + entry.length) return -5;
        Byte *p = out + used;
        memmove(p + 19, out + pos + off, len);
        memset(p + 19 + len, 0, base - 19 - len);
        uint16_t reclen = (uint16_t)rec;
        memcpy(p, &entry.inode, 8);
        memset(p + 8, 0, 8);  // no seek cookie for a bulk enumeration
        memcpy(p + 16, &reclen, 2);
        p[18] = kind | (has_stat ? 128 : 0);
        if (has_stat) {
            I64 snapshot[] = {entry.size, entry.allocated / 512,
                              major(entry.device), minor(entry.device), entry.links};
            memcpy(p + base, snapshot, sizeof(snapshot));
        }
        used += rec;
        pos += entry.length;
    }
    return used;
}

static I64 map_bytes(I64 len, int prot, int flags, int fd, I64 offset) {
    if (len <= 0 || offset < 0 || (offset & 4095)) return -22;
    // Apple Silicon can require 16 KiB alignment for a 4 KiB Linux offset.
    size_t skip = (size_t)offset % (size_t)getpagesize();
    if (skip > (size_t)(INT64_MAX - len)) return -22;
    int kind = (flags & 1 ? MAP_SHARED : MAP_PRIVATE) | (flags & 32 ? MAP_ANON : 0);
    Byte *p = mmap(NULL, len + skip, prot, kind, fd, offset - skip);
    return p == MAP_FAILED ? failure() : (I64)(p + skip);
}

static I64 pipe_pair(int *fds, int flags) {
    if (flags & ~(2048 | 524288)) return -22;
    int opts = (flags & 2048 ? O_NONBLOCK : 0) | (flags & 524288 ? O_CLOEXEC : 0);
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 270000
    if (__builtin_available(macOS 27.0, *)) return result(pipe2(fds, opts));
#endif
    if (opts & O_CLOEXEC) return -95;
    if (pipe(fds) < 0) return failure();
    if ((opts & O_NONBLOCK) && (fcntl(fds[0], F_SETFL, O_NONBLOCK) < 0 ||
                               fcntl(fds[1], F_SETFL, O_NONBLOCK) < 0)) {
        I64 err = failure();
        close(fds[0]);
        close(fds[1]);
        return err;
    }
    return 0;
}

static I64 duplicate(int from, int to, int flags) {
    if (from == to || (flags & ~524288)) return -22;
    int rc;
    if (!flags) rc = dup2(from, to);
    else {
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 270000
        if (__builtin_available(macOS 27.0, *)) rc = dup3(from, to, O_CLOEXEC);
        else return -95;
#else
        return -95;
#endif
    }
    if (rc < 0) return failure();
    forget_dir(to);
    return rc;
}

// All call numbers are compile-time constants in Heme's shared runtime.
// Link-time optimization can specialize this adapter at the call sites.
I64 heme_rt_syscall(I64 number, I64 a, I64 b, I64 c, I64 d, I64 e, I64 f) {
    switch (number) {
    case 0: return result(read(a, (void *)b, c));
    case 1: return result(write(a, (void *)b, c));
    case 3: forget_dir(a); return result(close(a));
    case 5: {
        struct stat st;
        if (fstat(a, &st) < 0) return failure();
        memcpy((Byte *)b + 48, &st.st_size, 8);
        return 0;
    }
    case 8: forget_dir(a); return result(lseek(a, b, c));
    case 9: return map_bytes(b, c, d, e, f);
    case 11: {
        // Undo the 4 KiB file-offset adjustment made by map_bytes().
        if ((a & 4095) || b <= 0) return -22;
        size_t skip = (size_t)a % (size_t)getpagesize();
        if (skip > (size_t)(INT64_MAX - b)) return -22;
        return result(munmap((void *)(a - skip), b + skip));
    }
    case 24: return result(sched_yield());
    case 28: return -95; // Linux MADV_HUGEPAGE hint
    case 32: return result(dup(a));
    case 57: return result(fork());
    case 59: return result(execve((char *)a, (char **)b, (char **)c));
    case 61: return result(waitpid(a, (int *)b, c));
    case 74: return result(fsync(a));
    case 77: return result(ftruncate(a, b));
    case 217: return d ? read_dir_bulk(a, (Byte *)b, c) : read_dir(a, (Byte *)b, c);
    case 231: _exit(a);
    case 257: return open_at(a, (char *)b, c, d, 0);
    case 258: return result(mkdirat(dir_fd(a), (char *)b, c));
    case 263:
        if (c & ~512) return -22;
        return result(unlinkat(dir_fd(a), (char *)b, c ? AT_REMOVEDIR : 0));
    case 292: return duplicate(a, b, c);
    case 293: return pipe_pair((int *)a, b);
    case 316:
        if (e == 0) return result(renameat(dir_fd(a), (char *)b, dir_fd(c), (char *)d));
        if (e != 1 && e != 2) return -95;
        return result(renameatx_np(dir_fd(a), (char *)b, dir_fd(c), (char *)d,
                                   e == 1 ? RENAME_EXCL : RENAME_SWAP));
    case 318: arc4random_buf((void *)a, b); return b;
    case 332: return stat_at(a, (char *)b, c, (Byte *)e);
    case 437: {
        const I64 *how = (const I64 *)c;
        return open_at(a, (char *)b, how[0], how[1], how[2]);
    }
    default: return -38;
    }
}

I64 heme_rt_sys_clock_gettime_ns(int id) {
    clockid_t clock;
    switch (id) {
    case 0: clock = CLOCK_REALTIME; break;
    case 1: clock = CLOCK_MONOTONIC; break;
    case 2: clock = CLOCK_PROCESS_CPUTIME_ID; break;
    case 3: clock = CLOCK_THREAD_CPUTIME_ID; break;
    case 4: clock = CLOCK_MONOTONIC_RAW; break;
    default: return -22;
    }
    struct timespec ts;
    if (clock_gettime(clock, &ts) < 0) return failure();
    return (I64)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

// Darwin has no ELF auxiliary vector. Absent keys use the Heme value 0.
I64 heme_rt_sys_auxv(I64 key) { return key == 6 ? getpagesize() : 0; }

I64 heme_rt_strlen(const char *s) { return strlen(s); }
int heme_rt_memcmp(const void *a, const void *b, I64 n) { return memcmp(a, b, n); }

static int byte_count(const Byte *s) {
    int len;
    memcpy(&len, s, sizeof(len));
    return len;
}

int heme_rt_str_find_byte(const Byte *s, int byte, int start) {
    int n = byte_count(s);
    if (start < 0 || start >= n) return -1;
    const Byte *base = s + 4;
    const Byte *p = memchr(base + start, byte, n - start);
    return p ? (int)(p - base) : -1;
}

int heme_rt_str_find(const Byte *s, const Byte *needle, int start) {
    int n = byte_count(s), k = byte_count(needle);
    if (!k) return start <= n ? start : -1;
    if (start < 0) start = 0;
    if (start > n - k) return -1;
    const Byte *base = s + 4;
    const Byte *key = needle + 4;
    if (k == 1) return heme_rt_str_find_byte(s, key[0], start);
#if defined(__aarch64__)
    // Check 16 candidate starts at once. Both loads must stay within
    // the input, even when a mapped string ends at a page boundary.
    // For long needles defer to libSystem's substring implementation.
    if (k <= 128) {
        int last = n - k;
        uint8x16_t first = vdupq_n_u8(key[0]);
        uint8x16_t tail = vdupq_n_u8(key[k - 1]);
        for (; start <= last - 15; start += 16) {
            const Byte *at = base + start;
            uint8x16_t a = vceqq_u8(vld1q_u8(at), first);
            uint8x16_t b = vceqq_u8(vld1q_u8(at + k - 1), tail);
            uint8x16_t both = vandq_u8(a, b);
            if (!vmaxvq_u8(both)) continue;
            // Comparison bytes are either 00 or ff. Narrow each adjacent
            // pair to two nibbles, preserving address order on little endian.
            uint8x8_t hits = vshrn_n_u16(vreinterpretq_u16_u8(both), 4);
            uint64_t mask = vget_lane_u64(vreinterpret_u64_u8(hits), 0);
            while (mask) {
                int bit = __builtin_ctzll(mask);
                int i = bit / 4;
                if (k == 2 || (k == 3 ? at[i + 1] == key[1]
                                       : !memcmp(at + i + 1, key + 1, k - 2)))
                    return start + i;
                mask &= ~(UINT64_C(15) << bit);
            }
        }
        for (; start <= last; ++start) {
            if (base[start] == key[0] && !memcmp(base + start + 1, key + 1, k - 1))
                return start;
        }
        return -1;
    }
#endif
    const Byte *p = memmem(base + start, n - start, key, k);
    return p ? (int)(p - base) : -1;
}
