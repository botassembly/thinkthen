# Java functions that answer questions about text

ThinkThen is a classifier you call like a function. It reads text, answers one bounded question, and hands back a result you can branch on.

Use Java 22 or later. Add `io.github.botassembly:thinkthen-java` to Maven or Gradle. The package includes the engine. Run with `--enable-native-access=ALL-UNNAMED`. Set `THINKTHEN_API_KEY` in the environment first.

A one-record call throws `FailedException` at the call if its record could not be judged. A successful call returns an answered or unsure result, with `isFailed()` false. Many-record calls retain failed results, so the shared result type still has three states:

- **answered**: there is an answer, and `result.answer()` is it.
- **not sure**: the model's number fell between the two bars you set, or no choice was likely enough.
- **failed**: the record could not be judged, or the service did not respond.

Three rules hold for every function on this page.

1. **Reading the answer throws when there is none.** On a successfully returned one-record result, `result.answer()` can throw `UnsureException`. On a many-record result, form entry or saved row, it can also throw `FailedException`. A missing answer never reads as "no" or as an empty value.
2. **Checking the state never throws.** `result.isAnswered()`, `result.isUnsure()`, `result.isFailed()` and `result.probability()` are always safe to call.
3. **Printing a result a call returned never throws.** `System.out.println(result)` shows the answer, `unsure`, or `failed:` with the reason. A yes prints as `true` and a no as `false`, the same words the `thinkthen` command prints. The core prints each row, so printing a row you built yourself that the core refuses, such as one with no source, or a choose or find row with no probability, throws `UsageException`.

## decide

### The simplest if

Java has no truthiness, so the `if` reads the answer. On a decide result, `answer()` is `true` or `false`.

```java
import dev.thinkthen.*;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;

public class Example {
    public static void main(String[] args) throws java.io.IOException {
        try (var client = ThinkThen.builder().build()) {
            if (client.decide("Does the customer request a refund?", "Please refund my order.").answer()) {
                System.out.println("refund queue");
            } else {
                System.out.println("inbox");
            }
        }
    }
}
```

If the message could not be judged, `client.decide` throws `FailedException` at the call. The `if` never receives a failed result and never falls through to `inbox` for a failure. With one bar, a returned decide result is yes or no; two bars can make its answer read throw `UnsureException`.

Later statement snippets run inside this `try` block. The `throws java.io.IOException` declaration allows the saved-question example's file read; handle that checked exception in your application when needed. Put their enum declarations and static helper methods in `Example`, outside `main`. The choose and tag sections show separate `Topic` definitions; annotate uses the three-choice definition from choose.

### Yes, no, or not sure

Set two bars and decide can also be not sure. `isAnswered()` tells you whether there is a yes or no to read.

```java
var isRefund = client.decide(
    "Does the customer request a refund?",
    "Where is my parcel?",
    DecideOptions.builder().threshold(Threshold.band(0.2, 0.8)).build());

if (isRefund.isAnswered()) {
    System.out.println(isRefund.answer() ? "refund queue" : "inbox");
} else {
    System.out.println("a person reads it");
}
```

You can also let the read throw and catch `UnsureException`. The scalar call has already succeeded, so this read cannot report a failed result.

```java
try {
    System.out.println(isRefund.answer() ? "refund queue" : "inbox");
} catch (UnsureException unsure) {
    System.out.println("a person reads it");
}
```

### Did the call work

```java
try {
    var isRefund = client.decide("Does the customer request a refund?", "Please refund my order.");
    System.out.println(isRefund);
} catch (FailedException failure) {
    System.out.println("could not judge it: " + failure.getMessage());
} catch (ThinkThenException failure) {
    System.out.println("the call did not complete: " + failure.getMessage());
}
```

`FailedException` reports a failed judgement, including a service failure returned for that record. `ThinkThenException` retains the other engine call errors, such as usage, setup and internal errors; it is not the parent of `FailedException`. Java argument mistakes and cancellation keep their standard exceptions. Printing the successfully returned result does not read its answer.

Not sure counts as a successful call: ThinkThen did its job and returned an unsure result. Its answer read can throw `UnsureException`, which neither catch above handles.

### Both bars and the probability

```java
var isRefund = client.decide(
    "Does the customer request a refund?",
    "Where is my parcel?",
    DecideOptions.builder().threshold(Threshold.band(0.2, 0.8)).build());
isRefund.probability().ifPresent(System.out::println);
```

- No threshold: one bar at 0.5. The answer is always yes or no.
- `Threshold.cut(0.7)`: one bar. Yes at 0.7 or above, otherwise no.
- `Threshold.band(0.2, 0.8)`: two bars. No below 0.2, not sure from 0.2 up to 0.8, yes at 0.8 or above.

`probability()` is the number ThinkThen compared with your bars: the model's probability of yes. A confident no has a low probability, such as `0.05`. It is an `OptionalDouble`, present even for an unsure decide result. A failed many-record result has an empty probability.

The number is the model's own. To choose bars for your data, run examples you have already labelled through `client.decideStream`, save each `probability()`, and compare with your labels.

To choose bars from reviewed answers, ask through `client.call` ([Any operation](#any-operation)) with `"operation": "ask"`, which gives each row as JSON. `{"operation": "run", "question": QUESTION, "rows": ROWS}` then gives the saved run, `{"manifest": ..., "rows": [...]}`, as `thinkthen decide --save-run` saves it; a record without an `id` gets its position. Keep it wherever you like. `{"operation": "labels", ...}` keys your reviewed answers, and `audit` with the run's `manifest` and `rows`, that `key` and `"fit": {"kind": "threshold"}` fits a bar. `{"operation": "diff", "left": RUN, "right": OTHER_RUN, "key": LABELS}` compares two saved runs of the same records, such as two models' answers.

## choose with your own choices

Give your choices as an `enum`. The answer comes back as a constant of it.

```java
enum Topic {
    BILLING("billing"),
    SHIPPING("shipping"),
    OTHER("other");

    private final String text;

    Topic(String text) {
        this.text = text;
    }

    @Override
    public String toString() {
        return text;
    }
}

static String teamFor(Topic topic) {
    return switch (topic) {
        case BILLING -> "billing team";
        case SHIPPING -> "warehouse";
        case OTHER -> "front desk";
    };
}
```

```java
var topic = client.choose(
    "What is the message about?",
    "I was charged twice for one invoice.",
    Topic.class);

if (topic.isUnsure()) {
    System.out.println("a person reads it");
} else {
    System.out.println(teamFor(topic.answer()));
}
```

choose can be not sure even when you set no bar. Its bar is 0.5 on the best choice, and with three choices all three can fall below it. So check `topic.isUnsure()` before reading the answer. `ChooseOptions.builder().threshold(Threshold.cut(0.3)).build()`, passed as a last argument, moves the bar.

What each constant prints (`billing`, `shipping`, `other`) is the word the model reads, so make `toString()` give plain words or short phrases, not codes. The constant names are for your code. An enum with no `toString()` of its own sends its constant names as written, such as `BILLING`.

Add a constant to `Topic` and the compiler points at `teamFor` until you handle it.

A choose result does not go in an `if`, and is not equal to its answer. `if (topic)` and `topic == Topic.BILLING` do not compile. `topic.equals(Topic.BILLING)` is always `false`, because a result equals only another result. Compare `topic.answer()`.

Value equality and hashing cover only `function`, `status`, `answer`, `probability`, `error`, `position`, `id`, `source` and `detail`, using this language's names. They never include `item`, including on entries inside a form. Changing the caller's record cannot change a result's equality or hash.

A list of strings also works, `List.of("billing", "shipping", "other")`, and the answer is then a `String`.

## Many records

Each one-record function has a `Stream` form, such as `decideStream`, that takes many records and gives one result per record, in order. Each result carries your own record as `item()`.

```java
List<String> messages = List.of(
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.");

try (var refundChecks = client.decideStream(
        "Does the customer request a refund?", messages,
        DecideOptions.builder().threshold(Threshold.band(0.2, 0.8)).build())) {
    refundChecks.forEach(isRefund -> {
        if (isRefund.isUnsure()) {
            System.out.println("a person reads it: " + isRefund.item());
        } else if (isRefund.isFailed()) {
            System.out.println("try again later: " + isRefund.item());
        } else if (isRefund.answer()) {
            System.out.println("refund queue: " + isRefund.item());
        } else {
            System.out.println("inbox: " + isRefund.item());
        }
    });
}
```

One failed record does not stop the stream. Each result keeps its own state, with `position()` counted from 1 and the record's `id()` when it has one. A `decideStream` call remains many-record even with a one-item collection: its failed result is returned.

To stop on an encountered failed result, use the shared result's explicit check:

```java
try (var refundChecks = client.decideStream(
        "Does the customer request a refund?", messages,
        DecideOptions.builder().threshold(Threshold.band(0.2, 0.8)).build())) {
    refundChecks.forEach(isRefund -> System.out.println(isRefund.throwIfFailed()));
}
```

`throwIfFailed()` throws `FailedException` for a failed result and otherwise returns that same result. Not sure does not throw here, and printing is safe. The method remains on the shared result type; it is redundant for a successfully returned scalar result.

Pass the whole collection to one stream so ThinkThen can send the records in batches. The stream is a `java.util.stream.Stream`. Use try-with-resources so it is closed even when you stop early. `.toList()` collects every result.

To save every result, write `result.toJson()` as a line of JSON. It includes the state, so nothing is lost.

## Many-result not sure or failed

Here `isRefund` is a result from the stream, where all three states remain possible.

```java
try (var refundChecks = client.decideStream(
        "Does the customer request a refund?", messages,
        DecideOptions.builder().threshold(Threshold.band(0.2, 0.8)).build())) {
    refundChecks.forEach(isRefund -> {
        if (isRefund.isUnsure()) {
            System.out.println("a person reads it " + isRefund.probability().getAsDouble());
        } else if (isRefund instanceof Failed<?, ?> failed) {
            System.out.println("try again later " + failed.error().code());
        } else if (isRefund.answer()) {
            System.out.println("refund queue");
        } else {
            System.out.println("inbox");
        }
    });
}
```

Yes and no are the two answers. Not sure and failed are the two ways of having none. A failed result is a `Failed`, and only a `Failed` has an `error()`, so there is never an empty error to check for.

A result is one of three records: `Answered`, `Unsure` or `Failed`. To name every state and have the compiler confirm none is missed, use a `switch` that returns a value:

```java
static String whereItGoes(Row<Boolean, String> isRefund) {
    return switch (isRefund) {
        case Answered<Boolean, String> answered -> answered.answer() ? "refund queue" : "inbox";
        case Unsure<Boolean, String> unsure -> "a person reads it";
        case Failed<Boolean, String> failed -> "try again later";
    };
}
```

`Row<Boolean, String>` is a yes-or-no result about a `String` record. The same sealed type serves scalar calls and streams. A compiler-checked switch still needs its `Failed` arm even for a row from a successful scalar call; that arm is unreachable for that scalar result at runtime.

Call the routing function on the actual stream results:

```java
try (var refundChecks = client.decideStream(
        "Does the customer request a refund?", messages,
        DecideOptions.builder().threshold(Threshold.band(0.2, 0.8)).build())) {
    refundChecks.forEach(isRefund -> System.out.println(whereItGoes(isRefund) + ": " + isRefund.item()));
}
```

`NoAnswerException` groups `UnsureException` and `FailedException` for answer reads on many-record results, form entries and saved rows. Catch it when either state means there is no answer to use; catch them separately when their routes differ.

## filter

filter means "give me the yeses". It hands back your own records, in order.

```java
List<String> messages = List.of(
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.");

try (var refundRequests = client.filter("Does the customer request a refund?", messages)) {
    refundRequests.forEach(refundRequest -> System.out.println("refund queue: " + refundRequest));
}
```

filter takes one bar, so every record is a yes or a no and none is left out for being not sure. `FilterOptions.builder().threshold(Threshold.cut(0.7)).build()` moves the bar. Two bars are refused: `Threshold.band` does not compile there, and a saved filter question that holds two bars throws `UsageException`. When you want not sure, use `client.decideStream`, as in the section above. A filter lets go of each record as soon as the call has settled it, kept or declined, so over a `Stream` or `Iterator` it holds only the records still in flight and the failed ones, which come back on the error.

If a record fails, you still get every kept record first. Then filter throws one `FailedException`, and its `rows()` holds every failed result with its `item()`.

```java
try (var refundRequests = client.filter("Does the customer request a refund?", messages)) {
    refundRequests.forEach(refundRequest -> System.out.println("refund queue: " + refundRequest));
} catch (FailedException failure) {
    for (var failed : failure.rows()) {
        System.out.println("try again later: " + failed.item() + " " + failed.error().code());
    }
}
```

## tag

Labels work as choices do. The answer is a `List` of the constants that fit, and it can be empty.

```java
enum Topic {
    BILLING("billing"),
    SHIPPING("shipping");

    private final String text;

    Topic(String text) {
        this.text = text;
    }

    @Override
    public String toString() {
        return text;
    }
}
```

```java
var topics = client.tag(
    "Which topics appear?",
    "I was charged twice and my parcel is late again.",
    Topic.class);

if (topics.answer().contains(Topic.BILLING)) {
    System.out.println("billing team");
}
for (Topic topic : topics.answer()) {
    System.out.println(topic);
}
```

tag is never not sure. `TagOptions.builder().threshold(Threshold.cut(0.7)).build()` sets how likely a label must be to count.

## score

Levels name a scale, lowest first. The answer is a number from 0 to 1 along it. With an enum type, ThinkThen uses the declaration order, the order returned by Java's `values()`; write `ROUTINE` before `URGENT`.

```java
enum Urgency {
    ROUTINE("routine"),
    URGENT("urgent");

    private final String text;

    Urgency(String text) {
        this.text = text;
    }

    @Override
    public String toString() {
        return text;
    }
}
```

```java
var urgency = client.score(
    "How urgent is the request?",
    "Please refund my order.",
    Urgency.class);

if (urgency.answer() > 0.5) {
    System.out.println("answer today");
}
System.out.printf("%.2f%n", urgency.answer());
```

The score is a position between your levels, not one of them, so it is a `Double` and there is nothing to `switch` over. To get exactly one level back, ask with `client.choose`. score is never not sure.

## rank

rank puts many records in order along your levels, highest first.

```java
List<String> messages = List.of(
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.");

try (var byUrgency = client.rank("How urgent is the request?", messages, Urgency.class)) {
    byUrgency.forEach(ranked -> System.out.println(ranked.answer() + " " + ranked.item()));
}
```

`ranked.answer()` is the rank, starting at 1, and `ranked.item()` is your record. rank reads the whole collection before it gives anything back. `RankOptions.builder().top(5).build()` selects the five highest-ranked records after judging the collection. A failed record comes back after the ranked ones, with `isFailed()` true.

## find

find points to the one line that answers.

```java
String message = "Morgan works for Example Group.\nPlease refund my order.";
var action = client.find("Which line states the requested action?", message);

if (action.isUnsure()) {
    System.out.println("a person reads it");
} else if (action.answer().isEmpty()) {
    System.out.println("no line answers");
} else {
    System.out.println(action.answer().get().text());
}
```

The answer is an `Optional<Span>`. A `Span` has `text()`, `start()` and `end()`, and the `Optional` is empty when no line answers. `message.substring(span.start(), span.end())` is the line. Like choose, find can be not sure with no bar set.

## recognize

```java
var names = client.recognize(
    "Morgan works for Example Group.",
    List.of("person", "organization"));

for (var name : names.answer()) {
    System.out.println(name.kind() + " " + name.text());
}
```

Each name also has `start()`, `end()` and `probability()`. The answer can be empty. recognize is never not sure.

## relate

```java
String message = "Morgan works for Example Group.\nPlease refund my order.";
var rules = List.of(RelationRule.of("person", "organization", "works_for"));

var relations = client.relate(message, rules);

for (var relation : relations.answer()) {
    System.out.println(relation.source().text() + " " + relation.relation() + " " + relation.target().text());
}
```

Each relation has `source()`, `target()`, `relation()`, `probability()` and `either()`. `relations.detail()` is a `RelationDetail`, and its `names()` holds every name found, including names in no relation. Reach it with `if (relations.detail() instanceof RelationDetail detail)`.

## annotate

annotate asks several questions of each record and gives back one form per record.

```java
List<String> messages = List.of(
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.");

var questions = AnnotationQuestions.builder()
    .put("refund", DecideQuestion.of("Does the customer request a refund?"))
    .put("topic", ChooseQuestion.of("What is the message about?", Topic.class))
    .put("urgency", ScoreQuestion.of("How urgent is the request?", Urgency.class))
    .build();

try (var forms = client.annotateStream(questions, messages)) {
    forms.forEach(form -> {
        if (form.isFailed()) {
            System.out.println("try again later: " + form.item());
            return;
        }
        var entries = form.answer();
        var isRefund = entries.decide("refund");
        var topic = entries.choose("topic", Topic.class);
        var urgency = entries.score("urgency");
        if (isRefund.isFailed() || topic.isFailed() || urgency.isFailed()) {
            System.out.println("try again later: " + form.item());
        } else if (isRefund.isUnsure() || topic.isUnsure()) {
            System.out.println("a person reads it: " + form.item());
        } else if (isRefund.isAnswered() && topic.isAnswered() && urgency.isAnswered()
                && isRefund.answer()) {
            System.out.printf("refund queue: %s %.2f%n", topic.answer(), urgency.answer());
        }
    });
}
```

`form.answer()` holds one entry per question, under the name you gave it. Each entry is a result of its own function, with its own state. `entries.decide("refund")` is a decide result, so its `answer()` goes in an `if`. One entry can be not sure or failed while the others answer. Check every entry used by a branch before reading its answer; an answered form alone does not mean its entries all answered. Here `Topic` is the three-choice enum from the choose section.

For one record, `client.annotate(questions, message)` throws `FailedException` only when the parent form itself failed. An answered parent is returned even when one, several or all of its entries failed. The scalar boundary does not run the recursive form check to decide whether to return it.

```java
var form = client.annotate(questions, "Please refund my order.");
form.throwIfFailed();
```

The optional second line explicitly throws for a failed entry as well as a failed parent. An unsure entry does not fail this check; otherwise it returns the same form unchanged. It also works on stream forms. Checking only the parent never authorizes reading an unchecked entry's answer.

## Say what each answer means

When a short question is not enough, say what the answers mean.

```java
var isRefund = client.decide(
    "Does the customer request a refund?",
    "I was charged twice for one invoice.",
    DecideOptions.builder()
        .yesMeans("the customer wants money back, including for a duplicate charge")
        .noMeans("the customer wants anything else")
        .build());

var topic = client.choose(
    "What is the message about?",
    "I was charged twice for one invoice.",
    Topic.class,
    ChooseOptions.builder()
        .descriptions(Map.of(
            Topic.BILLING, "charges, invoices and refunds",
            Topic.SHIPPING, "parcels and delivery"))
        .build());
```

decide and filter take `yesMeans` and `noMeans`. choose, tag, score and rank take `descriptions`, keyed by your choices, labels or levels.

## Records and fields

A record is a `String`, or a `Map`, a `List` or other JSON-like value. `.field(Pointer.of("/text"))` on the options picks one field of a `Map`. Without it, ThinkThen judges the whole record. A record of your own class needs a `RecordCodec`, set once on the client builder with `recordCodec(...)`; without one it fails with `record.invalid`.

Give `Map` records an `id`. Each result carries it back as `id()`.

A one-record call given a `List` or other collection throws `UsageException` and names the `Stream` form. A blank record (an empty string, only spaces, or an empty `Map`) throws `FailedException` at the scalar call with code `record.empty`; a `null` record does so with `record.missing`. Neither sends that input to the service. The same inputs remain failed results in the `Stream` forms, even with one input. Collection length never chooses the scalar rule.

## Async

`client.async()` has the same one-record functions. Each gives a `CompletableFuture` of the same result.

```java
import dev.thinkthen.*;

public class AsyncExample {
    public static void main(String[] args) {
        try (var client = ThinkThen.builder().build()) {
            client.async()
                .decide("Does the customer request a refund?", "Please refund my order.")
                .thenAccept(isRefund -> System.out.println(isRefund.answer() ? "refund queue" : "inbox"))
                .join();
        }
    }
}
```

A failed scalar judgement completes the future exceptionally with `FailedException`; its `thenAccept` callback does not run. `join()` exposes an exceptional completion through `java.util.concurrent.CompletionException`, whose cause is the original exception. An unsure judgement completes successfully; reading its answer inside a callback can instead make that dependent stage fail with `UnsureException`. The shared static `Row` type still contains its failed case.

Cancelling the future stops the call.

The many-record forms are the same `Stream`s in every program. Reading one waits for each result, so read it on a virtual thread when the calling thread must stay free. ThinkThen starts no threads of its own: a future or a virtual thread borrows a thread from the common pool while it waits, and gives it back.

A stream asks your `Iterable` or `Stream` for the next record when the library is ready for it, so a result that finishes while your iterator waits arrives when that record comes or the input ends.

## Saved questions

A question object holds a question and its options, so many calls can share one definition. Pass it in place of the question text.

```java
var asksRefund = DecideQuestion.of(
    "Does the customer request a refund?",
    DecideOptions.builder()
        .threshold(Threshold.band(0.2, 0.8))
        .field(Pointer.of("/text"))
        .build());
var isRefund = client.decide(asksRefund, Map.of("id", "a1", "text", "Please refund my order."));
```

There is one class per function, such as `ChooseQuestion` and `ScoreQuestion`. A `Toolbox` keeps named questions in a JSON file:

```java
var toolbox = Toolbox.load(Path.of("toolbox.json"));
var topic = client.choose(
    toolbox.choose("topic"),
    Map.of("id", "a1", "text", "Where is my parcel?"));
```

`Toolbox.load` throws `IOException` when the file can't be read. `toolbox.choose(name)` throws `UsageException` when the toolbox has no choose question of that name.

## Settings

A client built with no settings reads `THINKTHEN_API_KEY` and `THINKTHEN_BACKEND` from the environment. To choose settings yourself, set them on the builder and call the same functions.

```java
try (var client = ThinkThen.builder()
        .model("...")
        .batch(16)
        .retry(RetryPolicy.builder().maxRetries(5).build())
        .build()) {
    var isRefund = client.decide("Does the customer request a refund?", "Please refund my order.");
}
```

The options are `backend`, `url`, `model`, `apiKey`, `batch`, `retry` and `recordCodec`. Times in `RetryPolicy` are `java.time.Duration` values. Keep the key in the environment, not in your code.

One client is safe to share between threads. Closing it stops its running calls.

## Usage

```java
try (var client = ThinkThen.builder().build()) {
    client.decide("Does the customer request a refund?", "Please refund my order.");
    var usage = client.usage();
    System.out.println(usage.attempts() + " " + usage.inputTokens().reported() + " " + usage.outputTokens().reported());
}
```

`client.usage()` counts everything the client has sent so far: `attempts()`, `responses()`, retries, bytes sent, and tokens in and out as the service reported them.

## Cancel

Java already has the ways to stop work, and ThinkThen follows each of them:

- Interrupt the thread that is waiting on a one-record call, or reading a stream on a virtual thread.
- Cancel the `CompletableFuture` from `client.async()`.
- Close the `Stream` of a many-record call, from any thread.

The stopped call throws `java.util.concurrent.CancellationException`. An interrupted thread keeps its interrupt flag. A stream read on a platform thread sees an interrupt before its next read; to stop a read already waiting, close the stream.

## Any operation

`client.call(request)` runs any operation the library offers, from a `JsonValue` object that names it, and gives each result as a `JsonValue` in a `Stream` you close. `{"operation": "describe"}` lists the operations with the schema of each request and result, and the error codes. An operation added to the library is callable this way the day it lands, before it has a typed method. Records go in the request's `records` member.

## Errors

The library gives every error one of six classes, and each class is one exception type. `code()` is the error's code as a string, such as `"usage.threshold"`.

| What happened | When it throws | What is thrown |
| --- | --- | --- |
| A mistake in the call, such as a bad threshold or a list given to a one-record call | At the call | `UsageException`; a builder given a repeated name throws `IllegalArgumentException` |
| The client could not start, such as no API key or a library that did not load | When the client is built or first used | `SetupException` |
| The backend refused or failed the whole call | At the call | `BackendException` |
| The call was cancelled | At the call | `CancellationException`, whose cause is a `CancelledException` |
| Something inside ThinkThen went wrong | At the call | `InternalException` |
| A one-record judgement failed, including blank/null input or a service failure on its row | At the scalar call | `FailedException` |
| A many-record result or form entry failed | At its answer read or `throwIfFailed()` | `FailedException` |
| An annotate parent failed | At the scalar call; retained as a failed form in a stream | `FailedException` at the scalar call or a later failed-form read/check |
| An answered annotate parent contains failed entries | The call returns it; reading a failed entry or explicitly checking the form throws | `FailedException` |
| Not sure | When you read the answer | `UnsureException` |
| You print a result a call returned, store it, or ask about its state | Never | |

Every one of these is unchecked, so no method needs a `throws` clause for it.

Two catches let you catch by meaning:

- `catch (NoAnswerException e)` catches `UnsureException` and `FailedException`: there was no answer to read.
- `catch (FailedException | ThinkThenException e)` catches failed judgements and every call error. `ThinkThenException` is the sealed parent of `UsageException`, `SetupException`, `BackendException`, `CancelledException` and `InternalException`. A Java class has one parent, and `FailedException` has `NoAnswerException`, so this catch names both. It does not catch `UnsureException`, because not sure is a result and not an error. It also does not catch the JDK's `IllegalArgumentException` or `CancellationException`; read the latter's cause for the `CancelledException`.

`FailedException` carries `code()`, `httpStatus()` and `rows()`, the failed results. `UnsureException` carries `probability()` and `row()`.
