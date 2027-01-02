#include "bptree.h"

#include <stdlib.h>
#include <string.h>

static int32_t alloc_leaf(BpTree *t) {
    if (t->free_leaves_len > 0) {
        int32_t id = t->free_leaves[--t->free_leaves_len];
        t->leaves[id].len = 0;
        t->leaves[id].next = -1;
        return id;
    }
    if (t->leaves_len == t->leaves_cap) {
        t->leaves_cap = t->leaves_cap ? t->leaves_cap * 2 : 16;
        t->leaves = (BptLeaf *)realloc(t->leaves, t->leaves_cap * sizeof(BptLeaf));
        if (!t->leaves) abort();
    }
    int32_t id = (int32_t)t->leaves_len++;
    t->leaves[id].len = 0;
    t->leaves[id].next = -1;
    return id;
}

static void free_leaf(BpTree *t, int32_t id) {
    t->leaves[id].len = 0;
    t->leaves[id].next = -1;
    if (t->free_leaves_len == t->free_leaves_cap) {
        t->free_leaves_cap = t->free_leaves_cap ? t->free_leaves_cap * 2 : 32;
        t->free_leaves = (int32_t *)realloc(t->free_leaves, t->free_leaves_cap * sizeof(int32_t));
        if (!t->free_leaves) abort();
    }
    t->free_leaves[t->free_leaves_len++] = id;
}

static int32_t alloc_int(BpTree *t) {
    if (t->free_ints_len > 0) {
        int32_t id = t->free_ints[--t->free_ints_len];
        t->ints[id].nch = 0;
        return id;
    }
    if (t->ints_len == t->ints_cap) {
        t->ints_cap = t->ints_cap ? t->ints_cap * 2 : 8;
        t->ints = (BptInternal *)realloc(t->ints, t->ints_cap * sizeof(BptInternal));
        if (!t->ints) abort();
    }
    int32_t id = (int32_t)t->ints_len++;
    t->ints[id].nch = 0;
    return id;
}

static void free_int(BpTree *t, int32_t id) {
    t->ints[id].nch = 0;
    if (t->free_ints_len == t->free_ints_cap) {
        t->free_ints_cap = t->free_ints_cap ? t->free_ints_cap * 2 : 16;
        t->free_ints = (int32_t *)realloc(t->free_ints, t->free_ints_cap * sizeof(int32_t));
        if (!t->free_ints) abort();
    }
    t->free_ints[t->free_ints_len++] = id;
}

void bpt_init(BpTree *t, size_t cap_hint) {
    memset(t, 0, sizeof(*t));
    size_t est_l = cap_hint > 64 ? (cap_hint / 40) + 16 : 8;
    size_t est_i = (est_l / 32) + 8;
    t->leaves_cap = est_l;
    t->leaves = (BptLeaf *)malloc(est_l * sizeof(BptLeaf));
    t->ints_cap = est_i;
    t->ints = (BptInternal *)malloc(est_i * sizeof(BptInternal));
    if (!t->leaves || !t->ints) abort();
    t->root = alloc_leaf(t);
    t->root_is_leaf = true;
    t->height = 1;
    t->size = 0;
}

void bpt_free(BpTree *t) {
    free(t->leaves);
    free(t->free_leaves);
    free(t->ints);
    free(t->free_ints);
    memset(t, 0, sizeof(*t));
}

static inline int32_t lower_bound(const int64_t *arr, int32_t len, int64_t key) {
    int32_t lo = 0, hi = len;
    while (lo < hi) {
        int32_t mid = (lo + hi) >> 1;
        if (arr[mid] < key) lo = mid + 1;
        else hi = mid;
    }
    return lo;
}

static inline int32_t upper_bound(const int64_t *arr, int32_t len, int64_t key) {
    int32_t lo = 0, hi = len;
    while (lo < hi) {
        int32_t mid = (lo + hi) >> 1;
        if (arr[mid] <= key) lo = mid + 1;
        else hi = mid;
    }
    return lo;
}

typedef struct {
    bool split;
    int64_t sep;
    int32_t right;
} SplitRes;

static SplitRes insert_at(BpTree *t, int32_t node, int32_t depth, int64_t key, int64_t val) {
    if (depth == 1) {
        BptLeaf *lf = &t->leaves[node];
        int32_t idx = lower_bound(lf->keys, lf->len, key);
        if (idx < lf->len && lf->keys[idx] == key) {
            lf->vals[idx] = val;
            return (SplitRes){ false, 0, -1 };
        }
        if (idx < lf->len) {
            memmove(&lf->keys[idx + 1], &lf->keys[idx], (size_t)(lf->len - idx) * sizeof(int64_t));
            memmove(&lf->vals[idx + 1], &lf->vals[idx], (size_t)(lf->len - idx) * sizeof(int64_t));
        }
        lf->keys[idx] = key;
        lf->vals[idx] = val;
        lf->len++;
        t->size++;
        if (lf->len <= BPT_MAX_LEAF) return (SplitRes){ false, 0, -1 };

        int32_t r = alloc_leaf(t);
        lf = &t->leaves[node];
        BptLeaf *rf = &t->leaves[r];
        memcpy(rf->keys, &lf->keys[33], 32 * sizeof(int64_t));
        memcpy(rf->vals, &lf->vals[33], 32 * sizeof(int64_t));
        lf->len = 33;
        rf->len = 32;
        rf->next = lf->next;
        lf->next = r;
        return (SplitRes){ true, rf->keys[0], r };
    }

    BptInternal *in = &t->ints[node];
    int32_t cidx = upper_bound(in->keys, in->nch - 1, key);
    int32_t child = in->children[cidx];
    SplitRes sr = insert_at(t, child, depth - 1, key, val);
    if (!sr.split) return sr;

    in = &t->ints[node];
    int32_t nkeys = in->nch - 1;
    if (cidx < nkeys) {
        memmove(&in->keys[cidx + 1], &in->keys[cidx], (size_t)(nkeys - cidx) * sizeof(int64_t));
    }
    in->keys[cidx] = sr.sep;
    if (cidx + 1 < in->nch) {
        memmove(&in->children[cidx + 2], &in->children[cidx + 1], (size_t)(in->nch - (cidx + 1)) * sizeof(int32_t));
    }
    in->children[cidx + 1] = sr.right;
    in->nch++;
    if (in->nch <= BPT_MAX_CHILDREN) return (SplitRes){ false, 0, -1 };

    int64_t promoted = in->keys[32];
    int32_t r = alloc_int(t);
    in = &t->ints[node];
    BptInternal *rn = &t->ints[r];
    memcpy(rn->keys, &in->keys[33], 31 * sizeof(int64_t));
    memcpy(rn->children, &in->children[33], 32 * sizeof(int32_t));
    in->nch = 33;
    rn->nch = 32;
    return (SplitRes){ true, promoted, r };
}

void bpt_insert(BpTree *t, int64_t key, int64_t val) {
    SplitRes sr = insert_at(t, t->root, t->height, key, val);
    if (sr.split) {
        int32_t nr = alloc_int(t);
        t->ints[nr].keys[0] = sr.sep;
        t->ints[nr].children[0] = t->root;
        t->ints[nr].children[1] = sr.right;
        t->ints[nr].nch = 2;
        t->root = nr;
        t->root_is_leaf = false;
        t->height++;
    }
}

static void remove_int_entry(BptInternal *in, int32_t kidx, int32_t cidx) {
    int32_t nkeys = in->nch - 1;
    if (kidx + 1 < nkeys) {
        memmove(&in->keys[kidx], &in->keys[kidx + 1], (size_t)(nkeys - 1 - kidx) * sizeof(int64_t));
    }
    if (cidx + 1 < in->nch) {
        memmove(&in->children[cidx], &in->children[cidx + 1], (size_t)(in->nch - 1 - cidx) * sizeof(int32_t));
    }
    in->nch--;
}

static void rebalance_leaf(BpTree *t, int32_t parent, int32_t cidx) {
    BptInternal *pn = &t->ints[parent];
    int32_t child_id = pn->children[cidx];
    BptLeaf *ch = &t->leaves[child_id];
    if (ch->len >= BPT_MIN_LEAF) return;

    if (cidx > 0 && t->leaves[pn->children[cidx - 1]].len >= BPT_MIN_LEAF + 1) {
        BptLeaf *lf = &t->leaves[pn->children[cidx - 1]];
        memmove(&ch->keys[1], &ch->keys[0], (size_t)ch->len * sizeof(int64_t));
        memmove(&ch->vals[1], &ch->vals[0], (size_t)ch->len * sizeof(int64_t));
        ch->keys[0] = lf->keys[lf->len - 1];
        ch->vals[0] = lf->vals[lf->len - 1];
        lf->len--;
        ch->len++;
        pn->keys[cidx - 1] = ch->keys[0];
        return;
    }
    if (cidx + 1 < pn->nch && t->leaves[pn->children[cidx + 1]].len >= BPT_MIN_LEAF + 1) {
        BptLeaf *rf = &t->leaves[pn->children[cidx + 1]];
        ch->keys[ch->len] = rf->keys[0];
        ch->vals[ch->len] = rf->vals[0];
        ch->len++;
        rf->len--;
        memmove(&rf->keys[0], &rf->keys[1], (size_t)rf->len * sizeof(int64_t));
        memmove(&rf->vals[0], &rf->vals[1], (size_t)rf->len * sizeof(int64_t));
        pn->keys[cidx] = rf->keys[0];
        return;
    }
    if (cidx > 0) {
        BptLeaf *lf = &t->leaves[pn->children[cidx - 1]];
        memcpy(&lf->keys[lf->len], ch->keys, (size_t)ch->len * sizeof(int64_t));
        memcpy(&lf->vals[lf->len], ch->vals, (size_t)ch->len * sizeof(int64_t));
        lf->len += ch->len;
        lf->next = ch->next;
        free_leaf(t, child_id);
        remove_int_entry(pn, cidx - 1, cidx);
    } else {
        int32_t right_id = pn->children[cidx + 1];
        BptLeaf *rf = &t->leaves[right_id];
        memcpy(&ch->keys[ch->len], rf->keys, (size_t)rf->len * sizeof(int64_t));
        memcpy(&ch->vals[ch->len], rf->vals, (size_t)rf->len * sizeof(int64_t));
        ch->len += rf->len;
        ch->next = rf->next;
        free_leaf(t, right_id);
        remove_int_entry(pn, cidx, cidx + 1);
    }
}

static void rebalance_int(BpTree *t, int32_t parent, int32_t cidx) {
    BptInternal *pn = &t->ints[parent];
    int32_t child_id = pn->children[cidx];
    BptInternal *ch = &t->ints[child_id];
    if (ch->nch >= BPT_MIN_CHILDREN) return;

    if (cidx > 0 && t->ints[pn->children[cidx - 1]].nch >= BPT_MIN_CHILDREN + 1) {
        BptInternal *ln = &t->ints[pn->children[cidx - 1]];
        memmove(&ch->keys[1], &ch->keys[0], (size_t)(ch->nch - 1) * sizeof(int64_t));
        memmove(&ch->children[1], &ch->children[0], (size_t)ch->nch * sizeof(int32_t));
        ch->keys[0] = pn->keys[cidx - 1];
        ch->children[0] = ln->children[ln->nch - 1];
        pn->keys[cidx - 1] = ln->keys[ln->nch - 2];
        ln->nch--;
        ch->nch++;
        return;
    }
    if (cidx + 1 < pn->nch && t->ints[pn->children[cidx + 1]].nch >= BPT_MIN_CHILDREN + 1) {
        BptInternal *rn = &t->ints[pn->children[cidx + 1]];
        ch->keys[ch->nch - 1] = pn->keys[cidx];
        ch->children[ch->nch] = rn->children[0];
        ch->nch++;
        pn->keys[cidx] = rn->keys[0];
        rn->nch--;
        memmove(&rn->keys[0], &rn->keys[1], (size_t)(rn->nch - 1) * sizeof(int64_t));
        memmove(&rn->children[0], &rn->children[1], (size_t)rn->nch * sizeof(int32_t));
        return;
    }
    if (cidx > 0) {
        BptInternal *ln = &t->ints[pn->children[cidx - 1]];
        ln->keys[ln->nch - 1] = pn->keys[cidx - 1];
        memcpy(&ln->keys[ln->nch], ch->keys, (size_t)(ch->nch - 1) * sizeof(int64_t));
        memcpy(&ln->children[ln->nch], ch->children, (size_t)ch->nch * sizeof(int32_t));
        ln->nch += ch->nch;
        free_int(t, child_id);
        remove_int_entry(pn, cidx - 1, cidx);
    } else {
        int32_t right_id = pn->children[cidx + 1];
        BptInternal *rn = &t->ints[right_id];
        ch->keys[ch->nch - 1] = pn->keys[cidx];
        memcpy(&ch->keys[ch->nch], rn->keys, (size_t)(rn->nch - 1) * sizeof(int64_t));
        memcpy(&ch->children[ch->nch], rn->children, (size_t)rn->nch * sizeof(int32_t));
        ch->nch += rn->nch;
        free_int(t, right_id);
        remove_int_entry(pn, cidx, cidx + 1);
    }
}

static bool delete_at(BpTree *t, int32_t node, int32_t depth, int64_t key) {
    if (depth == 1) {
        BptLeaf *lf = &t->leaves[node];
        int32_t idx = lower_bound(lf->keys, lf->len, key);
        if (idx >= lf->len || lf->keys[idx] != key) return false;
        if (idx + 1 < lf->len) {
            memmove(&lf->keys[idx], &lf->keys[idx + 1], (size_t)(lf->len - 1 - idx) * sizeof(int64_t));
            memmove(&lf->vals[idx], &lf->vals[idx + 1], (size_t)(lf->len - 1 - idx) * sizeof(int64_t));
        }
        lf->len--;
        t->size--;
        return true;
    }

    BptInternal *in = &t->ints[node];
    int32_t cidx = upper_bound(in->keys, in->nch - 1, key);
    int32_t child = in->children[cidx];
    if (!delete_at(t, child, depth - 1, key)) return false;
    if (depth == 2) rebalance_leaf(t, node, cidx);
    else rebalance_int(t, node, cidx);
    return true;
}

void bpt_remove(BpTree *t, int64_t key) {
    delete_at(t, t->root, t->height, key);
    if (!t->root_is_leaf && t->ints[t->root].nch == 1) {
        int32_t old = t->root;
        int32_t only = t->ints[old].children[0];
        free_int(t, old);
        t->root = only;
        t->height--;
        if (t->height == 1) t->root_is_leaf = true;
    }
}

bool bpt_lookup(const BpTree *t, int64_t key, int64_t *out_val) {
    int32_t cur = t->root;
    int32_t d = t->height;
    while (d > 1) {
        const BptInternal *in = &t->ints[cur];
        cur = in->children[upper_bound(in->keys, in->nch - 1, key)];
        d--;
    }
    const BptLeaf *lf = &t->leaves[cur];
    int32_t idx = lower_bound(lf->keys, lf->len, key);
    if (idx < lf->len && lf->keys[idx] == key) {
        *out_val = lf->vals[idx];
        return true;
    }
    return false;
}

int64_t bpt_scan_into(const BpTree *t, int64_t start_key, int64_t limit, uint32_t *h) {
    if (limit <= 0) return 0;
    int32_t cur = t->root;
    int32_t d = t->height;
    while (d > 1) {
        const BptInternal *in = &t->ints[cur];
        cur = in->children[upper_bound(in->keys, in->nch - 1, start_key)];
        d--;
    }
    int32_t idx = lower_bound(t->leaves[cur].keys, t->leaves[cur].len, start_key);
    uint32_t hash = *h;
    int64_t taken = 0;
    while (cur >= 0 && taken < limit) {
        const BptLeaf *lf = &t->leaves[cur];
        while (idx < lf->len && taken < limit) {
            hash = bpt_fnv1a_i64(hash, lf->keys[idx]);
            hash = bpt_fnv1a_i64(hash, lf->vals[idx]);
            idx++;
            taken++;
        }
        cur = lf->next;
        idx = 0;
    }
    *h = hash;
    return taken;
}

BptStats bpt_stats(const BpTree *t) {
    int32_t cur = t->root;
    int32_t d = t->height;
    while (d > 1) {
        cur = t->ints[cur].children[0];
        d--;
    }
    int64_t leaves = 0, entries = 0;
    uint32_t h = BPT_FNV_OFFSET;
    while (cur >= 0) {
        leaves++;
        const BptLeaf *lf = &t->leaves[cur];
        for (int32_t i = 0; i < lf->len; i++) {
            h = bpt_fnv1a_i64(h, lf->keys[i]);
            h = bpt_fnv1a_i64(h, lf->vals[i]);
            entries++;
        }
        cur = lf->next;
    }
    return (BptStats){ entries, leaves, t->height, h };
}

void bpt_run_lookup_batch(const BpTree *t, const int64_t *keys, size_t n, int64_t *out_misses, uint32_t *out_hash) {
    int64_t misses = 0;
    uint32_t h = BPT_FNV_OFFSET;
    for (size_t i = 0; i < n; i++) {
        size_t idx = (i * 40503u) % n;
        int64_t val = 0;
        if (bpt_lookup(t, keys[idx], &val)) h = bpt_fnv1a_i64(h, val);
        else misses++;
    }
    *out_misses = misses;
    *out_hash = h;
}

void bpt_run_scan_batch(const BpTree *t, const int64_t *keys, size_t n, int64_t *out_count, uint32_t *out_hash) {
    int64_t total = 0;
    uint32_t h = BPT_FNV_OFFSET;
    for (size_t j = 0; j < BPT_SCAN_QUERIES; j++) {
        size_t idx = (j * 40503u + 1u) % n;
        total += bpt_scan_into(t, keys[idx], BPT_SCAN_LIMIT, &h);
    }
    *out_count = total;
    *out_hash = h;
}
