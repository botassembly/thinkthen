# C# functions that answer questions about text

ThinkThen is a classifier you call like a function. It reads text, answers one bounded question, and hands back a result you can branch on.

Use .NET 10 or later. Run `dotnet add package Botassembly.ThinkThen`. The package includes the engine. Set `THINKTHEN_API_KEY` in the environment first.

A one-record call throws `FailedException` when awaited if its record could not be judged. A successful call returns an answered or unsure result, with `IsFailed` false. The shared result type also represents many-record results, so it retains all three states:

- **answered**: there is an answer, and `result.Answer` is it.
- **not sure**: the model's number fell between the two bars you set, or no choice was likely enough.
- **failed**: the record could not be judged, or the service did not respond.

Three rules hold for every function on this page.

1. **Reading the answer throws when there is none.** On a successfully returned one-record result, `result.Answer` can throw `UnsureException`. On a many-record result, form entry or saved row, it can also throw `FailedException`. A missing answer never reads as "no" or as an empty value.
2. **Checking the state never throws.** `result.IsAnswered`, `result.IsUnsure`, `result.IsFailed` and `result.Probability` are always safe to read.
3. **Printing a result a call returned never throws.** `Console.WriteLine(result)` shows the answer, `unsure`, or `failed:` with the reason. A yes prints as `true` and a no as `false`, the same words the `thinkthen` command prints. `Console.WriteLine(result.Answer)` prints the bare answer C#'s own way, `True`. The core prints each row, so printing a row you built yourself that the core refuses, such as one with no source, or a choose or find row with no probability, throws `UsageException`.

## decide

### The simplest if

A decide result goes straight into an `if`.

```csharp
using ThinkThen;

await using var client = new ThinkThenClient();

if (await client.DecideAsync("Does the customer request a refund?", "Please refund my order."))
{
    Console.WriteLine("refund queue");
}
else
{
    Console.WriteLine("inbox");
}
```

If the message could not be judged, awaiting `client.DecideAsync` throws `FailedException` at the call. The `if` never receives a failed result and never falls through to `inbox` for a failure. With one bar the returned decide result is yes or no; two bars can make the answer read in an `if` throw `UnsureException`.

A decide result works in `if`, in `? :` and after `!`. It is not a `bool`. To store the yes or no, or to join it with `&&`, read `isRefund.Answer`, which is a `bool`.

Later statement snippets run after the `using ThinkThen;` import and `await using var client` declaration. In a top-level program, put enum declarations after all top-level statements and local routing helpers. The choose and score sections separate declarations from statement snippets. The page uses one `Topic` enum and one `Urgency` enum.

### Yes, no, or not sure

Set two bars and decide can also be not sure. `IsAnswered` tells you whether there is a yes or no to read.

```csharp
var isRefund = await client.DecideAsync(
    "Does the customer request a refund?",
    "Where is my parcel?",
    new DecideOptions { Threshold = Threshold.Band(0.2, 0.8) });

if (isRefund.IsAnswered)
{
    Console.WriteLine(isRefund ? "refund queue" : "inbox");
}
else
{
    Console.WriteLine("a person reads it");
}
```

You can also let the read throw and catch `UnsureException`. The scalar call has already succeeded, so this read cannot report a failed result.

```csharp
try
{
    Console.WriteLine(isRefund ? "refund queue" : "inbox");
}
catch (UnsureException)
{
    Console.WriteLine("a person reads it");
}
```

### Did the call work

```csharp
try
{
    var isRefund = await client.DecideAsync(
        "Does the customer request a refund?", "Please refund my order.");
    Console.WriteLine(isRefund);
}
catch (FailedException failure)
{
    Console.WriteLine($"could not judge it: {failure.Message}");
}
catch (ThinkThenException failure)
{
    Console.WriteLine($"the call did not complete: {failure.Message}");
}
```

`FailedException` reports a failed judgement, including a service failure on its record. It inherits `NoAnswerException`, not `ThinkThenException`. Other engine call errors retain `ThinkThenException` and its existing subclasses; argument mistakes and cancellation retain their standard .NET exceptions. No answer is read inside either handler.

Not sure counts as a successful call. Reading its returned answer, including through a decide result's `if` shortcut, can throw `UnsureException`; neither catch above handles that result state.

### Both bars and the probability

```csharp
var isRefund = await client.DecideAsync(
    "Does the customer request a refund?",
    "Where is my parcel?",
    new DecideOptions { Threshold = Threshold.Band(0.2, 0.8) });
Console.WriteLine(isRefund.Probability);
```

- No threshold: one bar at 0.5. The answer is always yes or no.
- `Threshold.Cut(0.7)`: one bar. Yes at 0.7 or above, otherwise no.
- `Threshold.Band(0.2, 0.8)`: two bars. No below 0.2, not sure from 0.2 up to 0.8, yes at 0.8 or above.

`Probability` is the number ThinkThen compared with your bars: the model's probability of yes. A confident no has a low probability, such as `0.05`. It is a `double?`, present even for an unsure decide result. A failed many-record result has null probability.

The number is the model's own. To choose bars for your data, run examples you have already labelled through `client.DecideStreamAsync`, save each `Probability`, and compare with your labels.

To choose bars from reviewed answers, ask through `client.Call` ([Any operation](#any-operation)) with `"operation": "ask"`, which gives each row as JSON. `{"operation": "run", "question": QUESTION, "rows": ROWS}` then gives the saved run, `{"manifest": ..., "rows": [...]}`, as `thinkthen decide --save-run` saves it; a record without an `id` gets its position. Keep it wherever you like. `{"operation": "labels", ...}` keys your reviewed answers, and `audit` with the run's `manifest` and `rows`, that `key` and `"fit": {"kind": "threshold"}` fits a bar. `{"operation": "diff", "left": RUN, "right": OTHER_RUN, "key": LABELS}` compares two saved runs of the same records, such as two models' answers.

## choose with your own choices

Give your choices as the members of an `enum`. The answer comes back as one of them.

```csharp
enum Topic { Billing, Shipping, Other }
```

```csharp
static string TeamFor(Topic topic) => topic switch
{
    Topic.Billing => "billing team",
    Topic.Shipping => "warehouse",
    Topic.Other => "front desk",
};

var topic = await client.ChooseAsync(
    "What is the message about?",
    "I was charged twice for one invoice.",
    Enum.GetValues<Topic>());

if (topic.IsUnsure)
{
    Console.WriteLine("a person reads it");
}
else
{
    Console.WriteLine(TeamFor(topic.Answer));
}
```

choose can be not sure even when you set no bar. Its bar is 0.5 on the best choice, and with three choices all three can fall below it. So check `topic.IsUnsure` before reading the answer. `new ChooseOptions<Topic> { Threshold = Threshold.Cut(0.3) }`, passed as a last argument, moves the bar.

The model reads each member's name as lowercase words: `Billing` is read as `billing`, and `LateDelivery` as `late delivery`. So name your members with plain words or short phrases, not codes. The number behind a member is never sent. `Console.WriteLine(topic)` prints the word the model read, `billing`. `Console.WriteLine(topic.Answer)` prints the member C#'s own way, `Billing`.

Add a member to `Topic` and the compiler points at `TeamFor` until you handle it, with the project settings in “Many-result not sure or failed” below.

A choose result does not go in an `if`, and is not equal to its answer. `if (topic)` and `topic == Topic.Billing` do not compile. `topic.Equals(Topic.Billing)` is always `false`, because a result equals only another result. Compare `topic.Answer`.

Value equality and hashing cover only `function`, `status`, `answer`, `probability`, `error`, `position`, `id`, `source` and `detail`, using this language's names. They never include `item`, including on entries inside a form. Changing the caller's record cannot change a result's equality or hash.

A list of strings also works, `["billing", "shipping", "other"]`, and the answer is then a `string`.

## Many records

Each one-record function has a `Stream` form, such as `DecideStreamAsync`, that takes many records and gives one result per record, in order. Each result carries your own record as `Item`.

```csharp
string[] messages =
[
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.",
];

var refundChecks = client.DecideStreamAsync(
    "Does the customer request a refund?", messages,
    new DecideOptions { Threshold = Threshold.Band(0.2, 0.8) });

await foreach (var isRefund in refundChecks)
{
    if (isRefund.IsUnsure)
    {
        Console.WriteLine($"a person reads it: {isRefund.Item}");
    }
    else if (isRefund.IsFailed)
    {
        Console.WriteLine($"try again later: {isRefund.Item}");
    }
    else if (isRefund)
    {
        Console.WriteLine($"refund queue: {isRefund.Item}");
    }
    else
    {
        Console.WriteLine($"inbox: {isRefund.Item}");
    }
}
```

One failed record does not stop the stream. Each result keeps its own state, with `Position` counted from 1 and the record's `Id` when it has one.

To stop on an encountered failed bulk result, use the explicit shared check:

```csharp
await foreach (var isRefund in client.DecideStreamAsync(
    "Does the customer request a refund?", messages,
    new DecideOptions { Threshold = Threshold.Band(0.2, 0.8) }))
{
    Console.WriteLine(isRefund.ThrowIfFailed());
}
```

`ThrowIfFailed()` throws `FailedException` for a failed row and otherwise returns the same row. Unsure does not throw here, and printing is safe. The method remains on the shared type but is redundant after an ordinary successful scalar call. A one-element stream still retains a failed row rather than acquiring scalar failure behavior.

Pass the whole collection to one stream so ThinkThen can send the records in batches. The records can be any `IEnumerable<T>` or `IAsyncEnumerable<T>`. The stream is an `IAsyncEnumerable`. `await foreach` closes it when the loop ends, even when you `break` early. `await refundChecks.ToListAsync()` collects every result.

To save every result, write `JsonSerializer.Serialize(result)` as a line of JSON. It includes the state, so nothing is lost.

## Many-result not sure or failed

Here `isRefund` comes from a stream, where all three states remain possible.

```csharp
await foreach (var isRefund in client.DecideStreamAsync(
    "Does the customer request a refund?", messages,
    new DecideOptions { Threshold = Threshold.Band(0.2, 0.8) }))
{
    if (isRefund.IsUnsure)
    {
        Console.WriteLine($"a person reads it {isRefund.Probability}");
    }
    else if (isRefund is Failed<bool, string> failed)
    {
        Console.WriteLine($"try again later {failed.Error.Code}");
    }
    else if (isRefund)
    {
        Console.WriteLine("refund queue");
    }
    else
    {
        Console.WriteLine("inbox");
    }
}
```

Yes and no are the two answers. Not sure and failed are the two ways of having none. A failed result is a `Failed`, and only a `Failed` has an `Error`, so there is never an empty error to check for.

A result is one of three records: `Answered`, `Unsure` or `Failed`. Its `Status` says which, as `Status.Answered`, `Status.Unsure` or `Status.Failed`. To name every state and have the compiler confirm none is missed, use a `switch` expression over `Status` with no `_` arm:

```csharp
static string WhereItGoes(Row<bool, string> isRefund) => isRefund.Status switch
{
    Status.Answered => isRefund ? "refund queue" : "inbox",
    Status.Unsure => "a person reads it",
    Status.Failed => "try again later",
};
```

`Row<bool, string>` is a yes-or-no result about a `string` record.

Leave a state out and the compiler gives warning CS8509, which names it. C# also gives warning CS8524 on every such `switch`, because an enum variable can hold a number that is none of its members. These two lines in your project file make the first an error and turn the second off:

```xml
<WarningsAsErrors>CS8509</WarningsAsErrors>
<NoWarn>CS8524</NoWarn>
```

The same shared `Row<bool, string>` type serves scalar calls and streams. Its static failed case remains even though a successfully awaited scalar call cannot return it. C# checks the enum switch with the warning settings above, rather than proving exhaustive type patterns over the record hierarchy.

Call the routing helper on actual stream results:

```csharp
await foreach (var isRefund in client.DecideStreamAsync(
    "Does the customer request a refund?", messages,
    new DecideOptions { Threshold = Threshold.Band(0.2, 0.8) }))
{
    Console.WriteLine($"{WhereItGoes(isRefund)}: {isRefund.Item}");
}
```

`NoAnswerException` groups `UnsureException` and `FailedException` for answer reads on many-record results, form entries and saved rows. Use separate catches when their routes differ.

## filter

filter means "give me the yeses". It hands back your own records, in order.

```csharp
string[] messages =
[
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.",
];

await foreach (var refundRequest in client.FilterAsync("Does the customer request a refund?", messages))
{
    Console.WriteLine($"refund queue: {refundRequest}");
}
```

filter takes one bar, so every record is a yes or a no and none is left out for being not sure. `new FilterOptions { Threshold = Threshold.Cut(0.7) }` moves the bar. Two bars are refused: `Threshold.Band` does not compile there, and a saved filter question that holds two bars throws `UsageException`. When you want not sure, use `client.DecideStreamAsync`, as in the section above.

If a record fails, you still get every kept record first. Then filter throws one `FailedException`, and its `Rows` holds every failed result with its `Item`.

A filter lets go of each record as soon as the call has settled it, kept or declined, so over an `IAsyncEnumerable` it holds only the records still in flight and the failed ones, which come back on the error.

```csharp
try
{
    await foreach (var refundRequest in client.FilterAsync("Does the customer request a refund?", messages))
    {
        Console.WriteLine($"refund queue: {refundRequest}");
    }
}
catch (FailedException failure)
{
    foreach (var failed in failure.Rows)
    {
        Console.WriteLine($"try again later: {failed.Item} {failed.Error.Code}");
    }
}
```

## tag

Labels work as choices do. The answer is a list of the members that fit, and it can be empty.

```csharp
var topics = await client.TagAsync(
    "Which topics appear?",
    "I was charged twice and my parcel is late again.",
    [Topic.Billing, Topic.Shipping]);

if (topics.Answer.Contains(Topic.Billing))
{
    Console.WriteLine("billing team");
}
foreach (var topic in topics.Answer)
{
    Console.WriteLine(topic);
}
```

Here the labels are two members of the `Topic` enum from the choose section. tag is never not sure. `new TagOptions<Topic> { Threshold = Threshold.Cut(0.7) }` sets how likely a label must be to count.

## score

Levels name a scale, lowest first. The answer is a number from 0 to 1 along it. Give the members in an explicit ordered list: that list defines the scale, regardless of the enum's numeric values. `Enum.GetValues` orders by numeric value, so it must not stand in for your chosen scale order.

```csharp
enum Urgency { Routine, Urgent }
```

```csharp
var urgency = await client.ScoreAsync(
    "How urgent is the request?",
    "Please refund my order.",
    [Urgency.Routine, Urgency.Urgent]);

if (urgency.Answer > 0.5)
{
    Console.WriteLine("answer today");
}
Console.WriteLine($"{urgency.Answer:F2}");
```

The score is a position between your levels, not one of them, so it is a `double` and there is nothing to `switch` over. To get exactly one level back, ask with `client.ChooseAsync`. score is never not sure.

## rank

rank puts many records in order along your levels, highest first.

```csharp
string[] messages =
[
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.",
];

await foreach (var ranked in client.RankAsync("How urgent is the request?", messages, [Urgency.Routine, Urgency.Urgent]))
{
    Console.WriteLine($"{ranked.Answer} {ranked.Item}");
}
```

`ranked.Answer` is the rank, starting at 1, and `ranked.Item` is your record. rank reads the whole collection before it gives anything back. `new RankOptions<Urgency> { Top = 5 }` retains the five highest-ranked records after judging the collection. A failed record comes back after the ranked ones, with `IsFailed` true.

## find

find points to the one line that answers.

```csharp
string message = "Morgan works for Example Group.\nPlease refund my order.";
var action = await client.FindAsync("Which line states the requested action?", message);

if (action.IsUnsure)
{
    Console.WriteLine("a person reads it");
}
else if (action.Answer is null)
{
    Console.WriteLine("no line answers");
}
else
{
    Console.WriteLine(action.Answer.Text);
}
```

The answer is a `TextSpan?`. A `TextSpan` has `Text`, `Start` and `End`, and the answer is `null` when no line answers. `message[span.Start..span.End]` is the line. Like choose, find can be not sure with no bar set.

## recognize

```csharp
var names = await client.RecognizeAsync(
    "Morgan works for Example Group.",
    ["person", "organization"]);

foreach (var name in names.Answer)
{
    Console.WriteLine($"{name.Kind} {name.Text}");
}
```

Each name also has `Start`, `End` and `Probability`. The answer can be empty. recognize is never not sure.

## relate

```csharp
string message = "Morgan works for Example Group.\nPlease refund my order.";
RelationRule[] rules = [new() { Source = "person", Target = "organization", Relation = "works_for" }];

var relations = await client.RelateAsync(message, rules);

foreach (var relation in relations.Answer)
{
    Console.WriteLine($"{relation.Source.Text} {relation.Relation} {relation.Target.Text}");
}
```

Each relation has `Source`, `Target`, `Relation`, `Probability` and `Either`. `relations.Detail` is a `RelationDetail`, and its `Names` holds every name found, including names in no relation. Reach it with `if (relations.Detail is RelationDetail detail)`.

## annotate

annotate asks several questions of each record and gives back one form per record.

```csharp
string[] messages =
[
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.",
];

var questions = new AnnotationQuestions
{
    { "refund", DecideQuestion.Create("Does the customer request a refund?", new DecideOptions { Threshold = Threshold.Band(0.2, 0.8) }) },
    { "topic", ChooseQuestion.Create("What is the message about?", Enum.GetValues<Topic>()) },
    { "urgency", ScoreQuestion.Create("How urgent is the request?", [Urgency.Routine, Urgency.Urgent]) },
};

var forms = client.AnnotateStreamAsync(questions, messages);

await foreach (var form in forms)
{
    if (form.IsFailed)
    {
        Console.WriteLine($"try again later: {form.Item}");
        continue;
    }
    var entries = form.Answer;
    var isRefund = entries.Decide("refund");
    var topic = entries.Choose<Topic>("topic");
    var urgency = entries.Score("urgency");
    if (isRefund.IsFailed || topic.IsFailed || urgency.IsFailed)
    {
        Console.WriteLine($"try again later: {form.Item}");
    }
    else if (isRefund.IsUnsure || topic.IsUnsure)
    {
        Console.WriteLine($"a person reads it: {form.Item}");
    }
    else if (isRefund.IsAnswered && topic.IsAnswered && urgency.IsAnswered && isRefund.Answer)
    {
        Console.WriteLine($"refund queue: {topic} {urgency.Answer:F2}");
    }
}
```

`form.Answer` holds one entry per question, under the name you gave it. Each entry is a result of its own function, with its own state. `entries.Decide("refund")` is a decide result, so it goes in an `if`. One entry can be not sure or failed while the others answer. Check every entry used by a branch before reading its answer; an answered form alone does not mean its entries all answered. Here `Topic` is the enum from the choose section and `Urgency` the one from the score section.

A scalar `await client.AnnotateAsync(questions, message)` throws `FailedException` only if the parent form failed. An answered parent is returned even if one, several or all entries failed. The scalar boundary checks the parent's own state, not the recursive helper.

```csharp
var form = await client.AnnotateAsync(questions, "Please refund my order.");
form.ThrowIfFailed();
```

The optional second line checks the form and every entry, throwing `FailedException` for a failed parent or any failed entry. An unsure entry is not a failure; otherwise the same form is returned unchanged. The helper also works on bulk forms. A check of the parent alone never authorizes reading an unchecked entry's answer.

## Say what each answer means

When a short question is not enough, say what the answers mean.

```csharp
var isRefund = await client.DecideAsync(
    "Does the customer request a refund?",
    "I was charged twice for one invoice.",
    new DecideOptions
    {
        YesMeans = "the customer wants money back, including for a duplicate charge",
        NoMeans = "the customer wants anything else",
    });

var topic = await client.ChooseAsync(
    "What is the message about?",
    "I was charged twice for one invoice.",
    Enum.GetValues<Topic>(),
    new ChooseOptions<Topic>
    {
        Descriptions = new Dictionary<Topic, string>
        {
            [Topic.Billing] = "charges, invoices and refunds",
            [Topic.Shipping] = "parcels and delivery",
        },
    });
```

decide and filter take `YesMeans` and `NoMeans`. choose, tag, score and rank take `Descriptions`, keyed by your choices, labels or levels.

## Records and fields

A record is a `string`, or any value System.Text.Json can write, such as a dictionary, a list or an anonymous object. `Field = Pointer.From("/text")` in the options picks one field. Without it, ThinkThen judges the whole record. A record of your own class is written with the `JsonSerializerOptions` you set once on the client, as `Json` in `ThinkThenOptions`.

Give your records an `id`. Each result carries it back as `Id`.

A one-record call given an array, a list or other collection throws `UsageException` and names the `Stream` form. A blank scalar record (an empty string, only spaces, or an empty object) fails the awaited call with `FailedException` and code `record.empty` before any service request. A `null` scalar record does the same with `record.missing`. A many-record call retains those failures as rows, including when its input collection has one element.

## Async

Every call on this page is already async. A one-record call gives a `Task` of the result, and a many-record call gives an `IAsyncEnumerable` of results. There is no second client and no second set of names. While the library works, a call holds no thread of yours: it borrows a thread from .NET's thread pool only while a result is not ready, and a stream that waits for you to read on holds no thread at all. A failed scalar parent faults its task, and `await` throws `FailedException`; unsure completes the task successfully. Stream startup or cancellation errors may fail iteration, while per-record failures stay in stream rows.

```csharp
using ThinkThen;

await using var client = new ThinkThenClient();

var isRefund = await client.DecideAsync("Does the customer request a refund?", "Please refund my order.");
Console.WriteLine(isRefund ? "refund queue" : "inbox");
```

Cancelling the token you pass stops the call, as the Cancel section shows.

To judge many records, pass them to one `Stream` call instead of starting one task per record. An array or other collection goes to the library whole, so it is sent to the backend in full batches however slowly you read the results. When you pass an `IAsyncEnumerable` or a lazy `IEnumerable`, records go one at a time, and a batch that waits more than a tenth of a second for your next record is sent part-filled. When you pass an `IAsyncEnumerable`, the call asks for your next record when it is ready for one, and a result that finishes while it waits for that record arrives when the record does or your records end.

## Saved questions

A question object holds a question and its options, so many calls can share one definition. Pass it in place of the question text.

```csharp
var asksRefund = DecideQuestion.Create(
    "Does the customer request a refund?",
    new DecideOptions
    {
        Threshold = Threshold.Band(0.2, 0.8),
        Field = Pointer.From("/text"),
    });
var isRefund = await client.DecideAsync(asksRefund, new { id = "a1", text = "Please refund my order." });
```

There is one class per function, such as `ChooseQuestion` and `ScoreQuestion`. A `Toolbox` keeps named questions in a JSON file:

```csharp
var toolbox = Toolbox.Load("toolbox.json");
var topic = await client.ChooseAsync(
    toolbox.Choose("topic"),
    new { id = "a1", text = "Where is my parcel?" });
```

`Toolbox.Load` throws .NET's own file exceptions, such as `FileNotFoundException`, when the file can't be read. `toolbox.Choose(name)` throws `UsageException` with the code `usage.name` when the toolbox has no question of that name, and `usage.function` when that question asks another function. `toolbox.Choose<Topic>(name)` also throws it, with `usage.question`, when the saved choices are not exactly `Topic`'s words, in declaration order. `TagQuestion.Create`, `ScoreQuestion.Create` and `RankQuestion.Create` keep the members you list, which may be some of an enum's members or in another order, so a question made from such a subset cannot be selected back as that enum.

## Settings

A client created with no settings reads `THINKTHEN_API_KEY` and `THINKTHEN_BACKEND` from the environment. To choose settings yourself, set them in `ThinkThenOptions` and call the same functions.

```csharp
await using var client = new ThinkThenClient(new ThinkThenOptions
{
    Model = "...",
    Batch = 16,
    Retry = new RetryPolicy { MaxRetries = 5 },
});
var isRefund = await client.DecideAsync("Does the customer request a refund?", "Please refund my order.");
```

The options are `Backend`, `Url`, `Model`, `ApiKey`, `Batch`, `Retry` and `Json`. Times in `RetryPolicy` are `TimeSpan` values of whole milliseconds. The library checks the settings when the client is created, and `new ThinkThenClient` throws `UsageException` for one it refuses. Keep the key in the environment, not in your code.

One client is safe to share between threads. Disposing it stops its running calls.

## Usage

```csharp
await using var client = new ThinkThenClient();
await client.DecideAsync("Does the customer request a refund?", "Please refund my order.");
var usage = client.Usage;
Console.WriteLine($"{usage.Attempts} {usage.InputTokens.Reported} {usage.OutputTokens.Reported}");
```

`client.Usage` counts everything the client has sent so far: `Attempts`, `Responses`, retries, bytes sent, and tokens in and out as the service reported them.

## Cancel

.NET already has the way to stop work, a `CancellationToken`, and every call takes one as `cancellationToken`.

```csharp
using var stop = new CancellationTokenSource();
var isRefund = await client.DecideAsync(
    "Does the customer request a refund?", "Please refund my order.",
    cancellationToken: stop.Token);
```

Calling `stop.Cancel()` from anywhere stops the call at once, which throws `OperationCanceledException`. Leaving an `await foreach` early stops a many-record call without throwing. Disposing a client stops its calls, waits for each to finish, then frees it; disposing it from one thread never stops your other threads. Calling a disposed client throws `UsageException` with the code `usage.closed`. A stream you drop without finishing or disposing keeps its call running until .NET collects it, then stops it; a request already sent may still be paid for, so dispose what you do not finish.

## Any operation

`client.Call(request)` runs any operation the library offers, including those with no function on this page, and gives each result as a `JsonElement`. The request is a `JsonObject`, such as `new JsonObject { ["operation"] = "describe" }`, which lists every operation with what it takes and gives. Records go in the request's `"records"`. `Call` waits on your thread, so use it outside async code; `client.CallAsync(request)` gives the same results as an `IAsyncEnumerable` and waits as the calls above do. Both take a `CancellationToken`, and their errors are those below.

## Errors

Every error the library reports has a stable `Code`, such as `record.empty`, and one of six classes. An error that names failed records is a `FailedException`, whatever its class; otherwise each class is one .NET type:

| Class | What happened | What is thrown |
| --- | --- | --- |
| usage | A mistake in the call, such as a bad threshold or a list given to a one-record call | `UsageException` |
| setup | The client could not start, such as no API key, or the library could not be loaded | `SetupException` |
| backend | The service failed, refused or answered badly, and the whole call ended | `BackendException` |
| record | A record failed | `FailedException`, with the failed results in `Rows` |
| cancelled | The call was cancelled | `OperationCanceledException` |
| internal | A fault in ThinkThen | `InternalException` |

A record that fails does not end a many-record call: its result is a failed row, and reading its `Answer` throws `FailedException`. Awaiting a one-record call throws `FailedException` when its record failed, including blank input or a service failure on its row. Filter throws one `FailedException` after every kept record when any record failed. A scalar annotate call throws for a failed parent; failed entries of an answered form throw when you read them or call `ThrowIfFailed()`. Not sure is a result, not an error: reading its `Answer`, or putting a decide result in an `if`, throws `UnsureException`, which carries `Probability` and `Row`. Printing a result a call returned, storing it, or asking about its state never throws.

Two catches sort errors by meaning:

- `catch (NoAnswerException)` catches `UnsureException` and `FailedException`: there was no answer to read.
- `catch (ThinkThenException)` catches `UsageException`, `SetupException`, `BackendException` and `InternalException`, each with `Code` and `HttpStatus`. `FailedException` has `NoAnswerException` as its parent instead, so catch both when you handle every failure. Standard `ArgumentException` and `OperationCanceledException` stay separate.
