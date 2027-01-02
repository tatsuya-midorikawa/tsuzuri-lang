// Deterministic 1 MiB / 64 KiB 64-ary B+ tree corpus, dual oracle (sorted array + 64-ary B+ tree),
// 3 canonical workloads (`bptree_update`, `bptree_lookup`, `bptree_scan`), and 26 boundary cases
// for `benchmarks/algorithm/bptree`.

export const DEFAULT_BPTREE_RECORDS = 65_536; // 1 MiB (65,536 * 16 B)
export const QUICK_BPTREE_RECORDS = 4_096;    // 64 KiB (4,096 * 16 B)
export const DEFAULT_BPTREE_CORPUS_BYTES = DEFAULT_BPTREE_RECORDS * 16;
export const QUICK_BPTREE_CORPUS_BYTES = QUICK_BPTREE_RECORDS * 16;

export const MAX_LEAF = 64;
export const MIN_LEAF = 32;
export const MAX_CHILDREN = 64;
export const MIN_CHILDREN = 32;
export const SCAN_QUERIES = 4_096;
export const SCAN_LIMIT = 100;

const FNV_OFFSET = 2166136261;
const FNV_PRIME = 16777619;

/** 32-bit unsigned FNV-1a step. */
export function fnv1aStep(h, valU32) {
  return Math.imul((h ^ (valU32 >>> 0)) >>> 0, FNV_PRIME) >>> 0;
}

export function fnv1aI64(h, v) {
  const u = BigInt.asUintN(64, BigInt(v));
  h = fnv1aStep(h, Number(u & 0xffffffffn) >>> 0);
  return fnv1aStep(h, Number((u >> 32n) & 0xffffffffn) >>> 0);
}

/**
 * Generates `recordCount` 16-byte little-endian `(i64 key, i64 value)` records.
 * Keys are successive outputs of SplitMix64 starting from initial state 0, cast to signed i64.
 * Values are `0 .. recordCount - 1`.
 */
export function generateBpTreeCorpus(byteSize = DEFAULT_BPTREE_CORPUS_BYTES) {
  const count = Math.max(16, Math.floor(byteSize / 16));
  const buf = Buffer.alloc(count * 16);
  let state = 0n;
  for (let i = 0; i < count; i++) {
    state = BigInt.asUintN(64, state + 0x9e3779b97f4a7c15n);
    let z = state;
    z = BigInt.asUintN(64, (z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n);
    z = BigInt.asUintN(64, (z ^ (z >> 27n)) * 0x94d049bb133111ebn);
    z = BigInt.asUintN(64, z ^ (z >> 31n));
    const key = BigInt.asIntN(64, z);
    buf.writeBigInt64LE(key, i * 16);
    buf.writeBigInt64LE(BigInt(i), i * 16 + 8);
  }
  return buf;
}

export function decodeBpTreeRecords(buf) {
  const count = Math.floor(buf.length / 16);
  const keys = new BigInt64Array(count);
  const vals = new BigInt64Array(count);
  for (let i = 0; i < count; i++) {
    keys[i] = buf.readBigInt64LE(i * 16);
    vals[i] = buf.readBigInt64LE(i * 16 + 8);
  }
  return { count, keys, vals };
}

// ---------------------------------------------------------------------------
// Oracle 1: Canonical 64-ary B+ tree (exact split / borrow / merge rules)
// ---------------------------------------------------------------------------

function lowerBoundBig(arr, key) {
  let lo = 0;
  let hi = arr.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (arr[mid] < key) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function upperBoundBig(arr, key) {
  let lo = 0;
  let hi = arr.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (arr[mid] <= key) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

export class OracleBpTree {
  constructor() {
    this.root = { leaf: true, keys: [], vals: [], next: null };
    this.height = 1;
    this.size = 0;
  }

  insert(key, val) {
    const split = this._insertNode(this.root, key, val);
    if (split !== null) {
      this.root = {
        leaf: false,
        keys: [split.sep],
        children: [this.root, split.right],
      };
      this.height++;
    }
  }

  _insertNode(node, key, val) {
    if (node.leaf) {
      const idx = lowerBoundBig(node.keys, key);
      if (idx < node.keys.length && node.keys[idx] === key) {
        node.vals[idx] = val;
        return null;
      }
      node.keys.splice(idx, 0, key);
      node.vals.splice(idx, 0, val);
      this.size++;
      if (node.keys.length <= MAX_LEAF) return null;
      const right = {
        leaf: true,
        keys: node.keys.splice(33),
        vals: node.vals.splice(33),
        next: node.next,
      };
      node.next = right;
      return { sep: right.keys[0], right };
    }

    const childIdx = upperBoundBig(node.keys, key);
    const split = this._insertNode(node.children[childIdx], key, val);
    if (split === null) return null;
    node.keys.splice(childIdx, 0, split.sep);
    node.children.splice(childIdx + 1, 0, split.right);
    if (node.children.length <= MAX_CHILDREN) return null;
    const sep = node.keys[32];
    const rightKeys = node.keys.splice(33);
    node.keys.pop(); // remove promoted sep at index 32
    const rightChildren = node.children.splice(33);
    return { sep, right: { leaf: false, keys: rightKeys, children: rightChildren } };
  }

  delete(key) {
    this._deleteNode(this.root, key);
    if (!this.root.leaf && this.root.children.length === 1) {
      this.root = this.root.children[0];
      this.height--;
    }
  }

  _deleteNode(node, key) {
    if (node.leaf) {
      const idx = lowerBoundBig(node.keys, key);
      if (idx >= node.keys.length || node.keys[idx] !== key) return false;
      node.keys.splice(idx, 1);
      node.vals.splice(idx, 1);
      this.size--;
      return true;
    }

    const childIdx = upperBoundBig(node.keys, key);
    const child = node.children[childIdx];
    const removed = this._deleteNode(child, key);
    if (!removed) return false;

    if (child.leaf) {
      if (child.keys.length >= MIN_LEAF) return true;
      if (childIdx > 0 && node.children[childIdx - 1].keys.length >= MIN_LEAF + 1) {
        const left = node.children[childIdx - 1];
        child.keys.unshift(left.keys.pop());
        child.vals.unshift(left.vals.pop());
        node.keys[childIdx - 1] = child.keys[0];
      } else if (childIdx + 1 < node.children.length && node.children[childIdx + 1].keys.length >= MIN_LEAF + 1) {
        const right = node.children[childIdx + 1];
        child.keys.push(right.keys.shift());
        child.vals.push(right.vals.shift());
        node.keys[childIdx] = right.keys[0];
      } else if (childIdx > 0) {
        const left = node.children[childIdx - 1];
        left.keys.push(...child.keys);
        left.vals.push(...child.vals);
        left.next = child.next;
        node.keys.splice(childIdx - 1, 1);
        node.children.splice(childIdx, 1);
      } else {
        const right = node.children[childIdx + 1];
        child.keys.push(...right.keys);
        child.vals.push(...right.vals);
        child.next = right.next;
        node.keys.splice(childIdx, 1);
        node.children.splice(childIdx + 1, 1);
      }
      return true;
    }

    if (child.children.length >= MIN_CHILDREN) return true;
    if (childIdx > 0 && node.children[childIdx - 1].children.length >= MIN_CHILDREN + 1) {
      const left = node.children[childIdx - 1];
      child.keys.unshift(node.keys[childIdx - 1]);
      child.children.unshift(left.children.pop());
      node.keys[childIdx - 1] = left.keys.pop();
    } else if (childIdx + 1 < node.children.length && node.children[childIdx + 1].children.length >= MIN_CHILDREN + 1) {
      const right = node.children[childIdx + 1];
      child.keys.push(node.keys[childIdx]);
      child.children.push(right.children.shift());
      node.keys[childIdx] = right.keys.shift();
    } else if (childIdx > 0) {
      const left = node.children[childIdx - 1];
      left.keys.push(node.keys[childIdx - 1], ...child.keys);
      left.children.push(...child.children);
      node.keys.splice(childIdx - 1, 1);
      node.children.splice(childIdx, 1);
    } else {
      const right = node.children[childIdx + 1];
      child.keys.push(node.keys[childIdx], ...right.keys);
      child.children.push(...right.children);
      node.keys.splice(childIdx, 1);
      node.children.splice(childIdx + 1, 1);
    }
    return true;
  }

  lookup(key) {
    let cur = this.root;
    while (!cur.leaf) {
      cur = cur.children[upperBoundBig(cur.keys, key)];
    }
    const idx = lowerBoundBig(cur.keys, key);
    if (idx < cur.keys.length && cur.keys[idx] === key) return cur.vals[idx];
    return null;
  }

  scan(startKey, limit) {
    let cur = this.root;
    while (!cur.leaf) {
      cur = cur.children[upperBoundBig(cur.keys, startKey)];
    }
    let idx = lowerBoundBig(cur.keys, startKey);
    let h = FNV_OFFSET;
    let count = 0;
    while (cur !== null && count < limit) {
      while (idx < cur.keys.length && count < limit) {
        h = fnv1aI64(h, cur.keys[idx]);
        h = fnv1aI64(h, cur.vals[idx]);
        idx++;
        count++;
      }
      cur = cur.next;
      idx = 0;
    }
    return { count, checksum: h >>> 0 };
  }

  scanInto(startKey, limit, state) {
    let cur = this.root;
    while (!cur.leaf) {
      cur = cur.children[upperBoundBig(cur.keys, startKey)];
    }
    let idx = lowerBoundBig(cur.keys, startKey);
    let taken = 0;
    while (cur !== null && taken < limit) {
      while (idx < cur.keys.length && taken < limit) {
        state.h = fnv1aI64(state.h, cur.keys[idx]);
        state.h = fnv1aI64(state.h, cur.vals[idx]);
        idx++;
        taken++;
      }
      cur = cur.next;
      idx = 0;
    }
    state.count += taken;
  }

  statsAndChecksum() {
    let cur = this.root;
    while (!cur.leaf) cur = cur.children[0];
    let leaves = 0;
    let entries = 0;
    let h = FNV_OFFSET;
    while (cur !== null) {
      leaves++;
      for (let i = 0; i < cur.keys.length; i++) {
        h = fnv1aI64(h, cur.keys[i]);
        h = fnv1aI64(h, cur.vals[i]);
        entries++;
      }
      cur = cur.next;
    }
    return { count: entries, leafCount: leaves, height: this.height, checksum: h >>> 0 };
  }

  validateInvariants() {
    const check = (node, isRoot, depth) => {
      if (node.leaf) {
        if (!isRoot && (node.keys.length < MIN_LEAF || node.keys.length > MAX_LEAF)) {
          throw new Error(`leaf invariant violated: len=${node.keys.length}`);
        }
        for (let i = 1; i < node.keys.length; i++) {
          if (node.keys[i - 1] >= node.keys[i]) throw new Error("leaf keys unsorted");
        }
        return depth;
      }
      if (!isRoot && (node.children.length < MIN_CHILDREN || node.children.length > MAX_CHILDREN)) {
        throw new Error(`internal invariant violated: children=${node.children.length}`);
      }
      if (node.keys.length + 1 !== node.children.length) throw new Error("keys/children mismatch");
      let d0 = -1;
      for (let i = 0; i < node.children.length; i++) {
        const d = check(node.children[i], false, depth + 1);
        if (d0 < 0) d0 = d;
        else if (d !== d0) throw new Error("unbalanced B+ tree");
      }
      return d0;
    };
    const h = check(this.root, true, 1);
    if (h !== this.height) throw new Error(`height mismatch: ${h} vs ${this.height}`);
  }
}

// ---------------------------------------------------------------------------
// Oracle 2: Independent sorted-array map (cross-checks all value checksums)
// ---------------------------------------------------------------------------

class SortedArrayOracle {
  constructor() {
    this.keys = [];
    this.vals = [];
  }
  insert(k, v) {
    const idx = lowerBoundBig(this.keys, k);
    if (idx < this.keys.length && this.keys[idx] === k) {
      this.vals[idx] = v;
    } else {
      this.keys.splice(idx, 0, k);
      this.vals.splice(idx, 0, v);
    }
  }
  delete(k) {
    const idx = lowerBoundBig(this.keys, k);
    if (idx < this.keys.length && this.keys[idx] === k) {
      this.keys.splice(idx, 1);
      this.vals.splice(idx, 1);
    }
  }
  lookup(k) {
    const idx = lowerBoundBig(this.keys, k);
    return idx < this.keys.length && this.keys[idx] === k ? this.vals[idx] : null;
  }
  checksum() {
    let h = FNV_OFFSET;
    for (let i = 0; i < this.keys.length; i++) {
      h = fnv1aI64(h, this.keys[i]);
      h = fnv1aI64(h, this.vals[i]);
    }
    return h >>> 0;
  }
  scan(startKey, limit) {
    let idx = lowerBoundBig(this.keys, startKey);
    let h = FNV_OFFSET;
    let count = 0;
    while (idx < this.keys.length && count < limit) {
      h = fnv1aI64(h, this.keys[idx]);
      h = fnv1aI64(h, this.vals[idx]);
      idx++;
      count++;
    }
    return { count, checksum: h >>> 0 };
  }
}

export function computeExpectedBpTreeMetrics(buf) {
  const { count, keys, vals } = decodeBpTreeRecords(buf);
  const tree = new OracleBpTree();
  for (let i = 0; i < count; i++) tree.insert(keys[i], vals[i]);
  tree.validateInvariants();
  const afterIns = tree.statsAndChecksum();

  for (let i = 0; i < count; i += 2) tree.delete(keys[i]);
  tree.validateInvariants();
  const afterDel = tree.statsAndChecksum();

  let lookupH = FNV_OFFSET;
  let lookupMisses = 0;
  for (let i = 0; i < count; i++) {
    const idx = (i * 40503) % count;
    const v = tree.lookup(keys[idx]);
    if (v === null) lookupMisses++;
    else lookupH = fnv1aI64(lookupH, v);
  }

  const scanState = { count: 0, h: FNV_OFFSET };
  for (let j = 0; j < SCAN_QUERIES; j++) {
    const idx = (j * 40503 + 1) % count;
    tree.scanInto(keys[idx], SCAN_LIMIT, scanState);
  }

  return {
    raw_bytes: buf.length,
    record_count: count,
    insert_count: afterIns.count,
    insert_leaves: afterIns.leafCount,
    insert_height: afterIns.height,
    insert_checksum: afterIns.checksum >>> 0,
    delete_count: afterDel.count,
    delete_leaves: afterDel.leafCount,
    delete_height: afterDel.height,
    delete_checksum: afterDel.checksum >>> 0,
    lookup_misses: lookupMisses,
    lookup_checksum: lookupH >>> 0,
    scan_count: scanState.count,
    scan_checksum: scanState.h >>> 0,
  };
}

// ---------------------------------------------------------------------------
// 26 boundary cases (cross-checked by both B+ tree and sorted-array oracles)
// Command syntax per case (space-separated tokens):
//   I <k> <v>        insert key k with value v
//   R <a:i64> <b:i64> <step:i64>  insert range: for k = a; (step>0 ? k<=b : k>=b); k+=step, val = k*3 + 7
//   D <k>            delete key k
//   DR <a> <b> <step> delete range
//   G <k>            lookup key k (mixes found? 1+val : 0 into opHash)
//   S <k> <lim>      scan from k up to lim (mixes count + scanHash into opHash)
// Output line: `<count> <leaves> <height> <treeHash> <opHash>`
// ---------------------------------------------------------------------------

function executeBoundaryScript(script) {
  const tree = new OracleBpTree();
  const arr = new SortedArrayOracle();
  let opH = FNV_OFFSET;

  const tokens = script.trim() ? script.trim().split(/\s+/) : [];
  let i = 0;
  while (i < tokens.length) {
    const op = tokens[i++];
    if (op === "I") {
      const k = BigInt(tokens[i++]);
      const v = BigInt(tokens[i++]);
      tree.insert(k, v);
      arr.insert(k, v);
    } else if (op === "R") {
      const a = BigInt(tokens[i++]);
      const b = BigInt(tokens[i++]);
      const step = BigInt(tokens[i++]);
      if (step > 0n) {
        for (let k = a; k <= b; k += step) {
          const v = k * 3n + 7n;
          tree.insert(k, v);
          arr.insert(k, v);
        }
      } else {
        for (let k = a; k >= b; k += step) {
          const v = k * 3n + 7n;
          tree.insert(k, v);
          arr.insert(k, v);
        }
      }
    } else if (op === "D") {
      const k = BigInt(tokens[i++]);
      tree.delete(k);
      arr.delete(k);
    } else if (op === "DR") {
      const a = BigInt(tokens[i++]);
      const b = BigInt(tokens[i++]);
      const step = BigInt(tokens[i++]);
      if (step > 0n) {
        for (let k = a; k <= b; k += step) {
          tree.delete(k);
          arr.delete(k);
        }
      } else {
        for (let k = a; k >= b; k += step) {
          tree.delete(k);
          arr.delete(k);
        }
      }
    } else if (op === "G") {
      const k = BigInt(tokens[i++]);
      const vt = tree.lookup(k);
      const va = arr.lookup(k);
      if (vt !== va) throw new Error(`oracle lookup mismatch for key ${k}: ${vt} vs ${va}`);
      if (vt === null) {
        opH = fnv1aStep(opH, 0);
      } else {
        opH = fnv1aStep(opH, 1);
        opH = fnv1aI64(opH, vt);
      }
    } else if (op === "S") {
      const k = BigInt(tokens[i++]);
      const lim = Number(tokens[i++]);
      const st = tree.scan(k, lim);
      const sa = arr.scan(k, lim);
      if (st.count !== sa.count || st.checksum !== sa.checksum) {
        throw new Error(`oracle scan mismatch for key ${k}: ${JSON.stringify(st)} vs ${JSON.stringify(sa)}`);
      }
      opH = fnv1aStep(opH, st.count >>> 0);
      opH = fnv1aStep(opH, st.checksum >>> 0);
    } else {
      throw new Error(`unknown boundary op: ${op}`);
    }
  }

  tree.validateInvariants();
  const stats = tree.statsAndChecksum();
  const arrHash = arr.checksum();
  if (stats.count !== arr.keys.length || stats.checksum !== arrHash) {
    throw new Error(`oracle checksum mismatch: tree=${stats.checksum} arr=${arrHash}`);
  }
  return `${stats.count} ${stats.leafCount} ${stats.height} ${stats.checksum} ${opH >>> 0}`;
}

export function bpTreeBoundaryCases() {
  const rawCases = [
    ["empty_tree_lookup_scan", "G 0 S 0 10 D 42"],
    ["single_entry_insert_lookup", "I 10 99 G 10 G 11 S 0 5 S 10 5 S 11 5"],
    ["single_entry_overwrite_delete", "I 10 99 I 10 123 G 10 D 10 G 10 S 0 5"],
    ["exact_64_no_split", "R 1 64 1 G 1 G 64 S 1 100"],
    ["65th_leaf_split_33_32", "R 1 65 1 G 33 G 34 S 30 10"],
    ["descending_65_split", "R 65 1 -1 G 1 G 33 G 65 S 1 100"],
    ["alternating_insert_128", "R 0 126 2 R 1 127 2 G 64 G 65 S 50 30"],
    ["overwrite_across_leaves", "R 1 130 1 I 1 777 I 34 888 I 130 999 G 1 G 34 G 130"],
    ["delete_missing_keys", "R 1 80 1 D 0 D 81 D -5 G 1 G 80"],
    ["leaf_borrow_from_left", "R 1 65 1 I 2 1000 I 3 2000 I 100 5000 I 101 6000 D 34 D 35 S 1 80"],
    ["leaf_borrow_from_right", "R 1 65 1 I 70 1 I 71 2 D 1 D 2 S 1 80"],
    ["leaf_merge_into_left_shrink_root", "R 1 65 1 D 34 D 35 G 33 G 36 S 1 80"],
    ["leaf_merge_with_right_shrink_root", "R 1 65 1 D 1 D 2 G 3 G 65 S 1 80"],
    ["three_leaves_middle_borrow_left", "R 1 100 1 D 65 D 66 D 67 S 30 50"],
    ["three_leaves_middle_merge", "R 1 100 1 DR 34 65 1 S 1 100"],
    ["internal_node_split_height_3", "R 1 2200 1 G 1 G 1100 G 2200 S 1050 100"],
    ["internal_node_descending_height_3", "R 2200 1 -1 G 1 G 1100 G 2200 S 1050 100"],
    ["internal_borrow_and_merge_height_shrink", "R 1 2200 1 DR 1 1200 1 G 1200 G 1201 S 1190 50"],
    ["internal_delete_from_right_height_shrink", "R 1 2200 1 DR 2200 1000 -1 G 999 G 1000 S 950 100"],
    ["delete_even_from_2500", "R 0 2499 1 DR 0 2498 2 G 0 G 1 G 2499 S 1200 100"],
    ["delete_all_to_empty", "R 1 300 1 DR 1 300 1 G 1 G 150 S -10 10"],
    ["delete_all_reverse_to_empty", "R 1 300 1 DR 300 1 -1 G 1 G 300 S 0 10"],
    ["reinsert_after_delete", "R 1 200 1 DR 1 180 1 R 1 180 1 G 1 G 100 G 200 S 1 50"],
    ["i64_min_max_extremes", "I -9223372036854775808 1 I 9223372036854775807 2 I 0 3 I -1 4 G -9223372036854775808 G 9223372036854775807 S -9223372036854775808 10"],
    ["scan_past_end_and_zero_limit", "R 10 80 1 S 75 100 S 81 10 S 10 0 S -100 5"],
    ["height_3_interleaved_churn", "R 0 4998 2 R 1 4999 2 DR 0 4996 4 DR 3 4999 4 S 2000 100 G 2000 G 2001 G 2002"],
  ];

  return rawCases.map(([name, script]) => ({
    name,
    script,
    expectedLine: executeBoundaryScript(script),
  }));
}

export function serializeBpTreeBundle(cases) {
  const lines = [String(cases.length)];
  for (const c of cases) lines.push(c.script);
  return Buffer.from(`${lines.join("\n")}\n`, "ascii");
}
