#ifndef TSUZURI_BENCH_BPTREE_H
#define TSUZURI_BENCH_BPTREE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define BPT_MAX_LEAF 64
#define BPT_MIN_LEAF 32
#define BPT_MAX_CHILDREN 64
#define BPT_MIN_CHILDREN 32
#define BPT_SCAN_QUERIES 4096
#define BPT_SCAN_LIMIT 100
#define BPT_FNV_OFFSET 2166136261u
#define BPT_FNV_PRIME 16777619u

typedef struct {
    int64_t keys[65];
    int64_t vals[65];
    int32_t len;
    int32_t next;
} BptLeaf;

typedef struct {
    int64_t keys[64];
    int32_t children[65];
    int32_t nch;
} BptInternal;

typedef struct {
    BptLeaf *leaves;
    size_t leaves_len;
    size_t leaves_cap;
    int32_t *free_leaves;
    size_t free_leaves_len;
    size_t free_leaves_cap;

    BptInternal *ints;
    size_t ints_len;
    size_t ints_cap;
    int32_t *free_ints;
    size_t free_ints_len;
    size_t free_ints_cap;

    int32_t root;
    bool root_is_leaf;
    int32_t height;
    int64_t size;
} BpTree;

typedef struct {
    int64_t count;
    int64_t leaves;
    int64_t height;
    uint32_t checksum;
} BptStats;

static inline uint32_t bpt_fnv1a_step(uint32_t h, uint32_t v) {
    return (h ^ v) * BPT_FNV_PRIME;
}

static inline uint32_t bpt_fnv1a_i64(uint32_t h, int64_t v) {
    uint64_t u = (uint64_t)v;
    h = bpt_fnv1a_step(h, (uint32_t)(u & 0xffffffffu));
    return bpt_fnv1a_step(h, (uint32_t)((u >> 32) & 0xffffffffu));
}

void bpt_init(BpTree *t, size_t cap_hint);
void bpt_free(BpTree *t);
void bpt_insert(BpTree *t, int64_t key, int64_t val);
void bpt_remove(BpTree *t, int64_t key);
bool bpt_lookup(const BpTree *t, int64_t key, int64_t *out_val);
int64_t bpt_scan_into(const BpTree *t, int64_t start_key, int64_t limit, uint32_t *h);
BptStats bpt_stats(const BpTree *t);
void bpt_run_lookup_batch(const BpTree *t, const int64_t *keys, size_t n, int64_t *out_misses, uint32_t *out_hash);
void bpt_run_scan_batch(const BpTree *t, const int64_t *keys, size_t n, int64_t *out_count, uint32_t *out_hash);

#endif
