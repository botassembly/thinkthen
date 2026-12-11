const std = @import("std");
const tt = @import("thinkthen");
const check = std.testing;
const Topic = enum { billing, shipping, other };
const Urgency = enum(u8) { routine = 9, urgent = 1 };
extern "c" fn unsetenv(name: [*:0]const u8) c_int;
const Ticket = struct { id: []const u8, text: []const u8, other: []const u8 = "" };
const questions = tt.annotate(.{
    .refund = tt.Decide{ .question = "Does the customer request a refund?", .threshold = .band(0.2, 0.8) },
    .topic = tt.Choose(Topic){ .question = "What is the message about?" },
    .urgency = tt.Score(Urgency){ .question = "How urgent is the request?" },
});
/// 200 records of 4 KiB, each declined.
const DeclinedSource = struct {
    allocator: *std.testing.FailingAllocator,
    sent: usize = 0,
    max_live: usize = 0,
    buffer: [4096]u8 = @splat('x'),
    pub fn next(self: *@This()) error{RecordSource}!?tt.Record {
        self.max_live = @max(self.max_live, self.allocator.allocated_bytes - self.allocator.freed_bytes);
        if (self.sent == 200) return null;
        self.sent += 1;
        return .{ .text = &self.buffer };
    }
};
/// 1,000 records of 4 KiB: odd positions are kept, even ones declined, and every
/// hundredth from the fiftieth is missing, so it fails.
const MixedSource = struct {
    allocator: *std.testing.FailingAllocator,
    sent: usize = 0,
    max_live: usize = 0,
    buffer: [4096]u8 = @splat('x'),
    pub fn next(self: *@This()) error{RecordSource}!?tt.Record {
        self.max_live = @max(self.max_live, self.allocator.allocated_bytes - self.allocator.freed_bytes);
        if (self.sent == 1000) return null;
        self.sent += 1;
        if (self.sent % 100 == 50) return .missing;
        @memcpy(self.buffer[0..4], if (self.sent % 2 == 1) "keep" else "drop");
        return .{ .text = &self.buffer };
    }
};
/// No call or attempt is active once every call has stopped its work. A call stops
/// counting a moment after its last row or error, so a settled usage read waits for that.
fn expectSettled(client: *const tt.Client, a: std.mem.Allocator) !void {
    var general = try client.call("{\"operation\":\"usage\",\"settled\":true}", null);
    defer general.deinit();
    const totals = try std.json.parseFromSliceLeaky(std.json.Value, a, (try general.next(null)).?, .{ .allocate = .alloc_always });
    try check.expectEqual(@as(i64, 0), totals.object.get("active_calls").?.integer);
    try check.expectEqual(@as(i64, 0), totals.object.get("active_attempts").?.integer);
}
pub fn main(init: std.process.Init) !void {
    const a = init.arena.allocator();
    const args = try init.minimal.args.toSlice(a);
    const mode = args[1];
    var diag: tt.Diagnostic = .{};
    var stdout = std.Io.File.stdout().writerStreaming(init.io, &.{});
    var client = try tt.Client.init(.{}, &diag);
    defer client.deinit();
    if (std.mem.eql(u8, mode, "scalars")) {
        const all = .{
            tt.Decide{ .question = "Ready?" },
            tt.Choose(Topic){ .question = "Topic?" },
            tt.Tag(Topic){ .question = "Topics?" },
            tt.Score(Urgency){ .question = "Urgency?" },
            tt.Find{ .question = "Which line?" },
            tt.Recognize{ .kinds = &.{ "person", "organization" } },
            tt.Relate{ .rules = &.{.{ .source = "person", .target = "organization", .relation = "works_for" }} },
            questions,
        };
        inline for (all) |question| {
            const method = @tagName(@TypeOf(question).function);
            try check.expectError(error.Failed, @field(tt.Client, method)(&client, a, question, "", &diag));
            try check.expectEqualStrings("record.empty", diag.code().?);
            try check.expectEqual(@as(u64, 1), diag.position.?);
            try check.expect(diag.message().len != 0);
            try check.expectError(error.Failed, @field(tt.Client, method)(&client, a, question, "", null));
        }
        {
            const records = [_][]const u8{""};
            var call = try client.decideAll(init.gpa, tt.Decide{ .question = "Ready?" }, &records, &diag);
            defer call.deinit();
            const row = (try call.next(&diag)).?;
            try check.expectEqual(tt.Status.failed, row.status);
            try check.expectEqual(records[0].ptr, row.item.ptr);
            try check.expectError(error.Failed, row.answer(&diag));
            try check.expectEqualStrings("record.empty", diag.code().?);
        }
        const usage = try client.usage(&diag);
        try check.expectEqual(@as(u64, 0), usage.attempts);
        try expectSettled(&client, a);
        try stdout.interface.print("scalar boundaries okay\n", .{});
    } else if (std.mem.eql(u8, mode, "scalar-outcomes")) {
        const name = args[2];
        const asks: tt.Decide = .{ .question = "Does the customer request a refund?", .threshold = .band(0.2, 0.8), .field = "/text" };
        const record: Ticket = .{ .id = "kept", .text = "Please refund my order." };
        if (client.decide(a, asks, record, &diag)) |row| {
            try check.expect(!std.mem.eql(u8, name, "failed"));
            try check.expect(row.failure == null);
            try check.expectEqual(record.text.ptr, row.item.text.ptr);
            try check.expectEqualStrings(record.id, row.id.?.string);
            if (std.mem.eql(u8, name, "unsure")) {
                try check.expectEqual(tt.Status.unsure, row.status);
                try check.expectEqual(@as(f64, 0.5), row.probability.?);
                try check.expectError(error.Unsure, row.answer(&diag));
            } else {
                try check.expectEqual(std.mem.eql(u8, name, "yes"), try row.answer(&diag));
            }
        } else |err| {
            try check.expectEqualStrings("failed", name);
            try check.expect(err == error.Failed);
            try check.expectEqualStrings("backend.status", diag.code().?);
            try check.expectEqual(@as(u16, 503), diag.http_status.?);
            try check.expectEqual(@as(u64, 1), diag.position.?);
        }
        try expectSettled(&client, a);
        try stdout.interface.print("scalar outcomes okay\n", .{});
    } else if (std.mem.eql(u8, mode, "forms")) {
        const name = args[2];
        const record: Ticket = .{ .id = "original-id", .text = "Please refund my order." };
        const form = try client.annotate(a, questions, record, &diag);
        try check.expectEqual(tt.Status.answered, form.status);
        const entries = try form.answer(&diag);
        const failed = std.mem.endsWith(u8, name, "failed");
        if (failed) {
            try check.expectError(error.Failed, form.errIfFailed(&diag));
            const first = if (std.mem.eql(u8, name, "topic-failed")) entries.topic.failure.? else if (std.mem.eql(u8, name, "urgency-failed")) entries.urgency.failure.? else entries.refund.failure.?;
            try check.expectEqualStrings(first.code, diag.code().?);
            try check.expectEqualStrings(first.message, diag.message());
            try check.expectEqual(form.position, diag.position.?);
        } else {
            const same = try form.errIfFailed(&diag);
            try check.expect(same.eql(form));
        }
        inline for (.{ "refund", "topic", "urgency" }) |field| {
            const child = @field(entries, field);
            try check.expectEqualStrings(form.id.?.string, child.id.?.string);
            try check.expectEqual(form.position, child.position);
            try check.expectEqualStrings(form.source.question_identity, child.source.question_identity);
            try check.expectEqual(form.item.text.ptr, child.item.text.ptr);
            const saved_child = try std.json.Stringify.valueAlloc(a, child, .{});
            const loaded = try std.json.parseFromSliceLeaky(tt.Row(@TypeOf(@field(questions.entries, field)), void), a, saved_child, .{});
            try check.expectEqual(child.status, loaded.status);
            try check.expectEqual(form.position, loaded.position);
            try check.expectEqualStrings(form.id.?.string, loaded.id.?.string);
            try check.expectEqualStrings(form.source.question_identity, loaded.source.question_identity);
            if (child.status == .failed) try check.expectError(error.Failed, child.answer(&diag));
            if (child.status == .unsure) try check.expectError(error.Unsure, child.answer(&diag));
        }
        if (std.mem.eql(u8, name, "refund-unsure")) try check.expectEqual(tt.Status.unsure, entries.refund.status);
        if (std.mem.eql(u8, name, "topic-unsure")) try check.expectEqual(tt.Status.unsure, entries.topic.status);
        if (std.mem.eql(u8, name, "yes")) try check.expectEqual(@as(f64, 1), try entries.urgency.answer(&diag));
        if (std.mem.eql(u8, name, "low-score")) try check.expectEqual(@as(f64, 0), try entries.urgency.answer(&diag));
        try stdout.interface.print("forms okay {s}\n", .{name});
    } else if (std.mem.eql(u8, mode, "outer-form")) {
        try check.expectError(error.Failed, client.annotate(a, questions, "  ", &diag));
        try check.expectEqualStrings("record.empty", diag.code().?);
        try stdout.interface.print("outer failure okay\n", .{});
    } else if (std.mem.eql(u8, mode, "unicode")) {
        const asks: tt.Find = .{ .question = "Which line states the requested action?" };
        const ascii = try client.find(a, asks, "ab\nPlease refund my order.", &diag);
        const unicode = try client.find(a, asks, "😀é\nPlease refund my order.", &diag);
        const first = (try ascii.answer(&diag)).?;
        const second = (try unicode.answer(&diag)).?;
        try check.expectEqual(@as(usize, 3), first.start);
        try check.expectEqual(@as(usize, 7), second.start);
        try check.expect(ascii.eql(unicode));
        const saved = try std.json.Stringify.valueAlloc(a, unicode, .{});
        const object = try std.json.parseFromSliceLeaky(std.json.Value, a, saved, .{});
        try check.expectEqual(@as(i64, 3), object.object.get("answer").?.object.get("start").?.integer);
        var form_question = tt.annotate(.{ .action = asks, .override = tt.Find{ .question = asks.question, .field = "/other" } });
        form_question.field = "/text";
        const record: Ticket = .{ .id = "kept", .text = "😀\nPlease refund my order.", .other = "éé\nPlease refund my order." };
        const form = try client.annotate(a, form_question, record, &diag);
        client.deinit();
        const entries = try form.answer(&diag);
        try check.expectEqual(@as(usize, 5), (try entries.action.answer(&diag)).?.start);
        try check.expectEqual(@as(usize, 5), (try entries.override.answer(&diag)).?.start);
        const canonical = try std.json.Stringify.valueAlloc(a, form, .{});
        const values = (try std.json.parseFromSliceLeaky(std.json.Value, a, canonical, .{})).object.get("answer").?.object;
        try check.expectEqual(@as(i64, 2), values.get("action").?.object.get("answer").?.object.get("start").?.integer);
        try check.expectEqual(@as(i64, 3), values.get("override").?.object.get("answer").?.object.get("start").?.integer);
        inline for (.{ "action", "override" }, .{ 2, 3 }) |field, start| {
            const saved_child = try std.json.Stringify.valueAlloc(a, @field(entries, field), .{});
            const loaded = try std.json.parseFromSliceLeaky(tt.Row(tt.Find, void), a, saved_child, .{});
            try check.expectEqual(form.position, loaded.position);
            try check.expectEqualStrings(form.id.?.string, loaded.id.?.string);
            try check.expectEqualStrings(form.source.question_identity, loaded.source.question_identity);
            try check.expectEqual(@as(usize, start), (try loaded.answer(&diag)).?.start);
        }
        try stdout.interface.print("unicode ownership okay\n", .{});
    } else if (std.mem.eql(u8, mode, "order")) {
        const order = tt.annotate(.{ .@"q𐐀" = tt.Decide{ .question = "Missing?", .field = "/missing-astral" }, .@"qＸ" = tt.Decide{ .question = "Missing?", .field = "/missing-bmp" } });
        const row = try client.annotate(a, order, Ticket{ .id = "ordered", .text = "evidence" }, &diag);
        try check.expectError(error.Failed, row.errIfFailed(&diag));
        const first = (try row.answer(null)).@"qＸ";
        try check.expectEqualStrings(first.failure.?.message, diag.message());
        try stdout.interface.print("UTF-8 form order okay\n", .{});
    } else if (std.mem.eql(u8, mode, "print")) {
        const question: tt.Choose([]const u8) = .{ .question = "Which?", .choices = &.{ "billing\nqueue", "shipping" } };
        const row = try client.choose(a, question, "message", &diag);
        try check.expectEqualStrings("billing\nqueue", try row.answer(&diag));
        try check.expectEqualStrings("billing queue", try std.fmt.allocPrint(a, "{f}", .{row}));
        const saved = try std.json.Stringify.valueAlloc(a, row, .{});
        try check.expect(std.mem.indexOf(u8, saved, "billing\\nqueue") != null);
        try stdout.interface.print("printed leaves okay\n", .{});
    } else if (std.mem.eql(u8, mode, "refusals")) {
        const saved = "{\"entries\":{\"topic\":{\"question\":{\"function\":\"choose\",\"question\":\"Which?\",\"choices\":[\"billing\",\"shipping\",\"other\"]}}}}";
        var toolbox = try tt.Toolbox.fromJson(init.gpa, saved, &diag);
        defer toolbox.deinit();
        try check.expectError(error.Usage, toolbox.choose(Topic, "missing", &diag));
        try check.expectEqualStrings("usage.name", diag.code().?);
        try check.expectError(error.Usage, toolbox.decide("topic", &diag));
        try check.expectEqualStrings("usage.function", diag.code().?);
        const WrongOrder = enum { shipping, billing, other };
        try check.expectError(error.Usage, toolbox.choose(WrongOrder, "topic", &diag));
        try check.expectEqualStrings("usage.question", diag.code().?);
        const Missing = enum { billing, shipping };
        try check.expectError(error.Usage, toolbox.choose(Missing, "topic", &diag));
        const band = "{\"entries\":{\"keep\":{\"question\":{\"function\":\"filter\",\"question\":\"Keep?\",\"threshold\":{\"low\":0.2,\"high\":0.8}}}}}";
        try check.expectError(error.Usage, tt.Toolbox.fromJson(init.gpa, band, &diag));
        try check.expectEqualStrings("usage.threshold", diag.code().?);
        var descriptions: std.json.ArrayHashMap([]const u8) = .{};
        try descriptions.map.put(a, "not-a-choice", "wrong");
        try check.expectError(error.Usage, client.choose(a, tt.Choose([]const u8){ .question = "Which?", .choices = &.{ "billing", "shipping" }, .descriptions = descriptions }, "text", &diag));
        try check.expectEqualStrings("usage.question", diag.code().?);
        try stdout.interface.print("runtime refusals okay\n", .{});
    } else if (std.mem.eql(u8, mode, "declined-filter")) {
        // conformance/typed/filter-source-declined.json: the call settles each declined record
        // as it reads, so with none kept it still holds only the records in flight.
        var tracker = std.testing.FailingAllocator.init(init.gpa, .{});
        var source: DeclinedSource = .{ .allocator = &tracker };
        var bounded_client = try tt.Client.init(.{ .batch = 4 }, &diag);
        defer bounded_client.deinit();
        var call = try bounded_client.filter(tracker.allocator(), tt.Filter{ .question = "Keep?" }, tt.Input{ .source = tt.RecordSource.from(&source) }, &diag);
        try check.expect(try call.next(&diag) == null);
        try check.expectEqual(@as(usize, 200), source.sent);
        // At most the case's 100 records of 4 KiB, and the call's bookkeeping, as each was made.
        std.debug.print("declined filter peak: {d} bytes held\n", .{source.max_live});
        try check.expect(source.max_live <= 128 * 4096);
        call.deinit();
        try check.expectEqual(tracker.allocated_bytes, tracker.freed_bytes);
        try stdout.interface.print("declined source freed okay\n", .{});
    } else if (std.mem.eql(u8, mode, "kept-filter")) {
        // conformance/typed/filter-source-bound.json: the call frees each declined copy as it
        // reads, so it holds only records still in flight, not the 490 declined (about 2 MB).
        var tracker = std.testing.FailingAllocator.init(init.gpa, .{});
        var source: MixedSource = .{ .allocator = &tracker };
        var bounded_client = try tt.Client.init(.{ .batch = 4 }, &diag);
        defer bounded_client.deinit();
        var call = try bounded_client.filter(tracker.allocator(), tt.Filter{ .question = "Stay?" }, tt.Input{ .source = tt.RecordSource.from(&source) }, &diag);
        var kept: usize = 0;
        while (true) : (kept += 1) {
            const record = call.next(&diag) catch |failure| {
                try check.expectEqual(error.Failed, failure);
                break;
            } orelse return error.TestUnexpectedResult;
            try check.expectEqualStrings("keep", record.text[0..4]);
        }
        try check.expectEqual(@as(usize, 500), kept);
        try check.expectEqualStrings("record.missing", diag.code().?);
        // The failed records' copies were kept for the error, in input order.
        try check.expectEqual(@as(usize, 10), call.failed().len);
        for (call.failed(), 0..) |row, index| {
            try check.expectEqual(@as(u64, index * 100 + 50), row.position);
            try check.expect(row.item == .missing);
        }
        std.debug.print("kept filter peak: {d} bytes held\n", .{source.max_live});
        try check.expect(source.max_live <= 128 * 4096);
        call.deinit();
        try check.expectEqual(tracker.allocated_bytes, tracker.freed_bytes);
        try stdout.interface.print("kept source freed okay\n", .{});
    } else if (std.mem.eql(u8, mode, "slow-reader")) {
        // Records in hand reach the library whole, so a slow reader does not split its batches.
        var batched = try tt.Client.init(.{ .batch = 20 }, &diag);
        defer batched.deinit();
        var texts: [200][]const u8 = undefined;
        for (&texts, 0..) |*text, index| text.* = try std.fmt.allocPrint(a, "record {d}", .{index});
        var call = try batched.decideAll(init.gpa, tt.Decide{ .question = "Ready?" }, &texts, &diag);
        defer call.deinit();
        var count: usize = 0;
        while (try call.next(&diag)) |_| : (count += 1) {
            if (count % 20 == 0) try init.io.sleep(.fromMilliseconds(300), .awake);
        }
        try check.expectEqual(@as(usize, 200), count);
        try stdout.interface.print("slow reader okay\n", .{});
    } else if (std.mem.eql(u8, mode, "backend")) {
        try check.expectError(error.Backend, client.decide(a, tt.Decide{ .question = "Ready?" }, "evidence", &diag));
        try check.expectEqualStrings("backend.status", diag.code().?);
        try check.expectEqual(@as(u16, 401), diag.http_status.?);
        try stdout.interface.print("backend refusal okay\n", .{});
    } else if (std.mem.eql(u8, mode, "setup")) {
        _ = unsetenv("THINKTHEN_API_KEY");
        try check.expectError(error.Setup, tt.Client.init(.{ .backend = .systemone }, &diag));
        try check.expectEqualStrings("usage.key-missing", diag.code().?);
        try stdout.interface.print("missing key okay\n", .{});
    } else return error.UnknownMode;
}
