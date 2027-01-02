const std = @import("std");
const alloc = std.heap.c_allocator;

const TRANSFER_CAP: usize = 1024;
const CHUNK_CAP: usize = 64;
const CHUNK_BYTES: usize = 65536;
const SHARD_COUNT: usize = 64;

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

const Chunk = struct {
    start: usize,
    end: usize,
};

const Map = std.AutoHashMap(i64, i64);

const Shard = struct {
    mutex: std.Io.Mutex = .init,
    map: Map,
};

inline fn mixValue(x: i64) i64 {
    return (x * 1664525 + 1013904223) & 0x7fffffff;
}

fn transferWorker(io: std.Io, jobs: *std.Io.Queue(i64), results: *std.Io.Queue(i64)) std.Io.Cancelable!void {
    var acc: i64 = 0;
    while (true) {
        const x = jobs.getOne(io) catch |err| switch (err) {
            error.Closed => break,
            error.Canceled => return error.Canceled,
        };
        acc += mixValue(x);
    }
    results.putOne(io, acc) catch |err| switch (err) {
        error.Closed => {},
        error.Canceled => return error.Canceled,
    };
}

fn runChannelTransfer(io: std.Io, workers: usize, count: i64) !i64 {
    var job_buf: [TRANSFER_CAP]i64 = undefined;
    var jobs: std.Io.Queue(i64) = .init(&job_buf);
    const res_buf = try alloc.alloc(i64, workers);
    defer alloc.free(res_buf);
    var results: std.Io.Queue(i64) = .init(res_buf);

    var group: std.Io.Group = .init;
    for (0..workers) |_| {
        try group.concurrent(io, transferWorker, .{ io, &jobs, &results });
    }

    var i: i64 = 0;
    while (i < count) : (i += 1) {
        try jobs.putOne(io, i);
    }
    jobs.close(io);

    var total: i64 = 0;
    for (0..workers) |_| {
        total += try results.getOne(io);
    }
    try group.await(io);
    return total;
}

fn sendChunks(io: std.Io, data: []const u8, jobs: *std.Io.Queue(Chunk)) !void {
    const len = data.len;
    var pos: usize = 0;
    while (pos < len) {
        var end = pos + CHUNK_BYTES;
        if (end >= len) {
            end = len;
        } else {
            while (end < len and data[end] != '\n') : (end += 1) {}
            if (end < len) end += 1;
        }
        try jobs.putOne(io, .{ .start = pos, .end = end });
        pos = end;
    }
    jobs.close(io);
}

const ParsedLine = struct {
    uid: i64,
    amount: i64,
    next: usize,
};

inline fn parseLine(data: []const u8, pos: usize, end: usize) ParsedLine {
    var i = pos;
    var uid: i64 = 0;
    while (i < end and data[i] != ',') : (i += 1) {
        uid = uid * 10 + @as(i64, data[i] - '0');
    }
    if (i < end) i += 1;
    while (i < end and data[i] != ',') : (i += 1) {}
    if (i < end) i += 1;
    var amount: i64 = 0;
    while (i < end and data[i] != '\n') : (i += 1) {
        amount = amount * 10 + @as(i64, data[i] - '0');
    }
    if (i < end) i += 1;
    return .{ .uid = uid, .amount = amount, .next = i };
}

fn parseChunkLocal(data: []const u8, start: usize, end: usize, table: *Map) void {
    var i = start;
    while (i < end) {
        const line = parseLine(data, i, end);
        const gop = table.getOrPut(line.uid) catch @panic("oom");
        if (gop.found_existing) {
            gop.value_ptr.* += line.amount;
        } else {
            gop.value_ptr.* = line.amount;
        }
        i = line.next;
    }
}

fn mapChecksum(table: *const Map) i64 {
    var total: i64 = 0;
    var it = table.iterator();
    while (it.next()) |entry| {
        total += (entry.key_ptr.* + 1) * entry.value_ptr.*;
    }
    return total;
}

fn aggregateWorker(io: std.Io, data: []const u8, jobs: *std.Io.Queue(Chunk), results: *std.Io.Queue(Map)) std.Io.Cancelable!void {
    var local = Map.init(alloc);
    while (true) {
        const c = jobs.getOne(io) catch |err| switch (err) {
            error.Closed => break,
            error.Canceled => {
                local.deinit();
                return error.Canceled;
            },
        };
        parseChunkLocal(data, c.start, c.end, &local);
    }
    results.putOne(io, local) catch |err| switch (err) {
        error.Closed => local.deinit(),
        error.Canceled => {
            local.deinit();
            return error.Canceled;
        },
    };
}

fn runLogAggregate(io: std.Io, workers: usize, data: []const u8) !i64 {
    var job_buf: [CHUNK_CAP]Chunk = undefined;
    var jobs: std.Io.Queue(Chunk) = .init(&job_buf);
    const res_buf = try alloc.alloc(Map, workers);
    defer alloc.free(res_buf);
    var results: std.Io.Queue(Map) = .init(res_buf);

    var group: std.Io.Group = .init;
    for (0..workers) |_| {
        try group.concurrent(io, aggregateWorker, .{ io, data, &jobs, &results });
    }

    try sendChunks(io, data, &jobs);

    var merged = try results.getOne(io);
    defer merged.deinit();
    for (1..workers) |_| {
        var part = try results.getOne(io);
        defer part.deinit();
        var it = part.iterator();
        while (it.next()) |entry| {
            const gop = try merged.getOrPut(entry.key_ptr.*);
            if (gop.found_existing) {
                gop.value_ptr.* += entry.value_ptr.*;
            } else {
                gop.value_ptr.* = entry.value_ptr.*;
            }
        }
    }
    try group.await(io);
    return mapChecksum(&merged);
}

fn parseChunkShared(io: std.Io, data: []const u8, start: usize, end: usize, shards: []Shard) void {
    var i = start;
    while (i < end) {
        const line = parseLine(data, i, end);
        const shard_idx: usize = @intCast(line.uid & 63);
        const s = &shards[shard_idx];
        s.mutex.lockUncancelable(io);
        const gop = s.map.getOrPut(line.uid) catch @panic("oom");
        if (gop.found_existing) {
            gop.value_ptr.* += line.amount;
        } else {
            gop.value_ptr.* = line.amount;
        }
        s.mutex.unlock(io);
        i = line.next;
    }
}

fn sharedWorker(io: std.Io, data: []const u8, jobs: *std.Io.Queue(Chunk), shards: []Shard) std.Io.Cancelable!void {
    while (true) {
        const c = jobs.getOne(io) catch |err| switch (err) {
            error.Closed => break,
            error.Canceled => return error.Canceled,
        };
        parseChunkShared(io, data, c.start, c.end, shards);
    }
}

fn runSharedTable(io: std.Io, workers: usize, data: []const u8) !i64 {
    var shards: [SHARD_COUNT]Shard = undefined;
    for (&shards) |*s| {
        s.* = .{ .mutex = .init, .map = Map.init(alloc) };
    }
    defer {
        for (&shards) |*s| s.map.deinit();
    }

    var job_buf: [CHUNK_CAP]Chunk = undefined;
    var jobs: std.Io.Queue(Chunk) = .init(&job_buf);

    var group: std.Io.Group = .init;
    for (0..workers) |_| {
        try group.concurrent(io, sharedWorker, .{ io, data, &jobs, &shards });
    }

    try sendChunks(io, data, &jobs);
    try group.await(io);

    var total: i64 = 0;
    for (&shards) |*s| {
        s.mutex.lockUncancelable(io);
        total += mapChecksum(&s.map);
        s.mutex.unlock(io);
    }
    return total;
}

fn runWorkload(io: std.Io, workload: []const u8, workers: usize, count: i64, data: []const u8) !?i64 {
    if (std.mem.eql(u8, workload, "channel_transfer")) {
        return try runChannelTransfer(io, workers, count);
    }
    if (std.mem.eql(u8, workload, "log_aggregate")) {
        return try runLogAggregate(io, workers, data);
    }
    if (std.mem.eql(u8, workload, "shared_table")) {
        return try runSharedTable(io, workers, data);
    }
    return null;
}

pub fn main(init: std.process.Init) !u8 {
    const io = init.io;
    const args = try init.minimal.args.toSlice(init.arena.allocator());
    if (args.len < 2) return 2;
    const mode = std.mem.span(args[1].ptr);

    if (std.mem.eql(u8, mode, "once")) {
        if (args.len != 6) return 2;
        const workload = std.mem.span(args[2].ptr);
        const workers = std.fmt.parseInt(usize, std.mem.span(args[3].ptr), 10) catch return 2;
        if (workers == 0) return 2;
        const expected = std.fmt.parseInt(i64, std.mem.span(args[5].ptr), 10) catch return 2;
        var count: i64 = 0;
        var data: []u8 = &.{};
        defer if (data.len > 0) alloc.free(data);
        if (std.mem.eql(u8, workload, "channel_transfer")) {
            count = std.fmt.parseInt(i64, std.mem.span(args[4].ptr), 10) catch return 2;
        } else {
            data = try readFileC(args[4].ptr);
        }
        const actual = (try runWorkload(io, workload, workers, count, data)) orelse return 2;
        return if (actual == expected) 0 else 1;
    }

    if (std.mem.eql(u8, mode, "bench")) {
        if (args.len != 7) return 2;
        const workload = std.mem.span(args[2].ptr);
        const workers = std.fmt.parseInt(usize, std.mem.span(args[3].ptr), 10) catch return 2;
        const warmups = std.fmt.parseInt(isize, std.mem.span(args[5].ptr), 10) catch return 2;
        const samples = std.fmt.parseInt(usize, std.mem.span(args[6].ptr), 10) catch return 2;
        if (workers == 0 or warmups < 0 or samples == 0) return 2;

        var count: i64 = 0;
        var data: []u8 = &.{};
        defer if (data.len > 0) alloc.free(data);
        if (std.mem.eql(u8, workload, "channel_transfer")) {
            count = std.fmt.parseInt(i64, std.mem.span(args[4].ptr), 10) catch return 2;
        } else {
            data = try readFileC(args[4].ptr);
        }

        const times = try alloc.alloc(f64, samples);
        defer alloc.free(times);

        var checksum: i64 = 0;
        var has_checksum = false;
        var i: isize = -warmups;
        while (i < @as(isize, @intCast(samples))) : (i += 1) {
            const t0 = std.Io.Clock.awake.now(io);
            const got = (try runWorkload(io, workload, workers, count, data)) orelse return 2;
            const t1 = std.Io.Clock.awake.now(io);
            if (has_checksum) {
                if (got != checksum) return 1;
            } else {
                checksum = got;
                has_checksum = true;
            }
            if (i >= 0) {
                times[@intCast(i)] = @as(f64, @floatFromInt(t0.durationTo(t1).nanoseconds)) / 1_000_000.0;
            }
        }

        var wbuf: [8192]u8 = undefined;
        var w = std.Io.File.stdout().writer(io, &wbuf);
        try w.interface.print("{{\"checksum\":{d},\"samples_ms\":[", .{checksum});
        for (times, 0..) |v, idx| {
            try w.interface.print("{s}{d:.6}", .{ if (idx > 0) "," else "", v });
        }
        try w.interface.print("]}}\n", .{});
        try w.interface.flush();
        return 0;
    }

    return 2;
}
