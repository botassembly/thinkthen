const std = @import("std");
const c = @import("c");
const native = @import("native.zig");
/// Errors a failed engine operation or failed record can return, one for each class of error.
/// The Diagnostic holds the exact code.
pub const FailureError = error{
    /// The caller's mistake: fix the question, the arguments or the input.
    Usage,
    /// A set-up problem: the key, the library or the local machine.
    Setup,
    /// The backend failed, refused or answered badly for the whole call.
    Backend,
    /// A record could not be judged.
    Failed,
    /// The call was cancelled.
    Cancelled,
    /// A fault in ThinkThen.
    Internal,
};
/// Errors from reading a row as its answer: `Unsure` for a not-sure row, or the failed row's error.
pub const AnswerError = error{ Unsure, Failed };
/// Every error the public interface returns.
/// `Unsure` means a row was used as an answer while not sure; it is never an engine failure.
/// `RecordSource` is a caller's RecordSource failing to produce its next record.
pub const Error = FailureError || error{ OutOfMemory, RecordSource };
/// One failed record or operation: the engine's code, its message, and any HTTP status.
pub const Failure = struct {
    /// The engine's code, as the engine wrote it.
    code: []const u8,
    /// The engine's message.
    message: []const u8,
    /// The backend's HTTP status, when a backend reply failed.
    http_status: ?u16 = null,
    /// The engine's code.
    pub fn name(self: Failure) []const u8 {
        return self.code;
    }
    /// Read JSON, for `std.json.parseFromSlice`.
    pub fn jsonParse(allocator: std.mem.Allocator, source: anytype, options: std.json.ParseOptions) std.json.ParseError(@TypeOf(source.*))!Failure {
        return jsonParseFromValue(allocator, try std.json.innerParse(std.json.Value, allocator, source, options), options);
    }
    /// Read a parsed JSON value, for `std.json.parseFromValue`.
    pub fn jsonParseFromValue(allocator: std.mem.Allocator, value: std.json.Value, options: std.json.ParseOptions) std.json.ParseFromValueError!Failure {
        const Wire = struct { code: []const u8, message: []const u8, http_status: ?u16 = null };
        var lenient = options;
        lenient.ignore_unknown_fields = true;
        const wire = try std.json.innerParseFromValue(Wire, allocator, value, lenient);
        return .{ .code = wire.code, .message = wire.message, .http_status = wire.http_status };
    }
    /// Write as JSON, for `std.json.Stringify`.
    pub fn jsonStringify(self: Failure, writer: anytype) !void {
        try writer.beginObject();
        try writer.objectField("code");
        try writer.write(self.code);
        try writer.objectField("message");
        try writer.write(self.message);
        if (self.http_status) |status| {
            try writer.objectField("http_status");
            try writer.write(status);
        }
        try writer.endObject();
    }
};
/// Details of the last error, filled by any call given a pointer to it.
/// Each call clears it first. It owns its text, so it outlives the row or call that failed.
pub const Diagnostic = struct {
    buffer: [4096]u8 = undefined,
    code_buffer: [128]u8 = undefined,
    code_length: usize = 0,
    /// The backend's HTTP status, when a backend reply failed.
    http_status: ?u16 = null,
    length: usize = 0,
    /// True when the message or code was longer than the buffer and was cut.
    truncated: bool = false,
    /// The input position of the row that failed or was not sure, counting from 1.
    position: ?u64 = null,
    /// The probability of a row that was not sure.
    probability: ?f64 = null,
    /// The last failure's code, as the engine wrote it.
    /// Null for `Unsure`, and for errors with no engine code, such as a library that did not load.
    pub fn code(self: *const Diagnostic) ?[]const u8 {
        return if (self.code_length == 0) null else self.code_buffer[0..self.code_length];
    }
    /// The last failure's message.
    pub fn message(self: *const Diagnostic) []const u8 {
        return self.buffer[0..self.length];
    }
    pub fn format(self: Diagnostic, writer: *std.Io.Writer) std.Io.Writer.Error!void {
        if (self.code()) |name| try writer.print("{s}: ", .{name});
        try writer.writeAll(self.message());
    }
    /// Forget the last error.
    pub fn clear(self: *Diagnostic) void {
        self.code_length = 0;
        self.http_status = null;
        self.length = 0;
        self.truncated = false;
        self.position = null;
        self.probability = null;
    }
    /// Record a not-sure row used as an answer.
    pub fn setUnsure(self: *Diagnostic, probability: f64) void {
        self.clear();
        self.probability = probability;
        const text = "not sure";
        @memcpy(self.buffer[0..text.len], text);
        self.length = text.len;
    }
    /// Record a failure.
    pub fn set(self: *Diagnostic, failure: Failure) void {
        self.code_length = @min(self.code_buffer.len, failure.code.len);
        @memcpy(self.code_buffer[0..self.code_length], failure.code[0..self.code_length]);
        self.http_status = failure.http_status;
        self.length = @min(self.buffer.len, failure.message.len);
        self.truncated = failure.message.len > self.length or failure.code.len > self.code_length;
        @memcpy(self.buffer[0..self.length], failure.message[0..self.length]);
    }
};
pub fn clear(diag: ?*Diagnostic) void {
    if (diag) |d| d.clear();
}
pub fn bytes(buffer: c.thinkthen_buffer) []const u8 {
    return if (buffer.len == 0) "" else buffer.data[0..buffer.len];
}
/// A row or result the layer cannot read: the library is not the one this layer was built for.
pub fn incompatible(diag: ?*Diagnostic) error{Setup} {
    if (diag) |d| d.set(.{ .code = c.THINKTHEN_ABI_ERROR_CODE, .message = c.THINKTHEN_ABI_ERROR_MESSAGE });
    return error.Setup;
}
/// The error of a failure's class. A failed record is `Failed`.
fn classError(class: []const u8) FailureError {
    const classes = .{ .{ "usage", error.Usage }, .{ "setup", error.Setup }, .{ "backend", error.Backend }, .{ "record", error.Failed }, .{ "cancelled", error.Cancelled } };
    inline for (classes) |entry| if (std.mem.eql(u8, class, entry[0])) return entry[1];
    return error.Internal;
}
/// The library's error JSON: its code, class, message and HTTP status. Its text lives in the
/// allocator it was read with.
const Report = struct {
    code: []const u8,
    class: []const u8 = "internal",
    message: []const u8,
    http_status: ?u16 = null,
    pub fn failure(self: Report) Failure {
        return .{ .code = self.code, .message = self.message, .http_status = self.http_status };
    }
    /// Fill diag and return the error of this report's class.
    pub fn raise(self: Report, diag: ?*Diagnostic) FailureError {
        if (diag) |d| d.set(self.failure());
        return classError(self.class);
    }
};
/// Read the library's error JSON from buffer and free the buffer.
fn read(allocator: std.mem.Allocator, buffer: *c.thinkthen_buffer, diag: ?*Diagnostic) (FailureError || error{OutOfMemory})!Report {
    defer native.function("thinkthen_buffer_free")(buffer);
    return std.json.parseFromSliceLeaky(Report, allocator, bytes(buffer.*), .{ .ignore_unknown_fields = true, .allocate = .alloc_always, .parse_numbers = false }) catch |failure|
        if (failure == error.OutOfMemory) error.OutOfMemory else incompatible(diag);
}
/// Fill diag from the library's error JSON in buffer, free it, and return the error of its class.
pub fn raise(buffer: *c.thinkthen_buffer, diag: ?*Diagnostic) (FailureError || error{OutOfMemory}) {
    // Messages fit the diagnostic; a longer report falls back to the heap only for this read.
    var stack: [8192]u8 = undefined;
    var fallback: std.heap.BufferFirstAllocator = .init(&stack, std.heap.page_allocator);
    var arena = std.heap.ArenaAllocator.init(fallback.allocator());
    defer arena.deinit();
    const report = read(arena.allocator(), buffer, diag) catch |failure| return failure;
    return report.raise(diag);
}
/// Raise the error a layer reports itself, such as a closed client, worded by the library.
pub fn layer(code: []const u8, diag: ?*Diagnostic) (FailureError || error{OutOfMemory}) {
    ready(diag) catch |failure| return failure;
    var request: [160]u8 = undefined;
    const text = std.fmt.bufPrint(&request, "{{\"code\":\"{s}\",\"language\":\"zig\"}}", .{code}) catch unreachable;
    var err: c.thinkthen_buffer = .{};
    _ = native.function("thinkthen_general_error")(text.ptr, text.len, &err);
    return raise(&err, diag);
}
/// Raise a refusal the library also makes, such as a form entry of another function: the
/// layer names the site, from schemas/layer-sites.json, and the entry's name for a form site,
/// and the library gives its own code and words.
pub fn layerSite(code: []const u8, site: []const u8, name: ?[]const u8, diag: ?*Diagnostic) (FailureError || error{OutOfMemory}) {
    ready(diag) catch |failure| return failure;
    var stack: [1024]u8 = undefined;
    var fallback: std.heap.BufferFirstAllocator = .init(&stack, std.heap.page_allocator);
    var arena = std.heap.ArenaAllocator.init(fallback.allocator());
    defer arena.deinit();
    const text = try std.json.Stringify.valueAlloc(arena.allocator(), .{ .code = code, .language = "zig", .site = site, .name = name }, .{ .emit_null_optional_fields = false });
    var err: c.thinkthen_buffer = .{};
    _ = native.function("thinkthen_general_error")(text.ptr, text.len, &err);
    return raise(&err, diag);
}
pub fn ready(diag: ?*Diagnostic) FailureError!void {
    native.ready() catch |failure| switch (failure) {
        error.EngineVersion => return incompatible(diag),
        error.LoadFailure => {
            // The library is not loaded, so no engine code or wording exists.
            if (diag) |target| target.set(.{ .code = "", .message = native.failure() });
            return error.Setup;
        },
    };
}
