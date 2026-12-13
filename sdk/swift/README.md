# Swift functions that answer questions about text

ThinkThen is a classifier you call like a function. It reads text, answers one bounded question, and hands back a result you can branch on.

Use Swift 6.3 or later, on macOS 15 or later on Apple silicon, or on Linux with glibc 2.35 or later. Add `https://github.com/botassembly/thinkthen` to the dependencies in `Package.swift`, and the `ThinkThen` product to your target. The package includes the engine. Set `THINKTHEN_API_KEY` in the environment first.

A one-record call throws `Failed` at `try await` when its record could not be judged. A successfully returned result is answered or unsure, with `isFailed` false and its own `error` nil. The shared result type also represents many-record results and form entries, so it retains all three states:

- **answered**: there is an answer, and `try result.answer` is it.
- **not sure**: the model's number fell between the two bars you set, or no choice was likely enough.
- **failed**: the record could not be judged, or the service did not respond.

Three rules hold for every function on this page.

1. **Reading the answer throws when there is none.** On a successfully returned scalar result, `try result.answer` can throw `Unsure`. On a many-record result, form entry or saved row, it can also throw `Failed`. A missing answer never reads as "no" or as an empty value.
2. **Checking the state never throws.** `result.isAnswered`, `result.isUnsure`, `result.isFailed`, `result.probability` and `result.error` are plain properties that need no `try`.
3. **Printing never throws.** `print(result)` and `"\(result)"` show the answer, `unsure`, or `failed:` with the reason. A yes prints as `true` and a no as `false`, the same words the `thinkthen` command prints.

## decide

### The simplest if

Swift's `if` takes only a `Bool`, so the `if` reads the answer. On a decide result, `answer` is `true` or `false`.

```swift
import ThinkThen

let client = try Client()

if try await client.decide("Does the customer request a refund?", record: "Please refund my order.").answer {
    print("refund queue")
} else {
    print("inbox")
}
```

If the message could not be judged, `client.decide` throws `Failed` at the call. The `if` never receives a failed result and never falls through to `inbox` for failure. With one bar a returned decide result is yes or no; two bars can make its answer read throw `Unsure`.

Always read an answer with `try`, never with `try?`. Swift's `try?` turns every thrown error into `nil`, so it would turn not sure and failed into a quiet `nil`, which is the mistake this library is built to stop. On find it would also make both look like "no line answers". No library can change what `try?` does.

Every later example uses this `client`, in code that can `try` and `await`, such as `main.swift`.

### Yes, no, or not sure

Set two bars and decide can also be not sure. `isAnswered` tells you whether there is a yes or no to read.

```swift
let isRefund = try await client.decide(
    "Does the customer request a refund?",
    record: "Where is my parcel?",
    threshold: .band(low: 0.2, high: 0.8)
)

if isRefund.isAnswered {
    print(try isRefund.answer ? "refund queue" : "inbox")
} else {
    print("a person reads it")
}
```

You can also let the read throw and catch `Unsure`. The scalar call has already succeeded, so this read cannot report a failed result.

```swift
do {
    print(try isRefund.answer ? "refund queue" : "inbox")
} catch is Unsure {
    print("a person reads it")
}
```

### Did the call work

```swift
do {
    let isRefund = try await client.decide(
        "Does the customer request a refund?", record: "Please refund my order."
    )
    print(isRefund)
} catch let failure as Failed {
    print("could not judge it:", failure)
} catch let failure as ThinkThenError {
    print("the call did not complete:", failure)
}
```

`Failed` reports a failed judgement, including a service failure on that record. Other usage, setup, authentication and cancellation errors retain their classifications; not every call failure becomes `Failed`. Unmatched errors propagate from this throwing context, including Swift's `CancellationError`. No answer is read inside either handler.

Not sure is a successful call. Its later answer read can throw `Unsure`, which conforms to `NoAnswer` but not `ThinkThenError`.

### Both bars and the probability

```swift
let isRefund = try await client.decide(
    "Does the customer request a refund?",
    record: "Where is my parcel?",
    threshold: .band(low: 0.2, high: 0.8)
)
if let probability = isRefund.probability {
    print(probability)
}
```

- No `threshold`: one bar at 0.5. The answer is always yes or no.
- `threshold: 0.7`: one bar. Yes at 0.7 or above, otherwise no.
- `threshold: .band(low: 0.2, high: 0.8)`: two bars. No below 0.2, not sure from 0.2 up to 0.8, yes at 0.8 or above.

`probability` is the number ThinkThen compared with your bars: the model's probability of yes. A confident no has a low probability, such as `0.05`. It is a `Double?`. A returned scalar decide result has it even when unsure; a failed many-record row has nil.

The number is the model's own. To choose bars for your data, run examples you have already labelled through `client.decide` with `records:`, save each `probability`, and compare with your labels.

To choose bars from reviewed answers, ask through `client.call` (Any operation) with `"operation": "ask"`, which gives each row as JSON. `{"operation": "run", "question": QUESTION, "rows": ROWS}` then gives the saved run, `{"manifest": ..., "rows": [...]}`, as `thinkthen decide --save-run` saves it; a record without an `id` gets its position. Keep it wherever you like. `{"operation": "labels", ...}` keys your reviewed answers, and `audit` with the run's `manifest` and `rows`, that `key` and `"fit": {"kind": "threshold"}` fits a bar. `{"operation": "diff", "left": RUN, "right": OTHER_RUN, "key": LABELS}` compares two saved runs of the same records, such as two models' answers.

## choose with your own choices

Give your choices as an `enum` backed by `String`. The answer comes back as a case of it.

```swift
import ThinkThen

enum Topic: String, CaseIterable {
    case billing, shipping, other
}

func teamFor(_ topic: Topic) -> String {
    switch topic {
    case .billing: "billing team"
    case .shipping: "warehouse"
    case .other: "front desk"
    }
}

let topic = try await client.choose(
    "What is the message about?",
    record: "I was charged twice for one invoice.",
    choices: Topic.self
)

if topic.isUnsure {
    print("a person reads it")
} else {
    print(teamFor(try topic.answer))
}
```

choose can be not sure even when you set no bar. Its bar is 0.5 on the best choice, and with three choices all three can fall below it. So check `topic.isUnsure` before reading the answer. `threshold: 0.3` moves the bar.

The raw values of the enum (`"billing"`, `"shipping"`, `"other"`) are the words the model reads, so make them plain words or short phrases, not codes. A case with no raw value written out uses its own name, so `case billing` sends `billing`. Write one out when the words differ from the name, as in `case lateParcel = "late parcel"`. The case names are for your code.

Add a case to `Topic` and the compiler refuses `teamFor` until you handle it.

A choose result does not go in an `if`, and is not equal to its answer. `if topic {` and `topic == Topic.billing` do not compile. Read `try topic.answer`.

Value equality and hashing cover only `function`, `status`, `answer`, `probability`, `error`, `position`, `id`, `source` and `detail`, using this language's names. They never include `item`, including on entries inside a form. Changing the caller's record cannot change a result's equality or hash.

An array of strings also works, `choices: ["billing", "shipping", "other"]`, and the answer is then a `String`.

## Many records

Each one-record function has a `records:` form that takes many records and gives one result per record, in order. Each result carries your own record as `.item`.

```swift
import ThinkThen

let messages = [
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.",
]

let refundChecks = client.decide(
    "Does the customer request a refund?",
    records: messages,
    threshold: .band(low: 0.2, high: 0.8)
)

for try await isRefund in refundChecks {
    if isRefund.isUnsure {
        print("a person reads it:", isRefund.item)
    } else if isRefund.isFailed {
        print("try again later:", isRefund.item)
    } else if try isRefund.answer {
        print("refund queue:", isRefund.item)
    } else {
        print("inbox:", isRefund.item)
    }
}
```

One failed record does not stop the stream. Each result keeps its own state, with `position` counted from 1 and the record's `id` when it has one.

Pass the whole collection to one call so ThinkThen can send the records in batches. The records can be a `Sendable` `Sequence` or `AsyncSequence` whose elements are `Encodable & Sendable`. The results are an `AsyncSequence` that you read once. Leaving the loop early, with `break` or a thrown error, stops the call. `try await refundChecks.collect()` collects every result into an array.

To save every result, write `try JSONEncoder().encode(result)` as a line of JSON. It includes the state, so nothing is lost.

## Many-result not sure or failed

Yes and no are the two answers. Not sure and failed are the two ways a many-record result has none. A `records:` call retains a failed result even when its collection has one input. To name every state and have the compiler confirm none is missed, switch over `status`:

```swift
func whereItGoes(_ isRefund: DecideRow<String>) throws -> String {
    switch isRefund.status {
    case .answered:
        return try isRefund.answer ? "refund queue" : "inbox"
    case .unsure:
        return "a person reads it"
    case .failed:
        return "try again later"
    }
}

let messages = [
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.",
]
for try await isRefund in client.decide(
    "Does the customer request a refund?", records: messages,
    threshold: .band(low: 0.2, high: 0.8)
) {
    print(try whereItGoes(isRefund), isRefund.item)
}
```

Leave out a case and the code does not compile. `DecideRow<String>` is the shared result type for scalar and many-record calls; the static `.failed` case remains even though a successfully returned scalar result never has that state. The function is marked `throws` because every answer read requires `try`; inside `.answered` it has an answer.

To reject a failed many-record result explicitly, call its failure helper:

```swift
for try await isRefund in client.decide(
    "Does the customer request a refund?", records: ["Please refund my order."],
    threshold: .band(low: 0.2, high: 0.8)
) {
    try isRefund.throwIfFailed()
    print(isRefund)
}
```

`throwIfFailed()` returns the same result for answered or unsure rows; unsure throws only at the answer read. The one-input `records:` call keeps many-record behavior. The helper remains on the shared type, but is redundant after an ordinary successful scalar call.

## filter

filter means "give me the yeses". It hands back your own records, in order.

```swift
import ThinkThen

let messages = [
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.",
]

for try await refundRequest in client.filter("Does the customer request a refund?", records: messages) {
    print("refund queue:", refundRequest)
}
```

filter takes one bar, so every record is a yes or a no and none is left out for being not sure. `threshold: 0.7` moves the bar. Two bars are refused: filter's `threshold` is a `Double`, so `.band` does not compile there, and a saved filter question that holds two bars throws `UsageError`. When you want not sure, use `client.decide` with `records:`, as in the section above.

If a record fails, you still get every kept record first. Then filter throws one `Failed`, and its `rows` holds every failed result with its `.item`. Over an async sequence, filter lets go of each record it declines when the next kept record comes back; records declined after the last kept one are held until the call ends.

```swift
do {
    for try await refundRequest in client.filter("Does the customer request a refund?", records: messages) {
        print("refund queue:", refundRequest)
    }
} catch let failure as Failed {
    for failed in failure.rows {
        print("try again later: \(failed.item) (\(failed))")
    }
}
```

`Failed` is one type for every call, so it does not know your record's type. `failed.item` is an `any Sendable`: cast it, as in `failed.item as? String`, to use it as your own type.

## tag

Labels work as choices do. The answer is an array of the cases that fit, and it can be empty.

```swift
import ThinkThen

enum Topic: String, CaseIterable {
    case billing, shipping
}

let topics = try await client.tag(
    "Which topics appear?",
    record: "I was charged twice and my parcel is late again.",
    labels: Topic.self
)

if try topics.answer.contains(.billing) {
    print("billing team")
}
for topic in try topics.answer {
    print(topic.rawValue)
}
```

tag is never not sure. `threshold:` sets how likely a label must be to count.

## score

Levels name a scale, lowest first. The answer is a number from 0 to 1 along it.

```swift
import Foundation
import ThinkThen

enum Urgency: String, CaseIterable {
    case routine, urgent
}

let urgency = try await client.score(
    "How urgent is the request?",
    record: "Please refund my order.",
    levels: Urgency.self
)

if try urgency.answer > 0.5 {
    print("answer today")
}
print(String(format: "%.2f", try urgency.answer))
```

The score is a position between your levels, not one of them, so it is a `Double` and there is nothing to `switch` over. To get exactly one level back, ask with `client.choose`. score is never not sure. The order of `Urgency.allCases` defines the scale. Swift's synthesized `CaseIterable` list follows declaration order; if you supply `allCases` yourself, that list defines the order.

## rank

rank puts many records in order along your levels, highest first.

```swift
import ThinkThen

let messages = [
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.",
]

for try await ranked in client.rank("How urgent is the request?", records: messages, levels: Urgency.self) {
    print(try ranked.answer, ranked.item)
}
```

`try ranked.answer` is the rank, starting at 1, and `ranked.item` is your record. rank reads the whole collection before it gives anything back. `top: 5` retains the five highest-ranked records after judging the whole collection. A failed record comes back after the ranked ones, with `isFailed` true.

## find

find points to the one line that answers.

```swift
import ThinkThen

let message = "Morgan works for Example Group.\nPlease refund my order."
let action = try await client.find("Which line states the requested action?", record: message)

if action.isUnsure {
    print("a person reads it")
} else if let span = try action.answer {
    print(span.text)
} else {
    print("no line answers")
}
```

The answer is a `TextSpan` with `text`, `start` and `end`, or `nil` when no line answers. `start` and `end` count Unicode scalars from zero, as a saved result does, so the line is `message.unicodeScalars` from `start` up to `end`. Like choose, find can be not sure with no bar set.

## recognize

```swift
import ThinkThen

let names = try await client.recognize(
    record: "Morgan works for Example Group.",
    kinds: ["person", "organization"]
)

for name in try names.answer {
    print(name.kind, name.text)
}
```

Each name also has `start`, `end` and `probability`. The answer can be empty. recognize is never not sure.

## relate

```swift
import ThinkThen

let message = "Morgan works for Example Group.\nPlease refund my order."
let rules = [RelationRule(source: "person", target: "organization", relation: "works_for")]

let relations = try await client.relate(record: message, rules: rules)

for relation in try relations.answer {
    print(relation.source.text, relation.relation, relation.target.text)
}
```

Each relation has `source`, `target`, `relation`, `probability` and `either`. `relations.detail?.names` holds every name found, including names in no relation.

## annotate

annotate asks several questions of each record and gives back one form per record.

```swift
import Foundation
import ThinkThen

let messages = [
    "Please refund my order.",
    "Where is my parcel?",
    "I was charged twice for one invoice.",
]

let questions = AnnotationQuestions([
    "refund": DecideQuestion("Does the customer request a refund?", threshold: .band(low: 0.2, high: 0.8)),
    "topic": ChooseQuestion("What is the message about?", choices: Topic.self),
    "urgency": ScoreQuestion("How urgent is the request?", levels: Urgency.self),
])

let forms = client.annotate(questions, records: messages)

for try await form in forms {
    if form.isFailed {
        print("try again later:", form.item)
        continue
    }
    let entries = try form.answer
    let isRefund = try entries.decide("refund")
    let topic = try entries.choose("topic", choices: Topic.self)
    let urgency = try entries.score("urgency")
    if isRefund.isFailed || topic.isFailed || urgency.isFailed {
        print("try again later:", form.item)
    } else if isRefund.isUnsure || topic.isUnsure {
        print("a person reads it:", form.item)
    } else if isRefund.isAnswered && topic.isAnswered && urgency.isAnswered {
        if try isRefund.answer {
            print("refund queue:", try topic.answer.rawValue, String(format: "%.2f", try urgency.answer))
        }
    }
}
```

`try form.answer` holds one entry per question, under the name you gave it. Each entry is a result of its own function, with its own state. `try entries.decide("refund")` is a decide result, so its `answer` goes in an `if`. One entry can be not sure or failed while the others answer. Check every entry used by a branch before reading its answer; an answered form alone does not mean its entries all answered. Asking for a name the form does not have (`usage.name`), with the wrong function (`usage.function`), or with an enum whose cases are not the saved choices in the same order (`usage.question`) is a mistake in the call and throws `UsageError`. Here `Topic` is the three-choice enum from the choose section, and `Urgency` is the enum from the score section.

A scalar `try await client.annotate(questions, record: message)` throws `Failed` only if the parent form failed. An answered parent is returned even if one, several or all entries failed. Scalar promotion checks only the parent's own state, not the recursive helper.

```swift
let form = try await client.annotate(questions, record: "Please refund my order.")
try form.throwIfFailed()
```

The optional second line explicitly checks the form and every entry. It throws `Failed` for a failed parent or any failed entry, never merely for an unsure entry; otherwise it returns the same form unchanged. It also works on many-record forms. Checking only the parent's state does not authorize reading an unchecked child's answer.

## Say what each answer means

When a short question is not enough, say what the answers mean.

```swift
let isRefund = try await client.decide(
    "Does the customer request a refund?",
    record: "I was charged twice for one invoice.",
    yesMeans: "the customer wants money back, including for a duplicate charge",
    noMeans: "the customer wants anything else"
)

let topic = try await client.choose(
    "What is the message about?",
    record: "I was charged twice for one invoice.",
    choices: Topic.self,
    descriptions: [
        .billing: "charges, invoices and refunds",
        .shipping: "parcels and delivery",
    ]
)
```

decide and filter take `yesMeans` and `noMeans`. choose, tag, score and rank take `descriptions`, keyed by your choices, labels or levels.

## Records and fields

A record is a `String`, or any `Encodable & Sendable` value such as a struct or a dictionary. `field: "/text"` picks one field of it. Without it, ThinkThen judges the whole record. For JSON whose shape you don't know ahead of time, decode it into `JSONValue`, which is also a record.

Give struct and dictionary records an `id`. Each result carries it back as `.id`.

A one-record call given an array throws `UsageError` before any request, and the message names `records:`. Swift’s generic `Encodable & Sendable` record constraint also accepts arrays, so this refusal happens when the call is awaited, including through generic forwarding. A blank record (an empty string, only spaces, or an empty dictionary) throws `Failed` from the scalar call with code `record.empty`, before any service request. The `records:` form retains that failure on its result, even with one input.

## Async

Every call is asynchronous. A one-record call is an `async` function you `await`, and a many-record call gives an `AsyncSequence` for `for try await`. There is no second, blocking set of functions. A failed scalar parent throws at `try await`; unsure returns successfully. Startup and cancellation errors can throw during iteration, while individual record failures remain results.

```swift
import ThinkThen

let client = try Client()

let isRefund = try await client.decide("Does the customer request a refund?", record: "Please refund my order.")
print(try isRefund.answer ? "refund queue" : "inbox")

let messages = ["Please refund my order.", "Where is my parcel?"]
for try await isRefund in client.decide("Does the customer request a refund?", records: messages) {
    print(isRefund, isRefund.item)
}
```

If you forget the `await`, the code does not compile. A client is `Sendable`, so tasks can share one.

A read that waits for the service does not hold a thread of Swift's task pool: it waits on a thread the system's dispatch queues lend it, and gives it back when the result comes. When records come from an `AsyncSequence`, the call asks for the next one only when it needs one, so a result that finishes while your sequence is still producing its next record is delivered when that record arrives or the sequence ends.

## Saved questions

A question value holds a question and its options, so many calls can share one definition. Pass it in place of the question text.

```swift
let asksRefund = DecideQuestion(
    "Does the customer request a refund?",
    threshold: .band(low: 0.2, high: 0.8),
    field: "/text"
)
let isRefund = try await client.decide(asksRefund, record: ["id": "a1", "text": "Please refund my order."])
```

There is one type per function, such as `ChooseQuestion` and `ScoreQuestion`. A `Toolbox` keeps named questions in a JSON file:

```swift
import Foundation

let toolbox = try Toolbox(contentsOf: URL(filePath: "toolbox.json"))
let asksTopic = try toolbox.choose("topic", choices: Topic.self)
let topic = try await client.choose(asksTopic, record: ["id": "a1", "text": "Where is my parcel?"])
```

`toolbox.choose` throws `UsageError` when the toolbox has no question of that name (`usage.name`), when it asks another function (`usage.function`), or when the saved choices are not exactly `Topic`'s cases in the same order (`usage.question`). The library makes these checks, so every language gives the same code and message.

## Settings

A client made with no settings reads `THINKTHEN_API_KEY` and `THINKTHEN_BACKEND` from the environment. To choose settings yourself, pass them when you make the client and call the same functions on it.

```swift
let client = try Client(model: "...", batch: 16, retry: RetryPolicy(maxRetries: 5))
let isRefund = try await client.decide("Does the customer request a refund?", record: "Please refund my order.")
```

The options are `backend`, `url`, `model`, `apiKey`, `batch` and `retry`. Times in `RetryPolicy` are `Duration` values, such as `.seconds(2)`. Keep the key in the environment, not in your code. A client needs no closing: it frees the engine when your last reference to it goes.

## Usage

```swift
let client = try Client()
_ = try await client.decide("Does the customer request a refund?", record: "Please refund my order.")
let usage = client.usage
print(usage.attempts, usage.inputTokens.reported ?? 0, usage.outputTokens.reported ?? 0)
```

`client.usage` counts everything the client has sent so far: `attempts`, `responses`, retries, bytes sent, and tokens in and out as the service reported them.

## Cancel

Swift already has a way to stop work, and ThinkThen follows it: cancel the task the call runs in.

```swift
let stop = Task {
    try await client.decide("Does the customer request a refund?", record: "Please refund my order.")
}
```

Calling `stop.cancel()` stops the call, which throws Swift's own `CancellationError`. Anything that cancels a task does the same, such as a task group that ends early. Leaving a `for try await` loop stops a many-record call, and so does dropping a stream you have not finished: the call stops at once and is freed in the background, never making your task wait.

## Any operation

`client.call` runs any operation the library offers, including ones with no function of their own here, such as `usage` or `describe`, which lists every operation. Give it the request as JSON; each result comes back as a `JSONValue`.

```swift
let request: JSONValue = ["operation": "usage"]
for try await totals in client.call(request) {
    if case .object(let fields) = totals, case .integer(let attempts) = fields["attempts"] {
        print("attempts:", attempts)
    }
}
```

Cancel it as you cancel any call. A mistake in the request throws `UsageError`, as for the functions above.

## Errors

Every error has one of six classes, and each class is one Swift type. The `code` is the library's text, such as `record.empty`; compare it with a string, as in `error.code == "record.empty"`.

| Class | What happened | What is thrown |
| --- | --- | --- |
| usage | A mistake in the call, such as a bad threshold, a name a toolbox lacks, or an array given to a one-record call | `UsageError`, when you `await` the call or at the first step of a `for try await`. Two bars given to filter do not compile |
| setup | The client could not start, such as no API key, a library that will not load, or a toolbox file that cannot be read | `SetupError`, at `try Client()` or when you read the file |
| backend | The service failed, refused or answered badly for the whole call | `BackendError` |
| record | A record failed: a scalar call's record, a many-record result or form entry at its answer read or `throwIfFailed()`, or filter's failed records once its kept records are read | `Failed`, with the failed results in `rows` |
| cancelled | The call was cancelled | Swift's own `CancellationError` |
| internal | A fault in ThinkThen | `InternalError` |

A failed record is a result, not an error, in a many-record call: the other records go on. A service failure on one record's request fails that record, so it is `Failed` with a `backend` code. Not sure is a result too: reading its answer throws `Unsure`, which carries `probability` and `row`. Printing a result, storing it, or asking about its state never throws.

Two protocols let you catch by meaning:

- `catch is NoAnswer` catches `Unsure` and `Failed`: there was no answer to read.
- `catch is ThinkThenError` catches every class but cancelled, including `Failed`. It does not catch `Unsure`, because not sure is a result and not an error, nor `CancellationError`, which is Swift's own.

Write `catch let error as ThinkThenError` to read its `code`, `message` and `httpStatus`.

## More examples

The [complete guide](https://github.com/botassembly/thinkthen/blob/main/docs/surfaces/swift.md) is the tested reference for this SDK. [Recorded examples](https://thinkthen.dev/sdks/swift/) show real backend answers.
