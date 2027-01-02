#include "json.h"

#include <stdlib.h>
#include <string.h>

#define JSON_MAX_DEPTH 256
#define FNV_OFFSET 2166136261u
#define FNV_PRIME 16777619u

static inline uint32_t fnv1a_step(uint32_t h, uint32_t v) {
    return (h ^ v) * FNV_PRIME;
}

static inline uint32_t fnv1a_i64(uint32_t h, int64_t v) {
    uint64_t u = (uint64_t)v;
    h = fnv1a_step(h, (uint32_t)(u & 0xffffffffu));
    h = fnv1a_step(h, (uint32_t)((u >> 32) & 0xffffffffu));
    return h;
}

static inline uint32_t fnv1a_bytes(uint32_t h, const uint8_t *p, size_t n) {
    h = fnv1a_step(h, (uint32_t)n);
    for (size_t i = 0; i < n; i++) {
        h = fnv1a_step(h, p[i]);
    }
    return h;
}

void json_buf_init(JsonBuf *b, size_t cap) {
    b->len = 0;
    b->cap = cap > 0 ? cap : 64;
    b->data = (uint8_t *)malloc(b->cap);
    if (!b->data) abort();
}

void json_buf_free(JsonBuf *b) {
    free(b->data);
    b->data = NULL;
    b->len = 0;
    b->cap = 0;
}

static void json_buf_grow(JsonBuf *b, size_t need) {
    if (b->len + need <= b->cap) return;
    size_t ncap = b->cap ? b->cap * 2 : 64;
    while (ncap < b->len + need) ncap *= 2;
    uint8_t *nd = (uint8_t *)realloc(b->data, ncap);
    if (!nd) abort();
    b->data = nd;
    b->cap = ncap;
}

void json_buf_append(JsonBuf *b, const void *src, size_t n) {
    if (n == 0) return;
    json_buf_grow(b, n);
    memcpy(b->data + b->len, src, n);
    b->len += n;
}

void json_buf_push(JsonBuf *b, uint8_t byte) {
    json_buf_grow(b, 1);
    b->data[b->len++] = byte;
}

typedef struct {
    const uint8_t *data;
    size_t len;
    size_t pos;
} Parser;

static inline bool is_ws(uint8_t b) {
    return b == 0x20 || b == 0x09 || b == 0x0a || b == 0x0d;
}

static inline void skip_ws(Parser *p) {
    while (p->pos < p->len && is_ws(p->data[p->pos])) p->pos++;
}

static inline int hex_val(uint8_t b) {
    if (b >= '0' && b <= '9') return (int)(b - '0');
    if (b >= 'a' && b <= 'f') return (int)(b - 'a' + 10);
    if (b >= 'A' && b <= 'F') return (int)(b - 'A' + 10);
    return -1;
}

static int parse_hex4(const uint8_t *d, size_t len, size_t pos) {
    if (pos + 4 > len) return -1;
    int h0 = hex_val(d[pos]);
    int h1 = hex_val(d[pos + 1]);
    int h2 = hex_val(d[pos + 2]);
    int h3 = hex_val(d[pos + 3]);
    if (h0 < 0 || h1 < 0 || h2 < 0 || h3 < 0) return -1;
    return (h0 << 12) | (h1 << 8) | (h2 << 4) | h3;
}

static void push_cp_utf8(JsonBuf *out, uint32_t cp) {
    if (cp <= 0x7fu) {
        json_buf_push(out, (uint8_t)cp);
    } else if (cp <= 0x7ffu) {
        json_buf_push(out, (uint8_t)(0xc0u | (cp >> 6)));
        json_buf_push(out, (uint8_t)(0x80u | (cp & 0x3fu)));
    } else if (cp <= 0xffffu) {
        json_buf_push(out, (uint8_t)(0xe0u | (cp >> 12)));
        json_buf_push(out, (uint8_t)(0x80u | ((cp >> 6) & 0x3fu)));
        json_buf_push(out, (uint8_t)(0x80u | (cp & 0x3fu)));
    } else {
        json_buf_push(out, (uint8_t)(0xf0u | (cp >> 18)));
        json_buf_push(out, (uint8_t)(0x80u | ((cp >> 12) & 0x3fu)));
        json_buf_push(out, (uint8_t)(0x80u | ((cp >> 6) & 0x3fu)));
        json_buf_push(out, (uint8_t)(0x80u | (cp & 0x3fu)));
    }
}

static size_t valid_utf8_len(const uint8_t *d, size_t n, size_t pos) {
    uint8_t b = d[pos];
    if (b < 0x80u) return 1;
    if (b >= 0xc2u && b <= 0xdfu) {
        if (pos + 1 < n && (d[pos + 1] & 0xc0u) == 0x80u) return 2;
        return 0;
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

static bool parse_string(Parser *p, JsonStr *out) {
    const uint8_t *d = p->data;
    size_t n = p->len;
    if (p->pos >= n || d[p->pos] != '"') return false;
    size_t start = p->pos + 1;
    size_t pos = start;
    while (pos < n) {
        uint8_t b = d[pos];
        if (b == '"') {
            size_t slen = pos - start;
            char *s = (char *)malloc(slen + 1);
            if (!s) abort();
            if (slen > 0) memcpy(s, d + start, slen);
            s[slen] = '\0';
            out->data = s;
            out->len = slen;
            p->pos = pos + 1;
            return true;
        }
        if (b == '\\') break;
        if (b < 0x20u) return false;
        if (b < 0x80u) {
            pos++;
        } else {
            size_t step = valid_utf8_len(d, n, pos);
            if (step == 0) return false;
            pos += step;
        }
    }
    if (pos >= n) return false;

    JsonBuf buf;
    json_buf_init(&buf, (pos - start) + 32);
    if (pos > start) json_buf_append(&buf, d + start, pos - start);
    while (pos < n) {
        uint8_t b = d[pos];
        if (b == '"') {
            json_buf_push(&buf, 0);
            out->data = (char *)buf.data;
            out->len = buf.len - 1;
            p->pos = pos + 1;
            return true;
        }
        if (b < 0x20u) {
            json_buf_free(&buf);
            return false;
        }
        if (b == '\\') {
            if (pos + 1 >= n) {
                json_buf_free(&buf);
                return false;
            }
            uint8_t e = d[pos + 1];
            if (e == '"') { json_buf_push(&buf, '"'); pos += 2; }
            else if (e == '\\') { json_buf_push(&buf, '\\'); pos += 2; }
            else if (e == '/') { json_buf_push(&buf, '/'); pos += 2; }
            else if (e == 'b') { json_buf_push(&buf, '\b'); pos += 2; }
            else if (e == 'f') { json_buf_push(&buf, '\f'); pos += 2; }
            else if (e == 'n') { json_buf_push(&buf, '\n'); pos += 2; }
            else if (e == 'r') { json_buf_push(&buf, '\r'); pos += 2; }
            else if (e == 't') { json_buf_push(&buf, '\t'); pos += 2; }
            else if (e == 'u') {
                int u1 = parse_hex4(d, n, pos + 2);
                if (u1 < 0) { json_buf_free(&buf); return false; }
                pos += 6;
                if (u1 >= 0xd800 && u1 <= 0xdbff) {
                    if (pos + 6 > n || d[pos] != '\\' || d[pos + 1] != 'u') {
                        json_buf_free(&buf);
                        return false;
                    }
                    int u2 = parse_hex4(d, n, pos + 2);
                    if (u2 < 0xdc00 || u2 > 0xdfff) {
                        json_buf_free(&buf);
                        return false;
                    }
                    pos += 6;
                    uint32_t cp = 0x10000u + (((uint32_t)(u1 - 0xd800)) << 10) + (uint32_t)(u2 - 0xdc00);
                    push_cp_utf8(&buf, cp);
                } else if (u1 >= 0xdc00 && u1 <= 0xdfff) {
                    json_buf_free(&buf);
                    return false;
                } else {
                    push_cp_utf8(&buf, (uint32_t)u1);
                }
            } else {
                json_buf_free(&buf);
                return false;
            }
        } else if (b < 0x80u) {
            size_t rstart = pos++;
            while (pos < n && d[pos] >= 0x20u && d[pos] < 0x80u && d[pos] != '"' && d[pos] != '\\') pos++;
            json_buf_append(&buf, d + rstart, pos - rstart);
        } else {
            size_t step = valid_utf8_len(d, n, pos);
            if (step == 0) { json_buf_free(&buf); return false; }
            json_buf_append(&buf, d + pos, step);
            pos += step;
        }
    }
    json_buf_free(&buf);
    return false;
}

static bool skip_string(Parser *p) {
    const uint8_t *d = p->data;
    size_t n = p->len;
    if (p->pos >= n || d[p->pos] != '"') return false;
    size_t pos = p->pos + 1;
    while (pos < n) {
        uint8_t b = d[pos];
        if (b == '"') { p->pos = pos + 1; return true; }
        if (b < 0x20u) return false;
        if (b == '\\') {
            if (pos + 1 >= n) return false;
            uint8_t e = d[pos + 1];
            if (e == '"' || e == '\\' || e == '/' || e == 'b' || e == 'f' || e == 'n' || e == 'r' || e == 't') {
                pos += 2;
            } else if (e == 'u') {
                int u1 = parse_hex4(d, n, pos + 2);
                if (u1 < 0) return false;
                pos += 6;
                if (u1 >= 0xd800 && u1 <= 0xdbff) {
                    if (pos + 6 > n || d[pos] != '\\' || d[pos + 1] != 'u') return false;
                    int u2 = parse_hex4(d, n, pos + 2);
                    if (u2 < 0xdc00 || u2 > 0xdfff) return false;
                    pos += 6;
                } else if (u1 >= 0xdc00 && u1 <= 0xdfff) {
                    return false;
                }
            } else {
                return false;
            }
        } else if (b < 0x80u) {
            pos++;
        } else {
            size_t step = valid_utf8_len(d, n, pos);
            if (step == 0) return false;
            pos += step;
        }
    }
    return false;
}

static bool parse_i64(Parser *p, int64_t *out) {
    const uint8_t *d = p->data;
    size_t n = p->len;
    size_t pos = p->pos;
    bool neg = false;
    if (pos < n && d[pos] == '-') {
        neg = true;
        pos++;
    }
    if (pos >= n) return false;
    uint64_t acc = 0;
    if (d[pos] == '0') {
        pos++;
        if (pos < n && d[pos] >= '0' && d[pos] <= '9') return false;
    } else if (d[pos] >= '1' && d[pos] <= '9') {
        uint64_t max_last = neg ? 8ull : 7ull;
        while (pos < n && d[pos] >= '0' && d[pos] <= '9') {
            uint64_t digit = (uint64_t)(d[pos] - '0');
            if (acc > 922337203685477580ull || (acc == 922337203685477580ull && digit > max_last)) {
                return false;
            }
            acc = acc * 10ull + digit;
            pos++;
        }
    } else {
        return false;
    }
    if (pos < n && (d[pos] == '.' || d[pos] == 'e' || d[pos] == 'E')) return false;
    p->pos = pos;
    *out = neg ? (int64_t)(0ull - acc) : (int64_t)acc;
    return true;
}

static bool expect_lit(Parser *p, const char *lit, size_t l) {
    if (p->pos + l > p->len || memcmp(p->data + p->pos, lit, l) != 0) return false;
    p->pos += l;
    return true;
}

static bool parse_bool(Parser *p, bool *out) {
    skip_ws(p);
    if (p->pos >= p->len) return false;
    if (p->data[p->pos] == 't') {
        if (!expect_lit(p, "true", 4)) return false;
        *out = true;
        return true;
    }
    if (p->data[p->pos] == 'f') {
        if (!expect_lit(p, "false", 5)) return false;
        *out = false;
        return true;
    }
    return false;
}

static JsonValue *alloc_val(JsonKind kind) {
    JsonValue *v = (JsonValue *)calloc(1, sizeof(JsonValue));
    if (!v) abort();
    v->kind = kind;
    return v;
}

void json_value_free(JsonValue *v) {
    if (!v) return;
    if (v->kind == JSON_STR) {
        free(v->u.s.data);
    } else if (v->kind == JSON_ARR) {
        for (size_t i = 0; i < v->u.arr.len; i++) json_value_free(v->u.arr.items[i]);
        free(v->u.arr.items);
    } else if (v->kind == JSON_OBJ) {
        for (size_t i = 0; i < v->u.obj.len; i++) {
            free(v->u.obj.entries[i].key.data);
            json_value_free(v->u.obj.entries[i].val);
        }
        free(v->u.obj.entries);
    }
    free(v);
}

static JsonValue *parse_value(Parser *p, int depth) {
    skip_ws(p);
    if (p->pos >= p->len) return NULL;
    uint8_t b = p->data[p->pos];
    if (b == 'n') {
        if (!expect_lit(p, "null", 4)) return NULL;
        return alloc_val(JSON_NULL);
    }
    if (b == 't') {
        if (!expect_lit(p, "true", 4)) return NULL;
        JsonValue *v = alloc_val(JSON_BOOL);
        v->u.b = true;
        return v;
    }
    if (b == 'f') {
        if (!expect_lit(p, "false", 5)) return NULL;
        JsonValue *v = alloc_val(JSON_BOOL);
        v->u.b = false;
        return v;
    }
    if (b == '"') {
        JsonStr s;
        if (!parse_string(p, &s)) return NULL;
        JsonValue *v = alloc_val(JSON_STR);
        v->u.s = s;
        return v;
    }
    if (b == '-' || (b >= '0' && b <= '9')) {
        int64_t val = 0;
        if (!parse_i64(p, &val)) return NULL;
        JsonValue *v = alloc_val(JSON_INT);
        v->u.i = val;
        return v;
    }
    if (b == '[') {
        if (depth + 1 > JSON_MAX_DEPTH) return NULL;
        p->pos++;
        skip_ws(p);
        JsonValue *arr = alloc_val(JSON_ARR);
        if (p->pos < p->len && p->data[p->pos] == ']') {
            p->pos++;
            return arr;
        }
        for (;;) {
            JsonValue *item = parse_value(p, depth + 1);
            if (!item) { json_value_free(arr); return NULL; }
            if (arr->u.arr.len == arr->u.arr.cap) {
                size_t nc = arr->u.arr.cap ? arr->u.arr.cap * 2 : 8;
                JsonValue **ni = (JsonValue **)realloc(arr->u.arr.items, nc * sizeof(JsonValue *));
                if (!ni) abort();
                arr->u.arr.items = ni;
                arr->u.arr.cap = nc;
            }
            arr->u.arr.items[arr->u.arr.len++] = item;
            skip_ws(p);
            if (p->pos >= p->len) { json_value_free(arr); return NULL; }
            if (p->data[p->pos] == ']') { p->pos++; return arr; }
            if (p->data[p->pos] != ',') { json_value_free(arr); return NULL; }
            p->pos++;
        }
    }
    if (b == '{') {
        if (depth + 1 > JSON_MAX_DEPTH) return NULL;
        p->pos++;
        skip_ws(p);
        JsonValue *obj = alloc_val(JSON_OBJ);
        if (p->pos < p->len && p->data[p->pos] == '}') {
            p->pos++;
            return obj;
        }
        for (;;) {
            skip_ws(p);
            JsonStr k;
            if (!parse_string(p, &k)) { json_value_free(obj); return NULL; }
            skip_ws(p);
            if (p->pos >= p->len || p->data[p->pos] != ':') {
                free(k.data);
                json_value_free(obj);
                return NULL;
            }
            p->pos++;
            JsonValue *val = parse_value(p, depth + 1);
            if (!val) {
                free(k.data);
                json_value_free(obj);
                return NULL;
            }
            if (obj->u.obj.len == obj->u.obj.cap) {
                size_t nc = obj->u.obj.cap ? obj->u.obj.cap * 2 : 8;
                JsonEntry *ne = (JsonEntry *)realloc(obj->u.obj.entries, nc * sizeof(JsonEntry));
                if (!ne) abort();
                obj->u.obj.entries = ne;
                obj->u.obj.cap = nc;
            }
            obj->u.obj.entries[obj->u.obj.len++] = (JsonEntry){ k, val };
            skip_ws(p);
            if (p->pos >= p->len) { json_value_free(obj); return NULL; }
            if (p->data[p->pos] == '}') { p->pos++; return obj; }
            if (p->data[p->pos] != ',') { json_value_free(obj); return NULL; }
            p->pos++;
        }
    }
    return NULL;
}

JsonValue *json_parse(const uint8_t *data, size_t len) {
    Parser p = { data, len, 0 };
    JsonValue *v = parse_value(&p, 0);
    if (!v) return NULL;
    skip_ws(&p);
    if (p.pos != p.len) {
        json_value_free(v);
        return NULL;
    }
    return v;
}

static bool skip_value(Parser *p, int depth) {
    skip_ws(p);
    if (p->pos >= p->len) return false;
    uint8_t b = p->data[p->pos];
    if (b == 'n') return expect_lit(p, "null", 4);
    if (b == 't') return expect_lit(p, "true", 4);
    if (b == 'f') return expect_lit(p, "false", 5);
    if (b == '"') return skip_string(p);
    if (b == '-' || (b >= '0' && b <= '9')) {
        int64_t tmp = 0;
        return parse_i64(p, &tmp);
    }
    if (b == '[') {
        if (depth + 1 > JSON_MAX_DEPTH) return false;
        p->pos++;
        skip_ws(p);
        if (p->pos < p->len && p->data[p->pos] == ']') { p->pos++; return true; }
        for (;;) {
            if (!skip_value(p, depth + 1)) return false;
            skip_ws(p);
            if (p->pos >= p->len) return false;
            if (p->data[p->pos] == ']') { p->pos++; return true; }
            if (p->data[p->pos] != ',') return false;
            p->pos++;
        }
    }
    if (b == '{') {
        if (depth + 1 > JSON_MAX_DEPTH) return false;
        p->pos++;
        skip_ws(p);
        if (p->pos < p->len && p->data[p->pos] == '}') { p->pos++; return true; }
        for (;;) {
            skip_ws(p);
            if (!skip_string(p)) return false;
            skip_ws(p);
            if (p->pos >= p->len || p->data[p->pos] != ':') return false;
            p->pos++;
            if (!skip_value(p, depth + 1)) return false;
            skip_ws(p);
            if (p->pos >= p->len) return false;
            if (p->data[p->pos] == '}') { p->pos++; return true; }
            if (p->data[p->pos] != ',') return false;
            p->pos++;
        }
    }
    return false;
}

static inline bool str_eq(const JsonStr *s, const char *lit, size_t n) {
    return s->len == n && memcmp(s->data, lit, n) == 0;
}

static void free_item(JsonItem *it) {
    free(it->sku.data);
    free(it->title.data);
}

static void free_order(JsonOrder *o) {
    free(o->customer.name.data);
    free(o->customer.email.data);
    for (size_t i = 0; i < o->items_len; i++) free_item(&o->items[i]);
    free(o->items);
    free(o->status.data);
    free(o->note.data);
    free(o->coupon.data);
    for (size_t i = 0; i < o->tags_len; i++) free(o->tags[i].data);
    free(o->tags);
}

void json_orders_free(JsonOrderList *list) {
    for (size_t i = 0; i < list->len; i++) free_order(&list->data[i]);
    free(list->data);
    list->data = NULL;
    list->len = 0;
    list->cap = 0;
}

static bool decode_customer(Parser *p, int depth, JsonCustomer *out) {
    memset(out, 0, sizeof(*out));
    skip_ws(p);
    if (p->pos >= p->len || p->data[p->pos] != '{') return false;
    if (depth + 1 > JSON_MAX_DEPTH) return false;
    p->pos++;
    skip_ws(p);
    if (p->pos < p->len && p->data[p->pos] == '}') return false;
    unsigned mask = 0;
    for (;;) {
        skip_ws(p);
        JsonStr k;
        if (!parse_string(p, &k)) goto fail;
        skip_ws(p);
        if (p->pos >= p->len || p->data[p->pos] != ':') { free(k.data); goto fail; }
        p->pos++;
        skip_ws(p);
        bool ok = false;
        if (str_eq(&k, "id", 2)) {
            ok = parse_i64(p, &out->id);
            mask |= 1u;
        } else if (str_eq(&k, "name", 4)) {
            JsonStr s;
            ok = parse_string(p, &s);
            if (ok) { free(out->name.data); out->name = s; mask |= 2u; }
        } else if (str_eq(&k, "email", 5)) {
            JsonStr s;
            ok = parse_string(p, &s);
            if (ok) { free(out->email.data); out->email = s; mask |= 4u; }
        } else {
            ok = skip_value(p, depth + 1);
        }
        free(k.data);
        if (!ok) goto fail;
        skip_ws(p);
        if (p->pos >= p->len) goto fail;
        if (p->data[p->pos] == '}') {
            p->pos++;
            if (mask != 7u) goto fail;
            return true;
        }
        if (p->data[p->pos] != ',') goto fail;
        p->pos++;
    }
fail:
    free(out->name.data);
    free(out->email.data);
    memset(out, 0, sizeof(*out));
    return false;
}

static bool decode_item(Parser *p, int depth, JsonItem *out) {
    memset(out, 0, sizeof(*out));
    skip_ws(p);
    if (p->pos >= p->len || p->data[p->pos] != '{') return false;
    if (depth + 1 > JSON_MAX_DEPTH) return false;
    p->pos++;
    skip_ws(p);
    if (p->pos < p->len && p->data[p->pos] == '}') return false;
    unsigned mask = 0;
    for (;;) {
        skip_ws(p);
        JsonStr k;
        if (!parse_string(p, &k)) goto fail;
        skip_ws(p);
        if (p->pos >= p->len || p->data[p->pos] != ':') { free(k.data); goto fail; }
        p->pos++;
        skip_ws(p);
        bool ok = false;
        if (str_eq(&k, "sku", 3)) {
            JsonStr s;
            ok = parse_string(p, &s);
            if (ok) { free(out->sku.data); out->sku = s; mask |= 1u; }
        } else if (str_eq(&k, "title", 5)) {
            JsonStr s;
            ok = parse_string(p, &s);
            if (ok) { free(out->title.data); out->title = s; mask |= 2u; }
        } else if (str_eq(&k, "qty", 3)) {
            ok = parse_i64(p, &out->qty);
            mask |= 4u;
        } else if (str_eq(&k, "unit_price", 10)) {
            ok = parse_i64(p, &out->unit_price);
            mask |= 8u;
        } else {
            ok = skip_value(p, depth + 1);
        }
        free(k.data);
        if (!ok) goto fail;
        skip_ws(p);
        if (p->pos >= p->len) goto fail;
        if (p->data[p->pos] == '}') {
            p->pos++;
            if (mask != 15u) goto fail;
            return true;
        }
        if (p->data[p->pos] != ',') goto fail;
        p->pos++;
    }
fail:
    free_item(out);
    memset(out, 0, sizeof(*out));
    return false;
}

static bool decode_items(Parser *p, int depth, JsonItem **out_items, size_t *out_len) {
    *out_items = NULL;
    *out_len = 0;
    skip_ws(p);
    if (p->pos >= p->len || p->data[p->pos] != '[') return false;
    if (depth + 1 > JSON_MAX_DEPTH) return false;
    p->pos++;
    skip_ws(p);
    if (p->pos < p->len && p->data[p->pos] == ']') { p->pos++; return true; }
    size_t cap = 4;
    JsonItem *arr = (JsonItem *)malloc(cap * sizeof(JsonItem));
    if (!arr) abort();
    size_t len = 0;
    for (;;) {
        JsonItem it;
        if (!decode_item(p, depth + 1, &it)) goto fail;
        if (len == cap) {
            cap *= 2;
            arr = (JsonItem *)realloc(arr, cap * sizeof(JsonItem));
            if (!arr) abort();
        }
        arr[len++] = it;
        skip_ws(p);
        if (p->pos >= p->len) goto fail;
        if (p->data[p->pos] == ']') {
            p->pos++;
            *out_items = arr;
            *out_len = len;
            return true;
        }
        if (p->data[p->pos] != ',') goto fail;
        p->pos++;
    }
fail:
    for (size_t i = 0; i < len; i++) free_item(&arr[i]);
    free(arr);
    return false;
}

static bool decode_tags(Parser *p, int depth, JsonStr **out_tags, size_t *out_len) {
    *out_tags = NULL;
    *out_len = 0;
    skip_ws(p);
    if (p->pos >= p->len || p->data[p->pos] != '[') return false;
    if (depth + 1 > JSON_MAX_DEPTH) return false;
    p->pos++;
    skip_ws(p);
    if (p->pos < p->len && p->data[p->pos] == ']') { p->pos++; return true; }
    size_t cap = 4;
    JsonStr *arr = (JsonStr *)malloc(cap * sizeof(JsonStr));
    if (!arr) abort();
    size_t len = 0;
    for (;;) {
        skip_ws(p);
        JsonStr s;
        if (!parse_string(p, &s)) goto fail;
        if (len == cap) {
            cap *= 2;
            arr = (JsonStr *)realloc(arr, cap * sizeof(JsonStr));
            if (!arr) abort();
        }
        arr[len++] = s;
        skip_ws(p);
        if (p->pos >= p->len) goto fail;
        if (p->data[p->pos] == ']') {
            p->pos++;
            *out_tags = arr;
            *out_len = len;
            return true;
        }
        if (p->data[p->pos] != ',') goto fail;
        p->pos++;
    }
fail:
    for (size_t i = 0; i < len; i++) free(arr[i].data);
    free(arr);
    return false;
}

static bool decode_order(Parser *p, int depth, JsonOrder *out) {
    memset(out, 0, sizeof(*out));
    skip_ws(p);
    if (p->pos >= p->len || p->data[p->pos] != '{') return false;
    if (depth + 1 > JSON_MAX_DEPTH) return false;
    p->pos++;
    skip_ws(p);
    if (p->pos < p->len && p->data[p->pos] == '}') return false;
    unsigned mask = 0;
    for (;;) {
        skip_ws(p);
        JsonStr k;
        if (!parse_string(p, &k)) goto fail;
        skip_ws(p);
        if (p->pos >= p->len || p->data[p->pos] != ':') { free(k.data); goto fail; }
        p->pos++;
        skip_ws(p);
        bool ok = false;
        if (str_eq(&k, "id", 2)) {
            ok = parse_i64(p, &out->id);
            mask |= 1u;
        } else if (str_eq(&k, "customer", 8)) {
            JsonCustomer c;
            ok = decode_customer(p, depth + 1, &c);
            if (ok) {
                free(out->customer.name.data);
                free(out->customer.email.data);
                out->customer = c;
                mask |= 2u;
            }
        } else if (str_eq(&k, "items", 5)) {
            JsonItem *its = NULL;
            size_t ilen = 0;
            ok = decode_items(p, depth + 1, &its, &ilen);
            if (ok) {
                for (size_t i = 0; i < out->items_len; i++) free_item(&out->items[i]);
                free(out->items);
                out->items = its;
                out->items_len = ilen;
                mask |= 4u;
            }
        } else if (str_eq(&k, "status", 6)) {
            JsonStr s;
            ok = parse_string(p, &s);
            if (ok) { free(out->status.data); out->status = s; mask |= 8u; }
        } else if (str_eq(&k, "note", 4)) {
            JsonStr s;
            ok = parse_string(p, &s);
            if (ok) { free(out->note.data); out->note = s; mask |= 16u; }
        } else if (str_eq(&k, "created_at", 10)) {
            ok = parse_i64(p, &out->created_at);
            mask |= 32u;
        } else if (str_eq(&k, "paid", 4)) {
            ok = parse_bool(p, &out->paid);
            mask |= 64u;
        } else if (str_eq(&k, "coupon", 6)) {
            if (p->pos < p->len && p->data[p->pos] == 'n') {
                ok = expect_lit(p, "null", 4);
                if (ok) {
                    free(out->coupon.data);
                    out->coupon = (JsonStr){ NULL, 0 };
                    out->has_coupon = false;
                    mask |= 128u;
                }
            } else {
                JsonStr s;
                ok = parse_string(p, &s);
                if (ok) {
                    free(out->coupon.data);
                    out->coupon = s;
                    out->has_coupon = true;
                    mask |= 128u;
                }
            }
        } else if (str_eq(&k, "tags", 4)) {
            JsonStr *ts = NULL;
            size_t tlen = 0;
            ok = decode_tags(p, depth + 1, &ts, &tlen);
            if (ok) {
                for (size_t i = 0; i < out->tags_len; i++) free(out->tags[i].data);
                free(out->tags);
                out->tags = ts;
                out->tags_len = tlen;
                mask |= 256u;
            }
        } else {
            ok = skip_value(p, depth + 1);
        }
        free(k.data);
        if (!ok) goto fail;
        skip_ws(p);
        if (p->pos >= p->len) goto fail;
        if (p->data[p->pos] == '}') {
            p->pos++;
            if (mask != 511u) goto fail;
            return true;
        }
        if (p->data[p->pos] != ',') goto fail;
        p->pos++;
    }
fail:
    free_order(out);
    memset(out, 0, sizeof(*out));
    return false;
}

bool json_decode_orders(const uint8_t *data, size_t len, JsonOrderList *out) {
    memset(out, 0, sizeof(*out));
    Parser p = { data, len, 0 };
    skip_ws(&p);
    if (p.pos >= p.len || p.data[p.pos] != '[') return false;
    p.pos++;
    skip_ws(&p);
    if (p.pos < p.len && p.data[p.pos] == ']') {
        p.pos++;
        skip_ws(&p);
        return p.pos == p.len;
    }
    out->cap = 64;
    out->data = (JsonOrder *)malloc(out->cap * sizeof(JsonOrder));
    if (!out->data) abort();
    for (;;) {
        JsonOrder o;
        if (!decode_order(&p, 1, &o)) { json_orders_free(out); return false; }
        if (out->len == out->cap) {
            out->cap *= 2;
            out->data = (JsonOrder *)realloc(out->data, out->cap * sizeof(JsonOrder));
            if (!out->data) abort();
        }
        out->data[out->len++] = o;
        skip_ws(&p);
        if (p.pos >= p.len) { json_orders_free(out); return false; }
        if (p.data[p.pos] == ']') {
            p.pos++;
            skip_ws(&p);
            if (p.pos != p.len) { json_orders_free(out); return false; }
            return true;
        }
        if (p.data[p.pos] != ',') { json_orders_free(out); return false; }
        p.pos++;
    }
}

static void encode_i64(JsonBuf *out, int64_t v) {
    if (v == 0) {
        json_buf_push(out, '0');
        return;
    }
    uint64_t mag;
    if (v < 0) {
        json_buf_push(out, '-');
        mag = 0ull - (uint64_t)v;
    } else {
        mag = (uint64_t)v;
    }
    uint8_t tmp[20];
    size_t n = 0;
    while (mag > 0) {
        tmp[n++] = (uint8_t)('0' + (mag % 10ull));
        mag /= 10ull;
    }
    json_buf_grow(out, n);
    while (n > 0) out->data[out->len++] = tmp[--n];
}

static void encode_str(JsonBuf *out, const JsonStr *s) {
    static const char HEX[] = "0123456789abcdef";
    json_buf_push(out, '"');
    const uint8_t *p = (const uint8_t *)s->data;
    size_t run = 0;
    for (size_t i = 0; i < s->len; i++) {
        uint8_t b = p[i];
        if (b == '"' || b == '\\' || b < 0x20u) {
            if (i > run) json_buf_append(out, p + run, i - run);
            if (b == '"') json_buf_append(out, "\\\"", 2);
            else if (b == '\\') json_buf_append(out, "\\\\", 2);
            else if (b == '\b') json_buf_append(out, "\\b", 2);
            else if (b == '\f') json_buf_append(out, "\\f", 2);
            else if (b == '\n') json_buf_append(out, "\\n", 2);
            else if (b == '\r') json_buf_append(out, "\\r", 2);
            else if (b == '\t') json_buf_append(out, "\\t", 2);
            else {
                uint8_t uesc[6] = { '\\', 'u', '0', '0', (uint8_t)HEX[(b >> 4) & 0xf], (uint8_t)HEX[b & 0xf] };
                json_buf_append(out, uesc, 6);
            }
            run = i + 1;
        }
    }
    if (s->len > run) json_buf_append(out, p + run, s->len - run);
    json_buf_push(out, '"');
}

void json_encode_value(const JsonValue *v, JsonBuf *out) {
    switch (v->kind) {
        case JSON_NULL:
            json_buf_append(out, "null", 4);
            break;
        case JSON_BOOL:
            if (v->u.b) json_buf_append(out, "true", 4);
            else json_buf_append(out, "false", 5);
            break;
        case JSON_INT:
            encode_i64(out, v->u.i);
            break;
        case JSON_STR:
            encode_str(out, &v->u.s);
            break;
        case JSON_ARR:
            json_buf_push(out, '[');
            for (size_t i = 0; i < v->u.arr.len; i++) {
                if (i > 0) json_buf_push(out, ',');
                json_encode_value(v->u.arr.items[i], out);
            }
            json_buf_push(out, ']');
            break;
        case JSON_OBJ:
            json_buf_push(out, '{');
            for (size_t i = 0; i < v->u.obj.len; i++) {
                if (i > 0) json_buf_push(out, ',');
                encode_str(out, &v->u.obj.entries[i].key);
                json_buf_push(out, ':');
                json_encode_value(v->u.obj.entries[i].val, out);
            }
            json_buf_push(out, '}');
            break;
    }
}

void json_encode_orders(const JsonOrderList *list, JsonBuf *out) {
    json_buf_push(out, '[');
    for (size_t i = 0; i < list->len; i++) {
        if (i > 0) json_buf_push(out, ',');
        const JsonOrder *o = &list->data[i];
        json_buf_append(out, "{\"id\":", 6);
        encode_i64(out, o->id);
        json_buf_append(out, ",\"customer\":{\"id\":", 18);
        encode_i64(out, o->customer.id);
        json_buf_append(out, ",\"name\":", 8);
        encode_str(out, &o->customer.name);
        json_buf_append(out, ",\"email\":", 9);
        encode_str(out, &o->customer.email);
        json_buf_append(out, "},\"items\":[", 11);
        for (size_t j = 0; j < o->items_len; j++) {
            if (j > 0) json_buf_push(out, ',');
            const JsonItem *it = &o->items[j];
            json_buf_append(out, "{\"sku\":", 7);
            encode_str(out, &it->sku);
            json_buf_append(out, ",\"title\":", 9);
            encode_str(out, &it->title);
            json_buf_append(out, ",\"qty\":", 7);
            encode_i64(out, it->qty);
            json_buf_append(out, ",\"unit_price\":", 14);
            encode_i64(out, it->unit_price);
            json_buf_push(out, '}');
        }
        json_buf_append(out, "],\"status\":", 11);
        encode_str(out, &o->status);
        json_buf_append(out, ",\"note\":", 8);
        encode_str(out, &o->note);
        json_buf_append(out, ",\"created_at\":", 14);
        encode_i64(out, o->created_at);
        json_buf_append(out, ",\"paid\":", 8);
        if (o->paid) json_buf_append(out, "true", 4);
        else json_buf_append(out, "false", 5);
        json_buf_append(out, ",\"coupon\":", 10);
        if (o->has_coupon) encode_str(out, &o->coupon);
        else json_buf_append(out, "null", 4);
        json_buf_append(out, ",\"tags\":[", 9);
        for (size_t j = 0; j < o->tags_len; j++) {
            if (j > 0) json_buf_push(out, ',');
            encode_str(out, &o->tags[j]);
        }
        json_buf_append(out, "]}", 2);
    }
    json_buf_push(out, ']');
}

static void hash_value_walk(const JsonValue *v, size_t *nodes, uint32_t *h) {
    (*nodes)++;
    switch (v->kind) {
        case JSON_NULL:
            *h = fnv1a_step(*h, 1u);
            break;
        case JSON_BOOL:
            *h = fnv1a_step(*h, v->u.b ? 3u : 2u);
            break;
        case JSON_INT:
            *h = fnv1a_step(*h, 4u);
            *h = fnv1a_i64(*h, v->u.i);
            break;
        case JSON_STR:
            *h = fnv1a_step(*h, 5u);
            *h = fnv1a_bytes(*h, (const uint8_t *)v->u.s.data, v->u.s.len);
            break;
        case JSON_ARR:
            *h = fnv1a_step(*h, 6u);
            *h = fnv1a_step(*h, (uint32_t)v->u.arr.len);
            for (size_t i = 0; i < v->u.arr.len; i++) hash_value_walk(v->u.arr.items[i], nodes, h);
            break;
        case JSON_OBJ:
            *h = fnv1a_step(*h, 7u);
            *h = fnv1a_step(*h, (uint32_t)v->u.obj.len);
            for (size_t i = 0; i < v->u.obj.len; i++) {
                *h = fnv1a_bytes(*h, (const uint8_t *)v->u.obj.entries[i].key.data, v->u.obj.entries[i].key.len);
                hash_value_walk(v->u.obj.entries[i].val, nodes, h);
            }
            break;
    }
}

void json_hash_value(const JsonValue *v, size_t *out_nodes, uint32_t *out_hash) {
    size_t nodes = 0;
    uint32_t h = FNV_OFFSET;
    hash_value_walk(v, &nodes, &h);
    *out_nodes = nodes;
    *out_hash = h;
}

uint32_t json_hash_orders(const JsonOrderList *list) {
    uint32_t h = fnv1a_step(FNV_OFFSET, (uint32_t)list->len);
    for (size_t i = 0; i < list->len; i++) {
        const JsonOrder *o = &list->data[i];
        h = fnv1a_i64(h, o->id);
        h = fnv1a_i64(h, o->customer.id);
        h = fnv1a_bytes(h, (const uint8_t *)o->customer.name.data, o->customer.name.len);
        h = fnv1a_bytes(h, (const uint8_t *)o->customer.email.data, o->customer.email.len);
        h = fnv1a_step(h, (uint32_t)o->items_len);
        for (size_t j = 0; j < o->items_len; j++) {
            const JsonItem *it = &o->items[j];
            h = fnv1a_bytes(h, (const uint8_t *)it->sku.data, it->sku.len);
            h = fnv1a_bytes(h, (const uint8_t *)it->title.data, it->title.len);
            h = fnv1a_i64(h, it->qty);
            h = fnv1a_i64(h, it->unit_price);
        }
        h = fnv1a_bytes(h, (const uint8_t *)o->status.data, o->status.len);
        h = fnv1a_bytes(h, (const uint8_t *)o->note.data, o->note.len);
        h = fnv1a_i64(h, o->created_at);
        h = fnv1a_step(h, o->paid ? 1u : 0u);
        if (o->has_coupon) {
            h = fnv1a_step(h, 1u);
            h = fnv1a_bytes(h, (const uint8_t *)o->coupon.data, o->coupon.len);
        } else {
            h = fnv1a_step(h, 0u);
        }
        h = fnv1a_step(h, (uint32_t)o->tags_len);
        for (size_t j = 0; j < o->tags_len; j++) {
            h = fnv1a_bytes(h, (const uint8_t *)o->tags[j].data, o->tags[j].len);
        }
    }
    return h;
}

uint32_t json_hash_bytes(const uint8_t *data, size_t len) {
    return fnv1a_bytes(FNV_OFFSET, data, len);
}
