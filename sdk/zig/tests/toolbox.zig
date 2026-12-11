const std = @import("std");
const tt = @import("thinkthen");
pub fn saved(allocator: std.mem.Allocator, json: []const u8) ![]u8 {
    var loaded = try tt.Toolbox.fromJson(allocator, json, null);
    defer loaded.deinit();
    try std.testing.expect(loaded.get("missing") == null);
    try std.testing.expectEqual(@as(usize, 9), loaded.entries.len);
    const topic = try loaded.choose([]const u8, "topic", null);
    try std.testing.expectEqualStrings("billing", topic.choices[0]);
    const names = try loaded.relate("names", null);
    try std.testing.expectEqualStrings("pays", names.rules[0].relation);
    try std.testing.expectEqualStrings("pays money to", names.rules[0].reads.?);
    try std.testing.expect(names.rules[0].either);
    const encoded = try loaded.toJson(allocator, null);
    errdefer allocator.free(encoded);
    var roundtrip = try tt.Toolbox.fromJson(allocator, encoded, null);
    defer roundtrip.deinit();
    const repeated = try roundtrip.choose([]const u8, "topic", null);
    var client = try tt.Client.init(.{ .backend = .stub }, null);
    defer client.deinit();
    var arena = std.heap.ArenaAllocator.init(allocator);
    defer arena.deinit();
    const record: tt.Record = .{ .json = "{\"body\":\"Bill\"}" };
    const actual = try client.choose(arena.allocator(), topic, record, null);
    const direct = try client.choose(arena.allocator(), repeated, record, null);
    try std.testing.expect(actual.eql(direct));
    return encoded;
}
pub fn invalid(allocator: std.mem.Allocator, json: []const u8) !tt.Diagnostic {
    var diagnostic: tt.Diagnostic = .{};
    try std.testing.expectError(error.Usage, tt.Toolbox.fromJson(allocator, json, &diagnostic));
    try std.testing.expect(!diagnostic.truncated);
    return diagnostic;
}

/// Members in the other order from the shared toolbox's saved choices.
const Topic = enum { shipping, billing };
fn refused(result: anytype) !void {
    _ = result catch |err| {
        if (err == error.Usage) return;
        return err;
    };
    return error.TestUnexpectedResult;
}
/// Select a question from flat definitions through the public typed lookup, which must refuse.
pub fn select(allocator: std.mem.Allocator, definitions: []const u8, name: []const u8, function: []const u8, labels: anytype) !tt.Diagnostic {
    var arena = std.heap.ArenaAllocator.init(allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const parsed = try std.json.parseFromSliceLeaky(std.json.Value, a, definitions, .{});
    var entries: std.json.ArrayHashMap(struct { question: std.json.Value }) = .{};
    var iterator = parsed.object.iterator();
    while (iterator.next()) |entry| try entries.map.put(a, entry.key_ptr.*, .{ .question = entry.value_ptr.* });
    const text = try std.json.Stringify.valueAlloc(a, .{ .entries = entries }, .{});
    var loaded = try tt.Toolbox.fromJson(allocator, text, null);
    defer loaded.deinit();
    var diagnostic: tt.Diagnostic = .{};
    if (std.mem.eql(u8, function, "decide")) {
        try refused(loaded.decide(name, &diagnostic));
    } else if (std.mem.eql(u8, function, "choose") and labels.len != 0) {
        inline for (@typeInfo(Topic).@"enum".field_names, 0..) |word, index| try std.testing.expectEqualStrings(word, labels[index]);
        try std.testing.expectEqual(@typeInfo(Topic).@"enum".field_names.len, labels.len);
        try refused(loaded.choose(Topic, name, &diagnostic));
    } else if (std.mem.eql(u8, function, "choose")) {
        try refused(loaded.choose([]const u8, name, &diagnostic));
    } else return error.UnknownTestMode;
    try std.testing.expect(!diagnostic.truncated);
    return diagnostic;
}
/// Read a stub form of one choose entry, `topic`, as decide under `name`, which must refuse.
pub fn formEntry(allocator: std.mem.Allocator, name: []const u8) !tt.Diagnostic {
    var arena = std.heap.ArenaAllocator.init(allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const entries = try std.json.parseFromSliceLeaky(std.json.Value, a, "{\"topic\":{\"function\":\"choose\",\"question\":\"Which topic?\",\"choices\":[\"billing\",\"shipping\"]}}", .{});
    var client = try tt.Client.init(.{ .backend = .stub }, null);
    defer client.deinit();
    const form = try client.annotate(a, tt.QuestionType(.annotate){ .entries = entries }, "Bill", null);
    const answers = try form.answer(null);
    var diagnostic: tt.Diagnostic = .{};
    try refused(answers.get(.decide, name, &diagnostic));
    try std.testing.expect(!diagnostic.truncated);
    return diagnostic;
}
