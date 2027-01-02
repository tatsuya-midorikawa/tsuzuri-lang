const std = @import("std");
const alloc = std.heap.c_allocator;

const FNV_OFFSET: u32 = 2166136261;
const FNV_PRIME: u32 = 16777619;

const c_FILE = opaque {};
extern "c" fn fopen(path: [*:0]const u8, mode: [*:0]const u8) ?*c_FILE;
extern "c" fn fclose(stream: *c_FILE) c_int;
extern "c" fn fseek(stream: *c_FILE, offset: c_long, whence: c_int) c_int;
extern "c" fn ftell(stream: *c_FILE) c_long;
extern "c" fn fread(ptr: [*]u8, size: usize, nmemb: usize, stream: *c_FILE) usize;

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

const Customer = struct {
    id: i64,
    name: []const u8,
    email: []const u8,
};

const Item = struct {
    sku: []const u8,
    title: []const u8,
    qty: i64,
    unit_price: f64,
};

const Order = struct {
    id: i64,
    customer: Customer,
    items: []Item,
    status: []const u8,
    note: []const u8,
    created_at: i64,
    paid: bool,
    coupon: ?[]const u8,
    tags: [][]const u8,
};

const DupProbe = struct {
    a: i64,
};

inline fn fnv1aStep(h: u32, v: u32) u32 {
    return (h ^ v) *% FNV_PRIME;
}

inline fn fnv1aU64(h0: u32, u: u64) u32 {
    const h1 = fnv1aStep(h0, @truncate(u));
    return fnv1aStep(h1, @truncate(u >> 32));
}

inline fn fnv1aStr(h0: u32, s: []const u8) u32 {
    var h = fnv1aStep(h0, @truncate(s.len));
    for (s) |b| h = fnv1aStep(h, b);
    return h;
}

fn visitValue(v: std.json.Value, nodes: *usize, num_sum: *f64, str_bytes: *usize) void {
    nodes.* += 1;
    switch (v) {
        .null, .bool => {},
        .integer => |n| num_sum.* += @floatFromInt(n),
        .float => |f| num_sum.* += f,
        .number_string => |s| {
            const f = std.fmt.parseFloat(f64, s) catch 0.0;
            num_sum.* += f;
        },
        .string => |s| str_bytes.* += s.len,
        .array => |arr| {
            for (arr.items) |it| visitValue(it, nodes, num_sum, str_bytes);
        },
        .object => |obj| {
            var iter = obj.iterator();
            while (iter.next()) |entry| {
                str_bytes.* += entry.key_ptr.*.len;
                visitValue(entry.value_ptr.*, nodes, num_sum, str_bytes);
            }
        },
    }
}

fn hashOrders(orders: []const Order) u32 {
    var h = fnv1aStep(FNV_OFFSET, @truncate(orders.len));
    for (orders) |*o| {
        h = fnv1aU64(h, @bitCast(o.id));
        h = fnv1aU64(h, @bitCast(o.customer.id));
        h = fnv1aStr(h, o.customer.name);
        h = fnv1aStr(h, o.customer.email);
        h = fnv1aStep(h, @truncate(o.items.len));
        for (o.items) |*it| {
            h = fnv1aStr(h, it.sku);
            h = fnv1aStr(h, it.title);
            h = fnv1aU64(h, @bitCast(it.qty));
            h = fnv1aU64(h, @bitCast(it.unit_price));
        }
        h = fnv1aStr(h, o.status);
        h = fnv1aStr(h, o.note);
        h = fnv1aU64(h, @bitCast(o.created_at));
        h = fnv1aStep(h, if (o.paid) 1 else 0);
        if (o.coupon) |c| {
            h = fnv1aStep(h, 1);
            h = fnv1aStr(h, c);
        } else {
            h = fnv1aStep(h, 0);
        }
        h = fnv1aStep(h, @truncate(o.tags.len));
        for (o.tags) |t| h = fnv1aStr(h, t);
    }
    return h;
}

fn runProbe(io: std.Io) !void {
    const p_utf8: []const u8 = if (std.json.parseFromSlice(std.json.Value, alloc, &[_]u8{ '"', 0xff, 0xfe, '"' }, .{})) |p| blk: {
        p.deinit();
        break :blk "accepted";
    } else |_| "error";

    const p_sur: []const u8 = if (std.json.parseFromSlice(std.json.Value, alloc, "\"\\ud800\"", .{})) |p| blk: {
        p.deinit();
        break :blk "accepted";
    } else |_| "error";

    var max_buf: [64]u8 = undefined;
    const p_max: []const u8 = if (std.json.parseFromSlice(i64, alloc, "9223372036854775807", .{})) |p| blk: {
        defer p.deinit();
        break :blk std.fmt.bufPrint(&max_buf, "ok:{d}", .{p.value}) catch "ok";
    } else |_| "error";

    const ovf_tree: []const u8 = if (std.json.parseFromSlice(std.json.Value, alloc, "9223372036854775808", .{})) |p| blk: {
        defer p.deinit();
        break :blk switch (p.value) {
            .number_string => "ok(number_string)",
            .float => "ok(f64)",
            .integer => "ok(i64)",
            else => "ok",
        };
    } else |_| "error";

    const ovf_typed: []const u8 = if (std.json.parseFromSlice(i64, alloc, "9223372036854775808", .{})) |p| blk: {
        p.deinit();
        break :blk "ok";
    } else |_| "error";

    var d257: [514]u8 = undefined;
    @memset(d257[0..257], '[');
    @memset(d257[257..514], ']');
    const p_d257: []const u8 = if (std.json.parseFromSlice(std.json.Value, alloc, &d257, .{})) |p| blk: {
        p.deinit();
        break :blk "ok";
    } else |_| "error";

    var dup_tree_buf: [32]u8 = undefined;
    const dup_tree: []const u8 = if (std.json.parseFromSlice(std.json.Value, alloc, "{\"a\":1,\"a\":2}", .{})) |p| blk: {
        defer p.deinit();
        const v = p.value.object.get("a").?.integer;
        break :blk std.fmt.bufPrint(&dup_tree_buf, "last:{d}", .{v}) catch "ok";
    } else |_| "error";

    var dup_typed_buf: [32]u8 = undefined;
    const dup_typed: []const u8 = if (std.json.parseFromSlice(DupProbe, alloc, "{\"a\":1,\"a\":2}", .{})) |p| blk: {
        defer p.deinit();
        break :blk std.fmt.bufPrint(&dup_typed_buf, "last:{d}", .{p.value.a}) catch "ok";
    } else |_| "error";

    var wbuf: [4096]u8 = undefined;
    var w = std.Io.File.stdout().writer(io, &wbuf);
    try w.interface.print(
        "{{\"invalid_utf8\":\"{s}\",\"lone_surrogate\":\"{s}\",\"i64_max\":\"{s}\",\"i64_overflow\":\"tree:{s} typed_i64:{s}\",\"depth_257\":\"{s}\",\"duplicate_keys\":\"tree:{s} typed:{s}\"}}\n",
        .{ p_utf8, p_sur, p_max, ovf_tree, ovf_typed, p_d257, dup_tree, dup_typed },
    );
    try w.interface.flush();
}

pub fn main(init: std.process.Init) !u8 {
    const args = try init.minimal.args.toSlice(init.arena.allocator());
    if (args.len < 2) return 2;
    const cmd = std.mem.span(args[1].ptr);
    if (std.mem.eql(u8, cmd, "probe")) {
        try runProbe(init.io);
        return 0;
    }
    if (!std.mem.eql(u8, cmd, "bench") or args.len != 5) return 2;

    const corpus = try readFileC(args[2].ptr);
    defer alloc.free(corpus);
    const warmups = try std.fmt.parseInt(isize, std.mem.span(args[3].ptr), 10);
    const samples = try std.fmt.parseInt(usize, std.mem.span(args[4].ptr), 10);

    const t_visit = try alloc.alloc(f64, samples);
    defer alloc.free(t_visit);
    const t_decode = try alloc.alloc(f64, samples);
    defer alloc.free(t_decode);
    const t_encode = try alloc.alloc(f64, samples);
    defer alloc.free(t_encode);

    var node_count: usize = 0;
    var num_sum: f64 = 0.0;
    var str_bytes: usize = 0;
    var i: isize = -warmups;
    while (i < @as(isize, @intCast(samples))) : (i += 1) {
        const t0 = std.Io.Clock.awake.now(init.io);
        const parsed = try std.json.parseFromSlice(std.json.Value, alloc, corpus, .{});
        var nc: usize = 0;
        var ns: f64 = 0.0;
        var sb: usize = 0;
        visitValue(parsed.value, &nc, &ns, &sb);
        parsed.deinit();
        const t1 = std.Io.Clock.awake.now(init.io);
        std.mem.doNotOptimizeAway(nc);
        node_count = nc;
        num_sum = ns;
        str_bytes = sb;
        if (i >= 0) t_visit[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
    }

    var last_parsed: ?std.json.Parsed([]Order) = null;
    defer if (last_parsed) |p| p.deinit();
    i = -warmups;
    while (i < @as(isize, @intCast(samples))) : (i += 1) {
        if (last_parsed) |p| {
            p.deinit();
            last_parsed = null;
        }
        const t0 = std.Io.Clock.awake.now(init.io);
        last_parsed = try std.json.parseFromSlice([]Order, alloc, corpus, .{ .ignore_unknown_fields = true });
        const t1 = std.Io.Clock.awake.now(init.io);
        std.mem.doNotOptimizeAway(last_parsed.?.value.len);
        if (i >= 0) t_decode[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
    }
    const orders = last_parsed.?.value;
    const typed_csum = hashOrders(orders);

    var last_enc: []u8 = &.{};
    defer if (last_enc.len > 0) alloc.free(last_enc);
    i = -warmups;
    while (i < @as(isize, @intCast(samples))) : (i += 1) {
        if (last_enc.len > 0) {
            alloc.free(last_enc);
            last_enc = &.{};
        }
        const t0 = std.Io.Clock.awake.now(init.io);
        last_enc = try std.json.Stringify.valueAlloc(alloc, orders, .{});
        const t1 = std.Io.Clock.awake.now(init.io);
        std.mem.doNotOptimizeAway(last_enc.len);
        if (i >= 0) t_encode[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
    }
    const rt = try std.json.parseFromSlice([]Order, alloc, last_enc, .{ .ignore_unknown_fields = true });
    defer rt.deinit();
    const rt_csum = hashOrders(rt.value);

    var wbuf: [8192]u8 = undefined;
    var w = std.Io.File.stdout().writer(init.io, &wbuf);
    try w.interface.print(
        "{{\"raw_bytes\":{d},\"node_count\":{d},\"num_sum\":{d:.17},\"str_bytes\":{d},\"order_count\":{d},\"typed_checksum\":{d},\"roundtrip_checksum\":{d},\"encoded_bytes\":{d},\"tree_visit_ms\":[",
        .{ corpus.len, node_count, num_sum, str_bytes, orders.len, typed_csum, rt_csum, last_enc.len },
    );
    for (t_visit, 0..) |v, idx| try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
    try w.interface.print("],\"typed_decode_ms\":[", .{});
    for (t_decode, 0..) |v, idx| try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
    try w.interface.print("],\"typed_encode_ms\":[", .{});
    for (t_encode, 0..) |v, idx| try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
    try w.interface.print("]}}\n", .{});
    try w.interface.flush();
    return 0;
}
