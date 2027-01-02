#include "bptree.hpp"

#include <chrono>
#include <cinttypes>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <sstream>
#include <string>
#include <vector>

namespace {

std::vector<uint8_t> read_file(const char *path) {
    std::ifstream in(path, std::ios::binary | std::ios::ate);
    if (!in) std::exit(1);
    std::streamoff sz = in.tellg();
    in.seekg(0);
    std::vector<uint8_t> buf(static_cast<size_t>(sz > 0 ? sz : 0));
    if (!buf.empty()) in.read(reinterpret_cast<char *>(buf.data()), sz);
    return buf;
}

int64_t read_i64_le(const uint8_t *p) {
    uint64_t v = static_cast<uint64_t>(p[0])
        | (static_cast<uint64_t>(p[1]) << 8)
        | (static_cast<uint64_t>(p[2]) << 16)
        | (static_cast<uint64_t>(p[3]) << 24)
        | (static_cast<uint64_t>(p[4]) << 32)
        | (static_cast<uint64_t>(p[5]) << 40)
        | (static_cast<uint64_t>(p[6]) << 48)
        | (static_cast<uint64_t>(p[7]) << 56);
    return static_cast<int64_t>(v);
}

void decode_records(const std::vector<uint8_t> &buf, std::vector<int64_t> &keys, std::vector<int64_t> &vals) {
    size_t n = buf.size() / 16;
    keys.resize(n);
    vals.resize(n);
    for (size_t i = 0; i < n; i++) {
        keys[i] = read_i64_le(buf.data() + i * 16);
        vals[i] = read_i64_le(buf.data() + i * 16 + 8);
    }
}

int64_t parse_i64_str(const std::string &s) {
    size_t i = 0;
    bool neg = false;
    if (i < s.size() && s[i] == '-') { neg = true; i++; }
    uint64_t acc = 0;
    while (i < s.size()) { acc = acc * 10ull + static_cast<uint64_t>(s[i++] - '0'); }
    return neg ? static_cast<int64_t>(0ull - acc) : static_cast<int64_t>(acc);
}

} // namespace

int main(int argc, char **argv) {
    if (argc < 2) return 2;

    if (std::strcmp(argv[1], "check") == 0) {
        if (argc != 4) return 2;
        std::ifstream in(argv[2]);
        std::ofstream out(argv[3], std::ios::binary);
        if (!in || !out) return 1;
        std::string line;
        std::getline(in, line);
        size_t count = static_cast<size_t>(std::stoull(line));
        for (size_t c = 0; c < count; c++) {
            std::getline(in, line);
            std::istringstream iss(line);
            bptree_bench::BpTree tree(64);
            uint32_t op_h = bptree_bench::kFnvOffset;
            std::string op;
            while (iss >> op) {
                if (op == "I") {
                    std::string ks, vs;
                    iss >> ks >> vs;
                    tree.insert(parse_i64_str(ks), parse_i64_str(vs));
                } else if (op == "R") {
                    std::string as, bs, ss;
                    iss >> as >> bs >> ss;
                    int64_t a = parse_i64_str(as), b = parse_i64_str(bs), step = parse_i64_str(ss);
                    if (step > 0) for (int64_t k = a; k <= b; k += step) tree.insert(k, k * 3 + 7);
                    else for (int64_t k = a; k >= b; k += step) tree.insert(k, k * 3 + 7);
                } else if (op == "D") {
                    std::string ks;
                    iss >> ks;
                    tree.remove(parse_i64_str(ks));
                } else if (op == "DR") {
                    std::string as, bs, ss;
                    iss >> as >> bs >> ss;
                    int64_t a = parse_i64_str(as), b = parse_i64_str(bs), step = parse_i64_str(ss);
                    if (step > 0) for (int64_t k = a; k <= b; k += step) tree.remove(k);
                    else for (int64_t k = a; k >= b; k += step) tree.remove(k);
                } else if (op == "G") {
                    std::string ks;
                    iss >> ks;
                    auto v = tree.lookup(parse_i64_str(ks));
                    if (v) op_h = bptree_bench::fnv1a_i64(bptree_bench::fnv1a_step(op_h, 1u), *v);
                    else op_h = bptree_bench::fnv1a_step(op_h, 0u);
                } else if (op == "S") {
                    std::string ks, ls;
                    iss >> ks >> ls;
                    uint32_t sh = bptree_bench::kFnvOffset;
                    int64_t cnt = tree.scan_into(parse_i64_str(ks), parse_i64_str(ls), sh);
                    op_h = bptree_bench::fnv1a_step(bptree_bench::fnv1a_step(op_h, static_cast<uint32_t>(cnt)), sh);
                }
            }
            auto st = tree.stats();
            out << st.count << ' ' << st.leaves << ' ' << st.height << ' ' << st.checksum << ' ' << op_h << '\n';
        }
        return 0;
    }

    if (std::strcmp(argv[1], "rss") == 0) {
        if (argc != 5) return 2;
        auto corpus = read_file(argv[3]);
        int64_t expected = std::strtoll(argv[4], nullptr, 10);
        std::vector<int64_t> keys, vals;
        decode_records(corpus, keys, vals);
        bptree_bench::BpTree tree(keys.size());
        for (size_t i = 0; i < keys.size(); i++) tree.insert(keys[i], vals[i]);
        for (size_t i = 0; i < keys.size(); i += 2) tree.remove(keys[i]);
        if (std::strcmp(argv[2], "update") == 0) {
            auto st = tree.stats();
            volatile uint32_t sink = st.checksum;
            (void)sink;
            return st.leaves == expected ? 0 : 1;
        } else {
            auto [sc, sh] = tree.run_scan_batch(keys);
            volatile uint32_t sink = sh;
            (void)sink;
            return sc == expected ? 0 : 1;
        }
    }

    if (std::strcmp(argv[1], "bench") == 0) {
        if (argc != 5) return 2;
        auto corpus = read_file(argv[2]);
        int warmups = std::atoi(argv[3]);
        int samples = std::atoi(argv[4]);
        std::vector<int64_t> keys, vals;
        decode_records(corpus, keys, vals);

        bptree_bench::BpTree verify(keys.size());
        for (size_t i = 0; i < keys.size(); i++) verify.insert(keys[i], vals[i]);
        auto ins_st = verify.stats();
        for (size_t i = 0; i < keys.size(); i += 2) verify.remove(keys[i]);
        auto del_st = verify.stats();

        std::vector<double> t_upd(static_cast<size_t>(samples));
        std::vector<double> t_lkp(static_cast<size_t>(samples));
        std::vector<double> t_scn(static_cast<size_t>(samples));
        volatile int64_t sink = 0;

        using Clock = std::chrono::steady_clock;
        auto elapsed_ms = [](Clock::time_point a, Clock::time_point b) {
            return std::chrono::duration<double, std::milli>(b - a).count();
        };

        for (int i = -warmups; i < samples; i++) {
            auto t0 = Clock::now();
            bptree_bench::BpTree tr(keys.size());
            for (size_t k = 0; k < keys.size(); k++) tr.insert(keys[k], vals[k]);
            for (size_t k = 0; k < keys.size(); k += 2) tr.remove(keys[k]);
            auto t1 = Clock::now();
            sink ^= tr.size();
            if (i >= 0) t_upd[static_cast<size_t>(i)] = elapsed_ms(t0, t1);
        }

        int64_t lkp_misses = 0;
        uint32_t lkp_csum = 0;
        for (int i = -warmups; i < samples; i++) {
            auto t0 = Clock::now();
            auto [m, h] = verify.run_lookup_batch(keys);
            auto t1 = Clock::now();
            lkp_misses = m;
            lkp_csum = h;
            sink ^= m ^ static_cast<int64_t>(h);
            if (i >= 0) t_lkp[static_cast<size_t>(i)] = elapsed_ms(t0, t1);
        }

        int64_t scn_count = 0;
        uint32_t scn_csum = 0;
        for (int i = -warmups; i < samples; i++) {
            auto t0 = Clock::now();
            auto [c, h] = verify.run_scan_batch(keys);
            auto t1 = Clock::now();
            scn_count = c;
            scn_csum = h;
            sink ^= c ^ static_cast<int64_t>(h);
            if (i >= 0) t_scn[static_cast<size_t>(i)] = elapsed_ms(t0, t1);
        }

        std::printf(
            "{\"raw_bytes\":%zu,\"record_count\":%zu,"
            "\"insert_count\":%" PRId64 ",\"insert_leaves\":%" PRId64 ",\"insert_height\":%" PRId64 ",\"insert_checksum\":%u,"
            "\"delete_count\":%" PRId64 ",\"delete_leaves\":%" PRId64 ",\"delete_height\":%" PRId64 ",\"delete_checksum\":%u,"
            "\"lookup_misses\":%" PRId64 ",\"lookup_checksum\":%u,"
            "\"scan_count\":%" PRId64 ",\"scan_checksum\":%u,\"update_ms\":[",
            corpus.size(), keys.size(),
            ins_st.count, ins_st.leaves, ins_st.height, ins_st.checksum,
            del_st.count, del_st.leaves, del_st.height, del_st.checksum,
            lkp_misses, lkp_csum, scn_count, scn_csum
        );
        for (int i = 0; i < samples; i++) std::printf("%s%.6f", i ? "," : "", t_upd[static_cast<size_t>(i)]);
        std::printf("],\"lookup_ms\":[");
        for (int i = 0; i < samples; i++) std::printf("%s%.6f", i ? "," : "", t_lkp[static_cast<size_t>(i)]);
        std::printf("],\"scan_ms\":[");
        for (int i = 0; i < samples; i++) std::printf("%s%.6f", i ? "," : "", t_scn[static_cast<size_t>(i)]);
        std::printf("]}\n");
        (void)sink;
        return 0;
    }

    return 2;
}
