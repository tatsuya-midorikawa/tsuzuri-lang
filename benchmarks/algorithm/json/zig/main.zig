const std = @import("std");
const js = @import("json.zig");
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

fn readUint(buf: []const u8, start: usize, delim: u8) struct { val: usize, next: usize } {
    var p = start;
    var v: usize = 0;
    while (p < buf.len and buf[p] != delim) : (p += 1) {
        v = v * 10 + (buf[p] - '0');
    }
    return .{ .val = v, .next = p + 1 };
}

pub fn main(init: std.process.Init) !u8 {
    const args = try init.minimal.args.toSlice(init.arena.allocator());
    if (args.len < 2) return 2;
    const cmd = std.mem.span(args[1].ptr);

    if (std.mem.eql(u8, cmd, "check")) {
        if (args.len != 4) return 2;
        const buf = try readFileC(args[2].ptr);
        defer alloc.free(buf);

        var out: std.ArrayListUnmanaged(u8) = .empty;
        defer out.deinit(alloc);

        const r0 = readUint(buf, 0, '\n');
        var p = r0.next;
        for (0..r0.val) |_| {
            const is_parse = buf[p] == 'p';
            while (p < buf.len and buf[p] != ' ') p += 1;
            p += 1;
            const rl = readUint(buf, p, '\n');
            const slice = buf[rl.next .. rl.next + rl.val];
            p = rl.next + rl.val + 1;
            if (is_parse) {
                if (js.parse(alloc, slice)) |v_init| {
                    var v = v_init;
                    defer v.deinit(alloc);
                    try out.appendSlice(alloc, "OK ");
                    try js.encodeValueInto(alloc, &out, &v);
                    try out.append(alloc, '\n');
                } else |_| {
                    try out.appendSlice(alloc, "ERR\n");
                }
            } else {
                if (js.decodeOrders(alloc, slice)) |ords| {
                    defer js.freeOrders(alloc, ords);
                    const enc = try js.encodeOrders(alloc, ords);
                    defer alloc.free(enc);
                    try out.appendSlice(alloc, "OK ");
                    try out.appendSlice(alloc, enc);
                    try out.append(alloc, '\n');
                } else |_| {
                    try out.appendSlice(alloc, "ERR\n");
                }
            }
        }
        try writeFileC(args[3].ptr, out.items);
        return 0;
    }

    if (std.mem.eql(u8, cmd, "rss")) {
        if (args.len != 5) return 2;
        const is_parse = std.mem.eql(u8, std.mem.span(args[2].ptr), "parse");
        const corpus = try readFileC(args[3].ptr);
        defer alloc.free(corpus);
        const expected = try std.fmt.parseInt(usize, std.mem.span(args[4].ptr), 10);
        if (is_parse) {
            var tree = js.parse(alloc, corpus) catch return 1;
            defer tree.deinit(alloc);
            const h = js.hashValue(&tree);
            std.mem.doNotOptimizeAway(h.checksum);
            return if (h.nodes == expected) 0 else 1;
        } else {
            const ords = js.decodeOrders(alloc, corpus) catch return 1;
            defer js.freeOrders(alloc, ords);
            const h = js.hashOrders(ords);
            std.mem.doNotOptimizeAway(h);
            return if (ords.len == expected) 0 else 1;
        }
    }

    if (std.mem.eql(u8, cmd, "bench")) {
        if (args.len != 5) return 2;
        const corpus = try readFileC(args[2].ptr);
        defer alloc.free(corpus);
        const warmups = try std.fmt.parseInt(isize, std.mem.span(args[3].ptr), 10);
        const samples = try std.fmt.parseInt(usize, std.mem.span(args[4].ptr), 10);

        const t_parse = try alloc.alloc(f64, samples);
        defer alloc.free(t_parse);
        const t_decode = try alloc.alloc(f64, samples);
        defer alloc.free(t_decode);
        const t_encode = try alloc.alloc(f64, samples);
        defer alloc.free(t_encode);

        var last_tree: js.Value = .null_val;
        var i: isize = -warmups;
        while (i < @as(isize, @intCast(samples))) : (i += 1) {
            last_tree.deinit(alloc);
            const t0 = std.Io.Clock.awake.now(init.io);
            last_tree = js.parse(alloc, corpus) catch return 1;
            const t1 = std.Io.Clock.awake.now(init.io);
            std.mem.doNotOptimizeAway(&last_tree);
            if (i >= 0) t_parse[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
        }
        const ph = js.hashValue(&last_tree);
        last_tree.deinit(alloc);

        var last_orders: []js.Order = &.{};
        i = -warmups;
        while (i < @as(isize, @intCast(samples))) : (i += 1) {
            if (last_orders.len > 0) js.freeOrders(alloc, last_orders);
            const t0 = std.Io.Clock.awake.now(init.io);
            last_orders = js.decodeOrders(alloc, corpus) catch return 1;
            const t1 = std.Io.Clock.awake.now(init.io);
            std.mem.doNotOptimizeAway(last_orders.len);
            if (i >= 0) t_decode[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
        }
        defer if (last_orders.len > 0) js.freeOrders(alloc, last_orders);
        const order_count = last_orders.len;
        const decode_csum = js.hashOrders(last_orders);

        var last_enc: []u8 = &.{};
        i = -warmups;
        while (i < @as(isize, @intCast(samples))) : (i += 1) {
            if (last_enc.len > 0) alloc.free(last_enc);
            const t0 = std.Io.Clock.awake.now(init.io);
            last_enc = try js.encodeOrders(alloc, last_orders);
            const t1 = std.Io.Clock.awake.now(init.io);
            std.mem.doNotOptimizeAway(last_enc.len);
            if (i >= 0) t_encode[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
        }
        defer if (last_enc.len > 0) alloc.free(last_enc);
        const encode_csum = js.hashBytes(last_enc);

        var wbuf: [8192]u8 = undefined;
        var w = std.Io.File.stdout().writer(init.io, &wbuf);
        try w.interface.print(
            "{{\"raw_bytes\":{d},\"node_count\":{d},\"parse_checksum\":{d},\"order_count\":{d},\"decode_checksum\":{d},\"encoded_bytes\":{d},\"encode_checksum\":{d},\"parse_ms\":[",
            .{ corpus.len, ph.nodes, ph.checksum, order_count, decode_csum, last_enc.len, encode_csum },
        );
        for (t_parse, 0..) |v, idx| try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
        try w.interface.print("],\"decode_ms\":[", .{});
        for (t_decode, 0..) |v, idx| try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
        try w.interface.print("],\"encode_ms\":[", .{});
        for (t_encode, 0..) |v, idx| try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
        try w.interface.print("]}}\n", .{});
        try w.interface.flush();
        return 0;
    }

    return 2;
}
