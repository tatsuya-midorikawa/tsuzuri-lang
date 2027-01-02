import sys
import time
from pathlib import Path
from typing import List

from json_engine import (
    JsonError,
    decode_orders,
    encode_orders,
    encode_value,
    hash_bytes,
    hash_orders,
    hash_value,
    parse_json,
)


def read_uint_until(buf: bytes, pos: int, delim: int) -> tuple:
    v = 0
    n = len(buf)
    while pos < n and buf[pos] != delim:
        v = v * 10 + (buf[pos] - 48)
        pos += 1
    if pos < n:
        pos += 1
    return v, pos


def main() -> int:
    args = sys.argv[1:]
    if len(args) < 1:
        return 2

    cmd = args[0]
    if cmd == "check":
        if len(args) != 3:
            return 2
        bundle = Path(args[1]).read_bytes()
        count, pos = read_uint_until(bundle, 0, 10)
        out = bytearray()
        for _ in range(count):
            is_parse = bundle[pos] == 112
            while pos < len(bundle) and bundle[pos] != 32:
                pos += 1
            pos += 1
            clen, pos = read_uint_until(bundle, pos, 10)
            sl = bundle[pos:pos + clen]
            pos += clen + 1
            try:
                if is_parse:
                    v = parse_json(sl)
                    out.extend(b"OK ")
                    out.extend(encode_value(v).encode("utf-8"))
                    out.append(10)
                else:
                    ords = decode_orders(sl)
                    out.extend(b"OK ")
                    out.extend(encode_orders(ords))
                    out.append(10)
            except JsonError:
                out.extend(b"ERR\n")
        Path(args[2]).write_bytes(bytes(out))
        return 0

    if cmd == "rss":
        if len(args) != 4:
            return 2
        corpus = Path(args[2]).read_bytes()
        expected = int(args[3])
        if args[1] == "parse":
            tree = parse_json(corpus)
            nodes, csum = hash_value(tree)
            if nodes != expected or csum == 1:
                return 1
        else:
            ords = decode_orders(corpus)
            csum = hash_orders(ords)
            if len(ords) != expected or csum == 1:
                return 1
        return 0

    if cmd == "bench":
        if len(args) != 4:
            return 2
        corpus = Path(args[1]).read_bytes()
        warmups = int(args[2])
        samples = int(args[3])
        t_parse: List[float] = []
        t_decode: List[float] = []
        t_encode: List[float] = []
        sink = 0

        last_tree = None
        for i in range(-warmups, samples):
            t0 = time.perf_counter_ns()
            tree = parse_json(corpus)
            t1 = time.perf_counter_ns()
            sink ^= len(tree.v) if hasattr(tree, "v") and isinstance(tree.v, list) else 1
            last_tree = tree
            if i >= 0:
                t_parse.append((t1 - t0) / 1e6)
        assert last_tree is not None
        node_count, parse_csum = hash_value(last_tree)
        last_tree = None

        last_orders = []
        for i in range(-warmups, samples):
            t0 = time.perf_counter_ns()
            ords = decode_orders(corpus)
            t1 = time.perf_counter_ns()
            sink ^= len(ords)
            last_orders = ords
            if i >= 0:
                t_decode.append((t1 - t0) / 1e6)
        order_count = len(last_orders)
        decode_csum = hash_orders(last_orders)

        last_enc = b""
        for i in range(-warmups, samples):
            t0 = time.perf_counter_ns()
            enc = encode_orders(last_orders)
            t1 = time.perf_counter_ns()
            sink ^= len(enc)
            last_enc = enc
            if i >= 0:
                t_encode.append((t1 - t0) / 1e6)
        encode_csum = hash_bytes(last_enc)
        if sink == -999999999:
            return 3

        fmt = lambda vals: "[" + ",".join(f"{x:.6f}" for x in vals) + "]"
        print(
            f'{{"raw_bytes":{len(corpus)},"node_count":{node_count},"parse_checksum":{parse_csum},'
            f'"order_count":{order_count},"decode_checksum":{decode_csum},'
            f'"encoded_bytes":{len(last_enc)},"encode_checksum":{encode_csum},'
            f'"parse_ms":{fmt(t_parse)},"decode_ms":{fmt(t_decode)},"encode_ms":{fmt(t_encode)}}}'
        )
        return 0

    return 2


if __name__ == "__main__":
    raise SystemExit(main())
