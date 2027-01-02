pub const MAX_LEAF: usize = 64;
pub const MIN_LEAF: usize = 32;
pub const MAX_CHILDREN: usize = 64;
pub const MIN_CHILDREN: usize = 32;
pub const SCAN_QUERIES: usize = 4096;
pub const SCAN_LIMIT: usize = 100;
pub const FNV_OFFSET: u32 = 2166136261;
const FNV_PRIME: u32 = 16777619;

#[inline]
pub fn fnv1a_step(h: u32, v: u32) -> u32 {
    (h ^ v).wrapping_mul(FNV_PRIME)
}

#[inline]
pub fn fnv1a_i64(h: u32, v: i64) -> u32 {
    let u = v as u64;
    let h1 = fnv1a_step(h, (u & 0xffffffff) as u32);
    fnv1a_step(h1, ((u >> 32) & 0xffffffff) as u32)
}

#[inline]
fn lower_bound(arr: &[i64], key: i64) -> usize {
    let mut lo = 0usize;
    let mut hi = arr.len();
    while lo < hi {
        let mid = (lo + hi) >> 1;
        if arr[mid] < key {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

#[inline]
fn upper_bound(arr: &[i64], key: i64) -> usize {
    let mut lo = 0usize;
    let mut hi = arr.len();
    while lo < hi {
        let mid = (lo + hi) >> 1;
        if arr[mid] <= key {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

struct Leaf {
    keys: [i64; 65],
    vals: [i64; 65],
    len: usize,
    next: i32,
}

impl Leaf {
    fn new() -> Self {
        Self { keys: [0; 65], vals: [0; 65], len: 0, next: -1 }
    }
}

struct Internal {
    keys: [i64; 64],
    children: [i32; 65],
    nch: usize,
}

impl Internal {
    fn new() -> Self {
        Self { keys: [0; 64], children: [0; 65], nch: 0 }
    }
}

pub struct TreeStats {
    pub count: usize,
    pub leaves: usize,
    pub height: usize,
    pub checksum: u32,
}

pub struct BpTree {
    leaves: Vec<Leaf>,
    free_leaves: Vec<i32>,
    ints: Vec<Internal>,
    free_ints: Vec<i32>,
    root: i32,
    root_is_leaf: bool,
    height: usize,
    size: usize,
}

impl BpTree {
    pub fn with_capacity(cap_hint: usize) -> Self {
        let est_l = if cap_hint > 64 { cap_hint / 40 + 16 } else { 8 };
        let est_i = est_l / 32 + 8;
        let mut t = Self {
            leaves: Vec::with_capacity(est_l),
            free_leaves: Vec::with_capacity(64),
            ints: Vec::with_capacity(est_i),
            free_ints: Vec::with_capacity(16),
            root: 0,
            root_is_leaf: true,
            height: 1,
            size: 0,
        };
        t.root = t.alloc_leaf();
        t
    }

    pub fn len(&self) -> usize {
        self.size
    }

    fn alloc_leaf(&mut self) -> i32 {
        if let Some(id) = self.free_leaves.pop() {
            let lf = &mut self.leaves[id as usize];
            lf.len = 0;
            lf.next = -1;
            return id;
        }
        let id = self.leaves.len() as i32;
        self.leaves.push(Leaf::new());
        id
    }

    fn free_leaf(&mut self, id: i32) {
        let lf = &mut self.leaves[id as usize];
        lf.len = 0;
        lf.next = -1;
        self.free_leaves.push(id);
    }

    fn alloc_int(&mut self) -> i32 {
        if let Some(id) = self.free_ints.pop() {
            self.ints[id as usize].nch = 0;
            return id;
        }
        let id = self.ints.len() as i32;
        self.ints.push(Internal::new());
        id
    }

    fn free_int(&mut self, id: i32) {
        self.ints[id as usize].nch = 0;
        self.free_ints.push(id);
    }

    fn insert_at(&mut self, node: i32, depth: usize, key: i64, val: i64) -> Option<(i64, i32)> {
        if depth == 1 {
            let lf = &mut self.leaves[node as usize];
            let len = lf.len;
            let idx = lower_bound(&lf.keys[..len], key);
            if idx < len && lf.keys[idx] == key {
                lf.vals[idx] = val;
                return None;
            }
            lf.keys.copy_within(idx..len, idx + 1);
            lf.vals.copy_within(idx..len, idx + 1);
            lf.keys[idx] = key;
            lf.vals[idx] = val;
            lf.len = len + 1;
            self.size += 1;
            if lf.len <= MAX_LEAF {
                return None;
            }
            let r = self.alloc_leaf();
            let mut rkeys = [0i64; 32];
            let mut rvals = [0i64; 32];
            let old_next;
            {
                let lf = &mut self.leaves[node as usize];
                rkeys.copy_from_slice(&lf.keys[33..65]);
                rvals.copy_from_slice(&lf.vals[33..65]);
                lf.len = 33;
                old_next = lf.next;
                lf.next = r;
            }
            let rf = &mut self.leaves[r as usize];
            rf.keys[..32].copy_from_slice(&rkeys);
            rf.vals[..32].copy_from_slice(&rvals);
            rf.len = 32;
            rf.next = old_next;
            return Some((rkeys[0], r));
        }

        let (cidx, child) = {
            let inn = &self.ints[node as usize];
            let ci = upper_bound(&inn.keys[..inn.nch - 1], key);
            (ci, inn.children[ci])
        };
        let (sep, rchild) = self.insert_at(child, depth - 1, key, val)?;
        let inn = &mut self.ints[node as usize];
        let nch = inn.nch;
        let nkeys = nch - 1;
        inn.keys.copy_within(cidx..nkeys, cidx + 1);
        inn.keys[cidx] = sep;
        inn.children.copy_within(cidx + 1..nch, cidx + 2);
        inn.children[cidx + 1] = rchild;
        inn.nch = nch + 1;
        if inn.nch <= MAX_CHILDREN {
            return None;
        }
        let promoted = inn.keys[32];
        let mut rkeys = [0i64; 31];
        let mut rchs = [0i32; 32];
        rkeys.copy_from_slice(&inn.keys[33..64]);
        rchs.copy_from_slice(&inn.children[33..65]);
        inn.nch = 33;
        let r = self.alloc_int();
        let rn = &mut self.ints[r as usize];
        rn.keys[..31].copy_from_slice(&rkeys);
        rn.children[..32].copy_from_slice(&rchs);
        rn.nch = 32;
        Some((promoted, r))
    }

    pub fn insert(&mut self, key: i64, val: i64) {
        if let Some((sep, right)) = self.insert_at(self.root, self.height, key, val) {
            let nr = self.alloc_int();
            let rn = &mut self.ints[nr as usize];
            rn.keys[0] = sep;
            rn.children[0] = self.root;
            rn.children[1] = right;
            rn.nch = 2;
            self.root = nr;
            self.root_is_leaf = false;
            self.height += 1;
        }
    }

    fn remove_int_entry(&mut self, parent: i32, kidx: usize, cidx: usize) {
        let pn = &mut self.ints[parent as usize];
        let nch = pn.nch;
        let nkeys = nch - 1;
        pn.keys.copy_within(kidx + 1..nkeys, kidx);
        pn.children.copy_within(cidx + 1..nch, cidx);
        pn.nch = nch - 1;
    }

    fn rebalance_leaf(&mut self, parent: i32, cidx: usize) {
        let (pnch, child_id, left_id, right_id) = {
            let pn = &self.ints[parent as usize];
            let left = if cidx > 0 { pn.children[cidx - 1] } else { -1 };
            let right = if cidx + 1 < pn.nch { pn.children[cidx + 1] } else { -1 };
            (pn.nch, pn.children[cidx], left, right)
        };
        if self.leaves[child_id as usize].len >= MIN_LEAF {
            return;
        }
        if cidx > 0 && self.leaves[left_id as usize].len >= MIN_LEAF + 1 {
            let (mk, mv) = {
                let lf = &mut self.leaves[left_id as usize];
                lf.len -= 1;
                (lf.keys[lf.len], lf.vals[lf.len])
            };
            let ch = &mut self.leaves[child_id as usize];
            ch.keys.copy_within(0..ch.len, 1);
            ch.vals.copy_within(0..ch.len, 1);
            ch.keys[0] = mk;
            ch.vals[0] = mv;
            ch.len += 1;
            self.ints[parent as usize].keys[cidx - 1] = mk;
            return;
        }
        if cidx + 1 < pnch && self.leaves[right_id as usize].len >= MIN_LEAF + 1 {
            let (mk, mv, new_sep) = {
                let rf = &mut self.leaves[right_id as usize];
                let k0 = rf.keys[0];
                let v0 = rf.vals[0];
                rf.len -= 1;
                rf.keys.copy_within(1..rf.len + 1, 0);
                rf.vals.copy_within(1..rf.len + 1, 0);
                (k0, v0, rf.keys[0])
            };
            let ch = &mut self.leaves[child_id as usize];
            ch.keys[ch.len] = mk;
            ch.vals[ch.len] = mv;
            ch.len += 1;
            self.ints[parent as usize].keys[cidx] = new_sep;
            return;
        }
        if cidx > 0 {
            let mut ck = [0i64; 65];
            let mut cv = [0i64; 65];
            let (clen, cnext) = {
                let ch = &self.leaves[child_id as usize];
                ck[..ch.len].copy_from_slice(&ch.keys[..ch.len]);
                cv[..ch.len].copy_from_slice(&ch.vals[..ch.len]);
                (ch.len, ch.next)
            };
            let lf = &mut self.leaves[left_id as usize];
            lf.keys[lf.len..lf.len + clen].copy_from_slice(&ck[..clen]);
            lf.vals[lf.len..lf.len + clen].copy_from_slice(&cv[..clen]);
            lf.len += clen;
            lf.next = cnext;
            self.free_leaf(child_id);
            self.remove_int_entry(parent, cidx - 1, cidx);
        } else {
            let mut rk = [0i64; 65];
            let mut rv = [0i64; 65];
            let (rlen, rnext) = {
                let rf = &self.leaves[right_id as usize];
                rk[..rf.len].copy_from_slice(&rf.keys[..rf.len]);
                rv[..rf.len].copy_from_slice(&rf.vals[..rf.len]);
                (rf.len, rf.next)
            };
            let ch = &mut self.leaves[child_id as usize];
            ch.keys[ch.len..ch.len + rlen].copy_from_slice(&rk[..rlen]);
            ch.vals[ch.len..ch.len + rlen].copy_from_slice(&rv[..rlen]);
            ch.len += rlen;
            ch.next = rnext;
            self.free_leaf(right_id);
            self.remove_int_entry(parent, cidx, cidx + 1);
        }
    }

    fn rebalance_int(&mut self, parent: i32, cidx: usize) {
        let (pnch, child_id, left_id, right_id) = {
            let pn = &self.ints[parent as usize];
            let left = if cidx > 0 { pn.children[cidx - 1] } else { -1 };
            let right = if cidx + 1 < pn.nch { pn.children[cidx + 1] } else { -1 };
            (pn.nch, pn.children[cidx], left, right)
        };
        if self.ints[child_id as usize].nch >= MIN_CHILDREN {
            return;
        }
        if cidx > 0 && self.ints[left_id as usize].nch >= MIN_CHILDREN + 1 {
            let psep = self.ints[parent as usize].keys[cidx - 1];
            let (new_sep, moved_ch) = {
                let ln = &mut self.ints[left_id as usize];
                let ns = ln.keys[ln.nch - 2];
                let mc = ln.children[ln.nch - 1];
                ln.nch -= 1;
                (ns, mc)
            };
            let ch = &mut self.ints[child_id as usize];
            ch.keys.copy_within(0..ch.nch - 1, 1);
            ch.children.copy_within(0..ch.nch, 1);
            ch.keys[0] = psep;
            ch.children[0] = moved_ch;
            ch.nch += 1;
            self.ints[parent as usize].keys[cidx - 1] = new_sep;
            return;
        }
        if cidx + 1 < pnch && self.ints[right_id as usize].nch >= MIN_CHILDREN + 1 {
            let psep = self.ints[parent as usize].keys[cidx];
            let (new_sep, moved_ch) = {
                let rn = &mut self.ints[right_id as usize];
                let ns = rn.keys[0];
                let mc = rn.children[0];
                rn.nch -= 1;
                rn.keys.copy_within(1..rn.nch, 0);
                rn.children.copy_within(1..rn.nch + 1, 0);
                (ns, mc)
            };
            let ch = &mut self.ints[child_id as usize];
            ch.keys[ch.nch - 1] = psep;
            ch.children[ch.nch] = moved_ch;
            ch.nch += 1;
            self.ints[parent as usize].keys[cidx] = new_sep;
            return;
        }
        if cidx > 0 {
            let psep = self.ints[parent as usize].keys[cidx - 1];
            let mut ck = [0i64; 64];
            let mut cc = [0i32; 65];
            let cnch = {
                let ch = &self.ints[child_id as usize];
                ck[..ch.nch - 1].copy_from_slice(&ch.keys[..ch.nch - 1]);
                cc[..ch.nch].copy_from_slice(&ch.children[..ch.nch]);
                ch.nch
            };
            let ln = &mut self.ints[left_id as usize];
            ln.keys[ln.nch - 1] = psep;
            ln.keys[ln.nch..ln.nch + cnch - 1].copy_from_slice(&ck[..cnch - 1]);
            ln.children[ln.nch..ln.nch + cnch].copy_from_slice(&cc[..cnch]);
            ln.nch += cnch;
            self.free_int(child_id);
            self.remove_int_entry(parent, cidx - 1, cidx);
        } else {
            let psep = self.ints[parent as usize].keys[cidx];
            let mut rk = [0i64; 64];
            let mut rc = [0i32; 65];
            let rnch = {
                let rn = &self.ints[right_id as usize];
                rk[..rn.nch - 1].copy_from_slice(&rn.keys[..rn.nch - 1]);
                rc[..rn.nch].copy_from_slice(&rn.children[..rn.nch]);
                rn.nch
            };
            let ch = &mut self.ints[child_id as usize];
            ch.keys[ch.nch - 1] = psep;
            ch.keys[ch.nch..ch.nch + rnch - 1].copy_from_slice(&rk[..rnch - 1]);
            ch.children[ch.nch..ch.nch + rnch].copy_from_slice(&rc[..rnch]);
            ch.nch += rnch;
            self.free_int(right_id);
            self.remove_int_entry(parent, cidx, cidx + 1);
        }
    }

    fn delete_at(&mut self, node: i32, depth: usize, key: i64) -> bool {
        if depth == 1 {
            let lf = &mut self.leaves[node as usize];
            let idx = lower_bound(&lf.keys[..lf.len], key);
            if idx >= lf.len || lf.keys[idx] != key {
                return false;
            }
            lf.keys.copy_within(idx + 1..lf.len, idx);
            lf.vals.copy_within(idx + 1..lf.len, idx);
            lf.len -= 1;
            self.size -= 1;
            return true;
        }
        let (cidx, child) = {
            let inn = &self.ints[node as usize];
            let ci = upper_bound(&inn.keys[..inn.nch - 1], key);
            (ci, inn.children[ci])
        };
        if !self.delete_at(child, depth - 1, key) {
            return false;
        }
        if depth == 2 {
            self.rebalance_leaf(node, cidx);
        } else {
            self.rebalance_int(node, cidx);
        }
        true
    }

    pub fn remove(&mut self, key: i64) {
        self.delete_at(self.root, self.height, key);
        if !self.root_is_leaf && self.ints[self.root as usize].nch == 1 {
            let old = self.root;
            let only = self.ints[old as usize].children[0];
            self.free_int(old);
            self.root = only;
            self.height -= 1;
            if self.height == 1 {
                self.root_is_leaf = true;
            }
        }
    }

    pub fn lookup(&self, key: i64) -> Option<i64> {
        let mut cur = self.root;
        let mut d = self.height;
        while d > 1 {
            let inn = &self.ints[cur as usize];
            let ci = upper_bound(&inn.keys[..inn.nch - 1], key);
            cur = inn.children[ci];
            d -= 1;
        }
        let lf = &self.leaves[cur as usize];
        let idx = lower_bound(&lf.keys[..lf.len], key);
        if idx < lf.len && lf.keys[idx] == key {
            Some(lf.vals[idx])
        } else {
            None
        }
    }

    pub fn scan_into(&self, start_key: i64, limit: usize, h: &mut u32) -> usize {
        if limit == 0 {
            return 0;
        }
        let mut cur = self.root;
        let mut d = self.height;
        while d > 1 {
            let inn = &self.ints[cur as usize];
            let ci = upper_bound(&inn.keys[..inn.nch - 1], start_key);
            cur = inn.children[ci];
            d -= 1;
        }
        let mut idx = lower_bound(&self.leaves[cur as usize].keys[..self.leaves[cur as usize].len], start_key);
        let mut hash = *h;
        let mut taken = 0usize;
        while cur >= 0 && taken < limit {
            let lf = &self.leaves[cur as usize];
            while idx < lf.len && taken < limit {
                hash = fnv1a_i64(hash, lf.keys[idx]);
                hash = fnv1a_i64(hash, lf.vals[idx]);
                idx += 1;
                taken += 1;
            }
            cur = lf.next;
            idx = 0;
        }
        *h = hash;
        taken
    }

    pub fn stats(&self) -> TreeStats {
        let mut cur = self.root;
        let mut d = self.height;
        while d > 1 {
            cur = self.ints[cur as usize].children[0];
            d -= 1;
        }
        let mut leaves = 0usize;
        let mut count = 0usize;
        let mut h = FNV_OFFSET;
        while cur >= 0 {
            leaves += 1;
            let lf = &self.leaves[cur as usize];
            for i in 0..lf.len {
                h = fnv1a_i64(h, lf.keys[i]);
                h = fnv1a_i64(h, lf.vals[i]);
                count += 1;
            }
            cur = lf.next;
        }
        TreeStats { count, leaves, height: self.height, checksum: h }
    }

    pub fn run_lookup_batch(&self, keys: &[i64]) -> (usize, u32) {
        let n = keys.len();
        let mut misses = 0usize;
        let mut h = FNV_OFFSET;
        for i in 0..n {
            let idx = (i * 40503) % n;
            match self.lookup(keys[idx]) {
                Some(v) => h = fnv1a_i64(h, v),
                None => misses += 1,
            }
        }
        (misses, h)
    }

    pub fn run_scan_batch(&self, keys: &[i64]) -> (usize, u32) {
        let n = keys.len();
        let mut total = 0usize;
        let mut h = FNV_OFFSET;
        for j in 0..SCAN_QUERIES {
            let idx = (j * 40503 + 1) % n;
            total += self.scan_into(keys[idx], SCAN_LIMIT, &mut h);
        }
        (total, h)
    }
}
