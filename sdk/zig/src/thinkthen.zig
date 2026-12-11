//! Typed questions and three-state results for Zig, over the library's general call.
const std = @import("std");
const c = @import("c");
const native = @import("native.zig");
const g = @import("general.zig");
const d = @import("diagnostic.zig");
const t = @import("types.zig");
const q = @import("questions.zig");
const r = @import("row.zig");
const result = @import("result.zig");
const calls = @import("call.zig");
const Allocator = std.mem.Allocator;
pub const Error = d.Error;
pub const NoAnswer = d.AnswerError;
pub const Diagnostic = d.Diagnostic;
pub const Failure = d.Failure;
pub const Row = result.Row;
pub const Backend = t.Backend;
pub const Threshold = t.Threshold;
pub const Cut = t.Cut;
pub const ApiKey = t.ApiKey;
pub const Retry = t.Retry;
pub const Settings = t.Settings;
pub const Record = t.Record;
pub const Function = t.Function;
pub const Call = calls.Call;
pub const General = g.General;
pub const QuestionType = q.QuestionType;
pub const EntryQuestion = q.EntryQuestion;
pub const NamedQuestion = q.NamedQuestion;
pub const RecordSource = t.RecordSource;
pub const Input = t.Input;
pub const RelationRule = t.RelationRule;
pub const Toolbox = @import("toolbox.zig").Toolbox;
pub const Decide = q.Decide;
pub const Choose = q.Choose;
pub const Tag = q.Tag;
pub const Score = q.Score;
pub const Filter = q.Filter;
pub const Rank = q.Rank;
pub const Find = q.Find;
pub const Recognize = q.Recognize;
pub const Relate = q.Relate;
pub const annotate = q.annotate;
pub const Status = r.Status;
pub const RecordId = r.RecordId;
pub const Source = r.Source;
pub const Span = r.Span;
pub const Name = r.Name;
pub const Endpoint = r.Endpoint;
pub const Relation = r.Relation;
pub const LabelDetail = r.LabelDetail;
pub const LevelDetail = r.LevelDetail;
pub const RecognizeDetail = r.RecognizeDetail;
pub const RelationDetail = r.RelationDetail;
/// Stops every call of each client opened with it, from any thread.
pub const Cancel = struct {
    watch: ?*g.Watch,
    pub fn init(diag: ?*Diagnostic) Error!Cancel {
        d.clear(diag);
        return .{ .watch = try g.Watch.create() };
    }
    /// Stop every call of each client opened with this token, now and later.
    pub fn cancel(self: *const Cancel) void {
        if (self.watch) |watch| watch.cancel();
    }
    /// Drop this hold on the token. Clients and calls keep their own.
    pub fn deinit(self: *Cancel) void {
        if (self.watch) |watch| watch.release();
        self.watch = null;
    }
};
/// Reported provider tokens; null means overflow, unknown attempts remain separate.
pub const TokenUsage = struct {
    reported: ?u64 = null,
    unknown_attempts: u64,
};
/// A copied cumulative snapshot; active work may still incur more usage.
pub const Usage = struct {
    attempts: u64,
    responses: u64,
    status_retries: u64,
    connection_retries: u64,
    request_body_bytes: u64,
    active_attempts: u64,
    active_calls: u64,
    input_tokens: TokenUsage,
    output_tokens: TokenUsage,
};
pub const Client = struct {
    handle: ?*c.thinkthen_client,
    watch: ?*g.Watch = null,
    /// Open a client. Settings left null keep the library's defaults and environment.
    pub fn init(settings: Settings, diag: ?*Diagnostic) (d.FailureError || error{OutOfMemory})!Client {
        d.clear(diag);
        try d.ready(diag);
        // Settings encode on the stack; a long model or URL falls back to the heap only for this call.
        var buffer: [1024]u8 = undefined;
        var fallback: std.heap.BufferFirstAllocator = .init(&buffer, std.heap.page_allocator);
        const a = fallback.allocator();
        const key: ?[]const u8 = if (settings.api_key) |value| @as([*]const u8, @ptrCast(value.pointer))[0..value.length] else null;
        const options = .{ .language = "zig", .offsets = "utf8", .settings = .{ .backend = settings.backend, .model = settings.model, .url = settings.url, .api_key = key, .batch = settings.batch, .max_requests = settings.max_requests, .retry = settings.retry } };
        const encoded = try std.json.Stringify.valueAlloc(a, options, .{ .emit_null_optional_fields = false });
        defer {
            std.crypto.secureZero(u8, encoded);
            a.free(encoded);
        }
        var handle: ?*c.thinkthen_client = null;
        var err: c.thinkthen_buffer = .{};
        if (native.function("thinkthen_general_client_open")(encoded.ptr, encoded.len, &handle, &err) != c.THINKTHEN_OK) return d.raise(&err, diag);
        return .{ .handle = handle, .watch = if (settings.cancel) |stop| if (stop.watch) |watch| watch.retain() else null else null };
    }
    /// Run any operation from its request JSON, such as `{"operation":"describe"}`,
    /// and read each result as JSON with `next`. Records go in the request.
    pub fn call(self: *const Client, request: []const u8, diag: ?*Diagnostic) Error!General {
        d.clear(diag);
        if (self.handle == null) return d.layer("usage.closed", diag);
        return .{ .stream = try g.Stream.open(self.handle, self.watch, request, diag) };
    }
    pub fn usage(self: *const Client, diag: ?*Diagnostic) Error!Usage {
        var general = try self.call("{\"operation\":\"usage\"}", diag);
        defer general.deinit();
        const bytes = try general.next(diag) orelse return d.incompatible(diag);
        var buffer: [4096]u8 = undefined;
        var fixed: std.heap.FixedBufferAllocator = .init(&buffer);
        return std.json.parseFromSliceLeaky(Usage, fixed.allocator(), bytes, .{ .ignore_unknown_fields = true }) catch return d.incompatible(diag);
    }
    pub fn deinit(self: *Client) void {
        if (self.handle) |handle| native.function("thinkthen_client_free")(handle);
        if (self.watch) |watch| watch.release();
        self.handle = null;
        self.watch = null;
    }
    fn one(self: *const Client, arena: Allocator, question: anytype, record: anytype, diag: ?*Diagnostic) Error!Row(@TypeOf(question), calls.singleType(@TypeOf(record))) {
        const T = calls.singleType(@TypeOf(record));
        const item: T = record;
        var stream = try calls.open(self.handle, self.watch, arena, question, &[_]T{item}, diag);
        defer stream.deinit();
        const row = (try stream.nextInto(arena, diag)) orelse return error.Internal;
        if (row.status == .failed) {
            if (diag) |target| {
                target.set(row.failure.?);
                target.position = row.position;
            }
            return error.Failed;
        }
        return row;
    }
    pub fn decide(self: *const Client, arena: Allocator, question: anytype, record: anytype, diag: ?*Diagnostic) Error!Row(@TypeOf(question), calls.singleType(@TypeOf(record))) {
        if (@TypeOf(question).function != .decide) @compileError("decide requires a decide question");
        return self.one(arena, question, record, diag);
    }
    pub fn choose(self: *const Client, arena: Allocator, question: anytype, record: anytype, diag: ?*Diagnostic) Error!Row(@TypeOf(question), calls.singleType(@TypeOf(record))) {
        if (@TypeOf(question).function != .choose) @compileError("choose requires a choose question");
        return self.one(arena, question, record, diag);
    }
    pub fn tag(self: *const Client, arena: Allocator, question: anytype, record: anytype, diag: ?*Diagnostic) Error!Row(@TypeOf(question), calls.singleType(@TypeOf(record))) {
        if (@TypeOf(question).function != .tag) @compileError("tag requires a tag question");
        return self.one(arena, question, record, diag);
    }
    pub fn score(self: *const Client, arena: Allocator, question: anytype, record: anytype, diag: ?*Diagnostic) Error!Row(@TypeOf(question), calls.singleType(@TypeOf(record))) {
        if (@TypeOf(question).function != .score) @compileError("score requires a score question");
        return self.one(arena, question, record, diag);
    }
    pub fn find(self: *const Client, arena: Allocator, question: anytype, record: anytype, diag: ?*Diagnostic) Error!Row(@TypeOf(question), calls.singleType(@TypeOf(record))) {
        if (@TypeOf(question).function != .find) @compileError("find requires a find question");
        return self.one(arena, question, record, diag);
    }
    pub fn recognize(self: *const Client, arena: Allocator, question: anytype, record: anytype, diag: ?*Diagnostic) Error!Row(@TypeOf(question), calls.singleType(@TypeOf(record))) {
        if (@TypeOf(question).function != .recognize) @compileError("recognize requires a recognize question");
        return self.one(arena, question, record, diag);
    }
    pub fn relate(self: *const Client, arena: Allocator, question: anytype, record: anytype, diag: ?*Diagnostic) Error!Row(@TypeOf(question), calls.singleType(@TypeOf(record))) {
        if (@TypeOf(question).function != .relate) @compileError("relate requires a relate question");
        return self.one(arena, question, record, diag);
    }
    pub fn annotate(self: *const Client, arena: Allocator, question: anytype, record: anytype, diag: ?*Diagnostic) Error!Row(@TypeOf(question), calls.singleType(@TypeOf(record))) {
        if (@TypeOf(question).function != .annotate) @compileError("annotate requires a annotate question");
        return self.one(arena, question, record, diag);
    }
    pub fn decideAll(self: *const Client, allocator: Allocator, question: anytype, records: anytype, diag: ?*Diagnostic) Error!calls.Call(@TypeOf(question), calls.RecordType(@TypeOf(records))) {
        if (@TypeOf(question).function != .decide) @compileError("decideAll requires a decide question");
        return calls.open(self.handle, self.watch, allocator, question, records, diag);
    }
    pub fn chooseAll(self: *const Client, allocator: Allocator, question: anytype, records: anytype, diag: ?*Diagnostic) Error!calls.Call(@TypeOf(question), calls.RecordType(@TypeOf(records))) {
        if (@TypeOf(question).function != .choose) @compileError("chooseAll requires a choose question");
        return calls.open(self.handle, self.watch, allocator, question, records, diag);
    }
    pub fn tagAll(self: *const Client, allocator: Allocator, question: anytype, records: anytype, diag: ?*Diagnostic) Error!calls.Call(@TypeOf(question), calls.RecordType(@TypeOf(records))) {
        if (@TypeOf(question).function != .tag) @compileError("tagAll requires a tag question");
        return calls.open(self.handle, self.watch, allocator, question, records, diag);
    }
    pub fn scoreAll(self: *const Client, allocator: Allocator, question: anytype, records: anytype, diag: ?*Diagnostic) Error!calls.Call(@TypeOf(question), calls.RecordType(@TypeOf(records))) {
        if (@TypeOf(question).function != .score) @compileError("scoreAll requires a score question");
        return calls.open(self.handle, self.watch, allocator, question, records, diag);
    }
    pub fn findAll(self: *const Client, allocator: Allocator, question: anytype, records: anytype, diag: ?*Diagnostic) Error!calls.Call(@TypeOf(question), calls.RecordType(@TypeOf(records))) {
        if (@TypeOf(question).function != .find) @compileError("findAll requires a find question");
        return calls.open(self.handle, self.watch, allocator, question, records, diag);
    }
    pub fn recognizeAll(self: *const Client, allocator: Allocator, question: anytype, records: anytype, diag: ?*Diagnostic) Error!calls.Call(@TypeOf(question), calls.RecordType(@TypeOf(records))) {
        if (@TypeOf(question).function != .recognize) @compileError("recognizeAll requires a recognize question");
        return calls.open(self.handle, self.watch, allocator, question, records, diag);
    }
    pub fn relateAll(self: *const Client, allocator: Allocator, question: anytype, records: anytype, diag: ?*Diagnostic) Error!calls.Call(@TypeOf(question), calls.RecordType(@TypeOf(records))) {
        if (@TypeOf(question).function != .relate) @compileError("relateAll requires a relate question");
        return calls.open(self.handle, self.watch, allocator, question, records, diag);
    }
    pub fn annotateAll(self: *const Client, allocator: Allocator, question: anytype, records: anytype, diag: ?*Diagnostic) Error!calls.Call(@TypeOf(question), calls.RecordType(@TypeOf(records))) {
        if (@TypeOf(question).function != .annotate) @compileError("annotateAll requires a annotate question");
        return calls.open(self.handle, self.watch, allocator, question, records, diag);
    }
    pub fn filter(self: *const Client, allocator: Allocator, question: anytype, records: anytype, diag: ?*Diagnostic) Error!calls.Call(@TypeOf(question), calls.RecordType(@TypeOf(records))) {
        if (@TypeOf(question).function != .filter) @compileError("filter requires a filter question");
        return calls.open(self.handle, self.watch, allocator, question, records, diag);
    }
    pub fn rank(self: *const Client, allocator: Allocator, question: anytype, records: anytype, diag: ?*Diagnostic) Error!calls.Call(@TypeOf(question), calls.RecordType(@TypeOf(records))) {
        if (@TypeOf(question).function != .rank) @compileError("rank requires a rank question");
        return calls.open(self.handle, self.watch, allocator, question, records, diag);
    }
};
