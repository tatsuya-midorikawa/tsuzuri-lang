#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if !defined(_WIN32) && !defined(__APPLE__) && !defined(__linux__) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif

#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#if defined(_WIN32)
#include <fcntl.h>
#include <io.h>
#include <stdlib.h>
#define TZ_IO_API
#define TZ_IO_LOCK(stream) _lock_file(stream)
#define TZ_IO_UNLOCK(stream) _unlock_file(stream)
#define TZ_IO_GETC(stream) _getc_nolock(stream)
#define TZ_IO_FILENO(stream) _fileno(stream)
static void __cdecl tz_io_quiet(const wchar_t *expr, const wchar_t *func, const wchar_t *file, unsigned int line, uintptr_t reserved) {
    (void)expr;
    (void)func;
    (void)file;
    (void)line;
    (void)reserved;
}
_invalid_parameter_handler __cdecl _set_thread_local_invalid_parameter_handler(_invalid_parameter_handler);
#else
#include <fcntl.h>
#include <stdlib.h>
#include <unistd.h>
#define TZ_IO_API __attribute__((weak, visibility("hidden")))
#define TZ_IO_LOCK(stream) flockfile(stream)
#define TZ_IO_UNLOCK(stream) funlockfile(stream)
#define TZ_IO_GETC(stream) getc_unlocked(stream)
#define TZ_IO_FILENO(stream) fileno(stream)
#endif

#ifndef TZ_IO_WRITE_CHUNK
#define TZ_IO_WRITE_CHUNK ((size_t)1 << 30)
#endif

/* W08: whether the standard stream `fd` does not exist, asked only after a read or write on it failed. */
static int tz_io_absent(int fd) {
#if defined(_WIN32)
    errno = 0;
    intptr_t handle = _get_osfhandle(fd); /* under tz_io_quiet: a closed descriptor gives -1 and EBADF */
    return handle == -2 || (handle == -1 && errno == EBADF); /* -2 is _NO_CONSOLE_FILENO: no handle at startup */
#else
#if defined(TZ_STD_RESERVE)
    if (fd >= 0 && fd <= 2 && (tz_std_absent & (1 << fd))) return 1;
#endif
    int saved = errno;
    int absent = fcntl(fd, F_GETFD) == -1 && errno == EBADF;
    errno = saved;
    return absent;
#endif
}

extern void *tsuzuri_alloc(int64_t size);
extern void tsuzuri_free(void *pointer);

/* GD01: match trap.c / tzroutine.c so final line allocation uses the non-longjmping tracked
 * allocator inside trap boundaries (allowing malloc'd line buffers to be freed before trapping).
 * When TZ_NO_BLOCKING_HOOKS is set without trap.c in the unit (PM17/PM22), omit the weak table
 * so Mach-O does not emit a file-backed __DATA,__data section. */
#if defined(TZ_NO_BLOCKING_HOOKS) && !defined(TSUZURI_TRAP_HOOKS_DEFINED)
#define TZ_IO_ALLOCATE(length) tsuzuri_alloc(length)
#else
#if defined(_WIN32)
#ifndef TSUZURI_TRAP_HOOKS_DEFINED
#define TSUZURI_TRAP_HOOKS_DEFINED
struct tz_trap_hooks {
    void *(*owner)(void);
    void (*disown)(void *);
    void *reserved;
    void *(*allocate)(size_t);
    void (*release)(void *);
};
__attribute__((selectany)) struct tz_trap_hooks tz_weak_trap_hooks __asm__("tz.weak.tsuzuri_trap_hooks");
extern struct tz_trap_hooks tsuzuri_trap_hooks __attribute__((weak, alias("tz.weak.tsuzuri_trap_hooks")));
#endif
#else
#ifndef TSUZURI_TRAP_HOOKS_DEFINED
#define TSUZURI_TRAP_HOOKS_DEFINED
struct tz_trap_hooks {
    void *(*owner)(void);
    void (*disown)(void *);
    void *reserved;
    void *(*allocate)(size_t);
    void (*release)(void *);
};
__attribute__((weak, visibility("hidden"))) struct tz_trap_hooks tsuzuri_trap_hooks;
#endif
#endif
#define TZ_IO_ALLOCATE(length)                                                                   \
    (tsuzuri_trap_hooks.allocate ? tsuzuri_trap_hooks.allocate((size_t)(length))                 \
                                 : tsuzuri_alloc(length))
#endif

struct tz_io_buffer {
    unsigned char *data;
    int64_t length;
};

/* The blocking-call hooks (TZ08): os.c, io.c, net.c and gpu.c call them around a call that may wait
 * for the OS, and the scheduler sets them when it starts (tzr_init), so that a tzroutine in such a
 * call lets sysmon give its P away. The parts of the runtime are one translation unit, so the first
 * part that has this block defines them; a program without tzroutines leaves them null. */
#ifndef TSUZURI_BLOCKING_HOOKS_DEFINED
#define TSUZURI_BLOCKING_HOOKS_DEFINED
#if defined(TZ_NO_BLOCKING_HOOKS)
#define TZ_BLOCKING_ENTER() ((void)0)
#define TZ_BLOCKING_EXIT() ((void)0)
#else
#include <stdatomic.h>
/* Windows has no weak data: a selectany definition is shared by the units that define it (the runner of
 * `tsuzuri test` compiles each part of the runtime alone). */
#if defined(_WIN32)
__attribute__((selectany)) void (*_Atomic tsuzuri_blocking_enter_hook)(void) = 0;
__attribute__((selectany)) void (*_Atomic tsuzuri_blocking_exit_hook)(void) = 0;
#else
__attribute__((weak, visibility("hidden"))) void (*_Atomic tsuzuri_blocking_enter_hook)(void);
__attribute__((weak, visibility("hidden"))) void (*_Atomic tsuzuri_blocking_exit_hook)(void);
#endif
#define TZ_BLOCKING_CALL(hook)                                                                   \
    do {                                                                                         \
        void (*tz_blocking_hook)(void) = atomic_load_explicit(&(hook), memory_order_acquire);   \
        if (tz_blocking_hook != 0) tz_blocking_hook();                                          \
    } while (0)
#define TZ_BLOCKING_ENTER() TZ_BLOCKING_CALL(tsuzuri_blocking_enter_hook)
#define TZ_BLOCKING_EXIT() TZ_BLOCKING_CALL(tsuzuri_blocking_exit_hook)
#endif
#endif

static int32_t tz_io_read_line_inner(struct tz_io_buffer *output) {
    output->data = NULL;
    output->length = 0;
#if defined(_WIN32)
    if (_setmode(0, _O_BINARY) == -1) return tz_io_absent(0) ? 3 : 2;
#endif
    /* PR32: lock stdin once per line and stage up to 1 KiB (plus a possible CR before LF) on the
     * stack so lines <= 1 KiB take one exact-sized tsuzuri_alloc and empty lines take none. */
    unsigned char stack_buf[1025];
    unsigned char *buf = stack_buf;
    int64_t length = 0;
    int64_t capacity = (int64_t)(sizeof stack_buf);
    int on_heap = 0;
    int read_error = 0;
    int alloc_failed = 0;
    int32_t status = 0;

#if defined(TZ_SHARED_STDIN)
    /* GB98: scan and copy whole chunks from the read-ahead buffer shared with os.c. */
    TZ_IO_LOCK(stdin);
    if (tz_stdin_eof) {
        status = 1;
    } else {
        size_t pos = tz_stdin_pos;
        size_t avail = atomic_load_explicit(&tz_stdin_avail, memory_order_relaxed);
        for (;;) {
            if (avail == 0) {
                tz_stdin_pos = 0;
                atomic_store_explicit(&tz_stdin_avail, 0, memory_order_release);
#if defined(_WIN32)
                HANDLE handle = GetStdHandle(STD_INPUT_HANDLE);
                if (handle == NULL || handle == INVALID_HANDLE_VALUE) {
                    read_error = 1;
                    break;
                }
                DWORD got = 0;
                if (!ReadFile(handle, tz_stdin_buf, (DWORD)TZ_STDIN_BUF_SIZE, &got, NULL)) {
                    DWORD err = GetLastError();
                    if (err == ERROR_BROKEN_PIPE || err == ERROR_HANDLE_EOF) {
                        tz_stdin_eof = 1;
                        status = length == 0 ? 1 : 0;
                        break;
                    }
                    read_error = 1;
                    break;
                }
                if (got == 0) {
                    tz_stdin_eof = 1;
                    status = length == 0 ? 1 : 0;
                    break;
                }
                pos = 0;
                avail = (size_t)got;
#else
                ssize_t received = read(STDIN_FILENO, tz_stdin_buf, TZ_STDIN_BUF_SIZE);
                if (received < 0) {
                    if (errno == EINTR) continue;
                    read_error = 1;
                    break;
                }
                if (received == 0) {
                    tz_stdin_eof = 1;
                    status = length == 0 ? 1 : 0;
                    break;
                }
                pos = 0;
                avail = (size_t)received;
#endif
            }
            unsigned char *nl = (unsigned char *)memchr(tz_stdin_buf + pos, '\n', avail);
            size_t chunk = nl ? (size_t)(nl - (tz_stdin_buf + pos)) : avail;
            size_t copy_len = chunk;
            int strip_prev_cr = 0;
            if (nl) {
                if (copy_len > 0) {
                    if (tz_stdin_buf[pos + copy_len - 1] == '\r') copy_len--;
                } else if (length > 0 && buf[length - 1] == '\r') {
                    strip_prev_cr = 1;
                }
            }
            if (copy_len > 0) {
                if (length > INT64_MAX - (int64_t)copy_len) {
                    alloc_failed = 1;
                    break;
                }
                int64_t needed = length + (int64_t)copy_len;
                if (needed > capacity) {
                    int64_t next_capacity = on_heap ? capacity : 2048;
                    while (next_capacity < needed) {
                        if (next_capacity > INT64_MAX / 2) {
                            next_capacity = needed;
                            break;
                        }
                        next_capacity *= 2;
                    }
                    /* GD01: keep stdin locked for the whole line; grow via non-trapping malloc so a
                     * trap cannot leave stdin locked or mix lines across concurrent readers. */
                    unsigned char *next = (unsigned char *)malloc((size_t)next_capacity);
                    if (!next) {
                        alloc_failed = 1;
                        break;
                    }
                    if (length > 0) memcpy(next, buf, (size_t)length);
                    if (on_heap) free(buf);
                    buf = next;
                    capacity = next_capacity;
                    on_heap = 1;
                }
                memcpy(buf + length, tz_stdin_buf + pos, copy_len);
                length += (int64_t)copy_len;
            }
            if (nl) {
                if (strip_prev_cr) length--;
                pos += chunk + 1;
                avail -= chunk + 1;
                break;
            }
            pos = 0;
            avail = 0;
        }
        tz_stdin_pos = avail == 0 ? 0 : pos;
        atomic_store_explicit(&tz_stdin_avail, avail, memory_order_release);
    }
    TZ_IO_UNLOCK(stdin);
#else
    TZ_IO_LOCK(stdin);
    if (ferror(stdin)) clearerr(stdin);
    errno = 0;
    for (;;) {
        int value = TZ_IO_GETC(stdin);
        if (value == EOF) {
            if (ferror(stdin)) {
                if (errno == EINTR) {
                    clearerr(stdin);
                    errno = 0;
                    continue;
                }
                read_error = 1;
                break;
            }
            status = length == 0 ? 1 : 0;
            break;
        }
        if (value == '\n') {
            if (length > 0 && buf[length - 1] == '\r') {
                length--;
            }
            break;
        }
        if (length == capacity) {
            if (on_heap && capacity > INT64_MAX / 2) {
                alloc_failed = 1;
                break;
            }
            int64_t next_capacity = on_heap ? capacity * 2 : 2048;
            /* GD01: keep stdin locked for the whole line; grow via non-trapping malloc so a
             * trap cannot leave stdin locked or mix lines across concurrent readers. */
            unsigned char *next = (unsigned char *)malloc((size_t)next_capacity);
            if (!next) {
                alloc_failed = 1;
                break;
            }
            memcpy(next, buf, (size_t)length);
            if (on_heap) free(buf);
            buf = next;
            capacity = next_capacity;
            on_heap = 1;
        }
        buf[length++] = (unsigned char)value;
    }
    TZ_IO_UNLOCK(stdin);
#endif

    if (alloc_failed) {
        if (on_heap) free(buf);
        (void)tsuzuri_alloc(INT64_MAX);
        return 2;
    }
    if (read_error) {
        if (on_heap) free(buf);
        return tz_io_absent(0) ? 3 : 2;
    }
    if (status != 0) {
        if (on_heap) free(buf);
        return status;
    }
    if (length == 0) {
        if (on_heap) free(buf);
        return 0;
    }
    unsigned char *result = (unsigned char *)TZ_IO_ALLOCATE(length);
    if (!result) {
        if (on_heap) free(buf);
        (void)tsuzuri_alloc(INT64_MAX);
        return 2;
    }
    memcpy(result, buf, (size_t)length);
    if (on_heap) free(buf);
    output->data = result;
    output->length = length;
    return 0;
}

static int32_t tz_io_read_line_now(struct tz_io_buffer *output) {
#if defined(_WIN32)
    _invalid_parameter_handler previous = _set_thread_local_invalid_parameter_handler(tz_io_quiet);
    int32_t status = tz_io_read_line_inner(output);
    _set_thread_local_invalid_parameter_handler(previous);
    return status;
#else
    return tz_io_read_line_inner(output);
#endif
}

// TZ08: a tzroutine in this call lets its P go.
TZ_IO_API int32_t tsuzuri_io_read_line(struct tz_io_buffer *output) {
    TZ_BLOCKING_ENTER();
    int32_t status = tz_io_read_line_now(output);
    TZ_BLOCKING_EXIT();
    return status;
}

static int32_t tz_io_write_inner(int32_t destination, const unsigned char *data, int64_t length) {
    if ((destination != 1 && destination != 2) || length < 0) return 1;
#if defined(_WIN32)
    if (_setmode(destination, _O_BINARY) == -1) return tz_io_absent(destination) ? 2 : 1;
#else
    if (length == 0 && tz_io_absent(destination)) return 2;
#endif
    FILE *stream = destination == 1 ? stdout : stderr;
    int32_t status = 0;
    TZ_IO_LOCK(stream);
    if (fflush(stream) != 0) {
        clearerr(stream);
        status = tz_io_absent(destination) ? 2 : 1;
    } else if (length > 0) {
        int fd = TZ_IO_FILENO(stream);
        if (fd < 0) {
            status = tz_io_absent(destination) ? 2 : 1;
        } else {
            int64_t offset = 0;
            while (offset < length) {
                size_t request = (size_t)(length - offset);
                if (request > TZ_IO_WRITE_CHUNK) request = TZ_IO_WRITE_CHUNK;
#if defined(_WIN32)
                int written = _write(fd, data + offset, (unsigned int)request);
#else
                ssize_t written = write(fd, data + offset, request);
#endif
                if (written < 0) {
                    if (errno == EINTR) continue;
                    status = tz_io_absent(destination) ? 2 : 1;
                    break;
                }
                if (written == 0) {
                    status = tz_io_absent(destination) ? 2 : 1;
                    break;
                }
                offset += (int64_t)written;
            }
        }
    }
    TZ_IO_UNLOCK(stream);
    return status;
}

static int32_t tz_io_write_now(int32_t destination, const unsigned char *data, int64_t length) {
#if defined(_WIN32)
    _invalid_parameter_handler previous = _set_thread_local_invalid_parameter_handler(tz_io_quiet);
    int32_t status = tz_io_write_inner(destination, data, length);
    _set_thread_local_invalid_parameter_handler(previous);
    return status;
#else
    return tz_io_write_inner(destination, data, length);
#endif
}

// TZ08: a tzroutine in this call lets its P go.
TZ_IO_API int32_t tsuzuri_io_write(int32_t destination, const unsigned char *data, int64_t length) {
    TZ_BLOCKING_ENTER();
    int32_t status = tz_io_write_now(destination, data, length);
    TZ_BLOCKING_EXIT();
    return status;
}
