"""64-ary B+ tree engine for Python (compatible with Python 3.9+)."""

from bisect import bisect_left, bisect_right
from typing import List, Optional, Tuple

MAX_LEAF = 64
MIN_LEAF = 32
MAX_CHILDREN = 64
MIN_CHILDREN = 32
SCAN_QUERIES = 4096
SCAN_LIMIT = 100
FNV_OFFSET = 2166136261
FNV_PRIME = 16777619


def fnv1a_step(h: int, v: int) -> int:
    return ((h ^ (v & 0xFFFFFFFF)) * FNV_PRIME) & 0xFFFFFFFF


def fnv1a_i64(h: int, v: int) -> int:
    u = v & 0xFFFFFFFFFFFFFFFF
    h = fnv1a_step(h, u & 0xFFFFFFFF)
    return fnv1a_step(h, (u >> 32) & 0xFFFFFFFF)


class _Leaf:
    __slots__ = ("keys", "vals", "next")

    def __init__(self) -> None:
        self.keys: List[int] = []
        self.vals: List[int] = []
        self.next: int = -1


class _Internal:
    __slots__ = ("keys", "children")

    def __init__(self) -> None:
        self.keys: List[int] = []
        self.children: List[int] = []


class BpTree:
    __slots__ = ("leaves", "free_leaves", "ints", "free_ints", "root", "root_is_leaf", "height", "size")

    def __init__(self) -> None:
        self.leaves: List[_Leaf] = []
        self.free_leaves: List[int] = []
        self.ints: List[_Internal] = []
        self.free_ints: List[int] = []
        self.root = self._alloc_leaf()
        self.root_is_leaf = True
        self.height = 1
        self.size = 0

    def _alloc_leaf(self) -> int:
        if self.free_leaves:
            nid = self.free_leaves.pop()
            lf = self.leaves[nid]
            lf.keys.clear()
            lf.vals.clear()
            lf.next = -1
            return nid
        nid = len(self.leaves)
        self.leaves.append(_Leaf())
        return nid

    def _free_leaf(self, nid: int) -> None:
        lf = self.leaves[nid]
        lf.keys.clear()
        lf.vals.clear()
        lf.next = -1
        self.free_leaves.append(nid)

    def _alloc_int(self) -> int:
        if self.free_ints:
            nid = self.free_ints.pop()
            inn = self.ints[nid]
            inn.keys.clear()
            inn.children.clear()
            return nid
        nid = len(self.ints)
        self.ints.append(_Internal())
        return nid

    def _free_int(self, nid: int) -> None:
        inn = self.ints[nid]
        inn.keys.clear()
        inn.children.clear()
        self.free_ints.append(nid)

    def _insert_at(self, node: int, depth: int, key: int, val: int) -> Optional[Tuple[int, int]]:
        if depth == 1:
            lf = self.leaves[node]
            idx = bisect_left(lf.keys, key)
            if idx < len(lf.keys) and lf.keys[idx] == key:
                lf.vals[idx] = val
                return None
            lf.keys.insert(idx, key)
            lf.vals.insert(idx, val)
            self.size += 1
            if len(lf.keys) <= MAX_LEAF:
                return None
            r = self._alloc_leaf()
            rf = self.leaves[r]
            rf.keys = lf.keys[33:]
            rf.vals = lf.vals[33:]
            del lf.keys[33:]
            del lf.vals[33:]
            rf.next = lf.next
            lf.next = r
            return (rf.keys[0], r)

        inn = self.ints[node]
        cidx = bisect_right(inn.keys, key)
        sr = self._insert_at(inn.children[cidx], depth - 1, key, val)
        if sr is None:
            return None
        sep, rchild = sr
        inn.keys.insert(cidx, sep)
        inn.children.insert(cidx + 1, rchild)
        if len(inn.children) <= MAX_CHILDREN:
            return None
        promoted = inn.keys[32]
        r = self._alloc_int()
        rn = self.ints[r]
        rn.keys = inn.keys[33:]
        rn.children = inn.children[33:]
        del inn.keys[32:]
        del inn.children[33:]
        return (promoted, r)

    def insert(self, key: int, val: int) -> None:
        sr = self._insert_at(self.root, self.height, key, val)
        if sr is not None:
            sep, right = sr
            nr = self._alloc_int()
            rn = self.ints[nr]
            rn.keys = [sep]
            rn.children = [self.root, right]
            self.root = nr
            self.root_is_leaf = False
            self.height += 1

    def _rebalance_leaf(self, parent: int, cidx: int) -> None:
        pn = self.ints[parent]
        child_id = pn.children[cidx]
        ch = self.leaves[child_id]
        if len(ch.keys) >= MIN_LEAF:
            return
        if cidx > 0 and len(self.leaves[pn.children[cidx - 1]].keys) >= MIN_LEAF + 1:
            lf = self.leaves[pn.children[cidx - 1]]
            ch.keys.insert(0, lf.keys.pop())
            ch.vals.insert(0, lf.vals.pop())
            pn.keys[cidx - 1] = ch.keys[0]
            return
        if cidx + 1 < len(pn.children) and len(self.leaves[pn.children[cidx + 1]].keys) >= MIN_LEAF + 1:
            rf = self.leaves[pn.children[cidx + 1]]
            ch.keys.append(rf.keys.pop(0))
            ch.vals.append(rf.vals.pop(0))
            pn.keys[cidx] = rf.keys[0]
            return
        if cidx > 0:
            lf = self.leaves[pn.children[cidx - 1]]
            lf.keys.extend(ch.keys)
            lf.vals.extend(ch.vals)
            lf.next = ch.next
            self._free_leaf(child_id)
            del pn.keys[cidx - 1]
            del pn.children[cidx]
        else:
            right_id = pn.children[cidx + 1]
            rf = self.leaves[right_id]
            ch.keys.extend(rf.keys)
            ch.vals.extend(rf.vals)
            ch.next = rf.next
            self._free_leaf(right_id)
            del pn.keys[cidx]
            del pn.children[cidx + 1]

    def _rebalance_int(self, parent: int, cidx: int) -> None:
        pn = self.ints[parent]
        child_id = pn.children[cidx]
        ch = self.ints[child_id]
        if len(ch.children) >= MIN_CHILDREN:
            return
        if cidx > 0 and len(self.ints[pn.children[cidx - 1]].children) >= MIN_CHILDREN + 1:
            ln = self.ints[pn.children[cidx - 1]]
            ch.keys.insert(0, pn.keys[cidx - 1])
            ch.children.insert(0, ln.children.pop())
            pn.keys[cidx - 1] = ln.keys.pop()
            return
        if cidx + 1 < len(pn.children) and len(self.ints[pn.children[cidx + 1]].children) >= MIN_CHILDREN + 1:
            rn = self.ints[pn.children[cidx + 1]]
            ch.keys.append(pn.keys[cidx])
            ch.children.append(rn.children.pop(0))
            pn.keys[cidx] = rn.keys.pop(0)
            return
        if cidx > 0:
            ln = self.ints[pn.children[cidx - 1]]
            ln.keys.append(pn.keys[cidx - 1])
            ln.keys.extend(ch.keys)
            ln.children.extend(ch.children)
            self._free_int(child_id)
            del pn.keys[cidx - 1]
            del pn.children[cidx]
        else:
            right_id = pn.children[cidx + 1]
            rn = self.ints[right_id]
            ch.keys.append(pn.keys[cidx])
            ch.keys.extend(rn.keys)
            ch.children.extend(rn.children)
            self._free_int(right_id)
            del pn.keys[cidx]
            del pn.children[cidx + 1]

    def _delete_at(self, node: int, depth: int, key: int) -> bool:
        if depth == 1:
            lf = self.leaves[node]
            idx = bisect_left(lf.keys, key)
            if idx >= len(lf.keys) or lf.keys[idx] != key:
                return False
            del lf.keys[idx]
            del lf.vals[idx]
            self.size -= 1
            return True
        inn = self.ints[node]
        cidx = bisect_right(inn.keys, key)
        if not self._delete_at(inn.children[cidx], depth - 1, key):
            return False
        if depth == 2:
            self._rebalance_leaf(node, cidx)
        else:
            self._rebalance_int(node, cidx)
        return True

    def remove(self, key: int) -> None:
        self._delete_at(self.root, self.height, key)
        if not self.root_is_leaf and len(self.ints[self.root].children) == 1:
            old = self.root
            only = self.ints[old].children[0]
            self._free_int(old)
            self.root = only
            self.height -= 1
            if self.height == 1:
                self.root_is_leaf = True

    def lookup(self, key: int) -> Optional[int]:
        cur = self.root
        d = self.height
        ints = self.ints
        while d > 1:
            inn = ints[cur]
            cur = inn.children[bisect_right(inn.keys, key)]
            d -= 1
        lf = self.leaves[cur]
        idx = bisect_left(lf.keys, key)
        if idx < len(lf.keys) and lf.keys[idx] == key:
            return lf.vals[idx]
        return None

    def scan_into(self, start_key: int, limit: int, h: int) -> Tuple[int, int]:
        if limit <= 0:
            return 0, h
        cur = self.root
        d = self.height
        ints = self.ints
        while d > 1:
            inn = ints[cur]
            cur = inn.children[bisect_right(inn.keys, start_key)]
            d -= 1
        leaves = self.leaves
        idx = bisect_left(leaves[cur].keys, start_key)
        taken = 0
        while cur >= 0 and taken < limit:
            lf = leaves[cur]
            ks = lf.keys
            vs = lf.vals
            n = len(ks)
            while idx < n and taken < limit:
                h = fnv1a_i64(h, ks[idx])
                h = fnv1a_i64(h, vs[idx])
                idx += 1
                taken += 1
            cur = lf.next
            idx = 0
        return taken, h

    def stats(self) -> Tuple[int, int, int, int]:
        cur = self.root
        d = self.height
        while d > 1:
            cur = self.ints[cur].children[0]
            d -= 1
        leaves_cnt = 0
        count = 0
        h = FNV_OFFSET
        while cur >= 0:
            leaves_cnt += 1
            lf = self.leaves[cur]
            for k, v in zip(lf.keys, lf.vals):
                h = fnv1a_i64(h, k)
                h = fnv1a_i64(h, v)
                count += 1
            cur = lf.next
        return count, leaves_cnt, self.height, h

    def run_lookup_batch(self, keys: List[int]) -> Tuple[int, int]:
        n = len(keys)
        misses = 0
        h = FNV_OFFSET
        for i in range(n):
            v = self.lookup(keys[(i * 40503) % n])
            if v is None:
                misses += 1
            else:
                h = fnv1a_i64(h, v)
        return misses, h

    def run_scan_batch(self, keys: List[int]) -> Tuple[int, int]:
        n = len(keys)
        total = 0
        h = FNV_OFFSET
        for j in range(SCAN_QUERIES):
            cnt, h = self.scan_into(keys[(j * 40503 + 1) % n], SCAN_LIMIT, h)
            total += cnt
        return total, h
