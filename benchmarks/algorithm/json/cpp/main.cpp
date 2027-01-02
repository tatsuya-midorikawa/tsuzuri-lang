#include "json.hpp"

#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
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

void write_file(const char *path, const std::string &data) {
    std::ofstream out(path, std::ios::binary);
    if (!out) std::exit(1);
    if (!data.empty()) out.write(data.data(), static_cast<std::streamsize>(data.size()));
}

size_t read_uint_until(const std::vector<uint8_t> &buf, size_t &pos, uint8_t delim) {
    size_t v = 0;
    while (pos < buf.size() && buf[pos] != delim) {
        v = v * 10 + static_cast<size_t>(buf[pos] - '0');
        pos++;
    }
    if (pos < buf.size()) pos++;
    return v;
}

} // namespace

int main(int argc, char **argv) {
    if (argc < 2) return 2;

    if (std::strcmp(argv[1], "check") == 0) {
        if (argc != 4) return 2;
        auto bundle = read_file(argv[2]);
        size_t pos = 0;
        size_t count = read_uint_until(bundle, pos, '\n');
        std::string out;
        out.reserve(bundle.size() + 256);
        for (size_t i = 0; i < count; i++) {
            bool is_parse = bundle[pos] == 'p';
            while (pos < bundle.size() && bundle[pos] != ' ') pos++;
            pos++;
            size_t clen = read_uint_until(bundle, pos, '\n');
            const uint8_t *slice = bundle.data() + pos;
            pos += clen + 1;
            if (is_parse) {
                auto v = json_bench::parse_value(slice, clen);
                if (v) {
                    out.append("OK ");
                    out.append(json_bench::encode_value(*v));
                    out.push_back('\n');
                } else {
                    out.append("ERR\n");
                }
            } else {
                auto ords = json_bench::decode_orders(slice, clen);
                if (ords) {
                    out.append("OK ");
                    out.append(json_bench::encode_orders(*ords));
                    out.push_back('\n');
                } else {
                    out.append("ERR\n");
                }
            }
        }
        write_file(argv[3], out);
        return 0;
    }

    if (std::strcmp(argv[1], "rss") == 0) {
        if (argc != 5) return 2;
        auto corpus = read_file(argv[3]);
        size_t expected = static_cast<size_t>(std::strtoull(argv[4], nullptr, 10));
        if (std::strcmp(argv[2], "parse") == 0) {
            auto tree = json_bench::parse_value(corpus.data(), corpus.size());
            if (!tree) return 1;
            auto [nc, h] = json_bench::hash_value(*tree);
            volatile uint32_t sink = h;
            (void)sink;
            return nc == expected ? 0 : 1;
        } else {
            auto ords = json_bench::decode_orders(corpus.data(), corpus.size());
            if (!ords) return 1;
            volatile uint32_t sink = json_bench::hash_orders(*ords);
            (void)sink;
            return ords->size() == expected ? 0 : 1;
        }
    }

    if (std::strcmp(argv[1], "bench") == 0) {
        if (argc != 5) return 2;
        auto corpus = read_file(argv[2]);
        int warmups = std::atoi(argv[3]);
        int samples = std::atoi(argv[4]);
        std::vector<double> t_parse(static_cast<size_t>(samples));
        std::vector<double> t_decode(static_cast<size_t>(samples));
        std::vector<double> t_encode(static_cast<size_t>(samples));
        volatile size_t sink = 0;

        using Clock = std::chrono::steady_clock;
        auto elapsed_ms = [](Clock::time_point a, Clock::time_point b) {
            return std::chrono::duration<double, std::milli>(b - a).count();
        };

        std::optional<json_bench::Value> last_tree;
        for (int i = -warmups; i < samples; i++) {
            last_tree.reset();
            auto t0 = Clock::now();
            last_tree = json_bench::parse_value(corpus.data(), corpus.size());
            auto t1 = Clock::now();
            if (!last_tree) return 1;
            sink ^= (last_tree->data.index() == 4) ? std::get<json_bench::Array>(last_tree->data).size() : 1;
            if (i >= 0) t_parse[static_cast<size_t>(i)] = elapsed_ms(t0, t1);
        }
        auto [node_count, parse_csum] = json_bench::hash_value(*last_tree);
        last_tree.reset();

        std::optional<std::vector<json_bench::Order>> last_orders;
        for (int i = -warmups; i < samples; i++) {
            last_orders.reset();
            auto t0 = Clock::now();
            last_orders = json_bench::decode_orders(corpus.data(), corpus.size());
            auto t1 = Clock::now();
            if (!last_orders) return 1;
            sink ^= last_orders->size();
            if (i >= 0) t_decode[static_cast<size_t>(i)] = elapsed_ms(t0, t1);
        }
        size_t order_count = last_orders->size();
        uint32_t decode_csum = json_bench::hash_orders(*last_orders);

        std::string last_enc;
        for (int i = -warmups; i < samples; i++) {
            last_enc.clear();
            auto t0 = Clock::now();
            last_enc = json_bench::encode_orders(*last_orders);
            auto t1 = Clock::now();
            sink ^= last_enc.size();
            if (i >= 0) t_encode[static_cast<size_t>(i)] = elapsed_ms(t0, t1);
        }
        uint32_t encode_csum = json_bench::hash_bytes(reinterpret_cast<const uint8_t *>(last_enc.data()), last_enc.size());

        std::printf(
            "{\"raw_bytes\":%zu,\"node_count\":%zu,\"parse_checksum\":%u,"
            "\"order_count\":%zu,\"decode_checksum\":%u,"
            "\"encoded_bytes\":%zu,\"encode_checksum\":%u,\"parse_ms\":[",
            corpus.size(), node_count, parse_csum, order_count, decode_csum, last_enc.size(), encode_csum
        );
        for (int i = 0; i < samples; i++) std::printf("%s%.6f", i ? "," : "", t_parse[static_cast<size_t>(i)]);
        std::printf("],\"decode_ms\":[");
        for (int i = 0; i < samples; i++) std::printf("%s%.6f", i ? "," : "", t_decode[static_cast<size_t>(i)]);
        std::printf("],\"encode_ms\":[");
        for (int i = 0; i < samples; i++) std::printf("%s%.6f", i ? "," : "", t_encode[static_cast<size_t>(i)]);
        std::printf("]}\n");
        (void)sink;
        return 0;
    }

    return 2;
}
