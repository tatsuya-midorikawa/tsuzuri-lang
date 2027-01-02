#include "bptree.hpp"

#include <cstring>

namespace bptree_bench {

namespace {

inline int32_t lower_bound(const int64_t *arr, int32_t len, int64_t key) {
    int32_t lo = 0, hi = len;
    while (lo < hi) {
        int32_t mid = (lo + hi) >> 1;
        if (arr[mid] < key) lo = mid + 1;
        else hi = mid;
    }
    return lo;
}

inline int32_t upper_bound(const int64_t *arr, int32_t len, int64_t key) {
    int32_t lo = 0, hi = len;
    while (lo < hi) {
        int32_t mid = (lo + hi) >> 1;
        if (arr[mid] <= key) lo = mid + 1;
        else hi = mid;
    }
    return lo;
}

} // namespace

BpTree::BpTree(size_t cap_hint) {
    size_t est_l = cap_hint > 64 ? (cap_hint / 40) + 16 : 8;
    leaves_.reserve(est_l);
    ints_.reserve((est_l / 32) + 8);
    root_ = alloc_leaf();
}

int32_t BpTree::alloc_leaf() {
    if (!free_leaves_.empty()) {
        int32_t id = free_leaves_.back();
        free_leaves_.pop_back();
        leaves_[static_cast<size_t>(id)].len = 0;
        leaves_[static_cast<size_t>(id)].next = -1;
        return id;
    }
    int32_t id = static_cast<int32_t>(leaves_.size());
    leaves_.emplace_back();
    return id;
}

void BpTree::free_leaf(int32_t id) {
    leaves_[static_cast<size_t>(id)].len = 0;
    leaves_[static_cast<size_t>(id)].next = -1;
    free_leaves_.push_back(id);
}

int32_t BpTree::alloc_int() {
    if (!free_ints_.empty()) {
        int32_t id = free_ints_.back();
        free_ints_.pop_back();
        ints_[static_cast<size_t>(id)].nch = 0;
        return id;
    }
    int32_t id = static_cast<int32_t>(ints_.size());
    ints_.emplace_back();
    return id;
}

void BpTree::free_int(int32_t id) {
    ints_[static_cast<size_t>(id)].nch = 0;
    free_ints_.push_back(id);
}

BpTree::SplitRes BpTree::insert_at(int32_t node, int32_t depth, int64_t key, int64_t val) {
    if (depth == 1) {
        Leaf &lf = leaves_[static_cast<size_t>(node)];
        int32_t idx = lower_bound(lf.keys.data(), lf.len, key);
        if (idx < lf.len && lf.keys[static_cast<size_t>(idx)] == key) {
            lf.vals[static_cast<size_t>(idx)] = val;
            return {};
        }
        if (idx < lf.len) {
            std::memmove(&lf.keys[static_cast<size_t>(idx + 1)], &lf.keys[static_cast<size_t>(idx)], static_cast<size_t>(lf.len - idx) * sizeof(int64_t));
            std::memmove(&lf.vals[static_cast<size_t>(idx + 1)], &lf.vals[static_cast<size_t>(idx)], static_cast<size_t>(lf.len - idx) * sizeof(int64_t));
        }
        lf.keys[static_cast<size_t>(idx)] = key;
        lf.vals[static_cast<size_t>(idx)] = val;
        lf.len++;
        size_++;
        if (lf.len <= kMaxLeaf) return {};

        int32_t r = alloc_leaf();
        Leaf &lref = leaves_[static_cast<size_t>(node)];
        Leaf &rref = leaves_[static_cast<size_t>(r)];
        std::memcpy(rref.keys.data(), &lref.keys[33], 32 * sizeof(int64_t));
        std::memcpy(rref.vals.data(), &lref.vals[33], 32 * sizeof(int64_t));
        lref.len = 33;
        rref.len = 32;
        rref.next = lref.next;
        lref.next = r;
        return {true, rref.keys[0], r};
    }

    int32_t cidx = upper_bound(ints_[static_cast<size_t>(node)].keys.data(), ints_[static_cast<size_t>(node)].nch - 1, key);
    int32_t child = ints_[static_cast<size_t>(node)].children[static_cast<size_t>(cidx)];
    SplitRes sr = insert_at(child, depth - 1, key, val);
    if (!sr.split) return {};

    Internal &in = ints_[static_cast<size_t>(node)];
    int32_t nkeys = in.nch - 1;
    if (cidx < nkeys) {
        std::memmove(&in.keys[static_cast<size_t>(cidx + 1)], &in.keys[static_cast<size_t>(cidx)], static_cast<size_t>(nkeys - cidx) * sizeof(int64_t));
    }
    in.keys[static_cast<size_t>(cidx)] = sr.sep;
    if (cidx + 1 < in.nch) {
        std::memmove(&in.children[static_cast<size_t>(cidx + 2)], &in.children[static_cast<size_t>(cidx + 1)], static_cast<size_t>(in.nch - (cidx + 1)) * sizeof(int32_t));
    }
    in.children[static_cast<size_t>(cidx + 1)] = sr.right;
    in.nch++;
    if (in.nch <= kMaxChildren) return {};

    int64_t promoted = in.keys[32];
    int32_t r = alloc_int();
    Internal &lref = ints_[static_cast<size_t>(node)];
    Internal &rref = ints_[static_cast<size_t>(r)];
    std::memcpy(rref.keys.data(), &lref.keys[33], 31 * sizeof(int64_t));
    std::memcpy(rref.children.data(), &lref.children[33], 32 * sizeof(int32_t));
    lref.nch = 33;
    rref.nch = 32;
    return {true, promoted, r};
}

void BpTree::insert(int64_t key, int64_t val) {
    SplitRes sr = insert_at(root_, height_, key, val);
    if (sr.split) {
        int32_t nr = alloc_int();
        Internal &rn = ints_[static_cast<size_t>(nr)];
        rn.keys[0] = sr.sep;
        rn.children[0] = root_;
        rn.children[1] = sr.right;
        rn.nch = 2;
        root_ = nr;
        root_is_leaf_ = false;
        height_++;
    }
}

void BpTree::rebalance_leaf(int32_t parent, int32_t cidx) {
    Internal &pn = ints_[static_cast<size_t>(parent)];
    int32_t child_id = pn.children[static_cast<size_t>(cidx)];
    Leaf &ch = leaves_[static_cast<size_t>(child_id)];
    if (ch.len >= kMinLeaf) return;

    auto remove_entry = [&](int32_t ki, int32_t ci) {
        int32_t nkeys = pn.nch - 1;
        if (ki + 1 < nkeys) std::memmove(&pn.keys[static_cast<size_t>(ki)], &pn.keys[static_cast<size_t>(ki + 1)], static_cast<size_t>(nkeys - 1 - ki) * sizeof(int64_t));
        if (ci + 1 < pn.nch) std::memmove(&pn.children[static_cast<size_t>(ci)], &pn.children[static_cast<size_t>(ci + 1)], static_cast<size_t>(pn.nch - 1 - ci) * sizeof(int32_t));
        pn.nch--;
    };

    if (cidx > 0 && leaves_[static_cast<size_t>(pn.children[static_cast<size_t>(cidx - 1)])].len >= kMinLeaf + 1) {
        Leaf &lf = leaves_[static_cast<size_t>(pn.children[static_cast<size_t>(cidx - 1)])];
        std::memmove(&ch.keys[1], &ch.keys[0], static_cast<size_t>(ch.len) * sizeof(int64_t));
        std::memmove(&ch.vals[1], &ch.vals[0], static_cast<size_t>(ch.len) * sizeof(int64_t));
        ch.keys[0] = lf.keys[static_cast<size_t>(lf.len - 1)];
        ch.vals[0] = lf.vals[static_cast<size_t>(lf.len - 1)];
        lf.len--;
        ch.len++;
        pn.keys[static_cast<size_t>(cidx - 1)] = ch.keys[0];
        return;
    }
    if (cidx + 1 < pn.nch && leaves_[static_cast<size_t>(pn.children[static_cast<size_t>(cidx + 1)])].len >= kMinLeaf + 1) {
        Leaf &rf = leaves_[static_cast<size_t>(pn.children[static_cast<size_t>(cidx + 1)])];
        ch.keys[static_cast<size_t>(ch.len)] = rf.keys[0];
        ch.vals[static_cast<size_t>(ch.len)] = rf.vals[0];
        ch.len++;
        rf.len--;
        std::memmove(&rf.keys[0], &rf.keys[1], static_cast<size_t>(rf.len) * sizeof(int64_t));
        std::memmove(&rf.vals[0], &rf.vals[1], static_cast<size_t>(rf.len) * sizeof(int64_t));
        pn.keys[static_cast<size_t>(cidx)] = rf.keys[0];
        return;
    }
    if (cidx > 0) {
        Leaf &lf = leaves_[static_cast<size_t>(pn.children[static_cast<size_t>(cidx - 1)])];
        std::memcpy(&lf.keys[static_cast<size_t>(lf.len)], ch.keys.data(), static_cast<size_t>(ch.len) * sizeof(int64_t));
        std::memcpy(&lf.vals[static_cast<size_t>(lf.len)], ch.vals.data(), static_cast<size_t>(ch.len) * sizeof(int64_t));
        lf.len += ch.len;
        lf.next = ch.next;
        free_leaf(child_id);
        remove_entry(cidx - 1, cidx);
    } else {
        int32_t right_id = pn.children[static_cast<size_t>(cidx + 1)];
        Leaf &rf = leaves_[static_cast<size_t>(right_id)];
        std::memcpy(&ch.keys[static_cast<size_t>(ch.len)], rf.keys.data(), static_cast<size_t>(rf.len) * sizeof(int64_t));
        std::memcpy(&ch.vals[static_cast<size_t>(ch.len)], rf.vals.data(), static_cast<size_t>(rf.len) * sizeof(int64_t));
        ch.len += rf.len;
        ch.next = rf.next;
        free_leaf(right_id);
        remove_entry(cidx, cidx + 1);
    }
}

void BpTree::rebalance_int(int32_t parent, int32_t cidx) {
    Internal &pn = ints_[static_cast<size_t>(parent)];
    int32_t child_id = pn.children[static_cast<size_t>(cidx)];
    Internal &ch = ints_[static_cast<size_t>(child_id)];
    if (ch.nch >= kMinChildren) return;

    auto remove_entry = [&](int32_t ki, int32_t ci) {
        int32_t nkeys = pn.nch - 1;
        if (ki + 1 < nkeys) std::memmove(&pn.keys[static_cast<size_t>(ki)], &pn.keys[static_cast<size_t>(ki + 1)], static_cast<size_t>(nkeys - 1 - ki) * sizeof(int64_t));
        if (ci + 1 < pn.nch) std::memmove(&pn.children[static_cast<size_t>(ci)], &pn.children[static_cast<size_t>(ci + 1)], static_cast<size_t>(pn.nch - 1 - ci) * sizeof(int32_t));
        pn.nch--;
    };

    if (cidx > 0 && ints_[static_cast<size_t>(pn.children[static_cast<size_t>(cidx - 1)])].nch >= kMinChildren + 1) {
        Internal &ln = ints_[static_cast<size_t>(pn.children[static_cast<size_t>(cidx - 1)])];
        std::memmove(&ch.keys[1], &ch.keys[0], static_cast<size_t>(ch.nch - 1) * sizeof(int64_t));
        std::memmove(&ch.children[1], &ch.children[0], static_cast<size_t>(ch.nch) * sizeof(int32_t));
        ch.keys[0] = pn.keys[static_cast<size_t>(cidx - 1)];
        ch.children[0] = ln.children[static_cast<size_t>(ln.nch - 1)];
        pn.keys[static_cast<size_t>(cidx - 1)] = ln.keys[static_cast<size_t>(ln.nch - 2)];
        ln.nch--;
        ch.nch++;
        return;
    }
    if (cidx + 1 < pn.nch && ints_[static_cast<size_t>(pn.children[static_cast<size_t>(cidx + 1)])].nch >= kMinChildren + 1) {
        Internal &rn = ints_[static_cast<size_t>(pn.children[static_cast<size_t>(cidx + 1)])];
        ch.keys[static_cast<size_t>(ch.nch - 1)] = pn.keys[static_cast<size_t>(cidx)];
        ch.children[static_cast<size_t>(ch.nch)] = rn.children[0];
        ch.nch++;
        pn.keys[static_cast<size_t>(cidx)] = rn.keys[0];
        rn.nch--;
        std::memmove(&rn.keys[0], &rn.keys[1], static_cast<size_t>(rn.nch - 1) * sizeof(int64_t));
        std::memmove(&rn.children[0], &rn.children[1], static_cast<size_t>(rn.nch) * sizeof(int32_t));
        return;
    }
    if (cidx > 0) {
        Internal &ln = ints_[static_cast<size_t>(pn.children[static_cast<size_t>(cidx - 1)])];
        ln.keys[static_cast<size_t>(ln.nch - 1)] = pn.keys[static_cast<size_t>(cidx - 1)];
        std::memcpy(&ln.keys[static_cast<size_t>(ln.nch)], ch.keys.data(), static_cast<size_t>(ch.nch - 1) * sizeof(int64_t));
        std::memcpy(&ln.children[static_cast<size_t>(ln.nch)], ch.children.data(), static_cast<size_t>(ch.nch) * sizeof(int32_t));
        ln.nch += ch.nch;
        free_int(child_id);
        remove_entry(cidx - 1, cidx);
    } else {
        int32_t right_id = pn.children[static_cast<size_t>(cidx + 1)];
        Internal &rn = ints_[static_cast<size_t>(right_id)];
        ch.keys[static_cast<size_t>(ch.nch - 1)] = pn.keys[static_cast<size_t>(cidx)];
        std::memcpy(&ch.keys[static_cast<size_t>(ch.nch)], rn.keys.data(), static_cast<size_t>(rn.nch - 1) * sizeof(int64_t));
        std::memcpy(&ch.children[static_cast<size_t>(ch.nch)], rn.children.data(), static_cast<size_t>(rn.nch) * sizeof(int32_t));
        ch.nch += rn.nch;
        free_int(right_id);
        remove_entry(cidx, cidx + 1);
    }
}

bool BpTree::delete_at(int32_t node, int32_t depth, int64_t key) {
    if (depth == 1) {
        Leaf &lf = leaves_[static_cast<size_t>(node)];
        int32_t idx = lower_bound(lf.keys.data(), lf.len, key);
        if (idx >= lf.len || lf.keys[static_cast<size_t>(idx)] != key) return false;
        if (idx + 1 < lf.len) {
            std::memmove(&lf.keys[static_cast<size_t>(idx)], &lf.keys[static_cast<size_t>(idx + 1)], static_cast<size_t>(lf.len - 1 - idx) * sizeof(int64_t));
            std::memmove(&lf.vals[static_cast<size_t>(idx)], &lf.vals[static_cast<size_t>(idx + 1)], static_cast<size_t>(lf.len - 1 - idx) * sizeof(int64_t));
        }
        lf.len--;
        size_--;
        return true;
    }

    Internal &in = ints_[static_cast<size_t>(node)];
    int32_t cidx = upper_bound(in.keys.data(), in.nch - 1, key);
    int32_t child = in.children[static_cast<size_t>(cidx)];
    if (!delete_at(child, depth - 1, key)) return false;
    if (depth == 2) rebalance_leaf(node, cidx);
    else rebalance_int(node, cidx);
    return true;
}

void BpTree::remove(int64_t key) {
    delete_at(root_, height_, key);
    if (!root_is_leaf_ && ints_[static_cast<size_t>(root_)].nch == 1) {
        int32_t old = root_;
        int32_t only = ints_[static_cast<size_t>(old)].children[0];
        free_int(old);
        root_ = only;
        height_--;
        if (height_ == 1) root_is_leaf_ = true;
    }
}

std::optional<int64_t> BpTree::lookup(int64_t key) const {
    int32_t cur = root_;
    int32_t d = height_;
    while (d > 1) {
        const Internal &in = ints_[static_cast<size_t>(cur)];
        cur = in.children[static_cast<size_t>(upper_bound(in.keys.data(), in.nch - 1, key))];
        d--;
    }
    const Leaf &lf = leaves_[static_cast<size_t>(cur)];
    int32_t idx = lower_bound(lf.keys.data(), lf.len, key);
    if (idx < lf.len && lf.keys[static_cast<size_t>(idx)] == key) return lf.vals[static_cast<size_t>(idx)];
    return std::nullopt;
}

int64_t BpTree::scan_into(int64_t start_key, int64_t limit, uint32_t &h) const {
    if (limit <= 0) return 0;
    int32_t cur = root_;
    int32_t d = height_;
    while (d > 1) {
        const Internal &in = ints_[static_cast<size_t>(cur)];
        cur = in.children[static_cast<size_t>(upper_bound(in.keys.data(), in.nch - 1, start_key))];
        d--;
    }
    int32_t idx = lower_bound(leaves_[static_cast<size_t>(cur)].keys.data(), leaves_[static_cast<size_t>(cur)].len, start_key);
    uint32_t hash = h;
    int64_t taken = 0;
    while (cur >= 0 && taken < limit) {
        const Leaf &lf = leaves_[static_cast<size_t>(cur)];
        while (idx < lf.len && taken < limit) {
            hash = fnv1a_i64(hash, lf.keys[static_cast<size_t>(idx)]);
            hash = fnv1a_i64(hash, lf.vals[static_cast<size_t>(idx)]);
            idx++;
            taken++;
        }
        cur = lf.next;
        idx = 0;
    }
    h = hash;
    return taken;
}

TreeStats BpTree::stats() const {
    int32_t cur = root_;
    int32_t d = height_;
    while (d > 1) {
        cur = ints_[static_cast<size_t>(cur)].children[0];
        d--;
    }
    TreeStats st;
    st.height = height_;
    while (cur >= 0) {
        st.leaves++;
        const Leaf &lf = leaves_[static_cast<size_t>(cur)];
        for (int32_t i = 0; i < lf.len; i++) {
            st.checksum = fnv1a_i64(st.checksum, lf.keys[static_cast<size_t>(i)]);
            st.checksum = fnv1a_i64(st.checksum, lf.vals[static_cast<size_t>(i)]);
            st.count++;
        }
        cur = lf.next;
    }
    return st;
}

std::pair<int64_t, uint32_t> BpTree::run_lookup_batch(const std::vector<int64_t> &keys) const {
    const size_t n = keys.size();
    int64_t misses = 0;
    uint32_t h = kFnvOffset;
    for (size_t i = 0; i < n; i++) {
        size_t idx = (i * 40503u) % n;
        auto v = lookup(keys[idx]);
        if (v) h = fnv1a_i64(h, *v);
        else misses++;
    }
    return {misses, h};
}

std::pair<int64_t, uint32_t> BpTree::run_scan_batch(const std::vector<int64_t> &keys) const {
    const size_t n = keys.size();
    int64_t total = 0;
    uint32_t h = kFnvOffset;
    for (size_t j = 0; j < kScanQueries; j++) {
        size_t idx = (j * 40503u + 1u) % n;
        total += scan_into(keys[idx], kScanLimit, h);
    }
    return {total, h};
}

} // namespace bptree_bench
