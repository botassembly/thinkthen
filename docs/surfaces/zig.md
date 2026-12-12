# Zig functions that answer questions about text

ThinkThen is a classifier you call like a function. It reads text, answers one bounded question, and hands back a result you can branch on.

Use Zig 0.17.0. Each ThinkThen release supports exactly one Zig version, the one in its `build.zig.zon`. Run `zig fetch --save=thinkthen https://github.com/botassembly/thinkthen/releases/download/v0.3.0/thinkthen-zig-0.3.0-linux-x86_64.tar.gz`, or name the `linux-arm64` or `macos-arm64` archive, or on Windows `thinkthen-zig-0.3.0-windows-x86_64.zip`. The package includes the engine. Then import the module in `build.zig` and install the engine beside your program:

```zig
const std = @import("std");
const thinkthen = @import("thinkthen");

pub fn build(b: *std.Build) !void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const dependency = b.dependency("thinkthen", .{ .target = target, .optimize = optimize });
    const executable = b.addExecutable(.{
        .name = "example",
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/main.zig"),
            .target = target,
            .optimize = optimize,
            .link_libc = true,
        }),
    });
    executable.root_module.addImport("thinkthen", dependency.module("thinkthen"));
    const installed = b.addInstallArtifact(executable, .{});
    try thinkthen.installNative(b, dependency, installed);
    b.getInstallStep().dependOn(&installed.step);
}
```

Run `zig build`, then `./zig-out/bin/example`. The package's README has the Windows steps. Set `THINKTHEN_API_KEY` in the environment first.

A one-record call returns `error.Failed` at the call when its record could not be judged, with the reason in `diag`. A successful call returns an answered or unsure result, with `.failure` null. Many-record calls retain failed results, so the shared result type still represents all three states:

- **answered**: there is an answer, and `is_refund.answer(&diag)` gives it.
- **not sure**: the model's number fell between the two bars you set, or no choice was likely enough.
- **failed**: the record could not be judged, or the service did not respond.

Three rules hold for every function on this page.

1. **Reading the answer fails when there is none.** On a successfully returned scalar result, `answer` can return `error.Unsure`. On a many-record result, form entry or saved row, it can also return `error.Failed`. A missing answer never reads as "no" or as an empty value.
2. **Checking the state never fails.** `is_refund.status`, `is_refund.probability` and `is_refund.failure` are plain fields, always safe to read.
3. **Printing never fails.** `{f}` in any print shows the answer, `unsure`, or `failed:` with the reason. The only error it can pass on is the writer's own.

## decide

### The simplest if

Zig's `if` takes only a `bool`, so the `if` reads the answer.

```zig
const std = @import("std");
const tt = @import("thinkthen");

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    var stdout = std.Io.File.stdout().writerStreaming(init.io, &.{});
    var diag: tt.Diagnostic = .{};
    errdefer std.debug.print("{f}\n", .{diag});
    var client = try tt.Client.init(.{}, &diag);
    defer client.deinit();

    const asks_refund: tt.Decide = .{ .question = "Does the customer request a refund?" };
    const is_refund = try client.decide(arena, asks_refund, "Please refund my order.", &diag);

    if (try is_refund.answer(&diag)) {
        try stdout.interface.print("refund queue\n", .{});
    } else {
        try stdout.interface.print("inbox\n", .{});
    }
}
```

If the message could not be judged, `client.decide` returns `error.Failed` at the call and its `try` passes it up. The `if` never receives a failed result and never falls through to `inbox`. With one bar the returned decide result is yes or no; two bars can make its answer read return `error.Unsure`.

Don't give `catch` a value on an answer read. `is_refund.answer(&diag) catch false` compiles, and it turns not sure and failed into a quiet no. No example on this page does it.

Every function that can fail returns an error union, and `try` passes the error up to `main`, where the `errdefer` line prints the reason. `tt.Client.init` reports setup and usage errors, such as a missing key. `client.decide` also reports a failed judgement at the call. Other call errors keep their existing classifications; not every error becomes `error.Failed`. `answer` is the answer read. Zig does not compile a call whose error you ignore.

A Zig error is a bare name, so the code and the message travel in `diag`, a `tt.Diagnostic` you declare yourself and start as `.{}`. Calls take a pointer to it and fill it for engine failures; allocation and caller-source errors need not have an engine diagnostic. A result is a plain struct that lives in the allocator you pass, which must be an arena: a result is never freed piece by piece, only with its arena. `init.arena` lasts until the program exits. You close what you open: the client has a `deinit`. The later examples are the body of a `main` like this one, with `init`, `arena`, `stdout`, `diag` and `client` already made.

### Yes, no, or not sure

Set two bars and decide can also be not sure. `is_refund.status` tells you whether there is a yes or no to read.

```zig
const asks_refund: tt.Decide = .{
    .question = "Does the customer request a refund?",
    .threshold = .band(0.2, 0.8),
};
const is_refund = try client.decide(arena, asks_refund, "Where is my parcel?", &diag);

if (is_refund.status == .answered) {
    const yes = try is_refund.answer(&diag);
    try stdout.interface.print("{s}\n", .{if (yes) "refund queue" else "inbox"});
} else {
    try stdout.interface.print("a person reads it\n", .{});
}
```

You can also branch on the read. This scalar call has succeeded, so only not sure can occur at runtime. The shared `tt.NoAnswer` error set still includes `error.Failed` for bulk rows and entries; propagate that arm rather than treating it as not sure.

```zig
if (is_refund.answer(&diag)) |yes| {
    try stdout.interface.print("{s}\n", .{if (yes) "refund queue" else "inbox"});
} else |err| {
    if (err == error.Unsure) {
        try stdout.interface.print("a person reads it\n", .{});
    } else {
        return err;
    }
}
```

### Did the call work

```zig
const asks_refund: tt.Decide = .{ .question = "Does the customer request a refund?" };
if (client.decide(arena, asks_refund, "Please refund my order.", &diag)) |is_refund| {
    try stdout.interface.print("{f}\n", .{is_refund});
} else |err| {
    if (err == error.Failed) {
        try stdout.interface.print("could not judge it: {f}\n", .{diag});
    } else {
        try stdout.interface.print("the call did not complete: {f}\n", .{diag});
        return err;
    }
}
```

`error.Failed` reports a failed judgement, including a service failure returned for that record. The other `tt.Error` members are the other classes of error, as [Errors](#errors) lists them, and allocation and caller-source failures. The broad branch above propagates those other call errors after printing their diagnostic. No answer is read in either error branch.

Not sure counts as a successful call. The result is returned and printing is safe; only its answer read can return `error.Unsure`. Printed text goes straight to the writer, with no allocation to free.

### Both bars and the probability

```zig
const asks_refund: tt.Decide = .{
    .question = "Does the customer request a refund?",
    .threshold = .band(0.2, 0.8),
};
const is_refund = try client.decide(arena, asks_refund, "Where is my parcel?", &diag);

if (is_refund.probability) |probability| {
    try stdout.interface.print("{d}\n", .{probability});
}
```

- No `.threshold`: one bar at 0.5. The answer is always yes or no.
- `.threshold = .cut(0.7)`: one bar. Yes at 0.7 or above, otherwise no.
- `.threshold = .band(0.2, 0.8)`: two bars. No below 0.2, not sure from 0.2 up to 0.8, yes at 0.8 or above.

`probability` is the number ThinkThen compared with your bars: the model's probability of yes. A confident no has a low probability, such as `0.05`. A returned scalar decide result has it even when unsure; failed bulk rows have null probability.

The number is the model's own. To choose bars for your data, run examples you have already labelled through `client.decideAll`, save each `probability`, and compare with your labels.

To choose bars from reviewed answers, ask through `client.call` ([Any operation](#any-operation)) with `"operation": "ask"`, which gives each row as JSON. `{"operation": "run", "question": QUESTION, "rows": ROWS}` then gives the saved run, `{"manifest": ..., "rows": [...]}`, as `thinkthen decide --save-run` saves it; a record without an `id` gets its position. Keep it wherever you like. `{"operation": "labels", ...}` keys your reviewed answers, and `audit` with the run's `manifest` and `rows`, that `key` and `"fit": {"kind": "threshold"}` fits a bar. `{"operation": "diff", "left": RUN, "right": OTHER_RUN, "key": LABELS}` compares two saved runs of the same records, such as two models' answers.

## choose with your own choices

Give your choices as an `enum`. The answer comes back as a member of it.

```zig
const std = @import("std");
const tt = @import("thinkthen");

const Topic = enum { billing, shipping, other };

fn teamFor(topic: Topic) []const u8 {
    return switch (topic) {
        .billing => "billing team",
        .shipping => "warehouse",
        .other => "front desk",
    };
}

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    var stdout = std.Io.File.stdout().writerStreaming(init.io, &.{});
    var diag: tt.Diagnostic = .{};
    errdefer std.debug.print("{f}\n", .{diag});
    var client = try tt.Client.init(.{}, &diag);
    defer client.deinit();

    const asks_topic: tt.Choose(Topic) = .{ .question = "What is the message about?" };
    const topic = try client.choose(arena, asks_topic, "I was charged twice for one invoice.", &diag);

    if (topic.status == .unsure) {
        try stdout.interface.print("a person reads it\n", .{});
    } else {
        const choice = try topic.answer(&diag);
        try stdout.interface.print("{s}\n", .{teamFor(choice)});
    }
}
```

choose can be not sure even when you set no bar. Its bar is 0.5 on the best choice, and with three choices all three can fall below it. So check `topic.status` before reading the answer. `.threshold = .cut(0.3)` moves the bar.

The member names (`billing`, `shipping`, `other`) are what the model reads, so make each a plain word or short phrase, not a code. Zig writes a phrase as a quoted name, such as `@"late delivery"`. `tt.Choose(Topic)` is the choose question whose choices are `Topic`'s members, so there is no list to keep in step with the enum. `{f}` on `topic` prints the word, such as `billing`.

Add a member to `Topic` and the compiler refuses `teamFor` until you handle it.

A choose result does not go in an `if`, and is not equal to its answer. `if (topic)` and `topic == .billing` do not compile. Read `topic.answer(&diag)`.

Plain strings also work, `tt.Choose([]const u8)` with `.choices = &.{ "billing", "shipping", "other" }`, and the answer is then a `[]const u8`.

## Many records

`client.decideAll` takes the same question as `client.decide` and a slice of records, and its `next` gives one result per record, in order. Each result carries your own record as `item`.

```zig
const messages = [_][]const u8{
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.",
};
const asks_refund: tt.Decide = .{
    .question = "Does the customer request a refund?",
    .threshold = .band(0.2, 0.8),
};

var refund_checks = try client.decideAll(init.gpa, asks_refund, &messages, &diag);
defer refund_checks.deinit();
while (try refund_checks.next(&diag)) |is_refund| {
    if (is_refund.status == .unsure) {
        try stdout.interface.print("a person reads it: {s}\n", .{is_refund.item});
    } else if (is_refund.status == .failed) {
        try stdout.interface.print("try again later: {s}\n", .{is_refund.item});
    } else if (try is_refund.answer(&diag)) {
        try stdout.interface.print("refund queue: {s}\n", .{is_refund.item});
    } else {
        try stdout.interface.print("inbox: {s}\n", .{is_refund.item});
    }
}
```

One failed record does not stop the loop. Each result keeps its own state, with `position` counted from 1 and the record's `id` when it has one. `next` returns `null` after the last result. An error from `next` is for the call itself failing, such as when it is cancelled, and the loop ends after it.

To stop on an encountered failed bulk row, use the shared result's explicit check:

```zig
var refund_checks = try client.decideAll(init.gpa, asks_refund, &messages, &diag);
defer refund_checks.deinit();
while (try refund_checks.next(&diag)) |is_refund| {
    const checked = try is_refund.errIfFailed(&diag);
    try stdout.interface.print("{f}\n", .{checked});
}
```

`errIfFailed` returns `error.Failed` for a failed row, filling `diag`, and otherwise returns the same row. Unsure does not fail this check, and printing is safe. The helper remains on the shared result type but is redundant for an ordinary successful scalar call. An `All` call with one input still retains that input's failure as a row.

Pass the whole collection to one call so ThinkThen can send the records in batches. Every function but filter and rank has an `All` form like this one. The call borrows your records and hands each one back as `item`: it is the same value you passed, not a copy of its bytes, so keep `messages` alive until the call's `deinit`. The allocator you pass holds the call's own bookkeeping. Each result is valid until the next `next` or the call's `deinit`, so the loop uses no more memory as it goes. To keep a result longer, read it with `nextInto(arena, &diag)` and it lives in your arena instead. `deinit` stops the call, so leaving the loop early is safe.

To save every result, `try std.json.Stringify.value(is_refund, .{}, &stdout.interface)` writes it to any writer as one line of JSON. It includes the state, so nothing is lost.

## Many-result not sure or failed

Here the results come from a many-record call using the messages and two-bar question above, so all three states remain possible.

```zig
var refund_checks = try client.decideAll(init.gpa, asks_refund, &messages, &diag);
defer refund_checks.deinit();
while (try refund_checks.next(&diag)) |is_refund| {
    if (is_refund.status == .unsure) {
        try stdout.interface.print("a person reads it\n", .{});
    } else if (is_refund.status == .failed) {
        try stdout.interface.print("try again later\n", .{});
    } else if (try is_refund.answer(&diag)) {
        try stdout.interface.print("refund queue\n", .{});
    } else {
        try stdout.interface.print("inbox\n", .{});
    }
}
```

Yes and no are the two answers. Not sure and failed are the two ways of having none. To name every state and have the compiler confirm none is missed, `switch` on the error of the read with no `else` branch. Each branch can also read what belongs to its state: the probability, or the error code.

```zig
fn whereItGoes(is_refund: tt.Row(tt.Decide, []const u8), buffer: []u8) ![]const u8 {
    if (is_refund.answer(null)) |yes| {
        return if (yes) "refund queue" else "inbox";
    } else |err| switch (err) {
        error.Unsure => return std.fmt.bufPrint(buffer, "a person reads it: {d}", .{is_refund.probability.?}),
        error.Failed => return std.fmt.bufPrint(buffer, "try again later: {s}", .{is_refund.failure.?.name()}),
    }
}
```

Leave out a branch and the code does not compile. `tt.Row(tt.Decide, []const u8)` is a decide result about a `[]const u8` record. `is_refund.status` gives the bare state, `.answered`, `.unsure` or `.failed`, for when you only want to count or store it.

The same `tt.Row(tt.Decide, []const u8)` type serves scalar and bulk calls. Its static failed case and two-error answer-read set remain even though a successful scalar call cannot return a failed row. Invoke the helper on actual bulk rows, printing before the next row invalidates their borrowed storage:

```zig
var refund_checks = try client.decideAll(init.gpa, asks_refund, &messages, &diag);
defer refund_checks.deinit();
while (try refund_checks.next(&diag)) |is_refund| {
    var buffer: [256]u8 = undefined;
    const destination = try whereItGoes(is_refund, &buffer);
    try stdout.interface.print("{s}: {s}\n", .{ destination, is_refund.item });
}
```

Put `whereItGoes` at file scope beside `main`, as with `teamFor`. `tt.NoAnswer` groups not sure and failed when either means there is no answer to use; route them separately when their treatment differs.

## filter

filter means "give me the yeses". It hands back your own records, in order.

```zig
const messages = [_][]const u8{
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.",
};
const asks_refund: tt.Filter = .{ .question = "Does the customer request a refund?" };

var call = try client.filter(init.gpa, asks_refund, &messages, &diag);
defer call.deinit();
while (try call.next(&diag)) |refund_request| {
    try stdout.interface.print("refund queue: {s}\n", .{refund_request});
}
```

filter takes one bar, so every record is a yes or a no and none is left out for being not sure. `.threshold = .cut(0.7)` moves the bar. Two bars are refused: `tt.Filter`'s `threshold` is a `tt.Cut`, so `.band(0.2, 0.8)` does not compile there. When you want not sure, use `client.decideAll` with a `tt.Decide` question, as in the section above. A saved filter question with two bars is refused with `error.Usage` and the native `usage.threshold` reason. The loader names the generic `decide` alternative; its Zig spelling is `client.decideAll`.

If a record fails, you still get every kept record first. Then, where it would have returned `null`, `next` returns `error.Failed` once, and `call.failed()` holds every failed result, each with its `item`.

```zig
var call = try client.filter(init.gpa, asks_refund, &messages, &diag);
defer call.deinit();
while (call.next(&diag)) |kept| {
    const refund_request = kept orelse break;
    try stdout.interface.print("refund queue: {s}\n", .{refund_request});
} else |err| switch (err) {
    error.Failed => for (call.failed()) |failed| {
        try stdout.interface.print("try again later: {s} ({f})\n", .{ failed.item, failed });
    },
    else => return err,
}
```

## tag

Labels work as choices do. The answer is a `std.EnumSet` of the members that fit, and it can be empty.

```zig
const Topic = enum { billing, shipping };

const asks_topics: tt.Tag(Topic) = .{ .question = "Which topics appear?" };
const topics = try client.tag(arena, asks_topics, "I was charged twice and my parcel is late again.", &diag);

const fits = try topics.answer(&diag);
if (fits.contains(.billing)) {
    try stdout.interface.print("billing team\n", .{});
}
var members = fits.iterator();
while (members.next()) |topic| {
    try stdout.interface.print("{t}\n", .{topic});
}
```

tag is never not sure. `.threshold` sets how likely a label must be to count. `fits` is a plain value of yours, with nothing to free.

## score

Levels name a scale, lowest first. The answer is a number from 0 to 1 along it. The order of the fields in the `Urgency` enum declaration defines the scale, lowest first; explicit numeric tags do not reorder it. The same declaration order is used for rank and score questions inside a form.

```zig
const Urgency = enum { routine, urgent };

const asks_urgency: tt.Score(Urgency) = .{ .question = "How urgent is the request?" };
const urgency = try client.score(arena, asks_urgency, "Please refund my order.", &diag);

const score = try urgency.answer(&diag);
if (score > 0.5) {
    try stdout.interface.print("answer today\n", .{});
}
try stdout.interface.print("{d:.2}\n", .{score});
```

The score is a position between your levels, not one of them, so it is an `f64` and there is nothing to `switch` on. To get exactly one level back, ask with a `tt.Choose` question. score is never not sure.

## rank

rank puts many records in order along your levels, highest first.

```zig
const messages = [_][]const u8{
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.",
};
const asks_urgency: tt.Rank(Urgency) = .{ .question = "How urgent is the request?" };

var call = try client.rank(init.gpa, asks_urgency, &messages, &diag);
defer call.deinit();
while (try call.next(&diag)) |ranked| {
    const rank = try ranked.answer(&diag);
    try stdout.interface.print("{d} {s}\n", .{ rank, ranked.item });
}
```

`ranked.answer(&diag)` gives the rank, starting at 1, and `ranked.item` is your record. rank reads the whole collection before it gives anything back. `.top = 5` on the question retains the five highest-ranked answered records after judging the collection. Failed records still come last. A failed record comes back after the ranked ones, with `status` set to `.failed`.

## find

find points to the one line that answers.

```zig
const message = "Morgan works for Example Group.\nPlease refund my order.";
const asks_action: tt.Find = .{ .question = "Which line states the requested action?" };
const action = try client.find(arena, asks_action, message, &diag);

if (action.status == .unsure) {
    try stdout.interface.print("a person reads it\n", .{});
} else if (try action.answer(&diag)) |span| {
    try stdout.interface.print("{s}\n", .{span.text});
} else {
    try stdout.interface.print("no line answers\n", .{});
}
```

The answer is a `tt.Span` with `text`, `start` and `end`, or `null` when no line answers. The offsets count bytes, as Zig slices do, so `message[span.start..span.end]` is the line. `span.text` lives in the same arena as the result. Like choose, find can be not sure with no bar set.

## recognize

```zig
const finds_names: tt.Recognize = .{ .kinds = &.{ "person", "organization" } };
const names = try client.recognize(arena, finds_names, "Morgan works for Example Group.", &diag);

const found = try names.answer(&diag);
for (found) |name| {
    try stdout.interface.print("{s} {s}\n", .{ name.kind, name.text });
}
```

Each name also has `start`, `end` and `probability`. The answer can be empty. recognize is never not sure. The names live in the same arena as the result: don't free them, and don't use them after you free the arena.

## relate

```zig
const message = "Morgan works for Example Group.\nPlease refund my order.";
const finds_relations: tt.Relate = .{ .rules = &.{
    .{ .source = "person", .target = "organization", .relation = "works_for" },
} };
const relations = try client.relate(arena, finds_relations, message, &diag);

const found = try relations.answer(&diag);
for (found) |relation| {
    try stdout.interface.print("{s} {s} {s}\n", .{ relation.source.text, relation.relation, relation.target.text });
}
```

A rule names the kind it starts from as `source`, the kind it points to as `target`, and the relation. Each relation has `source`, `target`, `relation`, `probability` and `either`. `relations.detail` holds every name found, in its `names`, including names in no relation. It is an optional, `null` when the result has no detail. The relations and names live in the same arena as the result.

## annotate

annotate asks several questions of each record and gives back one form per record.

```zig
const messages = [_][]const u8{
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.",
};
const asks_refund: tt.Decide = .{
    .question = "Does the customer request a refund?",
    .threshold = .band(0.2, 0.8),
};
const asks_topic: tt.Choose(Topic) = .{ .question = "What is the message about?" };
const asks_urgency: tt.Score(Urgency) = .{ .question = "How urgent is the request?" };

const questions = tt.annotate(.{
    .refund = asks_refund,
    .topic = asks_topic,
    .urgency = asks_urgency,
});

var forms = try client.annotateAll(init.gpa, questions, &messages, &diag);
defer forms.deinit();
while (try forms.next(&diag)) |form| {
    if (form.status == .failed) {
        try stdout.interface.print("try again later: {s}\n", .{form.item});
        continue;
    }
    const entries = try form.answer(&diag);
    if (entries.refund.status == .failed or entries.topic.status == .failed or
        entries.urgency.status == .failed)
    {
        try stdout.interface.print("try again later: {s}\n", .{form.item});
    } else if (entries.refund.status == .unsure or entries.topic.status == .unsure or
        entries.urgency.status == .unsure)
    {
        try stdout.interface.print("a person reads it: {s}\n", .{form.item});
    } else if (try entries.refund.answer(&diag)) {
        const choice = try entries.topic.answer(&diag);
        const score = try entries.urgency.answer(&diag);
        try stdout.interface.print("refund queue: {t} {d:.2}\n", .{ choice, score });
    }
}
```

Each entry of a form is a result of its own function, with its own state. `form.answer(&diag)` is the form's answer read: it gives the entries, one field for each name you gave. `entries.refund` is a decide result, so its `answer` is the yes or no. One entry can be not sure while the others answer. Asking for a name the form does not have does not compile, and neither does reading an entry as another function's answer. Here `Topic` is the three-choice enum from the choose section.

`tt.annotate` copies each question you give it, so `questions` is a value of its own.

A form can be answered while an entry failed. This example checks all three entries before reading their answers: failed entries go to retry, not-sure entries go to a person, and only answered entries reach the refund branch.

A scalar `client.annotate(arena, questions, message, &diag)` returns `error.Failed` only when the parent form failed. An answered parent is returned even if one, several or all entries failed. Promotion checks the parent's own state, not the recursive helper.

```zig
const form = try client.annotate(arena, questions, "Please refund my order.", &diag);
_ = try form.errIfFailed(&diag);
```

The optional second line explicitly checks the parent and every entry. It fails for any failed entry, never merely an unsure entry, and otherwise returns the same form unchanged. It also works on bulk forms. A parent-only check never authorizes reading an unchecked entry's answer.

## Say what each answer means

When a short question is not enough, say what the answers mean.

```zig
const asks_refund: tt.Decide = .{
    .question = "Does the customer request a refund?",
    .yes_means = "the customer wants money back, including for a duplicate charge",
    .no_means = "the customer wants anything else",
};

const asks_topic: tt.Choose(Topic) = .{
    .question = "What is the message about?",
    .descriptions = .{
        .billing = "charges, invoices and refunds",
        .shipping = "parcels and delivery",
    },
};

const is_refund = try client.decide(arena, asks_refund, "I was charged twice for one invoice.", &diag);
const topic = try client.choose(arena, asks_topic, "I was charged twice for one invoice.", &diag);
try stdout.interface.print("{f} {f}\n", .{ is_refund, topic });
```

`tt.Decide` and `tt.Filter` questions take `.yes_means` and `.no_means`. `tt.Choose`, `tt.Tag`, `tt.Score` and `tt.Rank` questions take `.descriptions`, keyed by your choices, labels or levels. A key that is not a member does not compile.

## Records and fields

A record is a `[]const u8` of UTF-8 text, or any other value `std.json` can write, such as a struct of your own. `.field = "/text"` on the question picks one field of it. Without it, ThinkThen judges the whole record. JSON you already hold as bytes goes in as `tt.Record{ .json = bytes }`, so that it is not read as text.

Give struct records an `id` field. Each result carries it back as `id`.

Zig has no conversion to set up for your own struct: `std.json` writes its fields as they are, and a `jsonStringify` method on the type changes what is sent. `item` hands your struct back.

A one-record call given a slice or an array of records does not compile, and the error names the `All` form. JSON bytes that hold an array are one record. A blank scalar record (an empty string, only spaces, or an empty struct) returns `error.Failed` at the call with code `record.empty` in `diag`, before any service request. An `All` call retains the failed row even with one input.

A one-record call is done with everything you passed when it returns. A many-record call copies its question when it opens, and borrows your records until its `deinit`.

## Saved questions

A question is a value. Build it once with its options, and many calls can share one definition.

```zig
const Ticket = struct { id: []const u8, text: []const u8 };

const asks_refund: tt.Decide = .{
    .question = "Does the customer request a refund?",
    .threshold = .band(0.2, 0.8),
    .field = "/text",
};
const is_refund = try client.decide(arena, asks_refund, Ticket{ .id = "a1", .text = "Please refund my order." }, &diag);
try stdout.interface.print("{f}\n", .{is_refund});
```

There is one type per function, such as `tt.Choose` and `tt.Score`. A `tt.Toolbox` keeps named questions in a JSON file:

```zig
const saved = try std.Io.Dir.cwd().readFileAlloc(init.io, "toolbox.json", init.gpa, .limited(1 << 20));
defer init.gpa.free(saved);
var toolbox = try tt.Toolbox.fromJson(init.gpa, saved, &diag);
defer toolbox.deinit();

const asks_topic = try toolbox.choose(Topic, "topic", &diag);
const topic = try client.choose(arena, asks_topic, Ticket{ .id = "a1", .text = "Where is my parcel?" }, &diag);
try stdout.interface.print("{f}\n", .{topic});
```

`toolbox.choose` returns `error.Usage` when the toolbox has no entry of that name, when the entry asks another function, or when the saved choices are not exactly `Topic`'s members, in the same order. `diag` says which. The question you select borrows its text from the toolbox, so keep the toolbox until your last call with it.

## Settings

`tt.Client.init(.{}, &diag)` reads `THINKTHEN_API_KEY` and `THINKTHEN_BACKEND` from the environment. To choose settings yourself, fill in the first argument and make the same calls on that client.

```zig
var client = try tt.Client.init(.{
    .model = "...",
    .batch = 16,
    .retry = .{ .max_retries = 5, .initial_backoff_ms = 500, .attempt_timeout_ms = 120_000 },
}, &diag);
defer client.deinit();

const is_refund = try client.decide(arena, asks_refund, "Please refund my order.", &diag);
try stdout.interface.print("{f}\n", .{is_refund});
```

The fields are `backend`, `url`, `model`, `api_key`, `batch` and `retry`. `retry` takes the number of retries, the first wait and the time allowed for one attempt, both in milliseconds. The client copies the settings, so they need not outlive `init`. A client opened with settings still reads the key from the environment when you set none. Keep the key in the environment, not in your code.

Every call waits for its answer. ThinkThen's calls have no async form, so a caller who must not wait runs the call on a thread of its own. One client is safe to share between threads.

## Usage

```zig
const is_refund = try client.decide(arena, asks_refund, "Please refund my order.", &diag);
try stdout.interface.print("{f}\n", .{is_refund});

const usage = try client.usage(&diag);
try stdout.interface.print("{d} {?d} {?d}\n", .{ usage.attempts, usage.input_tokens.reported, usage.output_tokens.reported });
```

`client.usage` counts everything the client has sent so far: `attempts`, `responses`, retries, bytes sent, and tokens in and out as the service reported them. `usage` is a plain struct of numbers that you own, with nothing to free.

## Cancel

```zig
var stop = try tt.Cancel.init(&diag);
defer stop.deinit();
var client = try tt.Client.init(.{ .cancel = &stop }, &diag);
defer client.deinit();

const is_refund = try client.decide(arena, asks_refund, "Please refund my order.", &diag);
try stdout.interface.print("{f}\n", .{is_refund});
```

Calling `stop.cancel()` from another thread stops every call on that client, and each returns `error.Cancelled`. A many-record call also has `call.cancel()`, which stops that one call from any thread. Close `stop` with `deinit` once no thread will use it again. The client keeps its own hold on it, so the order of the two `deinit` calls does not matter.

## Any operation

Every operation the library offers runs through `client.call`, including those with no function of their own on this page. Give it the request as JSON and read each result as JSON.

```zig
const Totals = struct { attempts: u64 };
var usage_call = try client.call("{\"operation\":\"usage\"}", &diag);
defer usage_call.deinit();
while (try usage_call.next(&diag)) |result| {
    const totals = try std.json.parseFromSliceLeaky(Totals, arena, result, .{ .ignore_unknown_fields = true });
    try stdout.interface.print("{d} attempts\n", .{totals.attempts});
}
```

`{"operation": "describe"}` lists every operation with the JSON its request takes and its results hold. Records go in the request's `records`. `next` returns `null` after the last result, and `usage_call.cancel()` stops the call from any thread. Each result's bytes belong to the library until the next `next` or `deinit`, so copy what you keep, or parse it into your arena as above.

## Errors

The library gives every error one of six classes, and each class is one Zig error. The code and the message are in `diag`.

| Class | What happened | Zig error |
| --- | --- | --- |
| The caller's mistake | A bad threshold, a closed client, or a saved question that does not fit the type you asked for | `error.Usage` |
| A set-up problem | The client could not start, such as no API key, or the engine is not installed beside your program | `error.Setup` |
| The backend | The service failed, refused or answered badly for the whole call | `error.Backend` |
| A failed record | A record could not be judged, including blank input or a service failure on its own result | `error.Failed` |
| Cancelled | `stop.cancel()` or `call.cancel()` stopped the call | `error.Cancelled` |
| A fault in ThinkThen | Something the library did not expect | `error.Internal` |

Where each shows:

| What happened | Where it shows | What you get |
| --- | --- | --- |
| A mistake in the call | At the call | `error.Usage`. A list given to a one-record call, two bars given to filter, a filter or rank question in a form, and a form name that does not exist do not compile |
| A scalar record could not be judged | At the scalar call | `error.Failed`, with code, message and HTTP status in `diag`; no result is returned |
| A many-record result or form entry failed | At its answer read or explicit `errIfFailed` | `error.Failed`, with its reason in `diag` and the row's `failure` |
| A scalar annotate parent failed | At the scalar call; bulk retains the failed form | `error.Failed` |
| An answered annotate parent contains failed entries | Call returns it; failed-entry reads or recursive `errIfFailed` report failure | `error.Failed` at that later read/check |
| A filter's records failed | After every kept record, where `next` would return `null` | `error.Failed` once; `call.failed()` holds the failed results |
| Allocation failed, or a custom record source could not supply input | At the operation | `error.OutOfMemory`, or `error.RecordSource` for the source API |
| Not sure | When you read the answer | `error.Unsure` |
| You print a result, store it, or read its `status`, `probability` or `failure` | Never | |

Two error sets let you handle by meaning:

- `tt.NoAnswer` is "there was no answer to read". It is `error.Unsure` or `error.Failed`, and `else |_|` on a read covers both.
- `tt.Error` is "something went wrong". Calls return it: the six classes, `error.OutOfMemory` and `error.RecordSource`. It never holds `error.Unsure`, because not sure is a result and not an error. So in a function that returns `tt.Error!void`, `try` on an answer read does not compile until you say what not sure should do.

A mistake in the read itself can't happen: each result's `answer` gives its own function's type, so there is no wrong read to call.

`diag.code()` is the error's code as text, such as `usage.threshold`, written by the library; a newer library may give codes this page does not name. `diag.message()` is the library's message, `diag.http_status` the backend's status when there is one, and `{f}` prints the code and the message as one line. An engine that did not load has no code, only a message. A failed bulk result or entry keeps the same three things in its `failure`: `code`, `message` and `http_status`. A not-sure result carries its `probability`.

Start every diagnostic as `.{}`. Each call clears it first. You may pass `null` where you don't want the message.

## Ownership and freeing

Zig has no hidden allocations: every call that needs memory takes an allocator, and everything you open has a `deinit`.

| Value | How you get it | Who frees it, and when |
| --- | --- | --- |
| `tt.Client` | `tt.Client.init` | You, with `client.deinit()`, after your last call on it. Many-record calls already open keep running |
| The settings given to `tt.Client.init` | You write them | Nobody. The client copies them before `init` returns |
| `tt.Decide` and the other question values, and the value from `tt.annotate` | You write them | Nobody. They are plain values that point at your strings. A call copies the question when it opens |
| `tt.Toolbox` | `tt.Toolbox.fromJson` | You, with `toolbox.deinit()`. A question selected from it borrows its text, so keep the toolbox until your last call with that question |
| The bytes of the toolbox file | `readFileAlloc` | You, with `init.gpa.free(saved)`, any time after `fromJson` returns |
| A many-record call | `client.decideAll` and the other `All` forms, `client.filter`, `client.rank` | You, with `call.deinit()`, which also stops it. Its bookkeeping lives in the allocator you passed |
| `tt.Cancel` | `tt.Cancel.init` | You, with `stop.deinit()`. Each client and call opened with it keeps its own hold, so the order of the `deinit` calls does not matter |
| A call from `client.call` | `client.call` | You, with `deinit`, which also stops it. Calling it twice is safe |
| A result from `client.call`'s `next` | `next` | The library. It frees the bytes at the next `next` or at `deinit`; copy what you keep |
| A result from a one-record call | `client.decide` and its siblings | The arena you passed. It ends when you free or reset that arena. It has no `deinit` of its own |
| A result from `next`, a record from a filter call's `next`, and the results in `call.failed()` | A many-record call | The call. A result ends at the next `next` or at `deinit`. The failed results last until `deinit` |
| A result from `nextInto` | A many-record call | The arena you passed |
| The records a `tt.RecordSource` gives a call | The source's `next` | The call copies each one into the allocator you passed and frees the copy when its result arrives, or as soon as the library says it needs no more, as for a record a filter declined |
| `tt.Span`, the slices of `tt.Name` and `tt.Relation`, a `[]const u8` choice, `detail`, `failure.message`, `id`, and a form's entries | An answer read, or a field of a result | Wherever the result lives. Never free them. They end when the result does |
| `bool`, enum member, `std.EnumSet`, `f64` and `u64` answers, and `tt.Usage` | An answer read, or `client.usage` | Nobody. They are plain values of yours |
| `item` | Your own record | You. A call only borrows it, so keep your records alive until the call's `deinit`, and for as long as you read `item` |
| `tt.Diagnostic` | You declare it as `.{}`. A failing call fills it | Nobody. It keeps its text inside itself, so it outlasts the result or call that failed, and it cuts a message too long to hold |
| Question text, kinds, rules and descriptions you pass in | You | You, any time after the call that uses them has opened |

The library owns each result's bytes until the layer frees them with the library's one free function, at the next read or `deinit`. Freeing twice, or not reading a result at all, is safe on the library's side. A call's records, rows and bookkeeping come from the allocator you pass, by Zig's usual rules, so a leak-checking allocator such as `std.testing.allocator` sees them all returned. Three small allocations take no allocator: `tt.Cancel` keeps its list of calls in the C allocator and frees it when its last holder lets go, and `tt.Client.init` and a failed call's error report use a stack buffer that falls back to the page allocator when the settings or the report outgrow it, freed before they return.

A result is plain data, so assigning one to another variable copies only the struct. Both copies point into the same arena, and neither is freed alone.

A client may be shared by every thread. One thread at a time reads a call. `stop.cancel()` and `call.cancel()` may run on any thread. An arena serves one thread at a time, so give each thread its own for results.
