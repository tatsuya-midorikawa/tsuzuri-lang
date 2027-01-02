// 64-ary B+ tree engine for JavaScript (BigInt keys/values for exact 64-bit signed semantics).

export const MAX_LEAF = 64;
export const MIN_LEAF = 32;
export const MAX_CHILDREN = 64;
export const MIN_CHILDREN = 32;
export const SCAN_QUERIES = 4096;
export const SCAN_LIMIT = 100;
export const FNV_OFFSET = 2166136261;
const FNV_PRIME = 16777619;

export function fnv1aStep(h, v) {
  return Math.imul((h ^ (v >>> 0)) >>> 0, FNV_PRIME) >>> 0;
}

export function fnv1aI64(h, v) {
  const u = BigInt.asUintN(64, v);
  h = fnv1aStep(h, Number(u & 0xffffffffn) >>> 0);
  return fnv1aStep(h, Number((u >> 32n) & 0xffffffffn) >>> 0);
}

function lowerBound(arr, len, key) {
  let lo = 0;
  let hi = len;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (arr[mid] < key) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function upperBound(arr, len, key) {
  let lo = 0;
  let hi = len;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (arr[mid] <= key) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function makeLeaf() {
  return {
    keys: new BigInt64Array(65),
    vals: new BigInt64Array(65),
    len: 0,
    next: -1,
  };
}

function makeInternal() {
  return {
    keys: new BigInt64Array(64),
    children: new Int32Array(65),
    nch: 0,
  };
}

export class BpTree {
  constructor() {
    this.leaves = [];
    this.freeLeaves = [];
    this.ints = [];
    this.freeInts = [];
    this.root = this._allocLeaf();
    this.rootIsLeaf = true;
    this.height = 1;
    this.size = 0;
  }

  _allocLeaf() {
    if (this.freeLeaves.length > 0) {
      const id = this.freeLeaves.pop();
      const lf = this.leaves[id];
      lf.len = 0;
      lf.next = -1;
      return id;
    }
    const id = this.leaves.length;
    this.leaves.push(makeLeaf());
    return id;
  }

  _freeLeaf(id) {
    const lf = this.leaves[id];
    lf.len = 0;
    lf.next = -1;
    this.freeLeaves.push(id);
  }

  _allocInt() {
    if (this.freeInts.length > 0) {
      const id = this.freeInts.pop();
      this.ints[id].nch = 0;
      return id;
    }
    const id = this.ints.length;
    this.ints.push(makeInternal());
    return id;
  }

  _freeInt(id) {
    this.ints[id].nch = 0;
    this.freeInts.push(id);
  }

  _insertAt(node, depth, key, val) {
    if (depth === 1) {
      const lf = this.leaves[node];
      const idx = lowerBound(lf.keys, lf.len, key);
      if (idx < lf.len && lf.keys[idx] === key) {
        lf.vals[idx] = val;
        return null;
      }
      for (let i = lf.len; i > idx; i--) {
        lf.keys[i] = lf.keys[i - 1];
        lf.vals[i] = lf.vals[i - 1];
      }
      lf.keys[idx] = key;
      lf.vals[idx] = val;
      lf.len++;
      this.size++;
      if (lf.len <= MAX_LEAF) return null;

      const r = this._allocLeaf();
      const rf = this.leaves[r];
      for (let i = 0; i < 32; i++) {
        rf.keys[i] = lf.keys[33 + i];
        rf.vals[i] = lf.vals[33 + i];
      }
      lf.len = 33;
      rf.len = 32;
      rf.next = lf.next;
      lf.next = r;
      return { sep: rf.keys[0], right: r };
    }

    const inn = this.ints[node];
    const cidx = upperBound(inn.keys, inn.nch - 1, key);
    const child = inn.children[cidx];
    const sr = this._insertAt(child, depth - 1, key, val);
    if (sr === null) return null;

    const nch = inn.nch;
    const nkeys = nch - 1;
    for (let i = nkeys; i > cidx; i--) inn.keys[i] = inn.keys[i - 1];
    inn.keys[cidx] = sr.sep;
    for (let i = nch; i > cidx + 1; i--) inn.children[i] = inn.children[i - 1];
    inn.children[cidx + 1] = sr.right;
    inn.nch = nch + 1;
    if (inn.nch <= MAX_CHILDREN) return null;

    const promoted = inn.keys[32];
    const r = this._allocInt();
    const rn = this.ints[r];
    for (let i = 0; i < 31; i++) rn.keys[i] = inn.keys[33 + i];
    for (let i = 0; i < 32; i++) rn.children[i] = inn.children[33 + i];
    inn.nch = 33;
    rn.nch = 32;
    return { sep: promoted, right: r };
  }

  insert(key, val) {
    const sr = this._insertAt(this.root, this.height, key, val);
    if (sr !== null) {
      const nr = this._allocInt();
      const rn = this.ints[nr];
      rn.keys[0] = sr.sep;
      rn.children[0] = this.root;
      rn.children[1] = sr.right;
      rn.nch = 2;
      this.root = nr;
      this.rootIsLeaf = false;
      this.height++;
    }
  }

  _removeIntEntry(pn, kidx, cidx) {
    const nch = pn.nch;
    const nkeys = nch - 1;
    for (let i = kidx; i < nkeys - 1; i++) pn.keys[i] = pn.keys[i + 1];
    for (let i = cidx; i < nch - 1; i++) pn.children[i] = pn.children[i + 1];
    pn.nch = nch - 1;
  }

  _rebalanceLeaf(parent, cidx) {
    const pn = this.ints[parent];
    const childId = pn.children[cidx];
    const ch = this.leaves[childId];
    if (ch.len >= MIN_LEAF) return;

    if (cidx > 0 && this.leaves[pn.children[cidx - 1]].len >= MIN_LEAF + 1) {
      const lf = this.leaves[pn.children[cidx - 1]];
      for (let i = ch.len; i > 0; i--) {
        ch.keys[i] = ch.keys[i - 1];
        ch.vals[i] = ch.vals[i - 1];
      }
      lf.len--;
      ch.keys[0] = lf.keys[lf.len];
      ch.vals[0] = lf.vals[lf.len];
      ch.len++;
      pn.keys[cidx - 1] = ch.keys[0];
      return;
    }
    if (cidx + 1 < pn.nch && this.leaves[pn.children[cidx + 1]].len >= MIN_LEAF + 1) {
      const rf = this.leaves[pn.children[cidx + 1]];
      ch.keys[ch.len] = rf.keys[0];
      ch.vals[ch.len] = rf.vals[0];
      ch.len++;
      rf.len--;
      for (let i = 0; i < rf.len; i++) {
        rf.keys[i] = rf.keys[i + 1];
        rf.vals[i] = rf.vals[i + 1];
      }
      pn.keys[cidx] = rf.keys[0];
      return;
    }
    if (cidx > 0) {
      const lf = this.leaves[pn.children[cidx - 1]];
      for (let i = 0; i < ch.len; i++) {
        lf.keys[lf.len + i] = ch.keys[i];
        lf.vals[lf.len + i] = ch.vals[i];
      }
      lf.len += ch.len;
      lf.next = ch.next;
      this._freeLeaf(childId);
      this._removeIntEntry(pn, cidx - 1, cidx);
    } else {
      const rightId = pn.children[cidx + 1];
      const rf = this.leaves[rightId];
      for (let i = 0; i < rf.len; i++) {
        ch.keys[ch.len + i] = rf.keys[i];
        ch.vals[ch.len + i] = rf.vals[i];
      }
      ch.len += rf.len;
      ch.next = rf.next;
      this._freeLeaf(rightId);
      this._removeIntEntry(pn, cidx, cidx + 1);
    }
  }

  _rebalanceInt(parent, cidx) {
    const pn = this.ints[parent];
    const childId = pn.children[cidx];
    const ch = this.ints[childId];
    if (ch.nch >= MIN_CHILDREN) return;

    if (cidx > 0 && this.ints[pn.children[cidx - 1]].nch >= MIN_CHILDREN + 1) {
      const ln = this.ints[pn.children[cidx - 1]];
      for (let i = ch.nch - 1; i > 0; i--) ch.keys[i] = ch.keys[i - 1];
      for (let i = ch.nch; i > 0; i--) ch.children[i] = ch.children[i - 1];
      ch.keys[0] = pn.keys[cidx - 1];
      ch.children[0] = ln.children[ln.nch - 1];
      pn.keys[cidx - 1] = ln.keys[ln.nch - 2];
      ln.nch--;
      ch.nch++;
      return;
    }
    if (cidx + 1 < pn.nch && this.ints[pn.children[cidx + 1]].nch >= MIN_CHILDREN + 1) {
      const rn = this.ints[pn.children[cidx + 1]];
      ch.keys[ch.nch - 1] = pn.keys[cidx];
      ch.children[ch.nch] = rn.children[0];
      ch.nch++;
      pn.keys[cidx] = rn.keys[0];
      rn.nch--;
      for (let i = 0; i < rn.nch - 1; i++) rn.keys[i] = rn.keys[i + 1];
      for (let i = 0; i < rn.nch; i++) rn.children[i] = rn.children[i + 1];
      return;
    }
    if (cidx > 0) {
      const ln = this.ints[pn.children[cidx - 1]];
      ln.keys[ln.nch - 1] = pn.keys[cidx - 1];
      for (let i = 0; i < ch.nch - 1; i++) ln.keys[ln.nch + i] = ch.keys[i];
      for (let i = 0; i < ch.nch; i++) ln.children[ln.nch + i] = ch.children[i];
      ln.nch += ch.nch;
      this._freeInt(childId);
      this._removeIntEntry(pn, cidx - 1, cidx);
    } else {
      const rightId = pn.children[cidx + 1];
      const rn = this.ints[rightId];
      ch.keys[ch.nch - 1] = pn.keys[cidx];
      for (let i = 0; i < rn.nch - 1; i++) ch.keys[ch.nch + i] = rn.keys[i];
      for (let i = 0; i < rn.nch; i++) ch.children[ch.nch + i] = rn.children[i];
      ch.nch += rn.nch;
      this._freeInt(rightId);
      this._removeIntEntry(pn, cidx, cidx + 1);
    }
  }

  _deleteAt(node, depth, key) {
    if (depth === 1) {
      const lf = this.leaves[node];
      const idx = lowerBound(lf.keys, lf.len, key);
      if (idx >= lf.len || lf.keys[idx] !== key) return false;
      for (let i = idx; i < lf.len - 1; i++) {
        lf.keys[i] = lf.keys[i + 1];
        lf.vals[i] = lf.vals[i + 1];
      }
      lf.len--;
      this.size--;
      return true;
    }
    const inn = this.ints[node];
    const cidx = upperBound(inn.keys, inn.nch - 1, key);
    const child = inn.children[cidx];
    if (!this._deleteAt(child, depth - 1, key)) return false;
    if (depth === 2) this._rebalanceLeaf(node, cidx);
    else this._rebalanceInt(node, cidx);
    return true;
  }

  remove(key) {
    this._deleteAt(this.root, this.height, key);
    if (!this.rootIsLeaf && this.ints[this.root].nch === 1) {
      const old = this.root;
      const only = this.ints[old].children[0];
      this._freeInt(old);
      this.root = only;
      this.height--;
      if (this.height === 1) this.rootIsLeaf = true;
    }
  }

  lookup(key) {
    let cur = this.root;
    for (let d = this.height; d > 1; d--) {
      const inn = this.ints[cur];
      cur = inn.children[upperBound(inn.keys, inn.nch - 1, key)];
    }
    const lf = this.leaves[cur];
    const idx = lowerBound(lf.keys, lf.len, key);
    if (idx < lf.len && lf.keys[idx] === key) return lf.vals[idx];
    return null;
  }

  scanInto(startKey, limit, state) {
    if (limit <= 0) return 0;
    let cur = this.root;
    for (let d = this.height; d > 1; d--) {
      const inn = this.ints[cur];
      cur = inn.children[upperBound(inn.keys, inn.nch - 1, startKey)];
    }
    let idx = lowerBound(this.leaves[cur].keys, this.leaves[cur].len, startKey);
    let h = state.h;
    let taken = 0;
    while (cur >= 0 && taken < limit) {
      const lf = this.leaves[cur];
      while (idx < lf.len && taken < limit) {
        h = fnv1aI64(h, lf.keys[idx]);
        h = fnv1aI64(h, lf.vals[idx]);
        idx++;
        taken++;
      }
      cur = lf.next;
      idx = 0;
    }
    state.h = h >>> 0;
    return taken;
  }

  stats() {
    let cur = this.root;
    for (let d = this.height; d > 1; d--) cur = this.ints[cur].children[0];
    let leaves = 0;
    let count = 0;
    let h = FNV_OFFSET;
    while (cur >= 0) {
      leaves++;
      const lf = this.leaves[cur];
      for (let i = 0; i < lf.len; i++) {
        h = fnv1aI64(h, lf.keys[i]);
        h = fnv1aI64(h, lf.vals[i]);
        count++;
      }
      cur = lf.next;
    }
    return { count, leaves, height: this.height, checksum: h >>> 0 };
  }

  runLookupBatch(keys) {
    const n = keys.length;
    let misses = 0;
    let h = FNV_OFFSET;
    for (let i = 0; i < n; i++) {
      const idx = (i * 40503) % n;
      const v = this.lookup(keys[idx]);
      if (v === null) misses++;
      else h = fnv1aI64(h, v);
    }
    return { misses, checksum: h >>> 0 };
  }

  runScanBatch(keys) {
    const n = keys.length;
    let count = 0;
    const state = { h: FNV_OFFSET };
    for (let j = 0; j < SCAN_QUERIES; j++) {
      const idx = (j * 40503 + 1) % n;
      count += this.scanInto(keys[idx], SCAN_LIMIT, state);
    }
    return { count, checksum: state.h >>> 0 };
  }
}
