#ifndef TSUZURI_BENCH_JSON_H
#define TSUZURI_BENCH_JSON_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef enum {
    JSON_NULL = 0,
    JSON_BOOL = 1,
    JSON_INT = 2,
    JSON_STR = 3,
    JSON_ARR = 4,
    JSON_OBJ = 5
} JsonKind;

typedef struct {
    char *data;
    size_t len;
} JsonStr;

typedef struct JsonValue JsonValue;

typedef struct {
    JsonStr key;
    JsonValue *val;
} JsonEntry;

struct JsonValue {
    JsonKind kind;
    union {
        bool b;
        int64_t i;
        JsonStr s;
        struct {
            JsonValue **items;
            size_t len;
            size_t cap;
        } arr;
        struct {
            JsonEntry *entries;
            size_t len;
            size_t cap;
        } obj;
    } u;
};

typedef struct {
    int64_t id;
    JsonStr name;
    JsonStr email;
} JsonCustomer;

typedef struct {
    JsonStr sku;
    JsonStr title;
    int64_t qty;
    int64_t unit_price;
} JsonItem;

typedef struct {
    int64_t id;
    JsonCustomer customer;
    JsonItem *items;
    size_t items_len;
    JsonStr status;
    JsonStr note;
    int64_t created_at;
    bool paid;
    bool has_coupon;
    JsonStr coupon;
    JsonStr *tags;
    size_t tags_len;
} JsonOrder;

typedef struct {
    JsonOrder *data;
    size_t len;
    size_t cap;
} JsonOrderList;

typedef struct {
    uint8_t *data;
    size_t len;
    size_t cap;
} JsonBuf;

void json_buf_init(JsonBuf *b, size_t cap);
void json_buf_free(JsonBuf *b);
void json_buf_append(JsonBuf *b, const void *src, size_t n);
void json_buf_push(JsonBuf *b, uint8_t byte);

JsonValue *json_parse(const uint8_t *data, size_t len);
void json_value_free(JsonValue *v);
void json_encode_value(const JsonValue *v, JsonBuf *out);
void json_hash_value(const JsonValue *v, size_t *out_nodes, uint32_t *out_hash);

bool json_decode_orders(const uint8_t *data, size_t len, JsonOrderList *out);
void json_orders_free(JsonOrderList *list);
void json_encode_orders(const JsonOrderList *list, JsonBuf *out);
uint32_t json_hash_orders(const JsonOrderList *list);
uint32_t json_hash_bytes(const uint8_t *data, size_t len);

#endif
