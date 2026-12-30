// Prints the counts of the Tsuzuri allocator when the program exits:
//   alloc_stats: allocations=<N> frees=<M>
// benchmarks/run-styles.mjs links this file into a program that it builds with --allocator counting, on a host where
// free_probe.c cannot be loaded into a program (Windows).
#include <stdint.h>
#include <stdio.h>

// As `tsuzuri build --emit header --allocator counting` declares them.
typedef struct tsuzuri_allocation_stats {
    uint64_t allocations;
    uint64_t frees;
    uint64_t live_bytes;
    uint64_t peak_bytes;
} tsuzuri_allocation_stats;

void tsuzuri_alloc_stats(tsuzuri_allocation_stats *stats);

__attribute__((destructor)) static void report(void) {
    tsuzuri_allocation_stats stats;
    tsuzuri_alloc_stats(&stats);
    fprintf(stderr, "alloc_stats: allocations=%llu frees=%llu\n", (unsigned long long)stats.allocations,
        (unsigned long long)stats.frees);
}
