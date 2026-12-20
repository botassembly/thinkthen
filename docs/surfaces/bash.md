# A shell command that answers questions about text

ThinkThen is a classifier you run like any other command. It reads text, answers one bounded question, and hands back a word you can read and an exit code you can branch on.

Use Bash. Run `curl -fsSL https://thinkthen.dev/install.sh | sh`, or `brew install botassembly/thinkthen/thinkthen`. Set `THINKTHEN_API_KEY` in the environment first. A few examples also use `jq` to read JSON.

Every result is in exactly one of three states:

- **answered**: there is an answer, and the command prints it.
- **not sure**: the model's number fell between the two bars you set, or no choice was likely enough.
- **failed**: the record could not be judged, or the service did not respond.

Every result prints as one line:

| Result | What is printed |
| --- | --- |
| yes | `true` |
| no | `false` |
| one of your choices | the choice, such as `billing` |
| tag's labels | the labels that fit, with a tab between them, such as `billing	shipping`. An empty line when none fit |
| a score | the number, such as `0.62` |
| a rank | the rank, such as `1` |
| the line find found | the line's text, such as `Please refund my order.`. An empty line when no line answers |
| recognize's names | each name as its kind, `: `, its text and its offsets, with a tab between names, such as `person: Morgan (0..6)	organization: Example Group (17..30)`. An empty line when there are none |
| relate's relations | each relation as `source --relation--> target`, with a tab between relations, such as `Morgan --works_for--> Example Group`. An empty line when there are none |
| a form | each entry as its name, `=`, and the entry as it prints, with a tab between entries, in the order of their names, such as `refund=true	topic=unsure	urgency=0.74` |
| not sure | `unsure` |
| failed | `failed: ` then the error code, `: `, and the message, such as `failed: record.missing: the record holds nothing at /text` |

Every ThinkThen library prints a result in these same words. Two things differ in the command itself, because it prints records and not results there: `thinkthen filter` prints your kept records, and `thinkthen rank` prints your records in rank order. Use `--json` to see each rank. For one record with no line, `thinkthen find` prints nothing at all.

Three rules hold for every function on this page.

1. **Branch on the exit code, never on the printed word.** Add `--check` and the exit code is 0 for yes, 1 for no, 3 for not sure and 6 for failed. A missing answer never exits 0 or 1, so it never reads as "yes" or "no".
2. **Asking never loses a result.** `--json` writes one row for every record in every state, with its `status`, and its `probability` or its `error`.
3. **Printing never fails.** Every result prints: the answer, `unsure`, or `failed:` with the reason.

The scripts on this page start with `set -euo pipefail`. Under it, a result that failed stops the script unless you catch its exit code.

## decide

### The simplest if

A decide call with `--check` goes straight into an `if`. `-q` keeps the word off the screen, as with `grep -q`.

```bash
if thinkthen decide --check -q 'Does the customer request a refund?' \
  --text 'Please refund my order.'; then
  echo "refund queue"
fi
```

The `then` branch runs only on a yes. If the message could not be judged, the command exits 6 and says why on standard error. It never exits 0.

Don't add a plain `else` to this `if`. In a shell, `else` runs for every exit code that is not 0: no, not sure and failed alike. To act on a no, read the exit code:

```bash
status=0
thinkthen decide --check -q 'Does the customer request a refund?' \
  --text 'Please refund my order.' || status=$?

case $status in
  0) echo "refund queue" ;;
  1) echo "inbox" ;;
  *) exit "$status" ;;
esac
```

### Yes, no, or something else

Set two bars and decide can also be not sure. Exit codes 0 and 1 are the yes and the no. Codes 3 and 6 both mean there is no answer to read.

```bash
status=0
thinkthen decide --check -q 'Does the customer request a refund?' \
  --text 'Where is my parcel?' --low 0.2 --high 0.8 || status=$?

case $status in
  0) echo "refund queue" ;;
  1) echo "inbox" ;;
  3 | 6) echo "a person reads it" ;;
  *) exit "$status" ;;
esac
```

`3 | 6` covers both not sure and failed. The last branch is for a mistake in the call itself, such as a misspelled option, which exits 2.

### Not sure or failed

Replace `-q` with `--json` to keep the result as well as the exit code.

```bash
status=0
is_refund=$(thinkthen decide --check --json \
  'Does the customer request a refund?' \
  --text 'Where is my parcel?' --low 0.2 --high 0.8) || status=$?

case $status in
  3) echo "a person reads it" \
    "$(jq -r '.probability' <<< "$is_refund")" ;;
  6) echo "try again later" "$(jq -r '.error.code' <<< "$is_refund")" ;;
  0) echo "refund queue" ;;
  1) echo "inbox" ;;
  *) exit "$status" ;;
esac
```

Yes and no are the two answers. Not sure and failed are the two ways of having none. Bash can't check that a `case` names every state, so end each one with a `*)` branch that stops the script.

The row's `status` field holds the same state as a word: `answered`, `unsure` or `failed`.

### Did it work

Without `--check`, the exit code answers only "did it work". It is 0 for yes, no and not sure, and 6 when the result failed.

```bash
if ! is_refund=$(thinkthen decide \
  'Does the customer request a refund?' \
  --text 'Please refund my order.'); then
  echo "could not judge it: $is_refund"
fi
```

When the service cannot judge the record, this reports the failure and its reason. Not sure counts as working: ThinkThen did its job, and the answer was "not sure".

### Raise if it failed

```bash
set -euo pipefail

is_refund=$(thinkthen decide 'Does the customer request a refund?' \
  --text 'Please refund my order.')
```

Under `set -e` this line stops the script at once when the result failed, with the command's exit code. Otherwise the script goes on, and `$is_refund` holds the printed word.

### Both bars and the probability

```bash
thinkthen decide 'Does the customer request a refund?' \
  --text 'Where is my parcel?' \
  --low 0.2 --high 0.8 --json | jq '.probability'
```

- No bar option: one bar at 0.5. The answer is always yes or no.
- `--threshold 0.7`: one bar. Yes at 0.7 or above, otherwise no.
- `--low 0.2 --high 0.8`: two bars. No below 0.2, not sure from 0.2 up to 0.8, yes at 0.8 or above.

`probability` is the number ThinkThen compared with your bars: the model's probability of yes. A confident no has a low probability, such as `0.05`. A row has no `probability` only when the result failed.

The number is the model's own. To choose bars for your data, run examples you have already labelled through `thinkthen decide --json`, save the rows, and compare them with your labels using `thinkthen audit`, described at the end of this page.

## choose with your own choices

Name each choice with `--choice`. The answer comes back as one of them.

```bash
team_for() {
  case "$1" in
    billing) echo "billing team" ;;
    shipping) echo "warehouse" ;;
    other) echo "front desk" ;;
    *) echo "no team for: $1" >&2; return 2 ;;
  esac
}

status=0
topic=$(thinkthen choose --check 'What is the message about?' \
  --text 'I was charged twice for one invoice.' \
  --choice billing --choice shipping --choice other) || status=$?

case $status in
  3) echo "a person reads it" ;;
  0) team_for "$topic" ;;
  *) exit "$status" ;;
esac
```

choose can be not sure even when you set no bar. Its bar is 0.5 on the best choice, and with three choices all three can fall below it. So check for exit code 3 before reading the answer. `--threshold 0.3` moves the bar.

The choices (`billing`, `shipping`, `other`) are the words the model reads, so make them plain words or short phrases, not codes.

Bash has no list of choices it can check a `case` against. Add a choice and nothing points at `team_for`, so its `*)` branch fails loudly instead of guessing.

With `--check`, choose exits 0 when it chose and 3 when it was not sure. That is "is there an answer", not a yes or a no, so read the code in a `case` as above and don't put a choose call in an `if`. Don't compare the printed word with `unsure` either: one of your own choices could be that word. The exit code is never ambiguous.

## Many records

Give any function a file of records and it gives one result per record, in order. `--from lines` reads one record per line. With `--json`, each row carries your own record as `item`.

```bash
printf '%s\n' \
  'Please refund my order.' \
  'Where is my parcel?' \
  'I was charged twice for one invoice.' > messages.txt

thinkthen decide \
  'Does the customer request a refund?' messages.txt --from lines \
  --low 0.2 --high 0.8 --json |
  jq -r '
    if .status == "unsure" then "a person reads it: \(.item)"
    elif .status == "failed" then "try again later: \(.item)"
    elif .answer then "refund queue: \(.item)"
    else "inbox: \(.item)"
    end'
```

Test `status` first. In `jq` a row with no answer gives `null` for `.answer`, and `null` counts as false, so a test of `.answer` alone would send not-sure and failed records to the inbox.

One failed record does not stop the stream. Each row keeps its own state, with `position` counted from 1 and the record's `id` when it has one. After the last row the command exits 6 if any record failed, and 0 otherwise. Not sure never changes the exit code of a stream.

Pass the whole file to one command so ThinkThen can send the records in batches. Don't start one command per record.

To save every result, send the rows to a file: `--json > outcomes.jsonl`. Each line includes the state, so nothing is lost.

Without `--json`, a stream prints one line per record: the record's `id` or position, a tab, and the result as it prints.


## filter

filter means "give me the yeses". It prints your own records, in order.

```bash
thinkthen filter 'Does the customer request a refund?' messages.txt |
  while IFS= read -r refund_request; do
    echo "refund queue: $refund_request"
  done
```

filter takes one bar, so every record is a yes or a no and none is left out for being not sure. `--threshold 0.7` moves the bar. `--low` and `--high` are refused with exit code 2 and a message that names `thinkthen decide`: when you want not sure, use decide over the same file, as in the section above.

If a record fails, you still get every kept record. filter names each failed record on standard error, with its position and `id`, and exits 6 after the last record.

```bash
status=0
thinkthen filter \
  'Does the customer request a refund?' \
  messages.txt > refunds.txt || status=$?

if [ "$status" -eq 6 ]; then
  echo "try again later: some messages could not be judged"
fi
```

filter prints your records and nothing else, so it has no `--json`. To get each failed record back with its error code, run `thinkthen decide --json` over the same file.

With `--check`, filter answers "did any record say yes", as `grep -q` does: 0 when one did, 1 when none did, 6 when a record failed.

## tag

Labels work as choices do. The answer is the list of labels that fit, and it can be empty.

```bash
topics=$(thinkthen tag 'Which topics appear?' \
  --text 'I was charged twice and my parcel is late again.' \
  --label billing --label shipping --json)

if jq -e '.answer | index("billing")' <<< "$topics" > /dev/null; then
  echo "billing team"
fi
jq -r '.answer[]' <<< "$topics"
```

tag is never not sure. `--threshold` sets how likely a label must be to count. Without `--json`, tag prints the labels on one line with tabs between them, and an empty line when none fit.

## score

Levels name a scale, lowest first. The answer is a number from 0 to 1 along it.

```bash
urgency=$(thinkthen score 'How urgent is the request?' \
  --text 'Please refund my order.' \
  --level routine --level urgent)

if awk -v urgency="$urgency" 'BEGIN { exit !(urgency > 0.5) }'; then
  echo "answer today"
fi
printf '%.2f\n' "$urgency"
```

The score is a position between your levels, not one of them, so it is a number and there is nothing to put in a `case`. To get exactly one level back, ask with `thinkthen choose`. score is never not sure.

## rank

rank puts many records in order along your levels, highest first.

```bash
thinkthen rank 'How urgent is the request?' messages.txt \
  --level routine --level urgent --json |
  jq -r 'select(.status == "answered") | "\(.answer) \(.item)"'
```

`answer` is the rank, starting at 1, and `item` is your record. rank reads the whole file before it prints anything. `--top 5` selects the five highest-ranked messages after judging the collection. A failed record comes after the ranked ones, with `status` set to `failed`. Without `--json`, rank prints your records in rank order.

## find

find points to the one line that answers.

```bash
message=$'Morgan works for Example Group.\nPlease refund my order.'

status=0
action=$(thinkthen find --check \
  'Which line states the requested action?' \
  --text "$message") || status=$?

case $status in
  3) echo "a person reads it" ;;
  1) echo "no line answers" ;;
  0) echo "$action" ;;
  *) exit "$status" ;;
esac
```

With `--check`, find exits 0 when it found a line, 1 when no line answers, and 3 when it was not sure. Like choose, find can be not sure with no bar set.

Without `--json`, find prints the line it found. With `--json`, the answer has `text`, `start` and `end`, or is `null` when no line answers. The offsets count characters, so `${message:start:end-start}` is the line.

## recognize

```bash
thinkthen recognize --text 'Morgan works for Example Group.' \
  --kind person --kind organization --json |
  jq -r '
    if .status == "failed" then
      "failed: \(.error.code): \(.error.message)"
    else .answer[] | "\(.kind) \(.text)" end'
```

Each name also has `start`, `end` and `probability`. The answer can be empty. recognize is never not sure. Without `--json`, recognize prints the names on one line, as `person: Morgan (0..6)`, with tabs between them.

## relate

```bash
message=$'Morgan works for Example Group.\nPlease refund my order.'

thinkthen relate \
  --text "$message" --rule person organization works_for --json |
  jq -r '
    if .status == "failed" then
      "failed: \(.error.code): \(.error.message)"
    else .answer[] |
      "\(.source.text) \(.relation) \(.target.text)"
    end'
```

A rule is the kind it starts from, then the kind it points to, then the relation name. Each relation has `source`, `target`, `relation`, `probability` and `either`. The row's `detail.names` holds every name found, including names in no relation. Without `--json`, relate prints the relations on one line, as `Morgan --works_for--> Example Group`, with tabs between them.

## annotate

annotate asks several questions of each record and gives back one form per record. The questions go in a file. Save this as `questions.json`:

```json
{
  "questions": {
    "refund": {"function": "decide", "question": "Does the customer request a refund?"},
    "topic": {"function": "choose", "question": "What is the message about?", "choices": ["billing", "shipping", "other"]},
    "urgency": {"function": "score", "question": "How urgent is the request?", "levels": ["routine", "urgent"]}
  }
}
```

```bash
thinkthen annotate questions.json messages.txt --json |
  jq -r '
    if .status == "failed" then "try again later: \(.item)"
    elif ([.answer.refund, .answer.topic, .answer.urgency]
      | any(.status == "failed")) then
      "try again later: \(.item)"
    elif ([.answer.refund, .answer.topic, .answer.urgency]
      | any(.status == "unsure")) then
      "a person reads it: \(.item)"
    elif ([.answer.refund, .answer.topic, .answer.urgency]
      | all(.status == "answered")) then
      if .answer.refund.answer then
        "refund queue: \(.answer.topic.answer)" +
        " \(.answer.urgency.answer * 100 | round / 100)"
      else empty
      end
    else empty
    end'
```

Each entry of a form is a result of its own function, with its own `status`. One entry can be not sure while the others answer. The example checks every entry it uses before reading any answer. The command exits 6 when a form or any entry in it failed; a not-sure entry is not a failure. Without `--json`, a form prints one tab-separated line of names and their printed result states.

## Say what each answer means

When a short question is not enough, say what the answers mean.

```bash
thinkthen decide 'Does the customer request a refund?' \
  --text 'I was charged twice for one invoice.' \
  --yes-means \
    'the customer wants money back, including for a duplicate charge' \
  --no-means 'the customer wants anything else'

thinkthen choose 'What is the message about?' \
  --text 'I was charged twice for one invoice.' \
  --choice billing --choice shipping --choice other \
  --describe 'billing=charges, invoices and refunds' \
  --describe 'shipping=parcels and delivery'
```

decide and filter take `--yes-means` and `--no-means`. choose, tag, score and rank take `--describe`, which names one of your choices, labels or levels, then `=`, then its description.

## Records and fields

A record can hold text, a JSON value, or an image. `--from` says how a file is cut into records:

- `--from text`: the whole file is one record.
- `--from lines`: each line that is not blank is one record.
- `--from jsonl`: each line is one JSON value.
- `--from image`: each positional PNG or JPEG file or URL is one image record.

Use images with decide, choose, tag or score on the System One backend. Jev 1.13 and 1.14 accept images; a backend in your configuration file accepts them when it sets `"images": true`. Each image may be up to 16 MiB. TypeSafe also requires each side to be between 280 and 1568 pixels. For a URL, ThinkThen downloads the image over HTTPS before sending it to Jev. HTTP is accepted for loopback URLs. The download does not send the backend key or follow redirects.

For example, run `thinkthen decide 'Is there a red square?' --from image --model jev-1.14.0 square.png`.

Use `Image::new` and `Record::image` to pass image bytes from Rust. A canonical JSON request can also contain `image_records`, an array of standard padded base64 file contents. Those images are evaluated after any initial JSON records.

A file named `.jsonl` is read as JSON Lines. Otherwise filter, rank and annotate read lines, and every other function reads the whole file as one text. Say `--from` whenever a pipe's format matters. With no file, the command reads standard input.

`--field /text` picks one field of a JSON record. Without it, ThinkThen judges the whole record.

```bash
printf '%s\n' '{"id":"a1","text":"Please refund my order."}' |
  thinkthen decide \
    'Does the customer request a refund?' \
    --from jsonl --field /text --json
```

Give JSON records an `id`. Each row carries it back as `id`.

`--check` on decide, choose and find takes exactly one record. Given a stream of records, it is refused with exit code 2.

Blank text given to a one-record call, such as `--text ''` or an empty file, exits 2, and nothing is sent to the service. A script gets a code it can act on before any work is done. A blank record inside a stream gives a failed result with code `record.empty`, and the other records go on.

## Tables

Give the command a CSV, TSV or Excel file and it writes a new file with an answer column.

```bash
thinkthen decide 'Does the customer request a refund?' messages.csv \
  --column text --into is_refund --low 0.2 --high 0.8
```

`--column` names the column to judge, and `--into` names the new answer column. The command writes `messages.thinkthen.csv` beside the source and prints its path. `--output` names another file. `--in-place` replaces the source and keeps a backup.

You get one answer per row. Where there is no answer the cell holds the table's missing value: an empty cell in CSV and TSV, `#N/A` in Excel. Tables treat missing values their own way. An Excel formula over `#N/A` fails instead of reading the row as `FALSE`, for example.

To see why an answer is missing, ask for the details:

```bash
thinkthen decide 'Does the customer request a refund?' messages.csv \
  --column text --into is_refund --low 0.2 --high 0.8 --details
```

`--details` adds `is_refund_status`, `is_refund_probability` and `is_refund_error` beside the answer, so `is_refund_status` shows which rows need a person.

A plain column can't hold a failure. So if any row fails, the command still writes the file, names each failed row on standard error, and exits 6 after every row is judged.

`thinkthen filter ... --column text --into is_refund` writes only the rows that answered yes. In Excel it hides the other rows instead of removing them, so formulas still work. Like every filter, it takes one bar. With `--in-place`, a filter that had any failed row changes nothing.

`thinkthen annotate questions.json messages.xlsx --column text` writes one column per question.

## Saved questions

A toolbox is a JSON file of named questions, so many scripts can share one definition. Save this as `toolbox.json`:

```json
{
  "entries": {
    "refund": {
      "question": {
        "function": "decide",
        "question": "Does the customer request a refund?",
        "threshold": {"low": 0.2, "high": 0.8},
        "field": "/text"
      }
    }
  }
}
```

```bash
printf '%s\n' '{"id":"a1","text":"Please refund my order."}' |
  thinkthen run toolbox.json refund --json
```

`thinkthen run TOOLBOX NAME FILE` runs one named entry over a file, with the same output and exit codes as the function it names. The same file loads as a toolbox in every ThinkThen library.

## Routines and packs

A routine is a pure declarative Tier 1 JSON definition with an explicit input disclosure contract. Installed packs never run shell commands, never redirect during download, and never override your backend address or credentials. Single-field steps bind one pointer with `"field"`, while multi-field steps list multiple pointers in step-level `"fields"` (on `"step"` or a `"steps"` entry, never inside `"question"`).

Install the official 18-routine standard pack offline with `thinkthen routine add std` (extracted from the SHA-256-verified archive bundled inside the `thinkthen` binary with zero network calls; includes the four clinical data quality routines `dq/hedge-stored-definite`, `dq/unit-scale-mismatch`, `dq/diagnosis-specificity`, and gated two-step `dq/negated-stored-present`, backed by synthetic `evals/` runnable via `scripts/eval-pack.py`). To fetch a newer release or a custom pack over HTTPS, pass an explicit pinned archive with `thinkthen routine add <alias> <https-url> --sha256 <digest>`, or install from a local folder or zip with `thinkthen routine add <alias> ./local-pack`. Each installed pack is verified in memory, written into `$XDG_DATA_HOME/thinkthen/packs` (`~/.local/share/thinkthen/packs` on Linux, safe from cache cleaners) with per-file SHA-256 digests in `thinkthen.lock.json`, and approved only in your user-owned `~/.config/thinkthen/trust.json`. `thinkthen routine remove <alias>` deletes an installed pack and its entry in `trust.json`. Project `.thinkthen/packs.json` files may list only requested pack references and revisions, never backend URLs, credentials, prices, or self-approved lockfiles.

Run an installed routine by canonical `<pack>:<path>` identifier with `--text`, `--check`, `--distinct`, `--distinct-window`, `--max-requests`, `--max-asks-per-record`, `--timeout`, `--json`, and `--usage`: for example, `thinkthen run std:dq/phi-leak --text '...' --check` exits 0 for yes, 1 for no, 3 for not sure, and 6 when a record fails. Routines also read CSV, TSV, and Excel tables with `--column`, `--into`, `--details`, and `--in-place`, support `--dry-run` to preview item counts, distinct counts, worst-case asks, and a rough high cost estimate without sending any backend request, and support `--save-run <path>` on single-step routines so `thinkthen audit` and `thinkthen diff` can grade and compare routine outputs directly against labeled answers. Unqualified names such as `dq/phi-leak` run only when exactly one trusted source matches and fail closed with structured JSON listing every candidate when ambiguous; alias paths such as `std/dq/phi-leak` are refused.

Discover installed routines with `thinkthen routine list [--tag <tag>] [--json]` and inspect their schema, disclosed fields, and content digest with `thinkthen routine describe <id> [--json]`. To author a new routine locally, run `thinkthen routine init <id> [--prompt-file <path>]`, verify it with `thinkthen routine verify <path-or-pack>`, run explicit local drafts directly (`thinkthen run ./dq/my-check.json sample.jsonl`) without regenerating a lockfile between edits, and lock a folder for sharing with `thinkthen routine lock <dir>`.

## Settings

The command reads `THINKTHEN_API_KEY` and `THINKTHEN_BACKEND` from the environment. To choose settings yourself, add options to any call.

```bash
thinkthen decide 'Does the customer request a refund?' \
  --text 'Please refund my order.' \
  --model '...' --batch 16
```

The options are `--backend`, `--url`, `--model`, `--batch` and `--timeout`. Each also has an environment variable, such as `THINKTHEN_MODEL` and `THINKTHEN_TIMEOUT`, and an option on the command line wins. `--timeout` sets the per-attempt time limit in seconds (default 120); timed-out attempts are not retried, so a timed-out request is sent once and fails cleanly rather than risking duplicate billing. The key is read only from the environment. Keep it out of your scripts.

## Usage

```bash
thinkthen decide 'Does the customer request a refund?' \
  --text 'Please refund my order.' --usage
```

`--usage` prints one line of JSON on standard error when the command ends: attempts, retries, bytes sent, and tokens in and out as the service reported them, and `cost` in dollars summed across each attempt at the price configured for the backend that served it in the [configuration file](https://thinkthen.dev/configuration/). When any backend has a price but an attempt could not be priced or the total overflowed, `cost` is `null` and `cost_unknown` lists the reason (`unknown_price`, `unknown_tokens`, or `overflow`); when no backend has a price, `cost` is absent. Standard output is unchanged.

## Cancel

Press Ctrl-C to stop a call. The command stops reading, stops asking, and exits 130. Rows already printed stay printed. From a script, `kill -INT` does the same.

## Errors

| What happened | Exit code | What you see |
| --- | --- | --- |
| It worked. With `--check`, the answer was yes | 0 | The result |
| The answer was no, with `--check` | 1 | `false`, or nothing for find |
| Not sure, with `--check` | 3 | `unsure` |
| A record could not be judged, or the service failed | 6 | `failed: code: message` for that record, and a line on standard error |
| A mistake in the call, such as a bad threshold, `--low` and `--high` on filter, or no API key | 2 | A message on standard error. Nothing is sent |
| Blank text in a one-record call | 2 | A message on standard error. Nothing is sent |
| The command could not read or write a file | 5 | A message on standard error |
| The call was cancelled | 130 | |
| The reader of a pipe closed it early, as `head -1` does | 141 | |

Two groups let you branch by meaning:

- `3 | 6` in a `case` covers not sure and failed: there was no answer to read.
- Without `--check`, any exit code but 0 means it did not work. Not sure exits 0 there, because not sure is a result and not an error.

In a stream, a failed record wins over everything else: the exit code is 6 whatever the other records answered. With `--check` on filter, a yes then wins over a no.

Every message on standard error starts with `thinkthen:` and a code, such as `thinkthen: usage.threshold: ...`. A failed record's line also gives its position, its `id` and its file.

Under `set -o pipefail`, a pipeline returns the command's exit code even when `jq` or `while` comes after it.

## Check saved answers against labels

[Current audit arguments and flags](https://thinkthen.dev/reference/options/#audit).

`thinkthen audit` grades rows you have saved against labels you trust. It reads no key and calls no model.

```bash
thinkthen decide 'Does the customer request a refund?' messages.jsonl \
  --field /text --json --save-run run.json \
  --question-meaning 'The customer requests a refund.' > outcomes.jsonl

thinkthen review export outcomes.jsonl --manifest run.json --output review.csv
# Fill the reviewed_answer column, then save the sheet.
thinkthen review import review.csv --manifest run.json --output labels.jsonl

thinkthen audit outcomes.jsonl --manifest run.json --key labels.jsonl
```

Use a new path for each output, and choose `review.xlsx` for an Excel workbook. The sheet shows records, statuses and model answers. Fill only `reviewed_answer`, leaving it blank for records you haven't reviewed. Use `true` or `false` for decide and filter, the option label for choose, and a JSON span such as `{"start":0,"end":12}` or `null` for find. Find offsets follow the saved run's convention. The command line saves zero-based Unicode code point offsets with the end excluded.

`--save-run` writes the function, exact question and bar, backend, model, and expected record IDs. It works with all ten functions and single-function toolbox entries. For repeated runs, give the records stable JSON `id` values. A record without an ID gets its input position when saving a run, so reuse those IDs only with the same record order.

Keep `--question-meaning` the same when you rephrase the same question. The reviewed labels then grade each wording, bar and model for that question. The default meaning is the question text. The labels are JSON Lines, with one record ID, question key, and answer per line. Older manifests and their exact execution keys still work.

When you already know the answers, `thinkthen review labels` writes the label file without a run or a sheet. It reads one `{"id": 7, "answer": true}` line per record, with answers in the same forms as the sheet's, and takes the question as JSON and `--question-meaning` as for a run:

```bash
thinkthen review labels answers.jsonl --output labels.jsonl \
  --question '{"function": "decide", "question": "Does the customer request a refund?"}' \
  --question-meaning 'The customer requests a refund.'
```

Audit prints one JSON report with counts of correct, wrong, not sure, failed and missing results, plus probability calibration. It grades decide, filter, choose and find. A poor score still exits 0 because the audit itself worked.

The three fitting examples use one [BANKING77 fixture](https://github.com/botassembly/thinkthen/tree/main/site/examples/audit-fitting). From a checkout, run them in `site/examples/audit-fitting`. The fixture contains 32 saved answers to an ATM question, with 16 messages reserved for checking the fit.

### Fit a threshold on reviewed answers

Fit a bar for the saved ATM question. The report recommends 0.75. It answers all 16 held-out messages correctly, up from 8 at the current bar of 0.50.

```bash
thinkthen audit current.jsonl --manifest current-run.json \
  --key current-labels.jsonl --fit-threshold \
  --holdout held-out.json
```

Supply held-out IDs as a JSON array. Without that file, audit uses a seeded split and holds out a fifth of the groups, rounded up. By default each case is its own group. Use a JSON Pointer such as `--group-by /item/document_id` to keep related cases together, and `--seed` to choose a repeatable assignment. The group field must be present for each reviewed case.

Audit fits one model and question at a time. It tries cuts from 0.01 to 1.00 in steps of 0.01 and chooses by training balanced accuracy, then accuracy, then proximity to 0.5. Use `--fit-band --max-error 0.05` with decide to find the band that answers the most training cases with at most 5% wrong among the answers. Ties favor fewer errors, then cuts nearer 0.5. Alternatively, `--fit-band --min-coverage 0.9` finds, among the bands that answer at least 90% of reviewed training cases, the one with the smallest wrong share among its answers; ties favor more answers, then cuts nearer 0.5. Held-out scores show the default, saved and fitted thresholds. Audit recommends the fit only when the lower bound of the paired 95% held-out interval for balanced accuracy is above zero. The interval draws whole groups, so with fewer than six held-out groups audit recommends `too_few_groups` instead: on so few groups, a gain in every one of them comes by chance too often to count.

Every fit reports the saved model identifier. Use a pinned model when collecting answers. A moving name such as `jev-latest` requires an explicit `--allow-alias`.

For decide and filter, a saved probability can be scored at the new bar. Missing probabilities and predictions that still land in the not-sure range count as incorrect. For choose, fitting measures whether the bar accepts correct winners and rejects incorrect winners. Only cases with a saved winner can be scored, so use a low bar when collecting choose results for a fit.

### Compare wordings on reviewed answers

Compare the ATM wording with a shorter version on the same messages. The shorter wording answers all 16 held-out messages correctly, up from 8, so `recommended_wording` is 1. The current wording is index 0.

```bash
thinkthen audit current.jsonl --manifest current-run.json \
  --key current-labels.jsonl --holdout held-out.json \
  --compare-wording rewrite.jsonl rewrite-run.json
```

Repeat `--compare-wording` to score more candidates. Use decide, filter or choose runs of the same records with the same model, input fields and thresholds. For choose, keep the option labels the same. Use runs with the same `--question-meaning` and one label file for that meaning. For older manifests, supply the current wording's key and ensure the reviewed answers apply to every wording.

When you supply multiple candidates, audit uses the reviewed cases outside the held-out part to pick a wording by balanced accuracy, then accuracy. The current wording wins a tie. If a candidate wins, audit confirms only that candidate against the current wording on the held-out IDs. Audit counts failed, not-sure and missing predictions as incorrect. The paired 95% bootstrap intervals use 1,000 draws of the same held-out cases for both runs, drawing entire groups when you set `--group-by`. Audit recommends a different wording only when its balanced accuracy gain and the lower bound of that interval are both above zero.

### Fit side questions and reuse the rule

Save typed JSON Lines from [annotate](https://thinkthen.dev/functions/annotate/) with a named main decide question and one or more side decide questions. Use the annotate form's identity in the manifest and the key. The reviewed yes/no answers in the key grade the named main question.

On this fixture, the main question at its fitted bar already answers all 16 held-out messages correctly, so the report recommends dropping the side questions.

```bash
thinkthen audit form.jsonl --manifest form-run.json \
  --key form-labels.jsonl --holdout held-out.json \
  --fit-side-questions main --save-rule fitted.json
```

This form pairs the ATM question with questions about details such as fees and retained cards. Use a new path for `--save-rule` each time.

Audit reserves a quarter of the remaining training groups, rounded up, as a check part. It clips each probability to the range 0.0001 to 0.9999 and converts it to log odds. It centers and scales the log odds using only training cases with all required probabilities, then fits an L2 logistic regression. Audit chooses its strength on the check part and compares the chosen rule with the main question at its fitted cut on the held-out part. Failed or missing probabilities count as incorrect on the held-out part. The report shows the weights, both held-out scores and the paired gain. Audit recommends using the side questions only when the held-out balanced accuracy gain and its 95% interval's lower bound are above zero.

The rule file records the feature form, the weights and intercept for the clipped log odds, and the identity of the form, backend and model. The weights and intercept already account for the training scale. To apply it to new results, use the same form and model. This example reuses the fixture and writes one prediction for each of its 32 messages.

```bash
thinkthen audit form.jsonl --apply-side-rule fitted.json \
  > predictions.jsonl
```

Each output line contains the original ID and position, the combined probability and the yes/no answer. If a required probability is missing, the answer and probability are both null. Application reads saved results and the rule file offline.

To use a rule on new records as they arrive, give it to decide in place of a question. Decide asks the rule's main and side questions together, one request per batch, and prints one ordinary decide result per record, with the combined answer and probability:

```bash
thinkthen decide --rule fitted.json new-messages.jsonl --json
```

Use the backend and model the rule was fitted with; decide refuses another. Each result's `source.question_identity` names the rule, so saved results show which rule answered. A record whose form is missing a required probability fails with that question's error. `--check`, `--text`, `--name` and `--field` work as usual; the rule fixes the bar, so `--threshold`, `--low`, `--high`, `--yes-means` and `--no-means` are refused. Rules saved before the rule file recorded its questions can be applied only to saved results.

### Run a side-question experiment

[Current experiment arguments and flags](https://thinkthen.dev/reference/options/#experiment).

`thinkthen experiment` runs the whole side-question loop from one JSON file, so a coding agent can propose questions, run them and read one report. It asks the main and side questions together through the configured backend, saves the answers, fits the rule and scores it.

```json
{
  "main": "refund",
  "questions": {
    "refund": {"function": "decide", "question": "Does the customer request a refund?"},
    "charged_twice": {"function": "decide", "question": "Was the customer charged twice?"},
    "angry": {"function": "decide", "question": "Is the customer angry?"}
  },
  "field": "/text",
  "records": "messages.jsonl",
  "labels": "labels.jsonl",
  "split": {"held_out": [41, 42, 43, 44, 45, 46, 47, 48, 49, 50]},
  "eval": "audit"
}
```

```bash
thinkthen experiment run refund.json --batch 20 --usage
# Revise the side questions and run again, then score the held-out part once.
thinkthen experiment freeze refund.json
```

- `main` names the decide or choose question the reviewed answers grade. `questions` is an [annotate](https://thinkthen.dev/functions/annotate/) form with one to twenty side questions, each a decide question.
- `records` is a JSON Lines file whose records have stable `id` values. It must not carry the reviewed answers: a record with a `gold` or `reviewed_answer` member is refused. Paths are relative to the experiment file.
- `labels` is a label file such as `review import` writes for the main question. Its meaning is the main question's text, or `question_meaning` when the file sets one. [`review labels`](#check-saved-answers-against-labels) writes one straight from a list of answers. `labels` may also be a list of label files, such as `["labels.jsonl", "held-out-labels.jsonl"]`, so the held-out answers can sit in a file of their own that you never open.
- `split` names held-out IDs, or a `seed` and an optional `group_by` JSON Pointer into each record, as audit's split does. `min_groups`, 6 by default, is the fewest groups a scored part needs before its gain is judged.
- `eval` is `"audit"` for the built-in fit, or `{"program": ["python3", "score.py"], "env": []}` for your own eval program. The program is stopped after `timeout_ms`, 600000 (ten minutes) by default.

A program can run the experiment through the general call, `thinkthen call REQUEST.json` or a library's own call, without these commands. `{"operation": "labels", "question": {"function": "decide", "question": "Does the customer request a refund?"}, "answers": [{"id": 7, "answer": true}]}` gives the lines `review labels` writes, as a list under `labels`; write them one per line as the label file. Give the plain main question, and `question_meaning` when the experiment file sets one. Then `{"operation": "experiment", "action": "run", "spec": "refund.json"}` runs a step, and `"action": "freeze"` scores the held-out part. A label keyed for another question is refused with the `question_identity` the experiment expected.

`run` asks only the training and check records and reports the check part. `scored_part` names the part every score and the recommendation in `fit` were judged on, and `scored_cases` counts its records. The report shows the main question at its fitted cut, the combined rule, the paired gain and a keep-or-drop recommendation, or `too_few_groups` when the part has fewer groups than `min_groups`. The rule shows each question's weight, and `negligible_weight` lists questions whose weight is smaller than `negligible_cutoff` in either direction, so you can drop them and save their cost. The cutoff is 0.05 unless the experiment file sets `"negligible_weight"`. `wrong` lists the check records the combined rule gets wrong, each with its reviewed answer, the rule's probability, whether the main question alone was right, and every question's `probability` under its name in `answers`, as `rows.jsonl` holds it under `answer`, so you can see what a new side question must tell apart. The report also counts the records asked and reused, names the questions it asked in `asked_questions`, and includes the request and token usage and, when the backend has a price in the [configuration file](https://thinkthen.dev/configuration/), the cost in dollars. For a decide or a choose main question alike, the rule's strength is chosen on the check part, so the check-part scores `run` reports flatter the rule; the held-out score `freeze` reports is the one to trust.

Answers are saved in a folder beside the experiment file, named for the file without its extension: `refund.json` saves in `refund.experiment`. When you revise the list, a later run reuses each saved answer to a question whose wording, service and model are unchanged, and asks only the new or reworded questions, and only for records that are missing, had a failed question, or whose text changed since their answers were saved. Each set of answers is saved with its service, by configured name and a hash of its name, format and address, and a hash of each record's text, in a file such as `rows-source.json`; answers without it are never reused. Another service, or the same name pointed at another address, is asked for its own answers even when its model has the same name. The answers to an earlier list are kept in the folder's `rounds` folder, so going back to an earlier wording asks nothing. Answers received before `--max-requests` or an interruption stops a step are saved too, for each record whose questions were all answered; a record answered only in part is asked again next time. `--offline` uses only saved answers and makes no model call. When more than one service has answered, `--offline` uses the answers of the service that saved last. A run that reuses every answer saves nothing, so after runs with service A, then B, then A again, `--offline` uses B's answers; to replay A's, run online with A, which asks nothing. `--max-requests` limits the send attempts.

`freeze` asks the held-out records, scores the current list and rule on them once, and saves the rule in the experiment folder as `rule-KEY.json`, named in the report's `rule_file`. Only the freeze that scores the held-out part saves it, so when two freezes of the same part overlap, the rule there is the one the scored report describes. Serve it on new records with `thinkthen decide --rule`, or `thinkthen choose --rule` when the main question chooses. Its `fit` has the same members as `run`'s, judged on the held-out part, without `wrong`. A second freeze of the same held-out records graded by the same labels is refused, even with a revised list, a copied or renamed experiment file or a copied label file: the scored parts are recorded both in a folder beside each label file, named for it with `.frozen`, such as `labels.frozen`, and in `thinkthen/frozen` in your state folder (`$XDG_STATE_HOME`, or `~/.local/state`). If any question fails for a held-out record, freeze scores nothing and exits with status 6, so you can run it again. Freeze makes every check that needs no held-out answer first, so a refused file, an eval program that cannot start or a disk error before scoring, such as a rule file that cannot be put in place, leaves the held-out part unspent. Once scoring starts the held-out part is used up, even if your eval program then fails, so try the program with `run` first. A freeze killed in the instant between claiming the part and scoring it, such as by a second Ctrl-C, leaves the part claimed without a score. The refusal of a second freeze says whether the first one finished scoring or only claimed the part.

When `main` names a choose question, the reviewed answers are choices, in a label file written for the plain choose question with the same text and choices. The rule gives each choice a score: an intercept, plus a weight times the log of each choice's probability in the main question's answer, plus a weight times each side question's log odds. It is fitted as an L2 softmax regression, its strength chosen on the check part, and picks the choice with the highest score. The report compares it with the main question's own choice, the one it rates highest, so `fit` has no `main_threshold`. The rule's `choices` holds each choice's `intercept` and its `main` and `side` weights. `negligible_weight` lists side questions whose weight is below the cutoff for every choice, and each record in `wrong` has its reviewed choice, the rule's `answer` and the main question's `main_answer`. `thinkthen choose --rule` prints one choose result per record, with the rule's probability for every choice in `detail`; `--threshold`, `--choice` and `--describe` are refused.

An eval program runs in the experiment file's folder, like a toolbox shell step, and needs `--allow-shell`. It reads one JSON line per reviewed case with its `id`, `part` (`training`, `check`, or at freeze also `held_out`), `gold` and saved `row`, and prints one JSON value, which the report includes as `eval`. It receives no backend key unless `env` lists the key's variable.

### Route records between backends

[Current route arguments and flags](https://thinkthen.dev/reference/options/#route).

A routing experiment fits a rule that picks which configured backend answers each record, trading accuracy against cost. Name two or more backends from the [configuration file](https://thinkthen.dev/configuration/) as candidates, each with a price. Put a `route` object in the experiment file in place of `main`, `questions` and `eval`:

```json
{
  "route": {
    "question": {"function": "decide", "question": "Is the order urgent?"},
    "candidates": ["cheap", "strong"],
    "capabilities": {"express": {"function": "decide", "question": "Is it an express order?"}}
  },
  "field": "/text",
  "records": "orders.jsonl",
  "labels": "labels.jsonl",
  "split": {"held_out": [33, 34, 35, 36, 37, 38, 39, 40]}
}
```

```bash
thinkthen experiment run orders.json --backend cheap --usage
thinkthen experiment freeze orders.json --backend cheap
thinkthen route orders.experiment/rule-KEY.json new-orders.jsonl > routed.jsonl
```

- `"policy": "cascade"` uses two candidates: the first answers every record, and records whose probability falls in a band go to the second. The band is the cheapest one within `tolerance` of the best training accuracy. Leave out `capabilities` for a cascade.
- The default `"policy": "tree"` asks the `capabilities` questions through `--backend` with [annotate](https://thinkthen.dev/functions/annotate/), then fits a tree up to `depth` levels deep (default 2, at most 4) on their probabilities. Each leaf picks the cheapest candidate within `tolerance` (default 0.01, one point) of the leaf's best accuracy. A record without every capability answer goes to the candidate that is best on all training records. With `--offline`, the tree is fitted on the capability answers saved last, and the rule names the service that gave them, with that service's model and measured cost.
- The experiment learns which candidates answered each record correctly by asking each candidate the question, within `--max-requests`, and comparing with the labels. Or give a JSON Lines file as `"correct"`, one `{"id": 7, "correct": ["strong"]}` per record, and no candidate is asked. A file that misses a record, has a second line for one, or names a backend that is not a candidate is refused, naming it, before any service is asked. Then each record costs a candidate its price per call.
- Each candidate's cost per record is measured from its requests at its configured price and kept with its saved answers. A tree's rule also pays for its capability questions on every record, so `--backend` needs a configured price too.

The report scores the rule on the check part during `run` and on the held-out part at `freeze`. It shows the rule's accuracy and cost per record, each candidate's, the best random mix of two candidates that costs no more than the rule, the rule's gain over that mix, and how many records went to each candidate. `scored_part` names the part. During `run`, `wrong` lists the check records the rule routes to a candidate that answers wrong, each with its reviewed answer, where it went, which candidates were right, and its capability probabilities. `rule_definition` is the rule itself.

`thinkthen route RULE [FILE...]` reads JSON Lines records, picks a backend for each with the rule, and asks it the question, one request per batch for each backend. Each output line is a decide result with a `route` member naming the backend. The rule names backends from the configuration file and the models they had; route refuses a backend whose model has changed.

## Compare saved answers

[Current diff arguments and flags](https://thinkthen.dev/reference/options/#diff).

`thinkthen diff` shows what moving a bar would change, from the probabilities you already saved. It calls no model.

```bash
thinkthen diff outcomes.jsonl --manifest run.json \
  --threshold 0.8 --key labels.jsonl
thinkthen diff outcomes.jsonl --manifest run.json \
  --low 0.2 --high 0.8 --key labels.jsonl
```

This works for decide rows. To compare two real runs, such as two models, give both:

```bash
thinkthen diff left.jsonl --left-manifest left-run.json \
  --right right.jsonl --right-manifest right-run.json --key labels.jsonl
```

The report lists each record whose state or answer changed, and with labels, which changes were for the better.

---
