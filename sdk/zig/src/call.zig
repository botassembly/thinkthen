const std = @import("std");
const c = @import("c");
const g = @import("general.zig");
const d = @import("diagnostic.zig");
const t = @import("types.zig");
const r = @import("result.zig");
const A = std.mem.Allocator;
pub fn RecordType(comptime Collection: type) type {
    if (Collection == t.Input) return t.Record;
    const info = @typeInfo(Collection);
    return switch (info) {
        .pointer => |p| if (p.size == .slice) p.child else switch (@typeInfo(p.child)) {
            .array => |a| a.child,
            else => @compileError("All calls take a slice or an array of records"),
        },
        .array => |a| a.child,
        else => @compileError("All calls take a slice or an array of records"),
    };
}
pub fn singleType(comptime T: type) type {
    if (T == t.Record) return T;
    switch (@typeInfo(T)) {
        .array => @compileError("one-record calls refuse arrays; use the All form"),
        .pointer => |p| switch (p.size) {
            .slice => if (p.child == u8) return []const u8 else @compileError("one-record calls refuse slices of records; use the All form"),
            .one => switch (@typeInfo(p.child)) {
                .array => |a| if (a.child == u8) return []const u8 else @compileError("one-record calls refuse arrays; use the All form"),
                else => {},
            },
            else => {},
        },
        else => {},
    }
    return T;
}
/// Write one record as the general call reads it: text is a JSON string, `.json` is sent as
/// it is, and missing is null. Text that is not UTF-8 is sent as it is and fails in its own row.
fn encode(scratch: A, value: anytype) error{OutOfMemory}![]const u8 {
    const T = @TypeOf(value);
    const record: t.Record = if (T == t.Record) value else if (comptime singleType(T) == []const u8) .{ .text = value } else return std.json.Stringify.valueAlloc(scratch, value, .{});
    return switch (record) {
        .text => |text| if (std.unicode.utf8ValidateSlice(text)) try std.json.Stringify.valueAlloc(scratch, text, .{}) else text,
        .json => |json| json,
        .missing => "null",
    };
}
/// Each record as JSON, or null when one is not JSON and must fail in its own row,
/// which only a record sent alone can do.
fn encodeAll(scratch: A, records: anytype) error{OutOfMemory}!?[]const []const u8 {
    const encoded = try scratch.alloc([]const u8, records.len);
    for (records, encoded) |record, *slot| {
        slot.* = try encode(scratch, record);
        if (!try std.json.validate(scratch, slot.*)) return null;
    }
    return encoded;
}
/// Whether every bar the question holds, and each of an annotate form's entries, is a number
/// JSON can carry.
fn finite(question: anytype) bool {
    const Q = @TypeOf(question);
    if (@hasField(Q, "entries") and @typeInfo(@TypeOf(question.entries)) == .@"struct") {
        inline for (@typeInfo(@TypeOf(question.entries)).@"struct".field_names) |name| {
            if (!finite(@field(question.entries, name))) return false;
        }
        return true;
    }
    if (!@hasField(Q, "threshold")) return true;
    if (@TypeOf(question.threshold) == void) return true;
    const threshold = question.threshold orelse return true;
    return switch (@TypeOf(threshold)) {
        t.Cut => std.math.isFinite(threshold.value),
        t.Threshold => switch (threshold) {
            .value => |value| std.math.isFinite(value),
            .bounds => |bounds| std.math.isFinite(bounds.low) and std.math.isFinite(bounds.high),
        },
        else => true,
    };
}
/// The ask request for a question, with the records the caller holds when they are all JSON.
fn request(scratch: A, question: anytype, records: ?[]const []const u8) error{OutOfMemory}![]const u8 {
    var out: std.Io.Writer.Allocating = .init(scratch);
    var w: std.json.Stringify = .{ .writer = &out.writer, .options = .{ .emit_null_optional_fields = false } };
    write(&w, question, records) catch return error.OutOfMemory;
    return out.written();
}
fn write(w: *std.json.Stringify, question: anytype, records: ?[]const []const u8) std.json.Stringify.Error!void {
    try w.beginObject();
    try w.objectField("operation");
    try w.write("ask");
    try w.objectField("question");
    try w.write(question);
    if (question.name) |name| {
        try w.objectField("name");
        try w.write(name);
    }
    // A filter's failed rows come too, each in its place, so every read settles the records
    // before it; the layer shows only the kept ones.
    if (@TypeOf(question).function == .filter) {
        try w.objectField("kept_and_failed");
        try w.write(true);
    }
    if (records) |items| {
        try w.objectField("records");
        try w.beginArray();
        for (items) |item| try w.print("{s}", .{item});
        try w.endArray();
    }
    try w.endObject();
}
pub fn open(client: ?*c.thinkthen_client, watch: ?*g.Watch, allocator: A, question: anytype, records: anytype, diag: ?*d.Diagnostic) d.Error!Call(@TypeOf(question), RecordType(@TypeOf(records))) {
    d.clear(diag);
    if (client == null) return d.layer("usage.closed", diag);
    // JSON has no infinite or NaN number, so the library words this refusal for its site.
    if (!finite(question)) return d.layerSite("usage.threshold", "nonfinite_threshold", null, diag);
    const Q = @TypeOf(question);
    const T = RecordType(@TypeOf(records));
    var call: Call(Q, T) = .{ .allocator = allocator, .records = &.{}, .rows = .init(allocator), .retained = .init(allocator), .owned = .init(allocator), .scratch = .init(allocator) };
    errdefer call.deinit();
    if (comptime @TypeOf(records) == t.Input) {
        switch (records) {
            .source => |source| call.source = source,
            .records => |items| call.records = items,
            .texts => |texts| {
                const items = try call.owned.allocator().alloc(T, texts.len);
                for (texts, items) |text, *item| item.* = .{ .text = text };
                call.records = items;
            },
            .json_lines => |text| {
                var items: std.ArrayList(T) = .empty;
                var lines = std.mem.splitScalar(u8, text, '\n');
                while (lines.next()) |line| if (std.mem.trim(u8, line, " \t\r").len != 0) {
                    try items.append(call.owned.allocator(), .{ .json = line });
                };
                call.records = try items.toOwnedSlice(call.owned.allocator());
            },
        }
    } else call.records = records;
    // Records already in hand go in the request, so the library batches them as a whole
    // collection; a source's records, or any that are not JSON, follow one at a time.
    const held = if (call.source == null) try encodeAll(call.scratch.allocator(), call.records) else null;
    const text = try request(call.scratch.allocator(), question, held);
    call.stream = try g.Stream.open(client, watch, text, diag);
    if (held != null) call.sent = call.records.len;
    return call;
}
fn parse(arena: A, bytes: []const u8, diag: ?*d.Diagnostic) d.Error!std.json.Value {
    return std.json.parseFromSliceLeaky(std.json.Value, arena, bytes, .{ .allocate = .alloc_always, .parse_numbers = false }) catch |failure|
        return if (failure == error.OutOfMemory) error.OutOfMemory else d.incompatible(diag);
}
fn isFailed(value: std.json.Value) bool {
    if (value != .object) return false;
    const status = value.object.get("status") orelse return false;
    return status == .string and std.mem.eql(u8, status.string, "failed");
}
fn position(value: std.json.Value) ?u64 {
    if (value != .object) return null;
    return switch (value.object.get("position") orelse return null) {
        .integer => |number| std.math.cast(u64, number),
        .number_string => |number| std.fmt.parseInt(u64, number, 10) catch null,
        else => null,
    };
}
pub fn Call(comptime Q: type, comptime T: type) type {
    return struct {
        allocator: A,
        stream: g.Stream = .{},
        records: []const T,
        rows: std.heap.ArenaAllocator,
        owned: std.heap.ArenaAllocator,
        scratch: std.heap.ArenaAllocator,
        source: ?t.RecordSource = null,
        source_ended: bool = false,
        sent: u64 = 0,
        /// A copy of each record sent from a source, by position, until the call settles it.
        pending: std.AutoHashMapUnmanaged(u64, t.Record) = .empty,
        /// The copies at or below this position are freed or taken by their rows.
        freed: u64 = 0,
        retained: std.heap.ArenaAllocator,
        failures: std.ArrayList(r.Row(Q, T)) = .empty,
        done: bool = false,
        const Self = @This();
        const Item = if (Q.function == .filter) T else r.Row(Q, T);
        pub fn cancel(self: *const Self) void {
            self.stream.cancel();
        }
        pub fn deinit(self: *Self) void {
            self.stream.deinit();
            self.done = true;
            self.failures.deinit(self.allocator);
            self.rows.deinit();
            self.retained.deinit();
            self.owned.deinit();
            self.scratch.deinit();
            var items = self.pending.valueIterator();
            while (items.next()) |item| item.free(self.allocator);
            self.pending.deinit(self.allocator);
        }
        pub fn failed(self: *const Self) []const r.Row(Q, T) {
            if (Q.function != .filter) @compileError("failed reads filter failures");
            return self.failures.items;
        }
        pub fn next(self: *Self, diag: ?*d.Diagnostic) d.Error!?Item {
            _ = self.rows.reset(.retain_capacity);
            return self.nextInto(self.rows.allocator(), diag);
        }
        pub fn nextInto(self: *Self, arena: A, diag: ?*d.Diagnostic) d.Error!?Item {
            d.clear(diag);
            if (self.done) return null;
            errdefer {
                self.cancel();
                self.done = true;
            }
            while (true) {
                // A filter ends with one error after its kept records, Failed for failed records.
                const step = self.stream.next(diag) catch |failure| {
                    return if (Q.function == .filter and self.failures.items.len > 0) error.Failed else failure;
                };
                // Each read settles the records the call no longer needs; a row takes its own first.
                const settled = self.stream.settled();
                switch (step) {
                    .needs_input => {
                        self.free(settled);
                        try self.feed(diag);
                    },
                    .end => {
                        self.done = true;
                        return null;
                    },
                    .result => |bytes| {
                        _ = self.scratch.reset(.retain_capacity);
                        // A kept filter row gives back its record; the row itself is not kept.
                        const into = if (Q.function == .filter) self.scratch.allocator() else arena;
                        const value = try parse(into, bytes, diag);
                        defer self.free(settled);
                        if (Q.function != .filter) return try self.decode(arena, bytes, value, diag);
                        if (!isFailed(value)) return try self.original(arena, value, diag);
                        // A failed record waits, with its row, for the error after the kept ones. The
                        // row is saved without the "kept" the general call adds to a filter's rows.
                        var row = try parse(self.retained.allocator(), bytes, diag);
                        _ = row.object.orderedRemove("kept");
                        try self.failures.append(self.allocator, try self.decode(self.retained.allocator(), null, row, diag));
                    },
                }
            }
        }
        /// Free the copies of the records at or below settled.
        fn free(self: *Self, settled: u64) void {
            while (self.freed < settled) {
                self.freed += 1;
                if (self.pending.fetchRemove(self.freed)) |entry| entry.value.free(self.allocator);
            }
        }
        /// Send the next record, or say there are no more.
        fn feed(self: *Self, diag: ?*d.Diagnostic) d.Error!void {
            _ = self.scratch.reset(.retain_capacity);
            if (self.source) |source| {
                if (self.source_ended) return error.Internal;
                const next_record = try source.nextFn(source.context);
                const record = next_record orelse {
                    self.stream.end();
                    self.source_ended = true;
                    return;
                };
                self.sent += 1;
                const copy = try record.copy(self.allocator);
                self.pending.put(self.allocator, self.sent, copy) catch |failure| {
                    copy.free(self.allocator);
                    return failure;
                };
                return self.stream.send(try encode(self.scratch.allocator(), record), diag);
            }
            if (self.sent == self.records.len) return self.stream.end();
            const record = self.records[@intCast(self.sent)];
            self.sent += 1;
            return self.stream.send(try encode(self.scratch.allocator(), record), diag);
        }
        /// The caller's record for a row, by its position. A record from a source is copied into arena.
        fn original(self: *Self, arena: A, value: std.json.Value, diag: ?*d.Diagnostic) d.Error!T {
            const at = position(value) orelse return d.incompatible(diag);
            if (comptime T == t.Record) if (self.source != null) {
                const entry = self.pending.fetchRemove(at) orelse return d.incompatible(diag);
                defer entry.value.free(self.allocator);
                return entry.value.copy(arena);
            };
            if (at == 0 or at > self.records.len) return d.incompatible(diag);
            return self.records[@intCast(at - 1)];
        }
        fn decode(self: *Self, arena: A, raw: ?[]const u8, value: std.json.Value, diag: ?*d.Diagnostic) d.Error!r.Row(Q, T) {
            const item = try self.original(arena, value, diag);
            return r.take(Q, T, arena, raw, value, item) catch |failure| {
                if (failure == error.OutOfMemory) return error.OutOfMemory;
                return d.incompatible(diag);
            };
        }
    };
}
