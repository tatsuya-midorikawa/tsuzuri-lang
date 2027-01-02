const std = @import("std");
const Allocator = std.mem.Allocator;

const MAX_DEPTH: usize = 256;
const FNV_OFFSET: u32 = 2166136261;
const FNV_PRIME: u32 = 16777619;

pub const Entry = struct {
    key: []u8,
    val: Value,
};

pub const Value = union(enum) {
    null_val,
    bool_val: bool,
    int_val: i64,
    str_val: []u8,
    arr_val: []Value,
    obj_val: []Entry,

    pub fn deinit(self: *Value, alloc: Allocator) void {
        switch (self.*) {
            .null_val, .bool_val, .int_val => {},
            .str_val => |s| alloc.free(s),
            .arr_val => |items| {
                for (items) |*it| it.deinit(alloc);
                alloc.free(items);
            },
            .obj_val => |entries| {
                for (entries) |*e| {
                    alloc.free(e.key);
                    e.val.deinit(alloc);
                }
                alloc.free(entries);
            },
        }
    }
};

pub const Customer = struct {
    id: i64,
    name: []u8,
    email: []u8,

    pub fn deinit(self: *Customer, alloc: Allocator) void {
        alloc.free(self.name);
        alloc.free(self.email);
    }
};

pub const Item = struct {
    sku: []u8,
    title: []u8,
    qty: i64,
    unit_price: i64,

    pub fn deinit(self: *Item, alloc: Allocator) void {
        alloc.free(self.sku);
        alloc.free(self.title);
    }
};

pub const Order = struct {
    id: i64,
    customer: Customer,
    items: []Item,
    status: []u8,
    note: []u8,
    created_at: i64,
    paid: bool,
    coupon: ?[]u8,
    tags: [][]u8,

    pub fn deinit(self: *Order, alloc: Allocator) void {
        self.customer.deinit(alloc);
        for (self.items) |*it| it.deinit(alloc);
        alloc.free(self.items);
        alloc.free(self.status);
        alloc.free(self.note);
        if (self.coupon) |c| alloc.free(c);
        for (self.tags) |t| alloc.free(t);
        alloc.free(self.tags);
    }
};

pub fn freeOrders(alloc: Allocator, orders: []Order) void {
    for (orders) |*o| o.deinit(alloc);
    alloc.free(orders);
}

inline fn fnv1aStep(h: u32, v: u32) u32 {
    return (h ^ v) *% FNV_PRIME;
}

inline fn fnv1aI64(h0: u32, v: i64) u32 {
    const u: u64 = @bitCast(v);
    const h1 = fnv1aStep(h0, @truncate(u));
    return fnv1aStep(h1, @truncate(u >> 32));
}

inline fn fnv1aBytes(h0: u32, bs: []const u8) u32 {
    var h = fnv1aStep(h0, @truncate(bs.len));
    for (bs) |b| h = fnv1aStep(h, b);
    return h;
}

inline fn isWs(b: u8) bool {
    return b == ' ' or b == '\t' or b == '\n' or b == '\r';
}

inline fn hexVal(b: u8) i32 {
    if (b >= '0' and b <= '9') return @intCast(b - '0');
    if (b >= 'a' and b <= 'f') return @intCast(b - 'a' + 10);
    if (b >= 'A' and b <= 'F') return @intCast(b - 'A' + 10);
    return -1;
}

fn parseHex4(d: []const u8, pos: usize) ?u32 {
    if (pos + 4 > d.len) return null;
    const h0 = hexVal(d[pos]);
    const h1 = hexVal(d[pos + 1]);
    const h2 = hexVal(d[pos + 2]);
    const h3 = hexVal(d[pos + 3]);
    if (h0 < 0 or h1 < 0 or h2 < 0 or h3 < 0) return null;
    return @intCast((h0 << 12) | (h1 << 8) | (h2 << 4) | h3);
}

fn pushCpUtf8(alloc: Allocator, out: *std.ArrayListUnmanaged(u8), cp: u32) !void {
    if (cp <= 0x7f) {
        try out.append(alloc, @intCast(cp));
    } else if (cp <= 0x7ff) {
        try out.append(alloc, @intCast(0xc0 | (cp >> 6)));
        try out.append(alloc, @intCast(0x80 | (cp & 0x3f)));
    } else if (cp <= 0xffff) {
        try out.append(alloc, @intCast(0xe0 | (cp >> 12)));
        try out.append(alloc, @intCast(0x80 | ((cp >> 6) & 0x3f)));
        try out.append(alloc, @intCast(0x80 | (cp & 0x3f)));
    } else {
        try out.append(alloc, @intCast(0xf0 | (cp >> 18)));
        try out.append(alloc, @intCast(0x80 | ((cp >> 12) & 0x3f)));
        try out.append(alloc, @intCast(0x80 | ((cp >> 6) & 0x3f)));
        try out.append(alloc, @intCast(0x80 | (cp & 0x3f)));
    }
}

fn validUtf8Len(d: []const u8, pos: usize) usize {
    const n = d.len;
    const b = d[pos];
    if (b < 0x80) return 1;
    if (b >= 0xc2 and b <= 0xdf) {
        return if (pos + 1 < n and (d[pos + 1] & 0xc0) == 0x80) 2 else 0;
    }
    if (b >= 0xe0 and b <= 0xef) {
        if (pos + 2 >= n) return 0;
        const b1 = d[pos + 1];
        const b2 = d[pos + 2];
        if ((b1 & 0xc0) != 0x80 or (b2 & 0xc0) != 0x80) return 0;
        if (b == 0xe0 and b1 < 0xa0) return 0;
        if (b == 0xed and b1 >= 0xa0) return 0;
        return 3;
    }
    if (b >= 0xf0 and b <= 0xf4) {
        if (pos + 3 >= n) return 0;
        const b1 = d[pos + 1];
        const b2 = d[pos + 2];
        const b3 = d[pos + 3];
        if ((b1 & 0xc0) != 0x80 or (b2 & 0xc0) != 0x80 or (b3 & 0xc0) != 0x80) return 0;
        if (b == 0xf0 and b1 < 0x90) return 0;
        if (b == 0xf4 and b1 > 0x8f) return 0;
        return 4;
    }
    return 0;
}

pub const ParseError = error{ InvalidJson, OutOfMemory };

const Parser = struct {
    alloc: Allocator,
    d: []const u8,
    pos: usize = 0,

    inline fn skipWs(self: *Parser) void {
        while (self.pos < self.d.len and isWs(self.d[self.pos])) self.pos += 1;
    }

    fn expectLit(self: *Parser, lit: []const u8) ParseError!void {
        if (self.pos + lit.len > self.d.len or !std.mem.eql(u8, self.d[self.pos .. self.pos + lit.len], lit)) {
            return error.InvalidJson;
        }
        self.pos += lit.len;
    }

    fn parseString(self: *Parser) ParseError![]u8 {
        const d = self.d;
        const n = d.len;
        if (self.pos >= n or d[self.pos] != '"') return error.InvalidJson;
        const start = self.pos + 1;
        var p = start;
        while (p < n) {
            const b = d[p];
            if (b == '"') {
                const s = try self.alloc.dupe(u8, d[start..p]);
                self.pos = p + 1;
                return s;
            }
            if (b == '\\') break;
            if (b < 0x20) return error.InvalidJson;
            if (b < 0x80) {
                p += 1;
            } else {
                const step = validUtf8Len(d, p);
                if (step == 0) return error.InvalidJson;
                p += step;
            }
        }
        if (p >= n) return error.InvalidJson;

        var out: std.ArrayListUnmanaged(u8) = .empty;
        errdefer out.deinit(self.alloc);
        try out.ensureTotalCapacity(self.alloc, (p - start) + 32);
        try out.appendSlice(self.alloc, d[start..p]);
        while (p < n) {
            const b = d[p];
            if (b == '"') {
                self.pos = p + 1;
                return try out.toOwnedSlice(self.alloc);
            }
            if (b < 0x20) return error.InvalidJson;
            if (b == '\\') {
                if (p + 1 >= n) return error.InvalidJson;
                switch (d[p + 1]) {
                    '"' => { try out.append(self.alloc, '"'); p += 2; },
                    '\\' => { try out.append(self.alloc, '\\'); p += 2; },
                    '/' => { try out.append(self.alloc, '/'); p += 2; },
                    'b' => { try out.append(self.alloc, 0x08); p += 2; },
                    'f' => { try out.append(self.alloc, 0x0c); p += 2; },
                    'n' => { try out.append(self.alloc, '\n'); p += 2; },
                    'r' => { try out.append(self.alloc, '\r'); p += 2; },
                    't' => { try out.append(self.alloc, '\t'); p += 2; },
                    'u' => {
                        const unit1 = parseHex4(d, p + 2) orelse return error.InvalidJson;
                        p += 6;
                        if (unit1 >= 0xd800 and unit1 <= 0xdbff) {
                            if (p + 6 > n or d[p] != '\\' or d[p + 1] != 'u') return error.InvalidJson;
                            const unit2 = parseHex4(d, p + 2) orelse return error.InvalidJson;
                            if (unit2 < 0xdc00 or unit2 > 0xdfff) return error.InvalidJson;
                            p += 6;
                            const cp = 0x10000 + ((unit1 - 0xd800) << 10) + (unit2 - 0xdc00);
                            try pushCpUtf8(self.alloc, &out, cp);
                        } else if (unit1 >= 0xdc00 and unit1 <= 0xdfff) {
                            return error.InvalidJson;
                        } else {
                            try pushCpUtf8(self.alloc, &out, unit1);
                        }
                    },
                    else => return error.InvalidJson,
                }
            } else if (b < 0x80) {
                const rstart = p;
                p += 1;
                while (p < n and d[p] >= 0x20 and d[p] < 0x80 and d[p] != '"' and d[p] != '\\') p += 1;
                try out.appendSlice(self.alloc, d[rstart..p]);
            } else {
                const step = validUtf8Len(d, p);
                if (step == 0) return error.InvalidJson;
                try out.appendSlice(self.alloc, d[p .. p + step]);
                p += step;
            }
        }
        return error.InvalidJson;
    }

    fn skipString(self: *Parser) ParseError!void {
        const d = self.d;
        const n = d.len;
        if (self.pos >= n or d[self.pos] != '"') return error.InvalidJson;
        var p = self.pos + 1;
        while (p < n) {
            const b = d[p];
            if (b == '"') {
                self.pos = p + 1;
                return;
            }
            if (b < 0x20) return error.InvalidJson;
            if (b == '\\') {
                if (p + 1 >= n) return error.InvalidJson;
                switch (d[p + 1]) {
                    '"', '\\', '/', 'b', 'f', 'n', 'r', 't' => p += 2,
                    'u' => {
                        const unit1 = parseHex4(d, p + 2) orelse return error.InvalidJson;
                        p += 6;
                        if (unit1 >= 0xd800 and unit1 <= 0xdbff) {
                            if (p + 6 > n or d[p] != '\\' or d[p + 1] != 'u') return error.InvalidJson;
                            const unit2 = parseHex4(d, p + 2) orelse return error.InvalidJson;
                            if (unit2 < 0xdc00 or unit2 > 0xdfff) return error.InvalidJson;
                            p += 6;
                        } else if (unit1 >= 0xdc00 and unit1 <= 0xdfff) {
                            return error.InvalidJson;
                        }
                    },
                    else => return error.InvalidJson,
                }
            } else if (b < 0x80) {
                p += 1;
            } else {
                const step = validUtf8Len(d, p);
                if (step == 0) return error.InvalidJson;
                p += step;
            }
        }
        return error.InvalidJson;
    }

    fn parseI64(self: *Parser) ParseError!i64 {
        const d = self.d;
        const n = d.len;
        var p = self.pos;
        var neg = false;
        if (p < n and d[p] == '-') {
            neg = true;
            p += 1;
        }
        if (p >= n) return error.InvalidJson;
        var acc: u64 = 0;
        if (d[p] == '0') {
            p += 1;
            if (p < n and d[p] >= '0' and d[p] <= '9') return error.InvalidJson;
        } else if (d[p] >= '1' and d[p] <= '9') {
            const max_last: u64 = if (neg) 8 else 7;
            while (p < n and d[p] >= '0' and d[p] <= '9') {
                const digit: u64 = d[p] - '0';
                if (acc > 922337203685477580 or (acc == 922337203685477580 and digit > max_last)) {
                    return error.InvalidJson;
                }
                acc = acc * 10 + digit;
                p += 1;
            }
        } else {
            return error.InvalidJson;
        }
        if (p < n and (d[p] == '.' or d[p] == 'e' or d[p] == 'E')) return error.InvalidJson;
        self.pos = p;
        return if (neg) @bitCast(@as(u64, 0) -% acc) else @bitCast(acc);
    }

    fn parseBool(self: *Parser) ParseError!bool {
        self.skipWs();
        if (self.pos >= self.d.len) return error.InvalidJson;
        if (self.d[self.pos] == 't') {
            try self.expectLit("true");
            return true;
        }
        if (self.d[self.pos] == 'f') {
            try self.expectLit("false");
            return false;
        }
        return error.InvalidJson;
    }

    fn parseValue(self: *Parser, depth: usize) ParseError!Value {
        self.skipWs();
        if (self.pos >= self.d.len) return error.InvalidJson;
        switch (self.d[self.pos]) {
            'n' => { try self.expectLit("null"); return .null_val; },
            't' => { try self.expectLit("true"); return .{ .bool_val = true }; },
            'f' => { try self.expectLit("false"); return .{ .bool_val = false }; },
            '"' => return .{ .str_val = try self.parseString() },
            '-', '0'...'9' => return .{ .int_val = try self.parseI64() },
            '[' => {
                if (depth + 1 > MAX_DEPTH) return error.InvalidJson;
                self.pos += 1;
                self.skipWs();
                var arr: std.ArrayListUnmanaged(Value) = .empty;
                errdefer {
                    for (arr.items) |*it| it.deinit(self.alloc);
                    arr.deinit(self.alloc);
                }
                if (self.pos < self.d.len and self.d[self.pos] == ']') {
                    self.pos += 1;
                    return .{ .arr_val = try arr.toOwnedSlice(self.alloc) };
                }
                while (true) {
                    try arr.append(self.alloc, try self.parseValue(depth + 1));
                    self.skipWs();
                    if (self.pos >= self.d.len) return error.InvalidJson;
                    if (self.d[self.pos] == ']') {
                        self.pos += 1;
                        return .{ .arr_val = try arr.toOwnedSlice(self.alloc) };
                    }
                    if (self.d[self.pos] != ',') return error.InvalidJson;
                    self.pos += 1;
                }
            },
            '{' => {
                if (depth + 1 > MAX_DEPTH) return error.InvalidJson;
                self.pos += 1;
                self.skipWs();
                var obj: std.ArrayListUnmanaged(Entry) = .empty;
                errdefer {
                    for (obj.items) |*e| {
                        self.alloc.free(e.key);
                        e.val.deinit(self.alloc);
                    }
                    obj.deinit(self.alloc);
                }
                if (self.pos < self.d.len and self.d[self.pos] == '}') {
                    self.pos += 1;
                    return .{ .obj_val = try obj.toOwnedSlice(self.alloc) };
                }
                while (true) {
                    {
                        self.skipWs();
                        const k = try self.parseString();
                        errdefer self.alloc.free(k);
                        self.skipWs();
                        if (self.pos >= self.d.len or self.d[self.pos] != ':') return error.InvalidJson;
                        self.pos += 1;
                        var v = try self.parseValue(depth + 1);
                        errdefer v.deinit(self.alloc);
                        try obj.append(self.alloc, .{ .key = k, .val = v });
                    }
                    self.skipWs();
                    if (self.pos >= self.d.len) return error.InvalidJson;
                    if (self.d[self.pos] == '}') {
                        self.pos += 1;
                        return .{ .obj_val = try obj.toOwnedSlice(self.alloc) };
                    }
                    if (self.d[self.pos] != ',') return error.InvalidJson;
                    self.pos += 1;
                }
            },
            else => return error.InvalidJson,
        }
    }

    fn skipValue(self: *Parser, depth: usize) ParseError!void {
        self.skipWs();
        if (self.pos >= self.d.len) return error.InvalidJson;
        switch (self.d[self.pos]) {
            'n' => try self.expectLit("null"),
            't' => try self.expectLit("true"),
            'f' => try self.expectLit("false"),
            '"' => try self.skipString(),
            '-', '0'...'9' => _ = try self.parseI64(),
            '[' => {
                if (depth + 1 > MAX_DEPTH) return error.InvalidJson;
                self.pos += 1;
                self.skipWs();
                if (self.pos < self.d.len and self.d[self.pos] == ']') { self.pos += 1; return; }
                while (true) {
                    try self.skipValue(depth + 1);
                    self.skipWs();
                    if (self.pos >= self.d.len) return error.InvalidJson;
                    if (self.d[self.pos] == ']') { self.pos += 1; return; }
                    if (self.d[self.pos] != ',') return error.InvalidJson;
                    self.pos += 1;
                }
            },
            '{' => {
                if (depth + 1 > MAX_DEPTH) return error.InvalidJson;
                self.pos += 1;
                self.skipWs();
                if (self.pos < self.d.len and self.d[self.pos] == '}') { self.pos += 1; return; }
                while (true) {
                    self.skipWs();
                    try self.skipString();
                    self.skipWs();
                    if (self.pos >= self.d.len or self.d[self.pos] != ':') return error.InvalidJson;
                    self.pos += 1;
                    try self.skipValue(depth + 1);
                    self.skipWs();
                    if (self.pos >= self.d.len) return error.InvalidJson;
                    if (self.d[self.pos] == '}') { self.pos += 1; return; }
                    if (self.d[self.pos] != ',') return error.InvalidJson;
                    self.pos += 1;
                }
            },
            else => return error.InvalidJson,
        }
    }

    fn decodeCustomer(self: *Parser, depth: usize) ParseError!Customer {
        self.skipWs();
        if (self.pos >= self.d.len or self.d[self.pos] != '{') return error.InvalidJson;
        if (depth + 1 > MAX_DEPTH) return error.InvalidJson;
        self.pos += 1;
        self.skipWs();
        if (self.pos < self.d.len and self.d[self.pos] == '}') return error.InvalidJson;

        var id: i64 = 0;
        var name: ?[]u8 = null;
        var email: ?[]u8 = null;
        var mask: u32 = 0;
        errdefer {
            if (name) |s| self.alloc.free(s);
            if (email) |s| self.alloc.free(s);
        }
        while (true) {
            self.skipWs();
            const k = try self.parseString();
            defer self.alloc.free(k);
            self.skipWs();
            if (self.pos >= self.d.len or self.d[self.pos] != ':') return error.InvalidJson;
            self.pos += 1;
            self.skipWs();
            if (std.mem.eql(u8, k, "id")) {
                id = try self.parseI64();
                mask |= 1;
            } else if (std.mem.eql(u8, k, "name")) {
                const s = try self.parseString();
                if (name) |old| self.alloc.free(old);
                name = s;
                mask |= 2;
            } else if (std.mem.eql(u8, k, "email")) {
                const s = try self.parseString();
                if (email) |old| self.alloc.free(old);
                email = s;
                mask |= 4;
            } else {
                try self.skipValue(depth + 1);
            }
            self.skipWs();
            if (self.pos >= self.d.len) return error.InvalidJson;
            if (self.d[self.pos] == '}') {
                self.pos += 1;
                if (mask != 7) return error.InvalidJson;
                return .{ .id = id, .name = name.?, .email = email.? };
            }
            if (self.d[self.pos] != ',') return error.InvalidJson;
            self.pos += 1;
        }
    }

    fn decodeItem(self: *Parser, depth: usize) ParseError!Item {
        self.skipWs();
        if (self.pos >= self.d.len or self.d[self.pos] != '{') return error.InvalidJson;
        if (depth + 1 > MAX_DEPTH) return error.InvalidJson;
        self.pos += 1;
        self.skipWs();
        if (self.pos < self.d.len and self.d[self.pos] == '}') return error.InvalidJson;

        var sku: ?[]u8 = null;
        var title: ?[]u8 = null;
        var qty: i64 = 0;
        var unit_price: i64 = 0;
        var mask: u32 = 0;
        errdefer {
            if (sku) |s| self.alloc.free(s);
            if (title) |s| self.alloc.free(s);
        }
        while (true) {
            self.skipWs();
            const k = try self.parseString();
            defer self.alloc.free(k);
            self.skipWs();
            if (self.pos >= self.d.len or self.d[self.pos] != ':') return error.InvalidJson;
            self.pos += 1;
            self.skipWs();
            if (std.mem.eql(u8, k, "sku")) {
                const s = try self.parseString();
                if (sku) |old| self.alloc.free(old);
                sku = s;
                mask |= 1;
            } else if (std.mem.eql(u8, k, "title")) {
                const s = try self.parseString();
                if (title) |old| self.alloc.free(old);
                title = s;
                mask |= 2;
            } else if (std.mem.eql(u8, k, "qty")) {
                qty = try self.parseI64();
                mask |= 4;
            } else if (std.mem.eql(u8, k, "unit_price")) {
                unit_price = try self.parseI64();
                mask |= 8;
            } else {
                try self.skipValue(depth + 1);
            }
            self.skipWs();
            if (self.pos >= self.d.len) return error.InvalidJson;
            if (self.d[self.pos] == '}') {
                self.pos += 1;
                if (mask != 15) return error.InvalidJson;
                return .{ .sku = sku.?, .title = title.?, .qty = qty, .unit_price = unit_price };
            }
            if (self.d[self.pos] != ',') return error.InvalidJson;
            self.pos += 1;
        }
    }

    fn decodeItems(self: *Parser, depth: usize) ParseError![]Item {
        self.skipWs();
        if (self.pos >= self.d.len or self.d[self.pos] != '[') return error.InvalidJson;
        if (depth + 1 > MAX_DEPTH) return error.InvalidJson;
        self.pos += 1;
        self.skipWs();
        var items: std.ArrayListUnmanaged(Item) = .empty;
        errdefer {
            for (items.items) |*it| it.deinit(self.alloc);
            items.deinit(self.alloc);
        }
        if (self.pos < self.d.len and self.d[self.pos] == ']') {
            self.pos += 1;
            return try items.toOwnedSlice(self.alloc);
        }
        while (true) {
            try items.append(self.alloc, try self.decodeItem(depth + 1));
            self.skipWs();
            if (self.pos >= self.d.len) return error.InvalidJson;
            if (self.d[self.pos] == ']') {
                self.pos += 1;
                return try items.toOwnedSlice(self.alloc);
            }
            if (self.d[self.pos] != ',') return error.InvalidJson;
            self.pos += 1;
        }
    }

    fn decodeTags(self: *Parser, depth: usize) ParseError![][]u8 {
        self.skipWs();
        if (self.pos >= self.d.len or self.d[self.pos] != '[') return error.InvalidJson;
        if (depth + 1 > MAX_DEPTH) return error.InvalidJson;
        self.pos += 1;
        self.skipWs();
        var tags: std.ArrayListUnmanaged([]u8) = .empty;
        errdefer {
            for (tags.items) |t| self.alloc.free(t);
            tags.deinit(self.alloc);
        }
        if (self.pos < self.d.len and self.d[self.pos] == ']') {
            self.pos += 1;
            return try tags.toOwnedSlice(self.alloc);
        }
        while (true) {
            self.skipWs();
            try tags.append(self.alloc, try self.parseString());
            self.skipWs();
            if (self.pos >= self.d.len) return error.InvalidJson;
            if (self.d[self.pos] == ']') {
                self.pos += 1;
                return try tags.toOwnedSlice(self.alloc);
            }
            if (self.d[self.pos] != ',') return error.InvalidJson;
            self.pos += 1;
        }
    }

    fn decodeOrder(self: *Parser, depth: usize) ParseError!Order {
        self.skipWs();
        if (self.pos >= self.d.len or self.d[self.pos] != '{') return error.InvalidJson;
        if (depth + 1 > MAX_DEPTH) return error.InvalidJson;
        self.pos += 1;
        self.skipWs();
        if (self.pos < self.d.len and self.d[self.pos] == '}') return error.InvalidJson;

        var id: i64 = 0;
        var customer: ?Customer = null;
        var items: ?[]Item = null;
        var status: ?[]u8 = null;
        var note: ?[]u8 = null;
        var created_at: i64 = 0;
        var paid: bool = false;
        var coupon: ?[]u8 = null;
        var tags: ?[][]u8 = null;
        var mask: u32 = 0;
        errdefer {
            if (customer) |*c| c.deinit(self.alloc);
            if (items) |its| {
                for (its) |*it| it.deinit(self.alloc);
                self.alloc.free(its);
            }
            if (status) |s| self.alloc.free(s);
            if (note) |s| self.alloc.free(s);
            if (coupon) |s| self.alloc.free(s);
            if (tags) |ts| {
                for (ts) |t| self.alloc.free(t);
                self.alloc.free(ts);
            }
        }
        while (true) {
            self.skipWs();
            const k = try self.parseString();
            defer self.alloc.free(k);
            self.skipWs();
            if (self.pos >= self.d.len or self.d[self.pos] != ':') return error.InvalidJson;
            self.pos += 1;
            self.skipWs();
            if (std.mem.eql(u8, k, "id")) {
                id = try self.parseI64();
                mask |= 1;
            } else if (std.mem.eql(u8, k, "customer")) {
                const c = try self.decodeCustomer(depth + 1);
                if (customer) |*old| old.deinit(self.alloc);
                customer = c;
                mask |= 2;
            } else if (std.mem.eql(u8, k, "items")) {
                const its = try self.decodeItems(depth + 1);
                if (items) |old| {
                    for (old) |*it| it.deinit(self.alloc);
                    self.alloc.free(old);
                }
                items = its;
                mask |= 4;
            } else if (std.mem.eql(u8, k, "status")) {
                const s = try self.parseString();
                if (status) |old| self.alloc.free(old);
                status = s;
                mask |= 8;
            } else if (std.mem.eql(u8, k, "note")) {
                const s = try self.parseString();
                if (note) |old| self.alloc.free(old);
                note = s;
                mask |= 16;
            } else if (std.mem.eql(u8, k, "created_at")) {
                created_at = try self.parseI64();
                mask |= 32;
            } else if (std.mem.eql(u8, k, "paid")) {
                paid = try self.parseBool();
                mask |= 64;
            } else if (std.mem.eql(u8, k, "coupon")) {
                if (self.pos < self.d.len and self.d[self.pos] == 'n') {
                    try self.expectLit("null");
                    if (coupon) |old| self.alloc.free(old);
                    coupon = null;
                } else {
                    const s = try self.parseString();
                    if (coupon) |old| self.alloc.free(old);
                    coupon = s;
                }
                mask |= 128;
            } else if (std.mem.eql(u8, k, "tags")) {
                const ts = try self.decodeTags(depth + 1);
                if (tags) |old| {
                    for (old) |t| self.alloc.free(t);
                    self.alloc.free(old);
                }
                tags = ts;
                mask |= 256;
            } else {
                try self.skipValue(depth + 1);
            }
            self.skipWs();
            if (self.pos >= self.d.len) return error.InvalidJson;
            if (self.d[self.pos] == '}') {
                self.pos += 1;
                if (mask != 511) return error.InvalidJson;
                return .{
                    .id = id,
                    .customer = customer.?,
                    .items = items.?,
                    .status = status.?,
                    .note = note.?,
                    .created_at = created_at,
                    .paid = paid,
                    .coupon = coupon,
                    .tags = tags.?,
                };
            }
            if (self.d[self.pos] != ',') return error.InvalidJson;
            self.pos += 1;
        }
    }
};

pub fn parse(alloc: Allocator, data: []const u8) ParseError!Value {
    var p = Parser{ .alloc = alloc, .d = data };
    var v = try p.parseValue(0);
    errdefer v.deinit(alloc);
    p.skipWs();
    if (p.pos != data.len) return error.InvalidJson;
    return v;
}

pub fn decodeOrders(alloc: Allocator, data: []const u8) ParseError![]Order {
    var p = Parser{ .alloc = alloc, .d = data };
    p.skipWs();
    if (p.pos >= data.len or data[p.pos] != '[') return error.InvalidJson;
    p.pos += 1;
    p.skipWs();
    var orders: std.ArrayListUnmanaged(Order) = .empty;
    errdefer {
        for (orders.items) |*o| o.deinit(alloc);
        orders.deinit(alloc);
    }
    if (p.pos < data.len and data[p.pos] == ']') {
        p.pos += 1;
        p.skipWs();
        if (p.pos != data.len) return error.InvalidJson;
        return try orders.toOwnedSlice(alloc);
    }
    while (true) {
        try orders.append(alloc, try p.decodeOrder(1));
        p.skipWs();
        if (p.pos >= data.len) return error.InvalidJson;
        if (data[p.pos] == ']') {
            p.pos += 1;
            p.skipWs();
            if (p.pos != data.len) return error.InvalidJson;
            return try orders.toOwnedSlice(alloc);
        }
        if (data[p.pos] != ',') return error.InvalidJson;
        p.pos += 1;
    }
}

fn encodeI64(alloc: Allocator, out: *std.ArrayListUnmanaged(u8), v: i64) !void {
    if (v == 0) {
        try out.append(alloc, '0');
        return;
    }
    var mag: u64 = undefined;
    if (v < 0) {
        try out.append(alloc, '-');
        mag = @as(u64, 0) -% @as(u64, @bitCast(v));
    } else {
        mag = @bitCast(v);
    }
    var tmp: [20]u8 = undefined;
    var n: usize = 0;
    while (mag > 0) {
        tmp[n] = @intCast('0' + (mag % 10));
        mag /= 10;
        n += 1;
    }
    while (n > 0) {
        n -= 1;
        try out.append(alloc, tmp[n]);
    }
}

fn encodeStr(alloc: Allocator, out: *std.ArrayListUnmanaged(u8), s: []const u8) !void {
    const hex = "0123456789abcdef";
    try out.append(alloc, '"');
    var run: usize = 0;
    for (s, 0..) |b, i| {
        if (b == '"' or b == '\\' or b < 0x20) {
            if (i > run) try out.appendSlice(alloc, s[run..i]);
            switch (b) {
                '"' => try out.appendSlice(alloc, "\\\""),
                '\\' => try out.appendSlice(alloc, "\\\\"),
                0x08 => try out.appendSlice(alloc, "\\b"),
                0x0c => try out.appendSlice(alloc, "\\f"),
                '\n' => try out.appendSlice(alloc, "\\n"),
                '\r' => try out.appendSlice(alloc, "\\r"),
                '\t' => try out.appendSlice(alloc, "\\t"),
                else => try out.appendSlice(alloc, &[_]u8{ '\\', 'u', '0', '0', hex[b >> 4], hex[b & 0xf] }),
            }
            run = i + 1;
        }
    }
    if (s.len > run) try out.appendSlice(alloc, s[run..]);
    try out.append(alloc, '"');
}

pub fn encodeValueInto(alloc: Allocator, out: *std.ArrayListUnmanaged(u8), v: *const Value) !void {
    switch (v.*) {
        .null_val => try out.appendSlice(alloc, "null"),
        .bool_val => |b| try out.appendSlice(alloc, if (b) "true" else "false"),
        .int_val => |n| try encodeI64(alloc, out, n),
        .str_val => |s| try encodeStr(alloc, out, s),
        .arr_val => |items| {
            try out.append(alloc, '[');
            for (items, 0..) |*it, i| {
                if (i > 0) try out.append(alloc, ',');
                try encodeValueInto(alloc, out, it);
            }
            try out.append(alloc, ']');
        },
        .obj_val => |entries| {
            try out.append(alloc, '{');
            for (entries, 0..) |*e, i| {
                if (i > 0) try out.append(alloc, ',');
                try encodeStr(alloc, out, e.key);
                try out.append(alloc, ':');
                try encodeValueInto(alloc, out, &e.val);
            }
            try out.append(alloc, '}');
        },
    }
}

pub fn encodeOrders(alloc: Allocator, orders: []const Order) ![]u8 {
    var out: std.ArrayListUnmanaged(u8) = .empty;
    errdefer out.deinit(alloc);
    try out.ensureTotalCapacity(alloc, orders.len * 460 + 16);
    try out.append(alloc, '[');
    for (orders, 0..) |*o, i| {
        if (i > 0) try out.append(alloc, ',');
        try out.appendSlice(alloc, "{\"id\":");
        try encodeI64(alloc, &out, o.id);
        try out.appendSlice(alloc, ",\"customer\":{\"id\":");
        try encodeI64(alloc, &out, o.customer.id);
        try out.appendSlice(alloc, ",\"name\":");
        try encodeStr(alloc, &out, o.customer.name);
        try out.appendSlice(alloc, ",\"email\":");
        try encodeStr(alloc, &out, o.customer.email);
        try out.appendSlice(alloc, "},\"items\":[");
        for (o.items, 0..) |*it, j| {
            if (j > 0) try out.append(alloc, ',');
            try out.appendSlice(alloc, "{\"sku\":");
            try encodeStr(alloc, &out, it.sku);
            try out.appendSlice(alloc, ",\"title\":");
            try encodeStr(alloc, &out, it.title);
            try out.appendSlice(alloc, ",\"qty\":");
            try encodeI64(alloc, &out, it.qty);
            try out.appendSlice(alloc, ",\"unit_price\":");
            try encodeI64(alloc, &out, it.unit_price);
            try out.append(alloc, '}');
        }
        try out.appendSlice(alloc, "],\"status\":");
        try encodeStr(alloc, &out, o.status);
        try out.appendSlice(alloc, ",\"note\":");
        try encodeStr(alloc, &out, o.note);
        try out.appendSlice(alloc, ",\"created_at\":");
        try encodeI64(alloc, &out, o.created_at);
        try out.appendSlice(alloc, ",\"paid\":");
        try out.appendSlice(alloc, if (o.paid) "true" else "false");
        try out.appendSlice(alloc, ",\"coupon\":");
        if (o.coupon) |c| {
            try encodeStr(alloc, &out, c);
        } else {
            try out.appendSlice(alloc, "null");
        }
        try out.appendSlice(alloc, ",\"tags\":[");
        for (o.tags, 0..) |t, j| {
            if (j > 0) try out.append(alloc, ',');
            try encodeStr(alloc, &out, t);
        }
        try out.appendSlice(alloc, "]}");
    }
    try out.append(alloc, ']');
    return try out.toOwnedSlice(alloc);
}

fn hashValueWalk(v: *const Value, nodes: *usize, h: *u32) void {
    nodes.* += 1;
    switch (v.*) {
        .null_val => h.* = fnv1aStep(h.*, 1),
        .bool_val => |b| h.* = fnv1aStep(h.*, if (b) 3 else 2),
        .int_val => |n| {
            h.* = fnv1aStep(h.*, 4);
            h.* = fnv1aI64(h.*, n);
        },
        .str_val => |s| {
            h.* = fnv1aStep(h.*, 5);
            h.* = fnv1aBytes(h.*, s);
        },
        .arr_val => |items| {
            h.* = fnv1aStep(h.*, 6);
            h.* = fnv1aStep(h.*, @truncate(items.len));
            for (items) |*it| hashValueWalk(it, nodes, h);
        },
        .obj_val => |entries| {
            h.* = fnv1aStep(h.*, 7);
            h.* = fnv1aStep(h.*, @truncate(entries.len));
            for (entries) |*e| {
                h.* = fnv1aBytes(h.*, e.key);
                hashValueWalk(&e.val, nodes, h);
            }
        },
    }
}

pub fn hashValue(v: *const Value) struct { nodes: usize, checksum: u32 } {
    var nodes: usize = 0;
    var h: u32 = FNV_OFFSET;
    hashValueWalk(v, &nodes, &h);
    return .{ .nodes = nodes, .checksum = h };
}

pub fn hashOrders(orders: []const Order) u32 {
    var h = fnv1aStep(FNV_OFFSET, @truncate(orders.len));
    for (orders) |*o| {
        h = fnv1aI64(h, o.id);
        h = fnv1aI64(h, o.customer.id);
        h = fnv1aBytes(h, o.customer.name);
        h = fnv1aBytes(h, o.customer.email);
        h = fnv1aStep(h, @truncate(o.items.len));
        for (o.items) |*it| {
            h = fnv1aBytes(h, it.sku);
            h = fnv1aBytes(h, it.title);
            h = fnv1aI64(h, it.qty);
            h = fnv1aI64(h, it.unit_price);
        }
        h = fnv1aBytes(h, o.status);
        h = fnv1aBytes(h, o.note);
        h = fnv1aI64(h, o.created_at);
        h = fnv1aStep(h, if (o.paid) 1 else 0);
        if (o.coupon) |c| {
            h = fnv1aStep(h, 1);
            h = fnv1aBytes(h, c);
        } else {
            h = fnv1aStep(h, 0);
        }
        h = fnv1aStep(h, @truncate(o.tags.len));
        for (o.tags) |t| h = fnv1aBytes(h, t);
    }
    return h;
}

pub fn hashBytes(bs: []const u8) u32 {
    return fnv1aBytes(FNV_OFFSET, bs);
}
