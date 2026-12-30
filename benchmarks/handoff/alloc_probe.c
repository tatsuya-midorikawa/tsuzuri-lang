// Counts the calls that reach the C library's malloc, calloc and realloc by the address they return to, and prints
// them when the program exits, one line for each address:
//   alloc_probe: site=<hex> calls=<N> bytes=<M>
// A site is an address in the file of the program (the address in memory minus where the program was loaded), so
// that the symbol table names its function. Calls from outside the program's code (the C library, the dynamic
// linker) are added up under site=0. A realloc counts as one call of its new size.
// benchmarks/run-handoff.mjs --profile builds this file as a shared library and loads it like free_probe.c: on
// macOS (DYLD_INSERT_LIBRARIES) dyld binds every other image's malloc to probe_malloc; on Linux (LD_PRELOAD) the
// dynamic linker finds these functions before the C library's, which they call by its glibc names.
#define _GNU_SOURCE
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#ifdef __APPLE__
#include <mach-o/dyld.h>
#include <mach-o/getsect.h>
#else
#include <link.h>
#endif

// More callers than a program of benchmarks/algorithm has; a caller that finds the table full is added to site=0.
#define SITES 16384

struct site {
    uintptr_t address;
    uint64_t calls, bytes;
};

struct text {
    uintptr_t start, end, slide;
};

static struct site sites[SITES], outside;
static atomic_flag busy = ATOMIC_FLAG_INIT;
static int reporting;

static void count(void *caller, size_t bytes) {
    const uintptr_t address = (uintptr_t)caller;
    while (atomic_flag_test_and_set_explicit(&busy, memory_order_acquire)) {
    }
    if (!reporting) {
        struct site *site = &outside;
        for (size_t probe = 0; probe < SITES; ++probe) {
            struct site *slot = &sites[((address >> 2) + probe) % SITES];
            if (slot->address == address || slot->address == 0) {
                site = slot;
                site->address = address;
                break;
            }
        }
        site->calls += 1;
        site->bytes += bytes;
    }
    atomic_flag_clear_explicit(&busy, memory_order_release);
}

#ifdef __APPLE__
static void *probe_malloc(size_t size) {
    count(__builtin_return_address(0), size);
    return malloc(size);
}

static void *probe_calloc(size_t items, size_t size) {
    count(__builtin_return_address(0), items * size);
    return calloc(items, size);
}

static void *probe_realloc(void *pointer, size_t size) {
    count(__builtin_return_address(0), size);
    return realloc(pointer, size);
}

#define INTERPOSE(name) \
    __attribute__((used, section("__DATA,__interpose"))) static const struct { \
        const void *replacement, *replaced; \
    } interpose_##name = { (const void *)probe_##name, (const void *)name }

INTERPOSE(malloc);
INTERPOSE(calloc);
INTERPOSE(realloc);

// The program is the one image that is an executable: an inserted library comes before it.
static struct text program_text(void) {
    for (uint32_t image = 0; image < _dyld_image_count(); ++image) {
        const struct mach_header_64 *header = (const struct mach_header_64 *)_dyld_get_image_header(image);
        if (header->filetype != MH_EXECUTE) continue;
        unsigned long size = 0;
        const uint8_t *start = getsegmentdata(header, "__TEXT", &size);
        return (struct text){ (uintptr_t)start, (uintptr_t)start + size, (uintptr_t)_dyld_get_image_vmaddr_slide(image) };
    }
    return (struct text){ 0, 0, 0 };
}
#else
void *__libc_malloc(size_t size);
void *__libc_calloc(size_t items, size_t size);
void *__libc_realloc(void *pointer, size_t size);

void *malloc(size_t size) {
    count(__builtin_return_address(0), size);
    return __libc_malloc(size);
}

void *calloc(size_t items, size_t size) {
    count(__builtin_return_address(0), items * size);
    return __libc_calloc(items, size);
}

void *realloc(void *pointer, size_t size) {
    count(__builtin_return_address(0), size);
    return __libc_realloc(pointer, size);
}

// dl_iterate_phdr reports the program first: its executable segment, and how far it was moved.
static int first_object(struct dl_phdr_info *info, size_t size, void *data) {
    struct text *text = data;
    (void)size;
    text->slide = info->dlpi_addr;
    for (size_t index = 0; index < info->dlpi_phnum; ++index) {
        const ElfW(Phdr) *header = &info->dlpi_phdr[index];
        if (header->p_type == PT_LOAD && (header->p_flags & PF_X)) {
            text->start = info->dlpi_addr + header->p_vaddr;
            text->end = text->start + header->p_memsz;
        }
    }
    return 1;
}

static struct text program_text(void) {
    struct text text = { 0, 0, 0 };
    dl_iterate_phdr(first_object, &text);
    return text;
}
#endif

__attribute__((destructor)) static void report(void) {
    // Formatting may allocate, so the counts stop here.
    while (atomic_flag_test_and_set_explicit(&busy, memory_order_acquire)) {
    }
    reporting = 1;
    atomic_flag_clear_explicit(&busy, memory_order_release);
    const struct text text = program_text();
    for (size_t index = 0; index < SITES; ++index) {
        const struct site *site = &sites[index];
        if (site->address == 0) continue;
        if (site->address < text.start || site->address >= text.end) {
            outside.calls += site->calls;
            outside.bytes += site->bytes;
            continue;
        }
        fprintf(stderr, "alloc_probe: site=%llx calls=%llu bytes=%llu\n", (unsigned long long)(site->address - text.slide),
            (unsigned long long)site->calls, (unsigned long long)site->bytes);
    }
    fprintf(stderr, "alloc_probe: site=0 calls=%llu bytes=%llu\n", (unsigned long long)outside.calls,
        (unsigned long long)outside.bytes);
}
