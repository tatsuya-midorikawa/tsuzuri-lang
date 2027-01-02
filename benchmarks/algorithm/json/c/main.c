#define _POSIX_C_SOURCE 200809L

#include "json.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1000.0 + (double)ts.tv_nsec / 1e6;
}

static uint8_t *read_file(const char *path, size_t *out_len) {
    FILE *f = fopen(path, "rb");
    if (!f) { perror(path); exit(1); }
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    size_t len = sz > 0 ? (size_t)sz : 0;
    uint8_t *buf = (uint8_t *)malloc(len + 1);
    if (!buf) abort();
    if (len > 0 && fread(buf, 1, len, f) != len) { fclose(f); exit(1); }
    buf[len] = 0;
    fclose(f);
    *out_len = len;
    return buf;
}

static void write_file(const char *path, const uint8_t *data, size_t len) {
    FILE *f = fopen(path, "wb");
    if (!f) { perror(path); exit(1); }
    if (len > 0 && fwrite(data, 1, len, f) != len) { fclose(f); exit(1); }
    fclose(f);
}

static size_t read_uint_until(const uint8_t *buf, size_t len, size_t *pos, uint8_t delim) {
    size_t v = 0;
    while (*pos < len && buf[*pos] != delim) {
        v = v * 10 + (size_t)(buf[*pos] - '0');
        (*pos)++;
    }
    if (*pos < len) (*pos)++;
    return v;
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;

    if (strcmp(argv[1], "check") == 0) {
        if (argc != 4) return 2;
        size_t blen = 0;
        uint8_t *bundle = read_file(argv[2], &blen);
        size_t pos = 0;
        size_t count = read_uint_until(bundle, blen, &pos, '\n');
        JsonBuf out;
        json_buf_init(&out, blen + 256);
        for (size_t i = 0; i < count; i++) {
            bool is_parse = bundle[pos] == 'p';
            while (pos < blen && bundle[pos] != ' ') pos++;
            pos++;
            size_t clen = read_uint_until(bundle, blen, &pos, '\n');
            const uint8_t *slice = bundle + pos;
            pos += clen + 1;
            if (is_parse) {
                JsonValue *v = json_parse(slice, clen);
                if (v) {
                    json_buf_append(&out, "OK ", 3);
                    json_encode_value(v, &out);
                    json_buf_push(&out, '\n');
                    json_value_free(v);
                } else {
                    json_buf_append(&out, "ERR\n", 4);
                }
            } else {
                JsonOrderList ords;
                if (json_decode_orders(slice, clen, &ords)) {
                    json_buf_append(&out, "OK ", 3);
                    json_encode_orders(&ords, &out);
                    json_buf_push(&out, '\n');
                    json_orders_free(&ords);
                } else {
                    json_buf_append(&out, "ERR\n", 4);
                }
            }
        }
        write_file(argv[3], out.data, out.len);
        json_buf_free(&out);
        free(bundle);
        return 0;
    }

    if (strcmp(argv[1], "rss") == 0) {
        if (argc != 5) return 2;
        size_t clen = 0;
        uint8_t *corpus = read_file(argv[3], &clen);
        size_t expected = (size_t)strtoull(argv[4], NULL, 10);
        int rc = 0;
        if (strcmp(argv[2], "parse") == 0) {
            JsonValue *tree = json_parse(corpus, clen);
            if (!tree) { free(corpus); return 1; }
            size_t nc = 0;
            uint32_t h = 0;
            json_hash_value(tree, &nc, &h);
            volatile uint32_t sink = h;
            (void)sink;
            if (nc != expected) rc = 1;
            json_value_free(tree);
        } else {
            JsonOrderList ords;
            if (!json_decode_orders(corpus, clen, &ords)) { free(corpus); return 1; }
            volatile uint32_t sink = json_hash_orders(&ords);
            (void)sink;
            if (ords.len != expected) rc = 1;
            json_orders_free(&ords);
        }
        free(corpus);
        return rc;
    }

    if (strcmp(argv[1], "bench") == 0) {
        if (argc != 5) return 2;
        size_t clen = 0;
        uint8_t *corpus = read_file(argv[2], &clen);
        int warmups = atoi(argv[3]);
        int samples = atoi(argv[4]);
        double *t_parse = (double *)calloc((size_t)samples, sizeof(double));
        double *t_decode = (double *)calloc((size_t)samples, sizeof(double));
        double *t_encode = (double *)calloc((size_t)samples, sizeof(double));
        volatile size_t sink = 0;

        JsonValue *last_tree = NULL;
        for (int i = -warmups; i < samples; i++) {
            json_value_free(last_tree);
            double t0 = now_ms();
            last_tree = json_parse(corpus, clen);
            double t1 = now_ms();
            if (!last_tree) return 1;
            sink ^= last_tree->kind == JSON_ARR ? last_tree->u.arr.len : 1;
            if (i >= 0) t_parse[i] = t1 - t0;
        }
        size_t node_count = 0;
        uint32_t parse_csum = 0;
        json_hash_value(last_tree, &node_count, &parse_csum);
        json_value_free(last_tree);

        JsonOrderList last_orders = { NULL, 0, 0 };
        for (int i = -warmups; i < samples; i++) {
            json_orders_free(&last_orders);
            double t0 = now_ms();
            bool ok = json_decode_orders(corpus, clen, &last_orders);
            double t1 = now_ms();
            if (!ok) return 1;
            sink ^= last_orders.len;
            if (i >= 0) t_decode[i] = t1 - t0;
        }
        size_t order_count = last_orders.len;
        uint32_t decode_csum = json_hash_orders(&last_orders);

        JsonBuf last_enc = { NULL, 0, 0 };
        for (int i = -warmups; i < samples; i++) {
            json_buf_free(&last_enc);
            double t0 = now_ms();
            json_buf_init(&last_enc, order_count * 460 + 16);
            json_encode_orders(&last_orders, &last_enc);
            double t1 = now_ms();
            sink ^= last_enc.len;
            if (i >= 0) t_encode[i] = t1 - t0;
        }
        size_t encoded_bytes = last_enc.len;
        uint32_t encode_csum = json_hash_bytes(last_enc.data, last_enc.len);

        printf(
            "{\"raw_bytes\":%zu,\"node_count\":%zu,\"parse_checksum\":%u,"
            "\"order_count\":%zu,\"decode_checksum\":%u,"
            "\"encoded_bytes\":%zu,\"encode_checksum\":%u,\"parse_ms\":[",
            clen, node_count, parse_csum, order_count, decode_csum, encoded_bytes, encode_csum
        );
        for (int i = 0; i < samples; i++) printf("%s%.6f", i ? "," : "", t_parse[i]);
        printf("],\"decode_ms\":[");
        for (int i = 0; i < samples; i++) printf("%s%.6f", i ? "," : "", t_decode[i]);
        printf("],\"encode_ms\":[");
        for (int i = 0; i < samples; i++) printf("%s%.6f", i ? "," : "", t_encode[i]);
        printf("]}\n");

        json_buf_free(&last_enc);
        json_orders_free(&last_orders);
        free(t_parse);
        free(t_decode);
        free(t_encode);
        free(corpus);
        (void)sink;
        return 0;
    }

    return 2;
}
