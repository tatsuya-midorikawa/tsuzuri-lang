const std = @import("std");
const alloc = std.heap.c_allocator;

const FNV_OFFSET: u32 = 2166136261;
const FNV_PRIME: u32 = 16777619;

const MapTreap = std.Treap(u64, std.math.order);

const EntryNode = struct {
    node: MapTreap.Node = undefined,
    val: u64 = 0,
};

inline fn nextState(state: u64) u64 {
    return state *% 6364136223846793005 +% 1442695040888963407;
}

inline fn foldVal(total: u64, value: u64) u64 {
    return total *% 31 +% value;
}

inline fn fnv1aStep(h: u32, v: u32) u32 {
    return (h ^ v) *% FNV_PRIME;
}

inline fn fnv1aU64(h0: u32, u: u64) u32 {
    const h1 = fnv1aStep(h0, @truncate(u));
    return fnv1aStep(h1, @truncate(u >> 32));
}

fn randomKeys(size: usize) ![]u64 {
    const keys = try alloc.alloc(u64, size);
    var state: u64 = 88172645463325252;
    for (0..size) |i| {
        state = nextState(state);
        keys[i] = state >> 20;
    }
    return keys;
}

const BuiltTreap = struct {
    treap: MapTreap,
    pool: []EntryNode,
    len: usize,

    fn deinit(self: *BuiltTreap) void {
        alloc.free(self.pool);
    }
};

fn buildFilled(keys: []const u64) !BuiltTreap {
    var treap: MapTreap = .{};
    const pool = try alloc.alloc(EntryNode, keys.len);
    var used: usize = 0;
    for (keys) |k| {
        var entry = treap.getEntryFor(k);
        if (entry.node) |existing| {
            const parent: *EntryNode = @fieldParentPtr("node", existing);
            parent.val = k & 1023;
        } else {
            const slot = &pool[used];
            used += 1;
            slot.val = k & 1023;
            entry.set(&slot.node);
        }
    }
    return .{ .treap = treap, .pool = pool, .len = used };
}

fn ascHash(treap: *const MapTreap) struct { len: usize, hash: u32 } {
    var len: usize = 0;
    var h: u32 = FNV_OFFSET;
    var cur = treap.getMin();
    while (cur) |node| : (cur = node.next()) {
        const parent: *const EntryNode = @fieldParentPtr("node", node);
        h = fnv1aU64(fnv1aU64(h, node.key), parent.val);
        len += 1;
    }
    return .{ .len = len, .hash = h };
}

pub fn main(init: std.process.Init) !u8 {
    const args = try init.minimal.args.toSlice(init.arena.allocator());
    if (args.len < 3) return 2;
    const cmd = std.mem.span(args[1].ptr);
    const size = try std.fmt.parseInt(usize, std.mem.span(args[2].ptr), 10);

    var wbuf: [8192]u8 = undefined;
    var w = std.Io.File.stdout().writer(init.io, &wbuf);

    if (std.mem.eql(u8, cmd, "verify")) {
        const keys = try randomKeys(size);
        defer alloc.free(keys);
        var built = try buildFilled(keys);
        defer built.deinit();
        const ins = ascHash(&built.treap);
        var lkp_total: u64 = 0;
        for (keys) |k| {
            const entry = built.treap.getEntryFor(k);
            const v: u64 = if (entry.node) |n| blk: {
                const parent: *const EntryNode = @fieldParentPtr("node", n);
                break :blk parent.val;
            } else 0;
            lkp_total = foldVal(lkp_total, v);
        }
        var i: usize = 0;
        while (i < keys.len) : (i += 2) {
            var entry = built.treap.getEntryFor(keys[i]);
            if (entry.node != null) entry.set(null);
        }
        const half = ascHash(&built.treap);
        var asc_treap: MapTreap = .{};
        const asc_pool = try alloc.alloc(EntryNode, size);
        defer alloc.free(asc_pool);
        var asc_len: usize = 0;
        for (0..size) |idx| {
            var entry = asc_treap.getEntryFor(@intCast(idx));
            if (entry.node == null) {
                const slot = &asc_pool[asc_len];
                asc_len += 1;
                slot.val = 1;
                entry.set(&slot.node);
            }
        }
        try w.interface.print(
            "{{\"size\":{d},\"insert_len\":{d},\"insert_hash\":{d},\"half_delete_len\":{d},\"half_delete_hash\":{d},\"lookup_checksum\":\"{d}\",\"asc_len\":{d}}}\n",
            .{ size, ins.len, ins.hash, half.len, half.hash, lkp_total, asc_len },
        );
        try w.interface.flush();
        return 0;
    }

    if (std.mem.eql(u8, cmd, "insert_random")) {
        const keys = try randomKeys(size);
        defer alloc.free(keys);
        var built = try buildFilled(keys);
        defer built.deinit();
        std.mem.doNotOptimizeAway(built.len);
        return 0;
    }

    if (std.mem.eql(u8, cmd, "lib-bench")) {
        if (args.len != 5) return 2;
        const warmups = try std.fmt.parseInt(isize, std.mem.span(args[3].ptr), 10);
        const samples = try std.fmt.parseInt(usize, std.mem.span(args[4].ptr), 10);
        const keys = try randomKeys(size);
        defer alloc.free(keys);

        const t_ins = try alloc.alloc(f64, samples);
        defer alloc.free(t_ins);
        const t_lkp = try alloc.alloc(f64, samples);
        defer alloc.free(t_lkp);
        const t_rem = try alloc.alloc(f64, samples);
        defer alloc.free(t_rem);
        const t_asc = try alloc.alloc(f64, samples);
        defer alloc.free(t_asc);

        var ins_len: usize = 0;
        var i: isize = -warmups;
        while (i < @as(isize, @intCast(samples))) : (i += 1) {
            const t0 = std.Io.Clock.awake.now(init.io);
            var built = try buildFilled(keys);
            const t1 = std.Io.Clock.awake.now(init.io);
            ins_len = built.len;
            std.mem.doNotOptimizeAway(ins_len);
            built.deinit();
            if (i >= 0) t_ins[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
        }

        var base = try buildFilled(keys);
        defer base.deinit();
        var lkp_total: u64 = 0;
        i = -warmups;
        while (i < @as(isize, @intCast(samples))) : (i += 1) {
            const t0 = std.Io.Clock.awake.now(init.io);
            var total: u64 = 0;
            for (keys) |k| {
                const entry = base.treap.getEntryFor(k);
                const v: u64 = if (entry.node) |n| blk: {
                    const parent: *const EntryNode = @fieldParentPtr("node", n);
                    break :blk parent.val;
                } else 0;
                total = foldVal(total, v);
            }
            const t1 = std.Io.Clock.awake.now(init.io);
            lkp_total = total;
            std.mem.doNotOptimizeAway(total);
            if (i >= 0) t_lkp[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
        }

        var rem_len: usize = 0;
        i = -warmups;
        while (i < @as(isize, @intCast(samples))) : (i += 1) {
            var built = try buildFilled(keys);
            var cur_len = built.len;
            const t0 = std.Io.Clock.awake.now(init.io);
            for (keys) |k| {
                var entry = built.treap.getEntryFor(k);
                if (entry.node != null) {
                    entry.set(null);
                    cur_len -= 1;
                }
            }
            const t1 = std.Io.Clock.awake.now(init.io);
            rem_len = cur_len;
            std.mem.doNotOptimizeAway(rem_len);
            built.deinit();
            if (i >= 0) t_rem[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
        }

        var asc_len: usize = 0;
        i = -warmups;
        while (i < @as(isize, @intCast(samples))) : (i += 1) {
            const t0 = std.Io.Clock.awake.now(init.io);
            var treap: MapTreap = .{};
            const pool = try alloc.alloc(EntryNode, size);
            var used: usize = 0;
            for (0..size) |idx| {
                var entry = treap.getEntryFor(@intCast(idx));
                if (entry.node == null) {
                    const slot = &pool[used];
                    used += 1;
                    slot.val = 1;
                    entry.set(&slot.node);
                }
            }
            const t1 = std.Io.Clock.awake.now(init.io);
            asc_len = used;
            std.mem.doNotOptimizeAway(asc_len);
            alloc.free(pool);
            if (i >= 0) t_asc[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
        }

        try w.interface.print(
            "{{\"size\":{d},\"insert_len\":{d},\"lookup_checksum\":\"{d}\",\"remove_len\":{d},\"asc_len\":{d},\"insert_random_ms\":[",
            .{ size, ins_len, lkp_total, rem_len, asc_len },
        );
        for (t_ins, 0..) |v, idx| try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
        try w.interface.print("],\"lookup_random_ms\":[", .{});
        for (t_lkp, 0..) |v, idx| try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
        try w.interface.print("],\"remove_random_ms\":[", .{});
        for (t_rem, 0..) |v, idx| try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
        try w.interface.print("],\"insert_ascending_ms\":[", .{});
        for (t_asc, 0..) |v, idx| try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
        try w.interface.print("]}}\n", .{});
        try w.interface.flush();
        return 0;
    }

    return 2;
}
