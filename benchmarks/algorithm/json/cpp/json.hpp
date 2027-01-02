#ifndef TSUZURI_BENCH_JSON_HPP
#define TSUZURI_BENCH_JSON_HPP

#include <cstddef>
#include <cstdint>
#include <optional>
#include <string>
#include <utility>
#include <variant>
#include <vector>

namespace json_bench {

struct Value;
using Array = std::vector<Value>;
using Object = std::vector<std::pair<std::string, Value>>;

struct Value {
    std::variant<std::monostate, bool, int64_t, std::string, Array, Object> data;
};

struct Customer {
    int64_t id = 0;
    std::string name;
    std::string email;
};

struct Item {
    std::string sku;
    std::string title;
    int64_t qty = 0;
    int64_t unit_price = 0;
};

struct Order {
    int64_t id = 0;
    Customer customer;
    std::vector<Item> items;
    std::string status;
    std::string note;
    int64_t created_at = 0;
    bool paid = false;
    std::optional<std::string> coupon;
    std::vector<std::string> tags;
};

std::optional<Value> parse_value(const uint8_t *data, size_t len);
std::optional<std::vector<Order>> decode_orders(const uint8_t *data, size_t len);
std::string encode_value(const Value &v);
std::string encode_orders(const std::vector<Order> &orders);
std::pair<size_t, uint32_t> hash_value(const Value &v);
uint32_t hash_orders(const std::vector<Order> &orders);
uint32_t hash_bytes(const uint8_t *data, size_t len);

} // namespace json_bench

#endif
