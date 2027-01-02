#include <chrono>
#include <cinttypes>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <map>
#include <vector>

namespace {

constexpr uint32_t kFnvOffset = 2166136261u;
constexpr uint32_t kFnvPrime = 16777619u;

inline uint64_t next_state(uint64_t state) {
    return state * 6364136223846793005ull + 1442695040888963407ull;
}

inline uint64_t fold_val(uint64_t total, uint64_t value) {
    return total * 31ull + value;
}

inline uint32_t fnv1a_step(uint32_t h, uint32_t v) {
    return (h ^ v) * kFnvPrime;
}

inline uint32_t fnv1a_u64(uint32_t h, uint64_t u) {
    h = fnv1a_step(h, static_cast<uint32_t>(u & 0xffffffffu));
    return fnv1a_step(h, static_cast<uint32_t>((u >> 32) & 0xffffffffu));
}

std::vector<uint64_t> random_keys(size_t size) {
    std::vector<uint64_t> keys(size);
    uint64_t state = 88172645463325252ull;
    for (size_t i = 0; i < size; i++) {
        state = next_state(state);
        keys[i] = state >> 20;
    }
    return keys;
}

std::map<uint64_t, uint64_t> filled(const std::vector<uint64_t> &keys) {
    std::map<uint64_t, uint64_t> m;
    for (uint64_t k : keys) m[k] = k & 1023ull;
    return m;
}

uint32_t asc_hash(const std::map<uint64_t, uint64_t> &m) {
    uint32_t h = kFnvOffset;
    for (const auto &[k, v] : m) h = fnv1a_u64(fnv1a_u64(h, k), v);
    return h;
}

void print_ms(const std::vector<double> &vals) {
    std::printf("[");
    for (size_t i = 0; i < vals.size(); i++) std::printf("%s%.6f", i ? "," : "", vals[i]);
    std::printf("]");
}

} // namespace

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    const char *cmd = argv[1];
    size_t size = static_cast<size_t>(std::strtoull(argv[2], nullptr, 10));

    if (std::strcmp(cmd, "verify") == 0) {
        auto keys = random_keys(size);
        auto m = filled(keys);
        size_t ins_len = m.size();
        uint32_t ins_hash = asc_hash(m);
        uint64_t lkp_total = 0;
        for (uint64_t k : keys) {
            auto it = m.find(k);
            lkp_total = fold_val(lkp_total, it != m.end() ? it->second : 0ull);
        }
        for (size_t i = 0; i < size; i += 2) m.erase(keys[i]);
        size_t half_len = m.size();
        uint32_t half_hash = asc_hash(m);
        std::map<int64_t, int64_t> asc;
        for (size_t i = 0; i < size; i++) asc[static_cast<int64_t>(i)] = 1;
        std::printf(
            "{\"size\":%zu,\"insert_len\":%zu,\"insert_hash\":%u,\"half_delete_len\":%zu,\"half_delete_hash\":%u,\"lookup_checksum\":\"%" PRIu64 "\",\"asc_len\":%zu}\n",
            size, ins_len, ins_hash, half_len, half_hash, lkp_total, asc.size()
        );
        return 0;
    }

    if (std::strcmp(cmd, "insert_random") == 0) {
        auto keys = random_keys(size);
        auto m = filled(keys);
        volatile size_t sink = m.size();
        (void)sink;
        return 0;
    }

    if (std::strcmp(cmd, "lib-bench") == 0) {
        if (argc != 5) return 2;
        int warmups = std::atoi(argv[3]);
        int samples = std::atoi(argv[4]);
        auto keys = random_keys(size);
        std::vector<double> t_ins(static_cast<size_t>(samples));
        std::vector<double> t_lkp(static_cast<size_t>(samples));
        std::vector<double> t_rem(static_cast<size_t>(samples));
        std::vector<double> t_asc(static_cast<size_t>(samples));
        volatile uint64_t sink = 0;

        using Clock = std::chrono::steady_clock;
        auto ms = [](Clock::time_point a, Clock::time_point b) {
            return std::chrono::duration<double, std::milli>(b - a).count();
        };

        size_t ins_len = 0;
        for (int i = -warmups; i < samples; i++) {
            auto t0 = Clock::now();
            auto m = filled(keys);
            auto t1 = Clock::now();
            ins_len = m.size();
            sink ^= ins_len;
            if (i >= 0) t_ins[static_cast<size_t>(i)] = ms(t0, t1);
        }

        auto base_map = filled(keys);
        uint64_t lkp_total = 0;
        for (int i = -warmups; i < samples; i++) {
            auto t0 = Clock::now();
            uint64_t total = 0;
            for (uint64_t k : keys) {
                auto it = base_map.find(k);
                total = fold_val(total, it != base_map.end() ? it->second : 0ull);
            }
            auto t1 = Clock::now();
            lkp_total = total;
            sink ^= total;
            if (i >= 0) t_lkp[static_cast<size_t>(i)] = ms(t0, t1);
        }

        size_t rem_len = 0;
        for (int i = -warmups; i < samples; i++) {
            auto m = filled(keys);
            auto t0 = Clock::now();
            for (uint64_t k : keys) m.erase(k);
            auto t1 = Clock::now();
            rem_len = m.size();
            sink ^= rem_len;
            if (i >= 0) t_rem[static_cast<size_t>(i)] = ms(t0, t1);
        }

        size_t asc_len = 0;
        for (int i = -warmups; i < samples; i++) {
            auto t0 = Clock::now();
            std::map<int64_t, int64_t> m;
            for (size_t idx = 0; idx < size; idx++) m[static_cast<int64_t>(idx)] = 1;
            auto t1 = Clock::now();
            asc_len = m.size();
            sink ^= asc_len;
            if (i >= 0) t_asc[static_cast<size_t>(i)] = ms(t0, t1);
        }

        std::printf(
            "{\"size\":%zu,\"insert_len\":%zu,\"lookup_checksum\":\"%" PRIu64 "\",\"remove_len\":%zu,\"asc_len\":%zu,\"insert_random_ms\":",
            size, ins_len, lkp_total, rem_len, asc_len
        );
        print_ms(t_ins);
        std::printf(",\"lookup_random_ms\":");
        print_ms(t_lkp);
        std::printf(",\"remove_random_ms\":");
        print_ms(t_rem);
        std::printf(",\"insert_ascending_ms\":");
        print_ms(t_asc);
        std::printf("}\n");
        (void)sink;
        return 0;
    }

    return 2;
}
