//! The general call: open a call from request JSON and read its results as JSON.
const std = @import("std");
const c = @import("c");
const native = @import("native.zig");
const d = @import("diagnostic.zig");

/// The calls a `tt.Cancel` stops. Shared by the token, every client opened with it and
/// every call those clients open; the last of them to finish frees it.
pub const Watch = struct {
    references: std.atomic.Value(usize) = .init(1),
    lock: std.atomic.Mutex = .unlocked,
    cancelled: bool = false,
    calls: std.ArrayList(*c.thinkthen_general) = .empty,
    const allocator = std.heap.c_allocator;

    pub fn create() error{OutOfMemory}!*Watch {
        const watch = try allocator.create(Watch);
        watch.* = .{};
        return watch;
    }
    pub fn retain(self: *Watch) *Watch {
        _ = self.references.fetchAdd(1, .monotonic);
        return self;
    }
    pub fn release(self: *Watch) void {
        if (self.references.fetchSub(1, .acq_rel) != 1) return;
        self.calls.deinit(allocator);
        allocator.destroy(self);
    }
    fn hold(self: *Watch) void {
        while (!self.lock.tryLock()) std.atomic.spinLoopHint();
    }
    /// Stop every call it watches now, and every call that starts later.
    pub fn cancel(self: *Watch) void {
        self.hold();
        defer self.lock.unlock();
        self.cancelled = true;
        // Cancelling returns at once, so holding the lock here blocks no thread for long.
        for (self.calls.items) |call| native.function("thinkthen_general_cancel")(call);
    }
    fn add(self: *Watch, call: *c.thinkthen_general) error{OutOfMemory}!void {
        self.hold();
        defer self.lock.unlock();
        if (self.cancelled) return native.function("thinkthen_general_cancel")(call);
        try self.calls.append(allocator, call);
    }
    fn remove(self: *Watch, call: *c.thinkthen_general) void {
        self.hold();
        defer self.lock.unlock();
        for (self.calls.items, 0..) |item, index| if (item == call) {
            _ = self.calls.swapRemove(index);
            return;
        };
    }
};

/// One step of a call: a result, a request for the next record, or the end.
pub const Step = union(enum) { result: []const u8, needs_input, end };

/// One open general call. The core owns each result's bytes until the next step or `deinit`.
pub const Stream = struct {
    handle: ?*c.thinkthen_general = null,
    watch: ?*Watch = null,
    result: c.thinkthen_buffer = .{},

    pub fn open(client: ?*c.thinkthen_client, watch: ?*Watch, request: []const u8, diag: ?*d.Diagnostic) (d.FailureError || error{OutOfMemory})!Stream {
        try d.ready(diag);
        var handle: ?*c.thinkthen_general = null;
        var err: c.thinkthen_buffer = .{};
        if (native.function("thinkthen_general_open")(client, request.ptr, request.len, &handle, &err) != c.THINKTHEN_OK) return d.raise(&err, diag);
        var stream: Stream = .{ .handle = handle };
        errdefer stream.deinit();
        if (watch) |shared| {
            try shared.add(handle.?);
            stream.watch = shared.retain();
        }
        return stream;
    }
    /// The next step, or null with the library's error JSON in err.
    fn advance(self: *Stream, err: *c.thinkthen_buffer) ?Step {
        native.function("thinkthen_buffer_free")(&self.result);
        const status = native.function("thinkthen_general_next")(self.handle, &self.result, err);
        if (status == c.THINKTHEN_OK) return .{ .result = d.bytes(self.result) };
        if (status == c.THINKTHEN_NEEDS_INPUT) return .needs_input;
        if (status == c.THINKTHEN_END) return .end;
        return null;
    }
    /// The next step. A result's bytes last until the next step or `deinit`.
    pub fn next(self: *Stream, diag: ?*d.Diagnostic) (d.FailureError || error{OutOfMemory})!Step {
        var err: c.thinkthen_buffer = .{};
        return self.advance(&err) orelse d.raise(&err, diag);
    }
    /// How many records, from the first, the call no longer needs: read it after every step.
    pub fn settled(self: *const Stream) u64 {
        return native.function("thinkthen_general_settled")(self.handle);
    }
    /// Send one record as one JSON value. Bytes that are not JSON fail in their own row.
    pub fn send(self: *Stream, record: []const u8, diag: ?*d.Diagnostic) (d.FailureError || error{OutOfMemory})!void {
        var err: c.thinkthen_buffer = .{};
        if (native.function("thinkthen_general_send")(self.handle, record.ptr, record.len, &err) != c.THINKTHEN_OK) return d.raise(&err, diag);
    }
    pub fn end(self: *Stream) void {
        native.function("thinkthen_general_end_input")(self.handle);
    }
    pub fn cancel(self: *const Stream) void {
        if (self.handle) |handle| native.function("thinkthen_general_cancel")(handle);
    }
    /// Stop the call and free it and its last result; it never waits for the call's thread.
    /// Safe to repeat.
    pub fn deinit(self: *Stream) void {
        // A stream that never opened holds nothing, and the library may not be loaded.
        const handle = self.handle orelse return;
        if (self.watch) |watch| {
            watch.remove(handle);
            watch.release();
        }
        native.function("thinkthen_general_free")(handle);
        native.function("thinkthen_buffer_free")(&self.result);
        self.* = .{};
    }
};

/// A call of any operation, opened from its request JSON with `client.call`.
pub const General = struct {
    stream: Stream,
    /// Each result as the library's JSON, or null after the last.
    /// The bytes belong to the library until the next `next` or `deinit`, which free them;
    /// copy them to keep them longer. Records go in the request.
    pub fn next(self: *General, diag: ?*d.Diagnostic) d.Error!?[]const u8 {
        d.clear(diag);
        while (true) switch (try self.stream.next(diag)) {
            .result => |bytes| return bytes,
            .needs_input => self.stream.end(),
            .end => return null,
        };
    }
    /// Ask the call to stop from any thread; the next `next` returns `error.Cancelled`.
    pub fn cancel(self: *const General) void {
        self.stream.cancel();
    }
    /// Stop the call and free it and its last result. Safe to call twice.
    pub fn deinit(self: *General) void {
        self.stream.deinit();
    }
};
