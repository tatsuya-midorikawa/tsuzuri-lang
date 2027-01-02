const std = @import("std");
const Allocator = std.mem.Allocator;

pub const MAX_LEAF: usize = 64;
pub const MIN_LEAF: usize = 32;
pub const MAX_CHILDREN: usize = 64;
pub const MIN_CHILDREN: usize = 32;
pub const SCAN_QUERIES: usize = 4096;
pub const SCAN_LIMIT: usize = 100;
pub const FNV_OFFSET: u32 = 2166136261;
const FNV_PRIME: u32 = 16777619;

pub inline fn fnv1aStep(h: u32, v: u32) u32 {
    return (h ^ v) *% FNV_PRIME;
}

pub inline fn fnv1aI64(h0: u32, v: i64) u32 {
    const u: u64 = @bitCast(v);
    const h1 = fnv1aStep(h0, @truncate(u));
    return fnv1aStep(h1, @truncate(u >> 32));
}

inline fn lowerBound(arr: []const i64, key: i64) usize {
    var lo: usize = 0;
    var hi: usize = arr.len;
    while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (arr[mid] < key) lo = mid + 1 else hi = mid;
    }
    return lo;
}

inline fn upperBound(arr: []const i64, key: i64) usize {
    var lo: usize = 0;
    var hi: usize = arr.len;
    while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (arr[mid] <= key) lo = mid + 1 else hi = mid;
    }
    return lo;
}

const Leaf = struct {
    keys: [65]i64 = undefined,
    vals: [65]i64 = undefined,
    len: usize = 0,
    next: i32 = -1,
};

const Internal = struct {
    keys: [64]i64 = undefined,
    children: [65]i32 = undefined,
    nch: usize = 0,
};

pub const TreeStats = struct {
    count: usize,
    leaves: usize,
    height: usize,
    checksum: u32,
};

const SplitRes = struct {
    sep: i64,
    right: i32,
};

pub const BpTree = struct {
    alloc: Allocator,
    leaves: std.ArrayListUnmanaged(Leaf) = .empty,
    free_leaves: std.ArrayListUnmanaged(i32) = .empty,
    ints: std.ArrayListUnmanaged(Internal) = .empty,
    free_ints: std.ArrayListUnmanaged(i32) = .empty,
    root: i32 = 0,
    root_is_leaf: bool = true,
    height: usize = 1,
    size: usize = 0,

    pub fn init(alloc: Allocator, cap_hint: usize) !BpTree {
        var t = BpTree{ .alloc = alloc };
        const est_l = if (cap_hint > 64) cap_hint / 40 + 16 else 8;
        try t.leaves.ensureTotalCapacity(alloc, est_l);
        try t.ints.ensureTotalCapacity(alloc, est_l / 32 + 8);
        t.root = try t.allocLeaf();
        return t;
    }

    pub fn deinit(self: *BpTree) void {
        self.leaves.deinit(self.alloc);
        self.free_leaves.deinit(self.alloc);
        self.ints.deinit(self.alloc);
        self.free_ints.deinit(self.alloc);
    }

    fn allocLeaf(self: *BpTree) !i32 {
        if (self.free_leaves.pop()) |id| {
            const lf = &self.leaves.items[@intCast(id)];
            lf.len = 0;
            lf.next = -1;
            return id;
        }
        const id: i32 = @intCast(self.leaves.items.len);
        try self.leaves.append(self.alloc, .{});
        return id;
    }

    fn freeLeaf(self: *BpTree, id: i32) !void {
        const lf = &self.leaves.items[@intCast(id)];
        lf.len = 0;
        lf.next = -1;
        try self.free_leaves.append(self.alloc, id);
    }

    fn allocInt(self: *BpTree) !i32 {
        if (self.free_ints.pop()) |id| {
            self.ints.items[@intCast(id)].nch = 0;
            return id;
        }
        const id: i32 = @intCast(self.ints.items.len);
        try self.ints.append(self.alloc, .{});
        return id;
    }

    fn freeInt(self: *BpTree, id: i32) !void {
        self.ints.items[@intCast(id)].nch = 0;
        try self.free_ints.append(self.alloc, id);
    }

    fn insertAt(self: *BpTree, node: i32, depth: usize, key: i64, val: i64) !?SplitRes {
        if (depth == 1) {
            var lf = &self.leaves.items[@intCast(node)];
            const idx = lowerBound(lf.keys[0..lf.len], key);
            if (idx < lf.len and lf.keys[idx] == key) {
                lf.vals[idx] = val;
                return null;
            }
            if (idx < lf.len) {
                std.mem.copyBackwards(i64, lf.keys[idx + 1 .. lf.len + 1], lf.keys[idx..lf.len]);
                std.mem.copyBackwards(i64, lf.vals[idx + 1 .. lf.len + 1], lf.vals[idx..lf.len]);
            }
            lf.keys[idx] = key;
            lf.vals[idx] = val;
            lf.len += 1;
            self.size += 1;
            if (lf.len <= MAX_LEAF) return null;

            const r = try self.allocLeaf();
            lf = &self.leaves.items[@intCast(node)];
            const rf = &self.leaves.items[@intCast(r)];
            @memcpy(rf.keys[0..32], lf.keys[33..65]);
            @memcpy(rf.vals[0..32], lf.vals[33..65]);
            lf.len = 33;
            rf.len = 32;
            rf.next = lf.next;
            lf.next = r;
            return .{ .sep = rf.keys[0], .right = r };
        }

        const cidx = upperBound(self.ints.items[@intCast(node)].keys[0 .. self.ints.items[@intCast(node)].nch - 1], key);
        const child = self.ints.items[@intCast(node)].children[cidx];
        const sr = (try self.insertAt(child, depth - 1, key, val)) orelse return null;

        var inn = &self.ints.items[@intCast(node)];
        const nch = inn.nch;
        const nkeys = nch - 1;
        if (cidx < nkeys) {
            std.mem.copyBackwards(i64, inn.keys[cidx + 1 .. nkeys + 1], inn.keys[cidx..nkeys]);
        }
        inn.keys[cidx] = sr.sep;
        if (cidx + 1 < nch) {
            std.mem.copyBackwards(i32, inn.children[cidx + 2 .. nch + 1], inn.children[cidx + 1 .. nch]);
        }
        inn.children[cidx + 1] = sr.right;
        inn.nch = nch + 1;
        if (inn.nch <= MAX_CHILDREN) return null;

        const promoted = inn.keys[32];
        const r = try self.allocInt();
        inn = &self.ints.items[@intCast(node)];
        const rn = &self.ints.items[@intCast(r)];
        @memcpy(rn.keys[0..31], inn.keys[33..64]);
        @memcpy(rn.children[0..32], inn.children[33..65]);
        inn.nch = 33;
        rn.nch = 32;
        return .{ .sep = promoted, .right = r };
    }

    pub fn insert(self: *BpTree, key: i64, val: i64) !void {
        if (try self.insertAt(self.root, self.height, key, val)) |sr| {
            const nr = try self.allocInt();
            const rn = &self.ints.items[@intCast(nr)];
            rn.keys[0] = sr.sep;
            rn.children[0] = self.root;
            rn.children[1] = sr.right;
            rn.nch = 2;
            self.root = nr;
            self.root_is_leaf = false;
            self.height += 1;
        }
    }

    fn removeIntEntry(pn: *Internal, kidx: usize, cidx: usize) void {
        const nch = pn.nch;
        const nkeys = nch - 1;
        if (kidx + 1 < nkeys) std.mem.copyForwards(i64, pn.keys[kidx .. nkeys - 1], pn.keys[kidx + 1 .. nkeys]);
        if (cidx + 1 < nch) std.mem.copyForwards(i32, pn.children[cidx .. nch - 1], pn.children[cidx + 1 .. nch]);
        pn.nch = nch - 1;
    }

    fn rebalanceLeaf(self: *BpTree, parent: i32, cidx: usize) !void {
        const pn = &self.ints.items[@intCast(parent)];
        const child_id = pn.children[cidx];
        const ch = &self.leaves.items[@intCast(child_id)];
        if (ch.len >= MIN_LEAF) return;

        if (cidx > 0 and self.leaves.items[@intCast(pn.children[cidx - 1])].len >= MIN_LEAF + 1) {
            const lf = &self.leaves.items[@intCast(pn.children[cidx - 1])];
            std.mem.copyBackwards(i64, ch.keys[1 .. ch.len + 1], ch.keys[0..ch.len]);
            std.mem.copyBackwards(i64, ch.vals[1 .. ch.len + 1], ch.vals[0..ch.len]);
            lf.len -= 1;
            ch.keys[0] = lf.keys[lf.len];
            ch.vals[0] = lf.vals[lf.len];
            ch.len += 1;
            pn.keys[cidx - 1] = ch.keys[0];
            return;
        }
        if (cidx + 1 < pn.nch and self.leaves.items[@intCast(pn.children[cidx + 1])].len >= MIN_LEAF + 1) {
            const rf = &self.leaves.items[@intCast(pn.children[cidx + 1])];
            ch.keys[ch.len] = rf.keys[0];
            ch.vals[ch.len] = rf.vals[0];
            ch.len += 1;
            rf.len -= 1;
            std.mem.copyForwards(i64, rf.keys[0..rf.len], rf.keys[1 .. rf.len + 1]);
            std.mem.copyForwards(i64, rf.vals[0..rf.len], rf.vals[1 .. rf.len + 1]);
            pn.keys[cidx] = rf.keys[0];
            return;
        }
        if (cidx > 0) {
            const lf = &self.leaves.items[@intCast(pn.children[cidx - 1])];
            @memcpy(lf.keys[lf.len .. lf.len + ch.len], ch.keys[0..ch.len]);
            @memcpy(lf.vals[lf.len .. lf.len + ch.len], ch.vals[0..ch.len]);
            lf.len += ch.len;
            lf.next = ch.next;
            try self.freeLeaf(child_id);
            removeIntEntry(pn, cidx - 1, cidx);
        } else {
            const right_id = pn.children[cidx + 1];
            const rf = &self.leaves.items[@intCast(right_id)];
            @memcpy(ch.keys[ch.len .. ch.len + rf.len], rf.keys[0..rf.len]);
            @memcpy(ch.vals[ch.len .. ch.len + rf.len], rf.vals[0..rf.len]);
            ch.len += rf.len;
            ch.next = rf.next;
            try self.freeLeaf(right_id);
            removeIntEntry(pn, cidx, cidx + 1);
        }
    }

    fn rebalanceInt(self: *BpTree, parent: i32, cidx: usize) !void {
        const pn = &self.ints.items[@intCast(parent)];
        const child_id = pn.children[cidx];
        const ch = &self.ints.items[@intCast(child_id)];
        if (ch.nch >= MIN_CHILDREN) return;

        if (cidx > 0 and self.ints.items[@intCast(pn.children[cidx - 1])].nch >= MIN_CHILDREN + 1) {
            const ln = &self.ints.items[@intCast(pn.children[cidx - 1])];
            std.mem.copyBackwards(i64, ch.keys[1..ch.nch], ch.keys[0 .. ch.nch - 1]);
            std.mem.copyBackwards(i32, ch.children[1 .. ch.nch + 1], ch.children[0..ch.nch]);
            ch.keys[0] = pn.keys[cidx - 1];
            ch.children[0] = ln.children[ln.nch - 1];
            pn.keys[cidx - 1] = ln.keys[ln.nch - 2];
            ln.nch -= 1;
            ch.nch += 1;
            return;
        }
        if (cidx + 1 < pn.nch and self.ints.items[@intCast(pn.children[cidx + 1])].nch >= MIN_CHILDREN + 1) {
            const rn = &self.ints.items[@intCast(pn.children[cidx + 1])];
            ch.keys[ch.nch - 1] = pn.keys[cidx];
            ch.children[ch.nch] = rn.children[0];
            ch.nch += 1;
            pn.keys[cidx] = rn.keys[0];
            rn.nch -= 1;
            std.mem.copyForwards(i64, rn.keys[0 .. rn.nch - 1], rn.keys[1..rn.nch]);
            std.mem.copyForwards(i32, rn.children[0..rn.nch], rn.children[1 .. rn.nch + 1]);
            return;
        }
        if (cidx > 0) {
            const ln = &self.ints.items[@intCast(pn.children[cidx - 1])];
            ln.keys[ln.nch - 1] = pn.keys[cidx - 1];
            @memcpy(ln.keys[ln.nch .. ln.nch + ch.nch - 1], ch.keys[0 .. ch.nch - 1]);
            @memcpy(ln.children[ln.nch .. ln.nch + ch.nch], ch.children[0..ch.nch]);
            ln.nch += ch.nch;
            try self.freeInt(child_id);
            removeIntEntry(pn, cidx - 1, cidx);
        } else {
            const right_id = pn.children[cidx + 1];
            const rn = &self.ints.items[@intCast(right_id)];
            ch.keys[ch.nch - 1] = pn.keys[cidx];
            @memcpy(ch.keys[ch.nch .. ch.nch + rn.nch - 1], rn.keys[0 .. rn.nch - 1]);
            @memcpy(ch.children[ch.nch .. ch.nch + rn.nch], rn.children[0..rn.nch]);
            ch.nch += rn.nch;
            try self.freeInt(right_id);
            removeIntEntry(pn, cidx, cidx + 1);
        }
    }

    fn deleteAt(self: *BpTree, node: i32, depth: usize, key: i64) !bool {
        if (depth == 1) {
            const lf = &self.leaves.items[@intCast(node)];
            const idx = lowerBound(lf.keys[0..lf.len], key);
            if (idx >= lf.len or lf.keys[idx] != key) return false;
            if (idx + 1 < lf.len) {
                std.mem.copyForwards(i64, lf.keys[idx .. lf.len - 1], lf.keys[idx + 1 .. lf.len]);
                std.mem.copyForwards(i64, lf.vals[idx .. lf.len - 1], lf.vals[idx + 1 .. lf.len]);
            }
            lf.len -= 1;
            self.size -= 1;
            return true;
        }
        const inn = &self.ints.items[@intCast(node)];
        const cidx = upperBound(inn.keys[0 .. inn.nch - 1], key);
        const child = inn.children[cidx];
        if (!try self.deleteAt(child, depth - 1, key)) return false;
        if (depth == 2) try self.rebalanceLeaf(node, cidx) else try self.rebalanceInt(node, cidx);
        return true;
    }

    pub fn remove(self: *BpTree, key: i64) !void {
        _ = try self.deleteAt(self.root, self.height, key);
        if (!self.root_is_leaf and self.ints.items[@intCast(self.root)].nch == 1) {
            const old = self.root;
            const only = self.ints.items[@intCast(old)].children[0];
            try self.freeInt(old);
            self.root = only;
            self.height -= 1;
            if (self.height == 1) self.root_is_leaf = true;
        }
    }

    pub fn lookup(self: *const BpTree, key: i64) ?i64 {
        var cur = self.root;
        var d = self.height;
        while (d > 1) : (d -= 1) {
            const inn = &self.ints.items[@intCast(cur)];
            cur = inn.children[upperBound(inn.keys[0 .. inn.nch - 1], key)];
        }
        const lf = &self.leaves.items[@intCast(cur)];
        const idx = lowerBound(lf.keys[0..lf.len], key);
        if (idx < lf.len and lf.keys[idx] == key) return lf.vals[idx];
        return null;
    }

    pub fn scanInto(self: *const BpTree, start_key: i64, limit: usize, h: *u32) usize {
        if (limit == 0) return 0;
        var cur = self.root;
        var d = self.height;
        while (d > 1) : (d -= 1) {
            const inn = &self.ints.items[@intCast(cur)];
            cur = inn.children[upperBound(inn.keys[0 .. inn.nch - 1], start_key)];
        }
        var idx = lowerBound(self.leaves.items[@intCast(cur)].keys[0..self.leaves.items[@intCast(cur)].len], start_key);
        var hash = h.*;
        var taken: usize = 0;
        while (cur >= 0 and taken < limit) {
            const lf = &self.leaves.items[@intCast(cur)];
            while (idx < lf.len and taken < limit) {
                hash = fnv1aI64(hash, lf.keys[idx]);
                hash = fnv1aI64(hash, lf.vals[idx]);
                idx += 1;
                taken += 1;
            }
            cur = lf.next;
            idx = 0;
        }
        h.* = hash;
        return taken;
    }

    pub fn stats(self: *const BpTree) TreeStats {
        var cur = self.root;
        var d = self.height;
        while (d > 1) : (d -= 1) cur = self.ints.items[@intCast(cur)].children[0];
        var leaves: usize = 0;
        var count: usize = 0;
        var h: u32 = FNV_OFFSET;
        while (cur >= 0) {
            leaves += 1;
            const lf = &self.leaves.items[@intCast(cur)];
            for (0..lf.len) |i| {
                h = fnv1aI64(h, lf.keys[i]);
                h = fnv1aI64(h, lf.vals[i]);
                count += 1;
            }
            cur = lf.next;
        }
        return .{ .count = count, .leaves = leaves, .height = self.height, .checksum = h };
    }

    pub fn runLookupBatch(self: *const BpTree, keys: []const i64) struct { misses: usize, checksum: u32 } {
        const n = keys.len;
        var misses: usize = 0;
        var h: u32 = FNV_OFFSET;
        for (0..n) |i| {
            const idx = (i * 40503) % n;
            if (self.lookup(keys[idx])) |v| {
                h = fnv1aI64(h, v);
            } else {
                misses += 1;
            }
        }
        return .{ .misses = misses, .checksum = h };
    }

    pub fn runScanBatch(self: *const BpTree, keys: []const i64) struct { count: usize, checksum: u32 } {
        const n = keys.len;
        var total: usize = 0;
        var h: u32 = FNV_OFFSET;
        for (0..SCAN_QUERIES) |j| {
            const idx = (j * 40503 + 1) % n;
            total += self.scanInto(keys[idx], SCAN_LIMIT, &h);
        }
        return .{ .count = total, .checksum = h };
    }
};
