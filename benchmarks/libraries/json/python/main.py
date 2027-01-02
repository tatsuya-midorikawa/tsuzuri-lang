import json
import struct
import sys
import time
from pathlib import Path
from typing import Any, List

FNV_OFFSET = 2166136261
FNV_PRIME = 16777619


def fnv1a_step(h: int, v: int) -> int:
    return ((h ^ (v & 0xFFFFFFFF)) * FNV_PRIME) & 0xFFFFFFFF


def fnv1a_u64(h: int, u: int) -> int:
    u &= 0xFFFFFFFFFFFFFFFF
    h = fnv1a_step(h, u & 0xFFFFFFFF)
    return fnv1a_step(h, (u >> 32) & 0xFFFFFFFF)


def fnv1a_str(h: int, s: str) -> int:
    bs = s.encode("utf-8")
    h = fnv1a_step(h, len(bs))
    for b in bs:
        h = fnv1a_step(h, b)
    return h


def f64_bits(x: float) -> int:
    return struct.unpack("<Q", struct.pack("<d", x))[0]


def visit_value(root: Any) -> tuple:
    nodes = 0
    num_sum = 0.0
    str_bytes = 0
    stack: List[Any] = [root]
    while stack:
        v = stack.pop()
        nodes += 1
        if v is None or isinstance(v, bool):
            continue
        if isinstance(v, (int, float)):
            num_sum += float(v)
        elif isinstance(v, str):
            str_bytes += len(v.encode("utf-8"))
        elif isinstance(v, list):
            stack.extend(v)
        elif isinstance(v, dict):
            for k, val in v.items():
                str_bytes += len(k.encode("utf-8"))
                stack.append(val)
    return nodes, num_sum, str_bytes


def to_typed_orders(raw: list) -> list:
    return [
        {
            "id": o["id"],
            "customer": {
                "id": o["customer"]["id"],
                "name": o["customer"]["name"],
                "email": o["customer"]["email"],
            },
            "items": [
                {
                    "sku": it["sku"],
                    "title": it["title"],
                    "qty": it["qty"],
                    "unit_price": it["unit_price"],
                }
                for it in o["items"]
            ],
            "status": o["status"],
            "note": o["note"],
            "created_at": o["created_at"],
            "paid": o["paid"],
            "coupon": o["coupon"],
            "tags": o["tags"],
        }
        for o in raw
    ]


def hash_orders(orders: list) -> int:
    h = fnv1a_step(FNV_OFFSET, len(orders))
    for o in orders:
        h = fnv1a_u64(h, o["id"])
        c = o["customer"]
        h = fnv1a_u64(h, c["id"])
        h = fnv1a_str(h, c["name"])
        h = fnv1a_str(h, c["email"])
        items = o["items"]
        h = fnv1a_step(h, len(items))
        for it in items:
            h = fnv1a_str(h, it["sku"])
            h = fnv1a_str(h, it["title"])
            h = fnv1a_u64(h, it["qty"])
            h = fnv1a_u64(h, f64_bits(float(it["unit_price"])))
        h = fnv1a_str(h, o["status"])
        h = fnv1a_str(h, o["note"])
        h = fnv1a_u64(h, o["created_at"])
        h = fnv1a_step(h, 1 if o["paid"] else 0)
        if o["coupon"] is None:
            h = fnv1a_step(h, 0)
        else:
            h = fnv1a_str(fnv1a_step(h, 1), o["coupon"])
        tags = o["tags"]
        h = fnv1a_step(h, len(tags))
        for t in tags:
            h = fnv1a_str(h, t)
    return h


def run_probe() -> None:
    try:
        json.loads(b'"\xff\xfe"')
        p_utf8 = "accepted"
    except Exception:
        p_utf8 = "error"

    try:
        s = json.loads('"\\ud800"')
        p_sur = "accepted(lone_surrogate)" if ord(s[0]) == 0xD800 else "replaced"
    except Exception:
        p_sur = "error"

    p_max = f"ok:{json.loads('9223372036854775807')}"
    p_ovf = f"tree:ok(bigint:{json.loads('9223372036854775808')}) typed_i64:na"

    try:
        json.loads("[" * 257 + "]" * 257)
        p_d257 = "ok"
    except Exception:
        p_d257 = "error"

    dup = json.loads('{"a":1,"a":2}')
    print(
        json.dumps(
            {
                "invalid_utf8": p_utf8,
                "lone_surrogate": p_sur,
                "i64_max": p_max,
                "i64_overflow": p_ovf,
                "depth_257": p_d257,
                "duplicate_keys": f"tree:last:{dup['a']} typed:na",
            }
        )
    )


def main() -> int:
    args = sys.argv[1:]
    if len(args) < 1:
        return 2
    if args[0] == "probe":
        run_probe()
        return 0
    if args[0] != "bench" or len(args) != 4:
        return 2

    raw_bytes = Path(args[1]).read_bytes()
    warmups = int(args[2])
    samples = int(args[3])
    t_visit: List[float] = []
    t_encode: List[float] = []
    sink = 0

    node_count = 0
    num_sum = 0.0
    str_bytes = 0
    for i in range(-warmups, samples):
        t0 = time.perf_counter_ns()
        parsed = json.loads(raw_bytes)
        nc, ns, sb = visit_value(parsed)
        t1 = time.perf_counter_ns()
        node_count, num_sum, str_bytes = nc, ns, sb
        sink ^= nc ^ sb
        if i >= 0:
            t_visit.append((t1 - t0) / 1e6)

    orders = to_typed_orders(json.loads(raw_bytes))
    typed_csum = hash_orders(orders)

    last_enc = b""
    for i in range(-warmups, samples):
        t0 = time.perf_counter_ns()
        enc = json.dumps(orders, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        t1 = time.perf_counter_ns()
        sink ^= len(enc)
        last_enc = enc
        if i >= 0:
            t_encode.append((t1 - t0) / 1e6)

    rt_csum = hash_orders(json.loads(last_enc))
    if sink == -999999999:
        return 3

    print(
        json.dumps(
            {
                "raw_bytes": len(raw_bytes),
                "node_count": node_count,
                "num_sum": num_sum,
                "str_bytes": str_bytes,
                "order_count": len(orders),
                "typed_checksum": typed_csum,
                "roundtrip_checksum": rt_csum,
                "encoded_bytes": len(last_enc),
                "tree_visit_ms": t_visit,
                "typed_decode_ms": None,
                "typed_encode_ms": t_encode,
            }
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
