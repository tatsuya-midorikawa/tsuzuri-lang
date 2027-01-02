#define _POSIX_C_SOURCE 200809L

#include "bptree.h"

#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1000.0 + (double)ts.tv_nsec / 1e6;
}

static uint8_t *read_file(const char *path, size_t *out_len) {
    FILE *f = fopen(path, "rb");
    if (!f) { perror(path); exit(1); }
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    size_t len = sz > 0 ? (size_t)sz : 0;
    uint8_t *buf = (uint8_t *)malloc(len + 1);
    if (!buf) abort();
    if (len > 0 && fread(buf, 1, len, f) != len) { fclose(f); exit(1); }
    buf[len] = 0;
    fclose(f);
    *out_len = len;
    return buf;
}

static int64_t read_i64_le(const uint8_t *p) {
    uint64_t v = ((uint64_t)p[0])
        | ((uint64_t)p[1] << 8)
        | ((uint64_t)p[2] << 16)
        | ((uint64_t)p[3] << 24)
        | ((uint64_t)p[4] << 32)
        | ((uint64_t)p[5] << 40)
        | ((uint64_t)p[6] << 48)
        | ((uint64_t)p[7] << 56);
    return (int64_t)v;
}

static void decode_records(const uint8_t *buf, size_t len, int64_t **out_keys, int64_t **out_vals, size_t *out_n) {
    size_t n = len / 16;
    int64_t *keys = (int64_t *)malloc(n * sizeof(int64_t));
    int64_t *vals = (int64_t *)malloc(n * sizeof(int64_t));
    if (!keys || !vals) abort();
    for (size_t i = 0; i < n; i++) {
        keys[i] = read_i64_le(buf + i * 16);
        vals[i] = read_i64_le(buf + i * 16 + 8);
    }
    *out_keys = keys;
    *out_vals = vals;
    *out_n = n;
}

static bool next_tok(const char **p, const char *end, const char **ts, const char **te) {
    const char *s = *p;
    while (s < end && (*s == ' ' || *s == '\t' || *s == '\r')) s++;
    if (s >= end) { *p = s; return false; }
    *ts = s;
    while (s < end && *s != ' ' && *s != '\t' && *s != '\r') s++;
    *te = s;
    *p = s;
    return true;
}

static int64_t parse_i64_tok(const char *s, const char *e) {
    bool neg = false;
    if (s < e && *s == '-') { neg = true; s++; }
    uint64_t acc = 0;
    while (s < e) { acc = acc * 10ull + (uint64_t)(*s - '0'); s++; }
    return neg ? (int64_t)(0ull - acc) : (int64_t)acc;
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;

    if (strcmp(argv[1], "check") == 0) {
        if (argc != 4) return 2;
        size_t blen = 0;
        uint8_t *raw = read_file(argv[2], &blen);
        const char *p = (const char *)raw;
        const char *end = p + blen;
        const char *nl = (const char *)memchr(p, '\n', (size_t)(end - p));
        size_t count = (size_t)parse_i64_tok(p, nl ? nl : end);
        p = nl ? nl + 1 : end;

        FILE *out = fopen(argv[3], "wb");
        if (!out) return 1;
        for (size_t c = 0; c < count; c++) {
            const char *line_end = (const char *)memchr(p, '\n', (size_t)(end - p));
            if (!line_end) line_end = end;
            BpTree tree;
            bpt_init(&tree, 64);
            uint32_t op_h = BPT_FNV_OFFSET;
            const char *cur = p;
            const char *ts, *te;
            while (next_tok(&cur, line_end, &ts, &te)) {
                size_t tl = (size_t)(te - ts);
                if (tl == 1 && ts[0] == 'I') {
                    const char *ks, *ke, *vs, *ve;
                    next_tok(&cur, line_end, &ks, &ke);
                    next_tok(&cur, line_end, &vs, &ve);
                    bpt_insert(&tree, parse_i64_tok(ks, ke), parse_i64_tok(vs, ve));
                } else if (tl == 1 && ts[0] == 'R') {
                    const char *as, *ae, *bs, *be, *ss, *se;
                    next_tok(&cur, line_end, &as, &ae);
                    next_tok(&cur, line_end, &bs, &be);
                    next_tok(&cur, line_end, &ss, &se);
                    int64_t a = parse_i64_tok(as, ae), b = parse_i64_tok(bs, be), step = parse_i64_tok(ss, se);
                    if (step > 0) for (int64_t k = a; k <= b; k += step) bpt_insert(&tree, k, k * 3 + 7);
                    else for (int64_t k = a; k >= b; k += step) bpt_insert(&tree, k, k * 3 + 7);
                } else if (tl == 1 && ts[0] == 'D') {
                    const char *ks, *ke;
                    next_tok(&cur, line_end, &ks, &ke);
                    bpt_remove(&tree, parse_i64_tok(ks, ke));
                } else if (tl == 2 && ts[0] == 'D' && ts[1] == 'R') {
                    const char *as, *ae, *bs, *be, *ss, *se;
                    next_tok(&cur, line_end, &as, &ae);
                    next_tok(&cur, line_end, &bs, &be);
                    next_tok(&cur, line_end, &ss, &se);
                    int64_t a = parse_i64_tok(as, ae), b = parse_i64_tok(bs, be), step = parse_i64_tok(ss, se);
                    if (step > 0) for (int64_t k = a; k <= b; k += step) bpt_remove(&tree, k);
                    else for (int64_t k = a; k >= b; k += step) bpt_remove(&tree, k);
                } else if (tl == 1 && ts[0] == 'G') {
                    const char *ks, *ke;
                    next_tok(&cur, line_end, &ks, &ke);
                    int64_t v = 0;
                    if (bpt_lookup(&tree, parse_i64_tok(ks, ke), &v)) {
                        op_h = bpt_fnv1a_i64(bpt_fnv1a_step(op_h, 1u), v);
                    } else {
                        op_h = bpt_fnv1a_step(op_h, 0u);
                    }
                } else if (tl == 1 && ts[0] == 'S') {
                    const char *ks, *ke, *ls, *le;
                    next_tok(&cur, line_end, &ks, &ke);
                    next_tok(&cur, line_end, &ls, &le);
                    uint32_t sh = BPT_FNV_OFFSET;
                    int64_t cnt = bpt_scan_into(&tree, parse_i64_tok(ks, ke), parse_i64_tok(ls, le), &sh);
                    op_h = bpt_fnv1a_step(bpt_fnv1a_step(op_h, (uint32_t)cnt), sh);
                }
            }
            BptStats st = bpt_stats(&tree);
            fprintf(out, "%" PRId64 " %" PRId64 " %" PRId64 " %u %u\n", st.count, st.leaves, st.height, st.checksum, op_h);
            bpt_free(&tree);
            p = line_end < end ? line_end + 1 : end;
        }
        fclose(out);
        free(raw);
        return 0;
    }

    if (strcmp(argv[1], "rss") == 0) {
        if (argc != 5) return 2;
        size_t clen = 0;
        uint8_t *corpus = read_file(argv[3], &clen);
        int64_t expected = strtoll(argv[4], NULL, 10);
        int64_t *keys = NULL, *vals = NULL;
        size_t n = 0;
        decode_records(corpus, clen, &keys, &vals, &n);
        BpTree tree;
        bpt_init(&tree, n);
        for (size_t i = 0; i < n; i++) bpt_insert(&tree, keys[i], vals[i]);
        for (size_t i = 0; i < n; i += 2) bpt_remove(&tree, keys[i]);
        int rc = 0;
        if (strcmp(argv[2], "update") == 0) {
            BptStats st = bpt_stats(&tree);
            volatile uint32_t sink = st.checksum;
            (void)sink;
            if (st.leaves != expected) rc = 1;
        } else {
            int64_t sc = 0;
            uint32_t sh = 0;
            bpt_run_scan_batch(&tree, keys, n, &sc, &sh);
            volatile uint32_t sink = sh;
            (void)sink;
            if (sc != expected) rc = 1;
        }
        bpt_free(&tree);
        free(keys);
        free(vals);
        free(corpus);
        return rc;
    }

    if (strcmp(argv[1], "bench") == 0) {
        if (argc != 5) return 2;
        size_t clen = 0;
        uint8_t *corpus = read_file(argv[2], &clen);
        int warmups = atoi(argv[3]);
        int samples = atoi(argv[4]);
        int64_t *keys = NULL, *vals = NULL;
        size_t n = 0;
        decode_records(corpus, clen, &keys, &vals, &n);

        BpTree verify;
        bpt_init(&verify, n);
        for (size_t i = 0; i < n; i++) bpt_insert(&verify, keys[i], vals[i]);
        BptStats ins_st = bpt_stats(&verify);
        for (size_t i = 0; i < n; i += 2) bpt_remove(&verify, keys[i]);
        BptStats del_st = bpt_stats(&verify);

        double *t_upd = (double *)calloc((size_t)samples, sizeof(double));
        double *t_lkp = (double *)calloc((size_t)samples, sizeof(double));
        double *t_scn = (double *)calloc((size_t)samples, sizeof(double));
        volatile int64_t sink = 0;

        for (int i = -warmups; i < samples; i++) {
            double t0 = now_ms();
            BpTree tr;
            bpt_init(&tr, n);
            for (size_t k = 0; k < n; k++) bpt_insert(&tr, keys[k], vals[k]);
            for (size_t k = 0; k < n; k += 2) bpt_remove(&tr, keys[k]);
            double t1 = now_ms();
            sink ^= tr.size;
            bpt_free(&tr);
            if (i >= 0) t_upd[i] = t1 - t0;
        }

        int64_t lkp_misses = 0;
        uint32_t lkp_csum = 0;
        for (int i = -warmups; i < samples; i++) {
            double t0 = now_ms();
            bpt_run_lookup_batch(&verify, keys, n, &lkp_misses, &lkp_csum);
            double t1 = now_ms();
            sink ^= lkp_misses ^ (int64_t)lkp_csum;
            if (i >= 0) t_lkp[i] = t1 - t0;
        }

        int64_t scn_count = 0;
        uint32_t scn_csum = 0;
        for (int i = -warmups; i < samples; i++) {
            double t0 = now_ms();
            bpt_run_scan_batch(&verify, keys, n, &scn_count, &scn_csum);
            double t1 = now_ms();
            sink ^= scn_count ^ (int64_t)scn_csum;
            if (i >= 0) t_scn[i] = t1 - t0;
        }

        printf(
            "{\"raw_bytes\":%zu,\"record_count\":%zu,"
            "\"insert_count\":%" PRId64 ",\"insert_leaves\":%" PRId64 ",\"insert_height\":%" PRId64 ",\"insert_checksum\":%u,"
            "\"delete_count\":%" PRId64 ",\"delete_leaves\":%" PRId64 ",\"delete_height\":%" PRId64 ",\"delete_checksum\":%u,"
            "\"lookup_misses\":%" PRId64 ",\"lookup_checksum\":%u,"
            "\"scan_count\":%" PRId64 ",\"scan_checksum\":%u,\"update_ms\":[",
            clen, n,
            ins_st.count, ins_st.leaves, ins_st.height, ins_st.checksum,
            del_st.count, del_st.leaves, del_st.height, del_st.checksum,
            lkp_misses, lkp_csum, scn_count, scn_csum
        );
        for (int i = 0; i < samples; i++) printf("%s%.6f", i ? "," : "", t_upd[i]);
        printf("],\"lookup_ms\":[");
        for (int i = 0; i < samples; i++) printf("%s%.6f", i ? "," : "", t_lkp[i]);
        printf("],\"scan_ms\":[");
        for (int i = 0; i < samples; i++) printf("%s%.6f", i ? "," : "", t_scn[i]);
        printf("]}\n");

        bpt_free(&verify);
        free(t_upd);
        free(t_lkp);
        free(t_scn);
        free(keys);
        free(vals);
        free(corpus);
        (void)sink;
        return 0;
    }

    return 2;
}
