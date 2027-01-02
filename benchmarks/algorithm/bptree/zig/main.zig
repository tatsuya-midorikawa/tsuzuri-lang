const std = @import("std");
const bp = @import("bptree.zig");
const alloc = std.heap.c_allocator;

const c_FILE = opaque {};
extern "c" fn fopen(path: [*:0]const u8, mode: [*:0]const u8) ?*c_FILE;
extern "c" fn fclose(stream: *c_FILE) c_int;
extern "c" fn fseek(stream: *c_FILE, offset: c_long, whence: c_int) c_int;
extern "c" fn ftell(stream: *c_FILE) c_long;
extern "c" fn fread(ptr: [*]u8, size: usize, nmemb: usize, stream: *c_FILE) usize;
extern "c" fn fwrite(ptr: [*]const u8, size: usize, nmemb: usize, stream: *c_FILE) usize;

fn readFileC(path: [*:0]const u8) ![]u8 {
    const f = fopen(path, "rb") orelse return error.OpenFailed;
    defer _ = fclose(f);
    if (fseek(f, 0, 2) != 0) return error.SeekFailed;
    const sz_long = ftell(f);
    if (sz_long < 0) return error.TellFailed;
    if (fseek(f, 0, 0) != 0) return error.SeekFailed;
    const sz: usize = @intCast(sz_long);
    const buf = try alloc.alloc(u8, sz);
    if (sz > 0) {
        const got = fread(buf.ptr, 1, sz, f);
        if (got != sz) return error.ReadFailed;
    }
    return buf;
}

fn writeFileC(path: [*:0]const u8, data: []const u8) !void {
    const f = fopen(path, "wb") orelse return error.OpenFailed;
    defer _ = fclose(f);
    if (data.len > 0) {
        const put = fwrite(data.ptr, 1, data.len, f);
        if (put != data.len) return error.WriteFailed;
    }
}

fn decodeRecords(buf: []const u8) !struct { keys: []i64, vals: []i64 } {
    const n = buf.len / 16;
    const keys = try alloc.alloc(i64, n);
    const vals = try alloc.alloc(i64, n);
    for (0..n) |i| {
        const o = i * 16;
        keys[i] = std.mem.readInt(i64, buf[o..][0..8], .little);
        vals[i] = std.mem.readInt(i64, buf[o + 8 ..][0..8], .little);
    }
    return .{ .keys = keys, .vals = vals };
}

pub fn main(init: std.process.Init) !u8 {
    const args = try init.minimal.args.toSlice(init.arena.allocator());
    if (args.len < 2) return 2;
    const cmd = std.mem.span(args[1].ptr);

    if (std.mem.eql(u8, cmd, "check")) {
        if (args.len != 4) return 2;
        const raw = try readFileC(args[2].ptr);
        defer alloc.free(raw);
        var line_it = std.mem.splitScalar(u8, raw, '\n');
        const count = try std.fmt.parseInt(usize, std.mem.trim(u8, line_it.next().?, "\r "), 10);
        var out: std.ArrayListUnmanaged(u8) = .empty;
        defer out.deinit(alloc);
        var tmp: [128]u8 = undefined;

        for (0..count) |_| {
            const line = std.mem.trim(u8, line_it.next() orelse "", "\r ");
            var tree = try bp.BpTree.init(alloc, 64);
            defer tree.deinit();
            var op_h: u32 = bp.FNV_OFFSET;
            var tok_it = std.mem.tokenizeAny(u8, line, " \t");
            while (tok_it.next()) |op| {
                if (std.mem.eql(u8, op, "I")) {
                    const k = try std.fmt.parseInt(i64, tok_it.next().?, 10);
                    const v = try std.fmt.parseInt(i64, tok_it.next().?, 10);
                    try tree.insert(k, v);
                } else if (std.mem.eql(u8, op, "R")) {
                    const a = try std.fmt.parseInt(i64, tok_it.next().?, 10);
                    const b = try std.fmt.parseInt(i64, tok_it.next().?, 10);
                    const step = try std.fmt.parseInt(i64, tok_it.next().?, 10);
                    var k = a;
                    if (step > 0) {
                        while (k <= b) : (k += step) try tree.insert(k, k *% 3 +% 7);
                    } else {
                        while (k >= b) : (k += step) try tree.insert(k, k *% 3 +% 7);
                    }
                } else if (std.mem.eql(u8, op, "D")) {
                    const k = try std.fmt.parseInt(i64, tok_it.next().?, 10);
                    try tree.remove(k);
                } else if (std.mem.eql(u8, op, "DR")) {
                    const a = try std.fmt.parseInt(i64, tok_it.next().?, 10);
                    const b = try std.fmt.parseInt(i64, tok_it.next().?, 10);
                    const step = try std.fmt.parseInt(i64, tok_it.next().?, 10);
                    var k = a;
                    if (step > 0) {
                        while (k <= b) : (k += step) try tree.remove(k);
                    } else {
                        while (k >= b) : (k += step) try tree.remove(k);
                    }
                } else if (std.mem.eql(u8, op, "G")) {
                    const k = try std.fmt.parseInt(i64, tok_it.next().?, 10);
                    if (tree.lookup(k)) |v| {
                        op_h = bp.fnv1aI64(bp.fnv1aStep(op_h, 1), v);
                    } else {
                        op_h = bp.fnv1aStep(op_h, 0);
                    }
                } else if (std.mem.eql(u8, op, "S")) {
                    const k = try std.fmt.parseInt(i64, tok_it.next().?, 10);
                    const lim = try std.fmt.parseInt(usize, tok_it.next().?, 10);
                    var sh: u32 = bp.FNV_OFFSET;
                    const cnt = tree.scanInto(k, lim, &sh);
                    op_h = bp.fnv1aStep(bp.fnv1aStep(op_h, @truncate(cnt)), sh);
                }
            }
            const st = tree.stats();
            const row = try std.fmt.bufPrint(&tmp, "{d} {d} {d} {d} {d}\n", .{ st.count, st.leaves, st.height, st.checksum, op_h });
            try out.appendSlice(alloc, row);
        }
        try writeFileC(args[3].ptr, out.items);
        return 0;
    }

    if (std.mem.eql(u8, cmd, "rss")) {
        if (args.len != 5) return 2;
        const corpus = try readFileC(args[3].ptr);
        defer alloc.free(corpus);
        const expected = try std.fmt.parseInt(usize, std.mem.span(args[4].ptr), 10);
        const rec = try decodeRecords(corpus);
        defer alloc.free(rec.keys);
        defer alloc.free(rec.vals);
        var tree = try bp.BpTree.init(alloc, rec.keys.len);
        defer tree.deinit();
        for (0..rec.keys.len) |i| try tree.insert(rec.keys[i], rec.vals[i]);
        var i: usize = 0;
        while (i < rec.keys.len) : (i += 2) try tree.remove(rec.keys[i]);
        if (std.mem.eql(u8, std.mem.span(args[2].ptr), "update")) {
            const st = tree.stats();
            std.mem.doNotOptimizeAway(st.checksum);
            return if (st.leaves == expected) 0 else 1;
        } else {
            const res = tree.runScanBatch(rec.keys);
            std.mem.doNotOptimizeAway(res.checksum);
            return if (res.count == expected) 0 else 1;
        }
    }

    if (std.mem.eql(u8, cmd, "bench")) {
        if (args.len != 5) return 2;
        const corpus = try readFileC(args[2].ptr);
        defer alloc.free(corpus);
        const warmups = try std.fmt.parseInt(isize, std.mem.span(args[3].ptr), 10);
        const samples = try std.fmt.parseInt(usize, std.mem.span(args[4].ptr), 10);
        const rec = try decodeRecords(corpus);
        defer alloc.free(rec.keys);
        defer alloc.free(rec.vals);

        var verify = try bp.BpTree.init(alloc, rec.keys.len);
        defer verify.deinit();
        for (0..rec.keys.len) |i| try verify.insert(rec.keys[i], rec.vals[i]);
        const ins_st = verify.stats();
        var k: usize = 0;
        while (k < rec.keys.len) : (k += 2) try verify.remove(rec.keys[k]);
        const del_st = verify.stats();

        const t_upd = try alloc.alloc(f64, samples);
        defer alloc.free(t_upd);
        const t_lkp = try alloc.alloc(f64, samples);
        defer alloc.free(t_lkp);
        const t_scn = try alloc.alloc(f64, samples);
        defer alloc.free(t_scn);

        var i: isize = -warmups;
        while (i < @as(isize, @intCast(samples))) : (i += 1) {
            const t0 = std.Io.Clock.awake.now(init.io);
            var tr = try bp.BpTree.init(alloc, rec.keys.len);
            for (0..rec.keys.len) |m| try tr.insert(rec.keys[m], rec.vals[m]);
            var m: usize = 0;
            while (m < rec.keys.len) : (m += 2) try tr.remove(rec.keys[m]);
            const t1 = std.Io.Clock.awake.now(init.io);
            std.mem.doNotOptimizeAway(tr.size);
            tr.deinit();
            if (i >= 0) t_upd[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
        }

        var lkp_misses: usize = 0;
        var lkp_csum: u32 = 0;
        i = -warmups;
        while (i < @as(isize, @intCast(samples))) : (i += 1) {
            const t0 = std.Io.Clock.awake.now(init.io);
            const res = verify.runLookupBatch(rec.keys);
            const t1 = std.Io.Clock.awake.now(init.io);
            std.mem.doNotOptimizeAway(res);
            lkp_misses = res.misses;
            lkp_csum = res.checksum;
            if (i >= 0) t_lkp[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
        }

        var scn_count: usize = 0;
        var scn_csum: u32 = 0;
        i = -warmups;
        while (i < @as(isize, @intCast(samples))) : (i += 1) {
            const t0 = std.Io.Clock.awake.now(init.io);
            const res = verify.runScanBatch(rec.keys);
            const t1 = std.Io.Clock.awake.now(init.io);
            std.mem.doNotOptimizeAway(res);
            scn_count = res.count;
            scn_csum = res.checksum;
            if (i >= 0) t_scn[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
        }

        var wbuf: [8192]u8 = undefined;
        var w = std.Io.File.stdout().writer(init.io, &wbuf);
        try w.interface.print(
            "{{\"raw_bytes\":{d},\"record_count\":{d},\"insert_count\":{d},\"insert_leaves\":{d},\"insert_height\":{d},\"insert_checksum\":{d},\"delete_count\":{d},\"delete_leaves\":{d},\"delete_height\":{d},\"delete_checksum\":{d},\"lookup_misses\":{d},\"lookup_checksum\":{d},\"scan_count\":{d},\"scan_checksum\":{d},\"update_ms\":[",
            .{ corpus.len, rec.keys.len, ins_st.count, ins_st.leaves, ins_st.height, ins_st.checksum, del_st.count, del_st.leaves, del_st.height, del_st.checksum, lkp_misses, lkp_csum, scn_count, scn_csum },
        );
        for (t_upd, 0..) |v, idx| try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
        try w.interface.print("],\"lookup_ms\":[", .{});
        for (t_lkp, 0..) |v, idx| try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
        try w.interface.print("],\"scan_ms\":[", .{});
        for (t_scn, 0..) |v, idx| try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
        try w.interface.print("]}}\n", .{});
        try w.interface.flush();
        return 0;
    }

    return 2;
}
