#include "json.hpp"

#include <cstring>

namespace json_bench {

namespace {

constexpr int kMaxDepth = 256;
constexpr uint32_t kFnvOffset = 2166136261u;
constexpr uint32_t kFnvPrime = 16777619u;

inline uint32_t fnv1a_step(uint32_t h, uint32_t v) {
    return (h ^ v) * kFnvPrime;
}

inline uint32_t fnv1a_i64(uint32_t h, int64_t v) {
    uint64_t u = static_cast<uint64_t>(v);
    h = fnv1a_step(h, static_cast<uint32_t>(u & 0xffffffffu));
    h = fnv1a_step(h, static_cast<uint32_t>((u >> 32) & 0xffffffffu));
    return h;
}

inline uint32_t fnv1a_bytes(uint32_t h, const uint8_t *p, size_t n) {
    h = fnv1a_step(h, static_cast<uint32_t>(n));
    for (size_t i = 0; i < n; i++) h = fnv1a_step(h, p[i]);
    return h;
}

inline uint32_t fnv1a_str(uint32_t h, const std::string &s) {
    return fnv1a_bytes(h, reinterpret_cast<const uint8_t *>(s.data()), s.size());
}

inline bool is_ws(uint8_t b) {
    return b == 0x20 || b == 0x09 || b == 0x0a || b == 0x0d;
}

inline int hex_val(uint8_t b) {
    if (b >= '0' && b <= '9') return b - '0';
    if (b >= 'a' && b <= 'f') return b - 'a' + 10;
    if (b >= 'A' && b <= 'F') return b - 'A' + 10;
    return -1;
}

int parse_hex4(const uint8_t *d, size_t n, size_t pos) {
    if (pos + 4 > n) return -1;
    int h0 = hex_val(d[pos]);
    int h1 = hex_val(d[pos + 1]);
    int h2 = hex_val(d[pos + 2]);
    int h3 = hex_val(d[pos + 3]);
    if (h0 < 0 || h1 < 0 || h2 < 0 || h3 < 0) return -1;
    return (h0 << 12) | (h1 << 8) | (h2 << 4) | h3;
}

void push_cp_utf8(std::string &out, uint32_t cp) {
    if (cp <= 0x7fu) {
        out.push_back(static_cast<char>(cp));
    } else if (cp <= 0x7ffu) {
        out.push_back(static_cast<char>(0xc0u | (cp >> 6)));
        out.push_back(static_cast<char>(0x80u | (cp & 0x3fu)));
    } else if (cp <= 0xffffu) {
        out.push_back(static_cast<char>(0xe0u | (cp >> 12)));
        out.push_back(static_cast<char>(0x80u | ((cp >> 6) & 0x3fu)));
        out.push_back(static_cast<char>(0x80u | (cp & 0x3fu)));
    } else {
        out.push_back(static_cast<char>(0xf0u | (cp >> 18)));
        out.push_back(static_cast<char>(0x80u | ((cp >> 12) & 0x3fu)));
        out.push_back(static_cast<char>(0x80u | ((cp >> 6) & 0x3fu)));
        out.push_back(static_cast<char>(0x80u | (cp & 0x3fu)));
    }
}

size_t valid_utf8_len(const uint8_t *d, size_t n, size_t pos) {
    uint8_t b = d[pos];
    if (b < 0x80u) return 1;
    if (b >= 0xc2u && b <= 0xdfu) {
        return (pos + 1 < n && (d[pos + 1] & 0xc0u) == 0x80u) ? 2 : 0;
    }
    if (b >= 0xe0u && b <= 0xefu) {
        if (pos + 2 >= n) return 0;
        uint8_t b1 = d[pos + 1], b2 = d[pos + 2];
        if ((b1 & 0xc0u) != 0x80u || (b2 & 0xc0u) != 0x80u) return 0;
        if (b == 0xe0u && b1 < 0xa0u) return 0;
        if (b == 0xedu && b1 >= 0xa0u) return 0;
        return 3;
    }
    if (b >= 0xf0u && b <= 0xf4u) {
        if (pos + 3 >= n) return 0;
        uint8_t b1 = d[pos + 1], b2 = d[pos + 2], b3 = d[pos + 3];
        if ((b1 & 0xc0u) != 0x80u || (b2 & 0xc0u) != 0x80u || (b3 & 0xc0u) != 0x80u) return 0;
        if (b == 0xf0u && b1 < 0x90u) return 0;
        if (b == 0xf4u && b1 > 0x8fu) return 0;
        return 4;
    }
    return 0;
}

class Parser {
public:
    Parser(const uint8_t *data, size_t len) : d_(data), n_(len), pos_(0) {}

    void skip_ws() {
        while (pos_ < n_ && is_ws(d_[pos_])) pos_++;
    }

    bool eof() const { return pos_ == n_; }

    bool expect_lit(const char *lit, size_t l) {
        if (pos_ + l > n_ || std::memcmp(d_ + pos_, lit, l) != 0) return false;
        pos_ += l;
        return true;
    }

    bool parse_string(std::string &out) {
        if (pos_ >= n_ || d_[pos_] != '"') return false;
        size_t start = pos_ + 1;
        size_t p = start;
        while (p < n_) {
            uint8_t b = d_[p];
            if (b == '"') {
                out.assign(reinterpret_cast<const char *>(d_ + start), p - start);
                pos_ = p + 1;
                return true;
            }
            if (b == '\\') break;
            if (b < 0x20u) return false;
            if (b < 0x80u) {
                p++;
            } else {
                size_t step = valid_utf8_len(d_, n_, p);
                if (step == 0) return false;
                p += step;
            }
        }
        if (p >= n_) return false;
        out.clear();
        out.reserve((p - start) + 32);
        if (p > start) out.append(reinterpret_cast<const char *>(d_ + start), p - start);
        while (p < n_) {
            uint8_t b = d_[p];
            if (b == '"') {
                pos_ = p + 1;
                return true;
            }
            if (b < 0x20u) return false;
            if (b == '\\') {
                if (p + 1 >= n_) return false;
                uint8_t e = d_[p + 1];
                if (e == '"') { out.push_back('"'); p += 2; }
                else if (e == '\\') { out.push_back('\\'); p += 2; }
                else if (e == '/') { out.push_back('/'); p += 2; }
                else if (e == 'b') { out.push_back('\b'); p += 2; }
                else if (e == 'f') { out.push_back('\f'); p += 2; }
                else if (e == 'n') { out.push_back('\n'); p += 2; }
                else if (e == 'r') { out.push_back('\r'); p += 2; }
                else if (e == 't') { out.push_back('\t'); p += 2; }
                else if (e == 'u') {
                    int u1 = parse_hex4(d_, n_, p + 2);
                    if (u1 < 0) return false;
                    p += 6;
                    if (u1 >= 0xd800 && u1 <= 0xdbff) {
                        if (p + 6 > n_ || d_[p] != '\\' || d_[p + 1] != 'u') return false;
                        int u2 = parse_hex4(d_, n_, p + 2);
                        if (u2 < 0xdc00 || u2 > 0xdfff) return false;
                        p += 6;
                        uint32_t cp = 0x10000u + (static_cast<uint32_t>(u1 - 0xd800) << 10) + static_cast<uint32_t>(u2 - 0xdc00);
                        push_cp_utf8(out, cp);
                    } else if (u1 >= 0xdc00 && u1 <= 0xdfff) {
                        return false;
                    } else {
                        push_cp_utf8(out, static_cast<uint32_t>(u1));
                    }
                } else {
                    return false;
                }
            } else if (b < 0x80u) {
                size_t rstart = p++;
                while (p < n_ && d_[p] >= 0x20u && d_[p] < 0x80u && d_[p] != '"' && d_[p] != '\\') p++;
                out.append(reinterpret_cast<const char *>(d_ + rstart), p - rstart);
            } else {
                size_t step = valid_utf8_len(d_, n_, p);
                if (step == 0) return false;
                out.append(reinterpret_cast<const char *>(d_ + p), step);
                p += step;
            }
        }
        return false;
    }

    bool skip_string() {
        if (pos_ >= n_ || d_[pos_] != '"') return false;
        size_t p = pos_ + 1;
        while (p < n_) {
            uint8_t b = d_[p];
            if (b == '"') { pos_ = p + 1; return true; }
            if (b < 0x20u) return false;
            if (b == '\\') {
                if (p + 1 >= n_) return false;
                uint8_t e = d_[p + 1];
                if (e == '"' || e == '\\' || e == '/' || e == 'b' || e == 'f' || e == 'n' || e == 'r' || e == 't') {
                    p += 2;
                } else if (e == 'u') {
                    int u1 = parse_hex4(d_, n_, p + 2);
                    if (u1 < 0) return false;
                    p += 6;
                    if (u1 >= 0xd800 && u1 <= 0xdbff) {
                        if (p + 6 > n_ || d_[p] != '\\' || d_[p + 1] != 'u') return false;
                        int u2 = parse_hex4(d_, n_, p + 2);
                        if (u2 < 0xdc00 || u2 > 0xdfff) return false;
                        p += 6;
                    } else if (u1 >= 0xdc00 && u1 <= 0xdfff) {
                        return false;
                    }
                } else {
                    return false;
                }
            } else if (b < 0x80u) {
                p++;
            } else {
                size_t step = valid_utf8_len(d_, n_, p);
                if (step == 0) return false;
                p += step;
            }
        }
        return false;
    }

    bool parse_i64(int64_t &out) {
        size_t p = pos_;
        bool neg = false;
        if (p < n_ && d_[p] == '-') {
            neg = true;
            p++;
        }
        if (p >= n_) return false;
        uint64_t acc = 0;
        if (d_[p] == '0') {
            p++;
            if (p < n_ && d_[p] >= '0' && d_[p] <= '9') return false;
        } else if (d_[p] >= '1' && d_[p] <= '9') {
            uint64_t max_last = neg ? 8ull : 7ull;
            while (p < n_ && d_[p] >= '0' && d_[p] <= '9') {
                uint64_t digit = static_cast<uint64_t>(d_[p] - '0');
                if (acc > 922337203685477580ull || (acc == 922337203685477580ull && digit > max_last)) {
                    return false;
                }
                acc = acc * 10ull + digit;
                p++;
            }
        } else {
            return false;
        }
        if (p < n_ && (d_[p] == '.' || d_[p] == 'e' || d_[p] == 'E')) return false;
        pos_ = p;
        out = neg ? static_cast<int64_t>(0ull - acc) : static_cast<int64_t>(acc);
        return true;
    }

    bool parse_bool(bool &out) {
        skip_ws();
        if (pos_ >= n_) return false;
        if (d_[pos_] == 't') {
            if (!expect_lit("true", 4)) return false;
            out = true;
            return true;
        }
        if (d_[pos_] == 'f') {
            if (!expect_lit("false", 5)) return false;
            out = false;
            return true;
        }
        return false;
    }

    std::optional<Value> parse_val(int depth) {
        skip_ws();
        if (pos_ >= n_) return std::nullopt;
        uint8_t b = d_[pos_];
        if (b == 'n') {
            if (!expect_lit("null", 4)) return std::nullopt;
            return Value{std::monostate{}};
        }
        if (b == 't') {
            if (!expect_lit("true", 4)) return std::nullopt;
            return Value{true};
        }
        if (b == 'f') {
            if (!expect_lit("false", 5)) return std::nullopt;
            return Value{false};
        }
        if (b == '"') {
            std::string s;
            if (!parse_string(s)) return std::nullopt;
            return Value{std::move(s)};
        }
        if (b == '-' || (b >= '0' && b <= '9')) {
            int64_t v = 0;
            if (!parse_i64(v)) return std::nullopt;
            return Value{v};
        }
        if (b == '[') {
            if (depth + 1 > kMaxDepth) return std::nullopt;
            pos_++;
            skip_ws();
            Array arr;
            if (pos_ < n_ && d_[pos_] == ']') { pos_++; return Value{std::move(arr)}; }
            for (;;) {
                auto item = parse_val(depth + 1);
                if (!item) return std::nullopt;
                arr.push_back(std::move(*item));
                skip_ws();
                if (pos_ >= n_) return std::nullopt;
                if (d_[pos_] == ']') { pos_++; return Value{std::move(arr)}; }
                if (d_[pos_] != ',') return std::nullopt;
                pos_++;
            }
        }
        if (b == '{') {
            if (depth + 1 > kMaxDepth) return std::nullopt;
            pos_++;
            skip_ws();
            Object obj;
            if (pos_ < n_ && d_[pos_] == '}') { pos_++; return Value{std::move(obj)}; }
            for (;;) {
                skip_ws();
                std::string k;
                if (!parse_string(k)) return std::nullopt;
                skip_ws();
                if (pos_ >= n_ || d_[pos_] != ':') return std::nullopt;
                pos_++;
                auto v = parse_val(depth + 1);
                if (!v) return std::nullopt;
                obj.emplace_back(std::move(k), std::move(*v));
                skip_ws();
                if (pos_ >= n_) return std::nullopt;
                if (d_[pos_] == '}') { pos_++; return Value{std::move(obj)}; }
                if (d_[pos_] != ',') return std::nullopt;
                pos_++;
            }
        }
        return std::nullopt;
    }

    bool skip_val(int depth) {
        skip_ws();
        if (pos_ >= n_) return false;
        uint8_t b = d_[pos_];
        if (b == 'n') return expect_lit("null", 4);
        if (b == 't') return expect_lit("true", 4);
        if (b == 'f') return expect_lit("false", 5);
        if (b == '"') return skip_string();
        if (b == '-' || (b >= '0' && b <= '9')) {
            int64_t tmp = 0;
            return parse_i64(tmp);
        }
        if (b == '[') {
            if (depth + 1 > kMaxDepth) return false;
            pos_++;
            skip_ws();
            if (pos_ < n_ && d_[pos_] == ']') { pos_++; return true; }
            for (;;) {
                if (!skip_val(depth + 1)) return false;
                skip_ws();
                if (pos_ >= n_) return false;
                if (d_[pos_] == ']') { pos_++; return true; }
                if (d_[pos_] != ',') return false;
                pos_++;
            }
        }
        if (b == '{') {
            if (depth + 1 > kMaxDepth) return false;
            pos_++;
            skip_ws();
            if (pos_ < n_ && d_[pos_] == '}') { pos_++; return true; }
            for (;;) {
                skip_ws();
                if (!skip_string()) return false;
                skip_ws();
                if (pos_ >= n_ || d_[pos_] != ':') return false;
                pos_++;
                if (!skip_val(depth + 1)) return false;
                skip_ws();
                if (pos_ >= n_) return false;
                if (d_[pos_] == '}') { pos_++; return true; }
                if (d_[pos_] != ',') return false;
                pos_++;
            }
        }
        return false;
    }

    bool decode_customer(int depth, Customer &out) {
        skip_ws();
        if (pos_ >= n_ || d_[pos_] != '{') return false;
        if (depth + 1 > kMaxDepth) return false;
        pos_++;
        skip_ws();
        if (pos_ < n_ && d_[pos_] == '}') return false;
        unsigned mask = 0;
        std::string k;
        for (;;) {
            skip_ws();
            if (!parse_string(k)) return false;
            skip_ws();
            if (pos_ >= n_ || d_[pos_] != ':') return false;
            pos_++;
            skip_ws();
            if (k == "id") {
                if (!parse_i64(out.id)) return false;
                mask |= 1u;
            } else if (k == "name") {
                if (!parse_string(out.name)) return false;
                mask |= 2u;
            } else if (k == "email") {
                if (!parse_string(out.email)) return false;
                mask |= 4u;
            } else {
                if (!skip_val(depth + 1)) return false;
            }
            skip_ws();
            if (pos_ >= n_) return false;
            if (d_[pos_] == '}') { pos_++; return mask == 7u; }
            if (d_[pos_] != ',') return false;
            pos_++;
        }
    }

    bool decode_item(int depth, Item &out) {
        skip_ws();
        if (pos_ >= n_ || d_[pos_] != '{') return false;
        if (depth + 1 > kMaxDepth) return false;
        pos_++;
        skip_ws();
        if (pos_ < n_ && d_[pos_] == '}') return false;
        unsigned mask = 0;
        std::string k;
        for (;;) {
            skip_ws();
            if (!parse_string(k)) return false;
            skip_ws();
            if (pos_ >= n_ || d_[pos_] != ':') return false;
            pos_++;
            skip_ws();
            if (k == "sku") {
                if (!parse_string(out.sku)) return false;
                mask |= 1u;
            } else if (k == "title") {
                if (!parse_string(out.title)) return false;
                mask |= 2u;
            } else if (k == "qty") {
                if (!parse_i64(out.qty)) return false;
                mask |= 4u;
            } else if (k == "unit_price") {
                if (!parse_i64(out.unit_price)) return false;
                mask |= 8u;
            } else {
                if (!skip_val(depth + 1)) return false;
            }
            skip_ws();
            if (pos_ >= n_) return false;
            if (d_[pos_] == '}') { pos_++; return mask == 15u; }
            if (d_[pos_] != ',') return false;
            pos_++;
        }
    }

    bool decode_items(int depth, std::vector<Item> &out) {
        out.clear();
        skip_ws();
        if (pos_ >= n_ || d_[pos_] != '[') return false;
        if (depth + 1 > kMaxDepth) return false;
        pos_++;
        skip_ws();
        if (pos_ < n_ && d_[pos_] == ']') { pos_++; return true; }
        for (;;) {
            Item it;
            if (!decode_item(depth + 1, it)) return false;
            out.push_back(std::move(it));
            skip_ws();
            if (pos_ >= n_) return false;
            if (d_[pos_] == ']') { pos_++; return true; }
            if (d_[pos_] != ',') return false;
            pos_++;
        }
    }

    bool decode_tags(int depth, std::vector<std::string> &out) {
        out.clear();
        skip_ws();
        if (pos_ >= n_ || d_[pos_] != '[') return false;
        if (depth + 1 > kMaxDepth) return false;
        pos_++;
        skip_ws();
        if (pos_ < n_ && d_[pos_] == ']') { pos_++; return true; }
        for (;;) {
            skip_ws();
            std::string s;
            if (!parse_string(s)) return false;
            out.push_back(std::move(s));
            skip_ws();
            if (pos_ >= n_) return false;
            if (d_[pos_] == ']') { pos_++; return true; }
            if (d_[pos_] != ',') return false;
            pos_++;
        }
    }

    bool decode_order(int depth, Order &out) {
        skip_ws();
        if (pos_ >= n_ || d_[pos_] != '{') return false;
        if (depth + 1 > kMaxDepth) return false;
        pos_++;
        skip_ws();
        if (pos_ < n_ && d_[pos_] == '}') return false;
        unsigned mask = 0;
        std::string k;
        for (;;) {
            skip_ws();
            if (!parse_string(k)) return false;
            skip_ws();
            if (pos_ >= n_ || d_[pos_] != ':') return false;
            pos_++;
            skip_ws();
            if (k == "id") {
                if (!parse_i64(out.id)) return false;
                mask |= 1u;
            } else if (k == "customer") {
                Customer c;
                if (!decode_customer(depth + 1, c)) return false;
                out.customer = std::move(c);
                mask |= 2u;
            } else if (k == "items") {
                if (!decode_items(depth + 1, out.items)) return false;
                mask |= 4u;
            } else if (k == "status") {
                if (!parse_string(out.status)) return false;
                mask |= 8u;
            } else if (k == "note") {
                if (!parse_string(out.note)) return false;
                mask |= 16u;
            } else if (k == "created_at") {
                if (!parse_i64(out.created_at)) return false;
                mask |= 32u;
            } else if (k == "paid") {
                if (!parse_bool(out.paid)) return false;
                mask |= 64u;
            } else if (k == "coupon") {
                if (pos_ < n_ && d_[pos_] == 'n') {
                    if (!expect_lit("null", 4)) return false;
                    out.coupon = std::nullopt;
                } else {
                    std::string s;
                    if (!parse_string(s)) return false;
                    out.coupon = std::move(s);
                }
                mask |= 128u;
            } else if (k == "tags") {
                if (!decode_tags(depth + 1, out.tags)) return false;
                mask |= 256u;
            } else {
                if (!skip_val(depth + 1)) return false;
            }
            skip_ws();
            if (pos_ >= n_) return false;
            if (d_[pos_] == '}') { pos_++; return mask == 511u; }
            if (d_[pos_] != ',') return false;
            pos_++;
        }
    }

    std::optional<std::vector<Order>> decode_all_orders() {
        skip_ws();
        if (pos_ >= n_ || d_[pos_] != '[') return std::nullopt;
        pos_++;
        skip_ws();
        std::vector<Order> orders;
        if (pos_ < n_ && d_[pos_] == ']') {
            pos_++;
            skip_ws();
            if (!eof()) return std::nullopt;
            return orders;
        }
        orders.reserve(64);
        for (;;) {
            Order o;
            if (!decode_order(1, o)) return std::nullopt;
            orders.push_back(std::move(o));
            skip_ws();
            if (pos_ >= n_) return std::nullopt;
            if (d_[pos_] == ']') {
                pos_++;
                skip_ws();
                if (!eof()) return std::nullopt;
                return orders;
            }
            if (d_[pos_] != ',') return std::nullopt;
            pos_++;
        }
    }

private:
    const uint8_t *d_;
    size_t n_;
    size_t pos_;
};

void encode_i64(std::string &out, int64_t v) {
    if (v == 0) {
        out.push_back('0');
        return;
    }
    uint64_t mag = 0;
    if (v < 0) {
        out.push_back('-');
        mag = 0ull - static_cast<uint64_t>(v);
    } else {
        mag = static_cast<uint64_t>(v);
    }
    char tmp[20];
    size_t n = 0;
    while (mag > 0) {
        tmp[n++] = static_cast<char>('0' + (mag % 10ull));
        mag /= 10ull;
    }
    while (n > 0) out.push_back(tmp[--n]);
}

void encode_str(std::string &out, const std::string &s) {
    static constexpr char kHex[] = "0123456789abcdef";
    out.push_back('"');
    const auto *p = reinterpret_cast<const uint8_t *>(s.data());
    size_t run = 0;
    for (size_t i = 0; i < s.size(); i++) {
        uint8_t b = p[i];
        if (b == '"' || b == '\\' || b < 0x20u) {
            if (i > run) out.append(s.data() + run, i - run);
            if (b == '"') out.append("\\\"", 2);
            else if (b == '\\') out.append("\\\\", 2);
            else if (b == '\b') out.append("\\b", 2);
            else if (b == '\f') out.append("\\f", 2);
            else if (b == '\n') out.append("\\n", 2);
            else if (b == '\r') out.append("\\r", 2);
            else if (b == '\t') out.append("\\t", 2);
            else {
                char uesc[6] = { '\\', 'u', '0', '0', kHex[(b >> 4) & 0xf], kHex[b & 0xf] };
                out.append(uesc, 6);
            }
            run = i + 1;
        }
    }
    if (s.size() > run) out.append(s.data() + run, s.size() - run);
    out.push_back('"');
}

void encode_val_into(std::string &out, const Value &v) {
    switch (v.data.index()) {
        case 0: out.append("null", 4); break;
        case 1:
            if (std::get<bool>(v.data)) out.append("true", 4);
            else out.append("false", 5);
            break;
        case 2: encode_i64(out, std::get<int64_t>(v.data)); break;
        case 3: encode_str(out, std::get<std::string>(v.data)); break;
        case 4: {
            const auto &arr = std::get<Array>(v.data);
            out.push_back('[');
            for (size_t i = 0; i < arr.size(); i++) {
                if (i > 0) out.push_back(',');
                encode_val_into(out, arr[i]);
            }
            out.push_back(']');
            break;
        }
        case 5: {
            const auto &obj = std::get<Object>(v.data);
            out.push_back('{');
            for (size_t i = 0; i < obj.size(); i++) {
                if (i > 0) out.push_back(',');
                encode_str(out, obj[i].first);
                out.push_back(':');
                encode_val_into(out, obj[i].second);
            }
            out.push_back('}');
            break;
        }
    }
}

void hash_val_walk(const Value &v, size_t &nodes, uint32_t &h) {
    nodes++;
    switch (v.data.index()) {
        case 0: h = fnv1a_step(h, 1u); break;
        case 1: h = fnv1a_step(h, std::get<bool>(v.data) ? 3u : 2u); break;
        case 2:
            h = fnv1a_step(h, 4u);
            h = fnv1a_i64(h, std::get<int64_t>(v.data));
            break;
        case 3:
            h = fnv1a_step(h, 5u);
            h = fnv1a_str(h, std::get<std::string>(v.data));
            break;
        case 4: {
            const auto &arr = std::get<Array>(v.data);
            h = fnv1a_step(h, 6u);
            h = fnv1a_step(h, static_cast<uint32_t>(arr.size()));
            for (const auto &it : arr) hash_val_walk(it, nodes, h);
            break;
        }
        case 5: {
            const auto &obj = std::get<Object>(v.data);
            h = fnv1a_step(h, 7u);
            h = fnv1a_step(h, static_cast<uint32_t>(obj.size()));
            for (const auto &kv : obj) {
                h = fnv1a_str(h, kv.first);
                hash_val_walk(kv.second, nodes, h);
            }
            break;
        }
    }
}

} // namespace

std::optional<Value> parse_value(const uint8_t *data, size_t len) {
    Parser p(data, len);
    auto v = p.parse_val(0);
    if (!v) return std::nullopt;
    p.skip_ws();
    if (!p.eof()) return std::nullopt;
    return v;
}

std::optional<std::vector<Order>> decode_orders(const uint8_t *data, size_t len) {
    Parser p(data, len);
    return p.decode_all_orders();
}

std::string encode_value(const Value &v) {
    std::string out;
    out.reserve(64);
    encode_val_into(out, v);
    return out;
}

std::string encode_orders(const std::vector<Order> &orders) {
    std::string out;
    out.reserve(orders.size() * 460 + 16);
    out.push_back('[');
    for (size_t i = 0; i < orders.size(); i++) {
        if (i > 0) out.push_back(',');
        const auto &o = orders[i];
        out.append("{\"id\":", 6);
        encode_i64(out, o.id);
        out.append(",\"customer\":{\"id\":", 18);
        encode_i64(out, o.customer.id);
        out.append(",\"name\":", 8);
        encode_str(out, o.customer.name);
        out.append(",\"email\":", 9);
        encode_str(out, o.customer.email);
        out.append("},\"items\":[", 11);
        for (size_t j = 0; j < o.items.size(); j++) {
            if (j > 0) out.push_back(',');
            const auto &it = o.items[j];
            out.append("{\"sku\":", 7);
            encode_str(out, it.sku);
            out.append(",\"title\":", 9);
            encode_str(out, it.title);
            out.append(",\"qty\":", 7);
            encode_i64(out, it.qty);
            out.append(",\"unit_price\":", 14);
            encode_i64(out, it.unit_price);
            out.push_back('}');
        }
        out.append("],\"status\":", 11);
        encode_str(out, o.status);
        out.append(",\"note\":", 8);
        encode_str(out, o.note);
        out.append(",\"created_at\":", 14);
        encode_i64(out, o.created_at);
        out.append(",\"paid\":", 8);
        if (o.paid) out.append("true", 4);
        else out.append("false", 5);
        out.append(",\"coupon\":", 10);
        if (o.coupon.has_value()) encode_str(out, *o.coupon);
        else out.append("null", 4);
        out.append(",\"tags\":[", 9);
        for (size_t j = 0; j < o.tags.size(); j++) {
            if (j > 0) out.push_back(',');
            encode_str(out, o.tags[j]);
        }
        out.append("]}", 2);
    }
    out.push_back(']');
    return out;
}

std::pair<size_t, uint32_t> hash_value(const Value &v) {
    size_t nodes = 0;
    uint32_t h = kFnvOffset;
    hash_val_walk(v, nodes, h);
    return {nodes, h};
}

uint32_t hash_orders(const std::vector<Order> &orders) {
    uint32_t h = fnv1a_step(kFnvOffset, static_cast<uint32_t>(orders.size()));
    for (const auto &o : orders) {
        h = fnv1a_i64(h, o.id);
        h = fnv1a_i64(h, o.customer.id);
        h = fnv1a_str(h, o.customer.name);
        h = fnv1a_str(h, o.customer.email);
        h = fnv1a_step(h, static_cast<uint32_t>(o.items.size()));
        for (const auto &it : o.items) {
            h = fnv1a_str(h, it.sku);
            h = fnv1a_str(h, it.title);
            h = fnv1a_i64(h, it.qty);
            h = fnv1a_i64(h, it.unit_price);
        }
        h = fnv1a_str(h, o.status);
        h = fnv1a_str(h, o.note);
        h = fnv1a_i64(h, o.created_at);
        h = fnv1a_step(h, o.paid ? 1u : 0u);
        if (o.coupon.has_value()) {
            h = fnv1a_step(h, 1u);
            h = fnv1a_str(h, *o.coupon);
        } else {
            h = fnv1a_step(h, 0u);
        }
        h = fnv1a_step(h, static_cast<uint32_t>(o.tags.size()));
        for (const auto &t : o.tags) h = fnv1a_str(h, t);
    }
    return h;
}

uint32_t hash_bytes(const uint8_t *data, size_t len) {
    return fnv1a_bytes(kFnvOffset, data, len);
}

} // namespace json_bench
