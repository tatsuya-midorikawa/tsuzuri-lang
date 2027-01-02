#ifndef TSUZURI_BENCH_BPTREE_HPP
#define TSUZURI_BENCH_BPTREE_HPP

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <utility>
#include <vector>

namespace bptree_bench {

constexpr int32_t kMaxLeaf = 64;
constexpr int32_t kMinLeaf = 32;
constexpr int32_t kMaxChildren = 64;
constexpr int32_t kMinChildren = 32;
constexpr size_t kScanQueries = 4096;
constexpr int64_t kScanLimit = 100;
constexpr uint32_t kFnvOffset = 2166136261u;
constexpr uint32_t kFnvPrime = 16777619u;

inline uint32_t fnv1a_step(uint32_t h, uint32_t v) {
    return (h ^ v) * kFnvPrime;
}

inline uint32_t fnv1a_i64(uint32_t h, int64_t v) {
    uint64_t u = static_cast<uint64_t>(v);
    h = fnv1a_step(h, static_cast<uint32_t>(u & 0xffffffffu));
    return fnv1a_step(h, static_cast<uint32_t>((u >> 32) & 0xffffffffu));
}

struct TreeStats {
    int64_t count = 0;
    int64_t leaves = 0;
    int64_t height = 1;
    uint32_t checksum = kFnvOffset;
};

class BpTree {
public:
    explicit BpTree(size_t cap_hint = 64);

    void insert(int64_t key, int64_t val);
    void remove(int64_t key);
    std::optional<int64_t> lookup(int64_t key) const;
    int64_t scan_into(int64_t start_key, int64_t limit, uint32_t &h) const;
    TreeStats stats() const;
    int64_t size() const { return size_; }

    std::pair<int64_t, uint32_t> run_lookup_batch(const std::vector<int64_t> &keys) const;
    std::pair<int64_t, uint32_t> run_scan_batch(const std::vector<int64_t> &keys) const;

private:
    struct Leaf {
        std::array<int64_t, 65> keys{};
        std::array<int64_t, 65> vals{};
        int32_t len = 0;
        int32_t next = -1;
    };

    struct Internal {
        std::array<int64_t, 64> keys{};
        std::array<int32_t, 65> children{};
        int32_t nch = 0;
    };

    struct SplitRes {
        bool split = false;
        int64_t sep = 0;
        int32_t right = -1;
    };

    int32_t alloc_leaf();
    void free_leaf(int32_t id);
    int32_t alloc_int();
    void free_int(int32_t id);
    SplitRes insert_at(int32_t node, int32_t depth, int64_t key, int64_t val);
    bool delete_at(int32_t node, int32_t depth, int64_t key);
    void rebalance_leaf(int32_t parent, int32_t cidx);
    void rebalance_int(int32_t parent, int32_t cidx);

    std::vector<Leaf> leaves_;
    std::vector<int32_t> free_leaves_;
    std::vector<Internal> ints_;
    std::vector<int32_t> free_ints_;
    int32_t root_ = 0;
    bool root_is_leaf_ = true;
    int32_t height_ = 1;
    int64_t size_ = 0;
};

} // namespace bptree_bench

#endif
