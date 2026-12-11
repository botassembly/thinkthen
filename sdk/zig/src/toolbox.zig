const std = @import("std");
const g = @import("general.zig");
const d = @import("diagnostic.zig");
const q = @import("questions.zig");
const A = std.mem.Allocator;
pub const Toolbox = struct {
    owned: *std.heap.ArenaAllocator,
    definitions: std.json.Value,
    entries: []const q.NamedQuestion,
    saved: []const u8,
    /// Read a saved toolbox through the library, which admits each question.
    pub fn fromJson(allocator: A, json: []const u8, diag: ?*d.Diagnostic) d.Error!Toolbox {
        d.clear(diag);
        const arena = try allocator.create(std.heap.ArenaAllocator);
        arena.* = .init(allocator);
        errdefer {
            arena.deinit();
            allocator.destroy(arena);
        }
        const a = arena.allocator();
        // Naming Zig lets the library word a refusal's hint with Zig's functions.
        const request = try std.json.Stringify.valueAlloc(a, .{ .operation = "toolbox", .language = "zig", .saved = json }, .{});
        var stream = try g.Stream.open(null, null, request, diag);
        defer stream.deinit();
        const bytes = switch (try stream.next(diag)) {
            .result => |bytes| bytes,
            else => return d.incompatible(diag),
        };
        const Saved = struct { questions: std.json.Value, saved: []const u8 };
        const result = std.json.parseFromSliceLeaky(Saved, a, bytes, .{ .allocate = .alloc_always, .ignore_unknown_fields = true }) catch |failure|
            return if (failure == error.OutOfMemory) error.OutOfMemory else d.incompatible(diag);
        if (result.questions != .object) return d.incompatible(diag);
        var toolbox: Toolbox = .{ .owned = arena, .definitions = result.questions, .entries = &.{}, .saved = result.saved };
        const entries = try a.alloc(q.NamedQuestion, result.questions.object.count());
        var iterator = result.questions.object.iterator();
        var index: usize = 0;
        while (iterator.next()) |entry| : (index += 1) {
            entries[index].name = entry.key_ptr.*;
            const function = (entry.value_ptr.object.get("function") orelse return d.incompatible(diag)).string;
            inline for (@typeInfo(q.EntryQuestion).@"union".field_names) |function_name| if (std.mem.eql(u8, function, function_name)) {
                entries[index].question = @unionInit(q.EntryQuestion, function_name, try build(q.QuestionType(@field(@import("types.zig").Function, function_name)), a, entry.value_ptr.*));
            };
        }
        toolbox.entries = entries;
        return toolbox;
    }
    pub fn deinit(self: *Toolbox) void {
        const allocator = self.owned.child_allocator;
        self.owned.deinit();
        allocator.destroy(self.owned);
    }
    /// The library selects the question, so a missing name, another function, or saved words
    /// that are not exactly the enum's members in order are refused in its words, as in every
    /// language.
    fn select(self: Toolbox, comptime Q: type, name: []const u8, diag: ?*d.Diagnostic) d.Error!Q {
        d.clear(diag);
        const a = self.owned.allocator();
        const labels: ?[]const []const u8 = comptime if (@hasDecl(Q, "Choice")) (if (Q.Choice != []const u8) blk: {
            const names = @typeInfo(Q.Choice).@"enum".field_names;
            var words: [names.len][]const u8 = undefined;
            for (names, 0..) |word, index| words[index] = word;
            const final = words;
            break :blk &final;
        } else null) else null;
        const Selection = struct { name: []const u8, function: []const u8, labels: ?[]const []const u8 };
        const scratch = self.owned.child_allocator;
        const request = try std.json.Stringify.valueAlloc(scratch, .{
            .operation = "toolbox",
            .language = "zig",
            .questions = self.definitions,
            .save = false,
            .select = Selection{ .name = name, .function = @tagName(Q.function), .labels = labels },
        }, .{ .emit_null_optional_fields = false });
        defer scratch.free(request);
        var stream = try g.Stream.open(null, null, request, diag);
        defer stream.deinit();
        const bytes = switch (try stream.next(diag)) {
            .result => |bytes| bytes,
            else => return d.incompatible(diag),
        };
        const Selected = struct { questions: std.json.Value };
        const result = std.json.parseFromSliceLeaky(Selected, a, bytes, .{ .allocate = .alloc_always, .ignore_unknown_fields = true }) catch |failure|
            return if (failure == error.OutOfMemory) error.OutOfMemory else d.incompatible(diag);
        if (result.questions != .object) return d.incompatible(diag);
        const value = result.questions.object.get(name) orelse return d.incompatible(diag);
        return build(Q, a, value);
    }
    /// The host question from a question as the library admitted it.
    fn build(comptime Q: type, a: A, value: std.json.Value) d.Error!Q {
        var result: Q = undefined;
        inline for (@typeInfo(Q).@"struct".field_names, @typeInfo(Q).@"struct".field_attrs) |field, attrs| {
            const T = @FieldType(Q, field);
            if (T == void) {
                @field(result, field) = {};
                continue;
            }
            if (comptime std.mem.eql(u8, field, "entries")) {
                @field(result, field) = value.object.get("questions").?;
            } else if (comptime std.mem.eql(u8, field, "descriptions")) {
                const words = value.object.get(wordsKey(Q.function)).?.array.items;
                if (Q.Choice == []const u8) {
                    var descriptions: std.json.ArrayHashMap([]const u8) = .{};
                    for (words) |word| if (word == .object) {
                        if (word.object.get("description")) |text| try descriptions.map.put(a, word.object.get("name").?.string, text.string);
                    };
                    result.descriptions = if (descriptions.map.count() == 0) null else descriptions;
                } else {
                    result.descriptions = .{};
                    inline for (@typeInfo(Q.Choice).@"enum".field_names, 0..) |word, index| {
                        if (words[index] == .object) if (words[index].object.get("description")) |text| {
                            @field(result.descriptions, word) = text.string;
                        };
                    }
                }
            } else if (comptime std.mem.eql(u8, field, "choices")) {
                const words = value.object.get(wordsKey(Q.function)).?.array.items;
                const labels = try a.alloc([]const u8, words.len);
                for (words, labels) |word, *label| label.* = if (word == .string) word.string else word.object.get("name").?.string;
                @field(result, field) = labels;
            } else if (value.object.get(field)) |child| {
                @field(result, field) = std.json.innerParseFromValue(T, a, child, .{ .ignore_unknown_fields = true, .allocate = .alloc_always }) catch |failure| return if (failure == error.OutOfMemory) error.OutOfMemory else error.Internal;
            } else {
                if (comptime attrs.default_value_ptr) |default| {
                    @field(result, field) = @as(*const T, @ptrCast(@alignCast(default))).*;
                } else return error.Internal;
            }
        }
        return result;
    }
    /// Write the admitted saved toolbox, preserving its non-question entries.
    pub fn toJson(self: Toolbox, allocator: A, diag: ?*d.Diagnostic) d.Error![]u8 {
        d.clear(diag);
        return allocator.dupe(u8, self.saved);
    }
    /// Reference lookup for names discovered at runtime.
    pub fn get(self: Toolbox, name: []const u8) ?q.EntryQuestion {
        for (self.entries) |entry| if (std.mem.eql(u8, entry.name, name)) return entry.question;
        return null;
    }
    /// A form of every question in the toolbox, named as saved. The library checks it when a call opens.
    pub fn annotation(self: Toolbox, allocator: A, diag: ?*d.Diagnostic) d.Error!q.DynamicAnnotate {
        _ = allocator;
        d.clear(diag);
        return .{ .entries = self.definitions };
    }
    pub fn decide(self: Toolbox, name: []const u8, diag: ?*d.Diagnostic) d.Error!q.Decide {
        return self.select(q.Decide, name, diag);
    }
    pub fn filter(self: Toolbox, name: []const u8, diag: ?*d.Diagnostic) d.Error!q.Filter {
        return self.select(q.Filter, name, diag);
    }
    pub fn find(self: Toolbox, name: []const u8, diag: ?*d.Diagnostic) d.Error!q.Find {
        return self.select(q.Find, name, diag);
    }
    pub fn recognize(self: Toolbox, name: []const u8, diag: ?*d.Diagnostic) d.Error!q.Recognize {
        return self.select(q.Recognize, name, diag);
    }
    pub fn relate(self: Toolbox, name: []const u8, diag: ?*d.Diagnostic) d.Error!q.Relate {
        return self.select(q.Relate, name, diag);
    }
    pub fn choose(self: Toolbox, comptime E: type, name: []const u8, diag: ?*d.Diagnostic) d.Error!q.Choose(E) {
        return self.select(q.Choose(E), name, diag);
    }
    pub fn tag(self: Toolbox, comptime E: type, name: []const u8, diag: ?*d.Diagnostic) d.Error!q.Tag(E) {
        return self.select(q.Tag(E), name, diag);
    }
    pub fn score(self: Toolbox, comptime E: type, name: []const u8, diag: ?*d.Diagnostic) d.Error!q.Score(E) {
        return self.select(q.Score(E), name, diag);
    }
    pub fn rank(self: Toolbox, comptime E: type, name: []const u8, diag: ?*d.Diagnostic) d.Error!q.Rank(E) {
        return self.select(q.Rank(E), name, diag);
    }
};
fn wordsKey(comptime function: @import("types.zig").Function) []const u8 {
    return switch (function) {
        .choose => "choices",
        .tag => "labels",
        else => "levels",
    };
}
