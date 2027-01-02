// Prints the counts of the Tsuzuri allocator when the program exits:
//   alloc_stats: allocations=<N> frees=<M>
// benchmarks/run-styles.mjs links this file into a program that it builds with --allocator counting, on a host where
// free_probe.c cannot be loaded into a program (Windows).
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

// As `tsuzuri build --emit header --allocator counting` declares them.
typedef struct tsuzuri_allocation_stats {
    uint64_t allocations;
    uint64_t frees;
    uint64_t live_bytes;
    uint64_t peak_bytes;
} tsuzuri_allocation_stats;

void tsuzuri_alloc_stats(tsuzuri_allocation_stats *stats);

static void report(void) {
    tsuzuri_allocation_stats stats;
    tsuzuri_alloc_stats(&stats);
    fprintf(stderr, "alloc_stats: allocations=%llu frees=%llu\n", (unsigned long long)stats.allocations,
        (unsigned long long)stats.frees);
    fflush(stderr);
}

#if defined(_WIN32)
/* On Windows MSVC, __attribute__((destructor)) lands in .CRT$XTX, which runs after UCRT
   closes stdio and tears down stderr's lock; registering via atexit from .CRT$XCU runs
   report() right after main() while stderr is still open. */
__attribute__((constructor)) static void register_report(void) {
    atexit(report);
}
#else
__attribute__((destructor)) static void report_on_exit(void) {
    report();
}
#endif
