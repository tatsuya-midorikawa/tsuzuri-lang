import json
import struct
import sys
import time
from pathlib import Path
from typing import List, Tuple

from bptree import BpTree, FNV_OFFSET, fnv1a_i64, fnv1a_step


def decode_records(buf: bytes) -> Tuple[List[int], List[int]]:
    n = len(buf) // 16
    unpacked = struct.unpack(f"<{n * 2}q", buf[:n * 16])
    return list(unpacked[0::2]), list(unpacked[1::2])


def main() -> int:
    args = sys.argv[1:]
    if len(args) < 1:
        return 2

    cmd = args[0]
    if cmd == "check":
        if len(args) != 3:
            return 2
        lines = Path(args[1]).read_text(encoding="utf-8").splitlines()
        count = int(lines[0].strip())
        out_lines: List[str] = []
        for c in range(count):
            tree = BpTree()
            op_h = FNV_OFFSET
            toks = lines[c + 1].split()
            i = 0
            while i < len(toks):
                op = toks[i]
                i += 1
                if op == "I":
                    tree.insert(int(toks[i]), int(toks[i + 1]))
                    i += 2
                elif op == "R":
                    a, b, step = int(toks[i]), int(toks[i + 1]), int(toks[i + 2])
                    i += 3
                    end = b + 1 if step > 0 else b - 1
                    for k in range(a, end, step):
                        tree.insert(k, k * 3 + 7)
                elif op == "D":
                    tree.remove(int(toks[i]))
                    i += 1
                elif op == "DR":
                    a, b, step = int(toks[i]), int(toks[i + 1]), int(toks[i + 2])
                    i += 3
                    end = b + 1 if step > 0 else b - 1
                    for k in range(a, end, step):
                        tree.remove(k)
                elif op == "G":
                    v = tree.lookup(int(toks[i]))
                    i += 1
                    if v is None:
                        op_h = fnv1a_step(op_h, 0)
                    else:
                        op_h = fnv1a_i64(fnv1a_step(op_h, 1), v)
                elif op == "S":
                    k, lim = int(toks[i]), int(toks[i + 1])
                    i += 2
                    cnt, sh = tree.scan_into(k, lim, FNV_OFFSET)
                    op_h = fnv1a_step(fnv1a_step(op_h, cnt), sh)
            cnt, leaves, height, csum = tree.stats()
            out_lines.append(f"{cnt} {leaves} {height} {csum} {op_h}")
        Path(args[2]).write_text("\n".join(out_lines) + "\n", encoding="utf-8")
        return 0

    if cmd == "rss":
        if len(args) != 4:
            return 2
        corpus = Path(args[2]).read_bytes()
        expected = int(args[3])
        keys, vals = decode_records(corpus)
        tree = BpTree()
        for k, v in zip(keys, vals):
            tree.insert(k, v)
        for idx in range(0, len(keys), 2):
            tree.remove(keys[idx])
        if args[1] == "update":
            _, leaves, _, csum = tree.stats()
            if leaves != expected or csum == 1:
                return 1
        else:
            sc, sh = tree.run_scan_batch(keys)
            if sc != expected or sh == 1:
                return 1
        return 0

    if cmd == "bench":
        if len(args) != 4:
            return 2
        corpus = Path(args[1]).read_bytes()
        warmups = int(args[2])
        samples = int(args[3])
        keys, vals = decode_records(corpus)

        verify = BpTree()
        for k, v in zip(keys, vals):
            verify.insert(k, v)
        ins_cnt, ins_leaves, ins_h, ins_csum = verify.stats()
        for idx in range(0, len(keys), 2):
            verify.remove(keys[idx])
        del_cnt, del_leaves, del_h, del_csum = verify.stats()

        t_upd: List[float] = []
        t_lkp: List[float] = []
        t_scn: List[float] = []
        sink = 0

        tr = None
        for i in range(-warmups, samples):
            tr = None
            t0 = time.perf_counter_ns()
            tr = BpTree()
            for k, v in zip(keys, vals):
                tr.insert(k, v)
            for idx in range(0, len(keys), 2):
                tr.remove(keys[idx])
            t1 = time.perf_counter_ns()
            sink ^= tr.size
            if i >= 0:
                t_upd.append((t1 - t0) / 1e6)

        lkp_misses = 0
        lkp_csum = 0
        for i in range(-warmups, samples):
            t0 = time.perf_counter_ns()
            lkp_misses, lkp_csum = verify.run_lookup_batch(keys)
            t1 = time.perf_counter_ns()
            sink ^= lkp_misses ^ lkp_csum
            if i >= 0:
                t_lkp.append((t1 - t0) / 1e6)

        scn_count = 0
        scn_csum = 0
        for i in range(-warmups, samples):
            t0 = time.perf_counter_ns()
            scn_count, scn_csum = verify.run_scan_batch(keys)
            t1 = time.perf_counter_ns()
            sink ^= scn_count ^ scn_csum
            if i >= 0:
                t_scn.append((t1 - t0) / 1e6)

        if sink == -999999999:
            return 3
        print(
            json.dumps(
                {
                    "raw_bytes": len(corpus),
                    "record_count": len(keys),
                    "insert_count": ins_cnt,
                    "insert_leaves": ins_leaves,
                    "insert_height": ins_h,
                    "insert_checksum": ins_csum,
                    "delete_count": del_cnt,
                    "delete_leaves": del_leaves,
                    "delete_height": del_h,
                    "delete_checksum": del_csum,
                    "lookup_misses": lkp_misses,
                    "lookup_checksum": lkp_csum,
                    "scan_count": scn_count,
                    "scan_checksum": scn_csum,
                    "update_ms": t_upd,
                    "lookup_ms": t_lkp,
                    "scan_ms": t_scn,
                }
            )
        )
        return 0

    return 2


if __name__ == "__main__":
    raise SystemExit(main())
