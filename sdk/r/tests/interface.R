source(file.path(dirname(sub("^--file=", "", grep("^--file=", commandArgs(), value = TRUE))), "support.R"))
stub <- tt_client(backend = "stub")
# Feature: ordinary calls produce answers directly; rows retain provenance.
is_ready <- tt_decide(c("alpha", "bravo"), "Ready?", client = stub)
stopifnot(is.logical(is_ready), length(is_ready) == 2L)
rows <- tt_decide(details = TRUE, c("alpha", "bravo"), "Ready?", client = stub)
stopifnot(identical(is_ready, tt_answer(rows)))
for (old in c("tt_client_from_env", paste0("tt_", c("decide", "choose", "tag", "score", "filter", "rank", "find", "annotate", "recognize", "relate"), "_vec"))) {
  stopifnot(!old %in% getNamespaceExports("thinkthen"))
}
# Feature: missing and blank records raise with all paid-for outcomes.
failed <- condition(tt_decide(c("alpha", NA, ""), "Ready?", client = stub),
                    "thinkthen_failed", "record.missing")
stopifnot(nrow(failed$outcomes) == 3L, nrow(failed$rows) == 2L)
stopifnot(identical(plain(tt_decide(c(NA_character_, ""), "Ready?", client = stub, errors = "na")), c(NA, NA)))
stopifnot(identical(tt_decide(character(), "Ready?", client = stub), logical()))
stopifnot(identical(tt_rank(c("alpha", "bravo", "charlie"), "How much?", c("low", "medium", "high"), client = stub), c(3, 1, 2)))
# Feature: filter returns original kept records and retains its failed rows in its condition,
# with no other results: the library gives a filter only its kept and failed rows.
input <- c("alpha", NA_character_, "bravo", "charlie")
failure <- condition(tt_filter(input,"Ready?",client=stub),"thinkthen_failed","record.missing")
missing <- tt_decide(details=TRUE,NA_character_,"Ready?",client=stub)$error_message
stopifnot(is.null(failure$outcomes), identical(failure$kept, tt_filter(input[-2],"Ready?",client=stub)),
  nrow(failure$rows)==1L, identical(failure$rows$position,2), identical(failure$rows$item,NA_character_),
  identical(conditionMessage(failure), paste0("failed: record.missing: ", missing)))
# Feature: annotation answers are typed columns, directly from a reusable toolbox.
tools <- tt_toolbox(list(ready = tt_decide_question("Ready?"), team = tt_choose_question("Team?", c("billing", "shipping"))))
answers <- tt_annotate(c("alpha", "bravo"), tools, client = stub)
stopifnot(inherits(answers, "tbl_df"), identical(names(answers), c("ready", "team")), is.logical(answers$ready), is.factor(answers$team))
# Feature: user meanings enter the admitted question and affect its identity.
unmeant <- tt_decide(details = TRUE, "alpha", "Ready?", client = stub)
meaning <- tt_decide(details = TRUE, "alpha", "Ready?", yes_means = "Ready to ship", no_means = "Not ready", client = stub)
stopifnot(!identical(unmeant$source[[1]]$question_identity, meaning$source[[1]]$question_identity))
labels <- tt_choose(details = TRUE, "alpha", "Team?", c("billing", "shipping"), descriptions = c(billing = "Payments"), client = stub)
stopifnot(nrow(labels) == 1L)
condition(tt_choose("alpha", "Team?", c("billing", "shipping"), descriptions = c(other = "Other"), client = stub), "thinkthen_usage_error")
# Feature: relation rules use ordinary R values.
rule <- tt_rule("person", "person", "knows")
stopifnot(identical(tt_relate("Alice knows Bob", rule, client = stub), tt_relate("Alice knows Bob", list(rule), client = stub)))
# Feature: errors = "na" keeps a failure apart from not sure.
band <- c(.000001, 1)
input <- c("alpha", NA, "")
stopifnot(identical(as.character(tt_decide(details = TRUE, input, "Ready?", threshold = band, client = stub)$status),
                    c("unsure", "failed", "failed")))
summary <- paste0("failed: ", c("record.missing", "record.empty"), ": ",
  tt_decide(details=TRUE, input, "Ready?", client=stub)$error_message[2:3], collapse="\n")
result <- caught(tt_decide(input, "Ready?", threshold=band, client=stub, errors="na"))
warning <- result$warnings[[1]]
stopifnot(length(result$warnings)==1L, inherits(warning,"thinkthen_record_warning"),
 !inherits(warning,"thinkthen_failed"), warning$code=="record.missing",
 identical(conditionMessage(warning),summary),nrow(warning$rows)==2L,nrow(warning$outcomes)==3L,
 identical(plain(result$value), c(NA,NA,NA)))
failures <- tt_failures(result$value)
stopifnot(inherits(failures,"tbl_df"),identical(failures$position,c(2,3)),is.list(failures$id),
 is.character(failures$error_code),identical(failures$question,c(NA_character_,NA_character_)),
 identical(failures$error_code,c("record.missing","record.empty")),
 identical(tt_failures(tt_decide(details=TRUE,input,"Ready?",threshold=band,client=stub)),failures),
 nrow(tt_failures(result$value[2:3]))==0L,
 any(grepl(".thinkthen_failures",capture.output(print(result$value)),fixed=TRUE)))
failed <- condition(tt_decide(input,"Ready?",threshold=band,client=stub),"thinkthen_failed","record.missing")
stopifnot(identical(conditionMessage(failed),summary),inherits(failed,"thinkthen_no_answer"))
# Feature: a call with no failure stays a plain value with no warning.
clean <- caught(tt_decide(c("alpha", "bravo"), "Ready?", client = stub, errors = "na"))
stopifnot(identical(clean$value, tt_answer(tt_decide(details = TRUE, c("alpha", "bravo"), "Ready?", client = stub))),
          is.null(attributes(clean$value)), length(clean$warnings) == 0L)
empty <- tt_failures(clean$value)
stopifnot(nrow(empty) == 0L, identical(vctrs::vec_ptype(empty[names(empty)!="item"]), vctrs::vec_ptype(failures[names(failures)!="item"])))
for (value in list(c(1, 2), NULL, data.frame(a = 1), tt_decide(details = TRUE, "alpha", "Ready?", client = stub),
                   tt_annotate(details = TRUE, "alpha", tools, client = stub))) {
  stopifnot(nrow(tt_failures(value))==0L, identical(names(tt_failures(value)),names(empty)))
}
# Feature: every plain verb keeps its failures on its own answer type.
levels <- c("low", "medium", "high")
input <- c("Ada knows Bea", NA)
verbs <- list(
  function(x, q, ...) tt_choose(x, q, c("left", "right"), ...),
  function(x, q, ...) tt_tag(x, q, c("left", "right"), ...),
  function(x, q, ...) tt_score(x, q, levels, ...),
  function(x, q, ...) tt_rank(x, q, levels, ...),
  tt_find, tt_decide,
  function(x, q, ...) tt_recognize(x, "person", ...),
  function(x, q, ...) tt_relate(x, rule, ...))
for (verb in verbs) {
  result <- caught(verb(input, "Ready?", client = stub, errors = "na"))
  stopifnot(length(result$warnings) == 1L, identical(tt_failures(result$value)$position, 2))
  capture.output(print(result$value))
}
# Feature: positions count the input after a rank reorders its rows.
ranked <- tt_rank(details = TRUE, c("", "alpha", "bravo", NA), "How much?", levels, client = stub)
stopifnot(!identical(ranked$position, c(1, 2, 3, 4)), identical(tt_failures(ranked)$position, c(1, 4)))
# Feature: annotation failures name their question and count records, not entries.
records <- list(list(body = "text"), NULL, list(body = ""))
absent <- tt_annotation_questions(list(body = tt_decide_question("Ready?", field = "/body"),
  gone = tt_decide_question("Ready?", field = "/gone"), lost = tt_decide_question("Ready?", field = "/lost")))
result <- caught(tt_annotate(records, absent, client = stub, errors = "na"))
failures <- tt_failures(result$value)
stopifnot(inherits(result$value,"tbl_df"),length(result$warnings)==1L,
 identical(failures$position,c(1,2,3)),identical(failures$question,c("gone",NA,"body")),
 identical(failures$error_code,c("record.missing","record.missing","record.empty")))
failed <- condition(tt_annotate(records,absent,client=stub),"thinkthen_failed","record.missing")
stopifnot(length(strsplit(conditionMessage(failed),"\n",fixed=TRUE)[[1]])==3L)
# Feature: an unset backend argument reads the project environment.
withr::with_envvar(c(THINKTHEN_BACKEND = "stub"), {
  env_client <- tt_client()
  stopifnot(as.character(tt_decide(details = TRUE, "alpha", "Ready?", client = env_client)$source[[1]]$backend) == "stub")
  tt_close(env_client)
})
# Feature: file helpers preserve canonical saved questions.
path <- tempfile(fileext = ".json")
tt_toolbox_write(tools, path)
stopifnot(identical(tt_toolbox_to_json(tt_toolbox_read(path)), tt_toolbox_to_json(tools)))
unlink(path)
# Feature: not-sure is a missing answer and every answer function has a real signature.
uncertain <- tt_decide(c("alpha", "bravo"), "Ready?", threshold = c(.000001, 1), client = stub)
stopifnot(all(is.na(uncertain)))
condition(tt_decide("alpha", "Ready?", client = stub, errors = "ignore"), "thinkthen_usage_error", "usage.argument")
for (verb in c("decide", "choose", "tag", "score", "filter", "rank", "find", "annotate", "recognize", "relate")) {
  fn <- get(paste0("tt_", verb))
  stopifnot("x" %in% names(formals(fn)), if(verb=="filter") !any(c("errors","details") %in% names(formals(fn))) else all(c("errors","details") %in% names(formals(fn))))
}
# Feature: annotation columns retain their declared types with no successful rows.
for (input in list(character(), c(NA_character_, ""))) {
  columns <- plain(tt_annotate(input, tools, client = stub, errors = "na"))
  stopifnot(identical(names(columns), c("ready", "team")),
            nrow(columns) == length(input), is.logical(columns$ready),
            is.factor(columns$team), all(is.na(columns$ready)), all(is.na(columns$team)))
}
# Feature: environment defaults remain raw and an explicit backend wins.
condition(tt_client(backend = NA_character_), "thinkthen_usage_error", "usage.settings")
withr::with_envvar(c(THINKTHEN_BACKEND = ""), {
  condition(tt_client(), "thinkthen_usage_error")
  explicit <- tt_client(backend = "stub")
  stopifnot(as.character(tt_decide(details = TRUE, "alpha", "Ready?", client = explicit)$source[[1]]$backend) == "stub")
  tt_close(explicit)
})
tt_close(stub)
cat("R answer-first public interface passed\n")

# Feature: usage copies survive closing without keeping the client engine alive.
condition(tt_client(backend = "stub", max_requests = -1), "thinkthen_usage_error")
usage_client <- tt_client(backend = "stub", max_requests = 0)
usage_before <- tt_usage(usage_client)
stopifnot(usage_before$attempts == 0, usage_before$input_tokens$reported == 0)
tt_close(usage_client)
stopifnot(identical(tt_usage(usage_client), usage_before))
usage_before$attempts <- 9
stopifnot(tt_usage(usage_client)$attempts == 0)

# Feature: the general call runs an operation R has no function for, with or without a client.
report <- tt_call(list(operation = "describe"))
stopifnot(length(report) == 1L, length(report[[1]]$operations) > 0L)
described <- tt_client(backend = "stub")
stopifnot(identical(tt_call(list(operation = "describe"), client = described), report))
called <- tt_call(list(operation = "ask", question = list(`function` = "decide", question = "Ready?"),
                       records = list("alpha", "bravo")), client = described)
stopifnot(identical(vapply(called, function(row) row$position, numeric(1)), c(1, 2)),
          identical(vapply(called, function(row) row$answer, logical(1)),
                    tt_decide(c("alpha", "bravo"), "Ready?", client = described)))
# An integer id past 2^53, which a double would round, goes in and comes back exact.
exact <- tt_id_integer("9007199254740993")
identified <- tt_call(list(operation = "ask", question = list(`function` = "decide", question = "Ready?"),
                           records = list(list(id = exact, body = "alpha"))), client = described)
stopifnot(length(identified) == 1L, identical(identified[[1]]$id, exact))
again <- tt_call(list(operation = "ask", question = list(`function` = "decide", question = "Ready?"),
                      records = list(list(id = identified[[1]]$id, body = "alpha"))), client = described)
stopifnot(identical(again[[1]]$id, exact))
# A vector of ids is a JSON array, never null, so the library refuses it as an array.
listed <- tt_call(list(operation = "ask", question = list(`function` = "decide", question = "Ready?"),
                       records = list(list(id = tt_id_integer(c("1", "2")), body = "alpha"))), client = described)
stopifnot(identical(listed[[1]]$error$code, "record.invalid"), !grepl("null", listed[[1]]$error$message))
condition(tt_call(list(operation = "no such operation"), client = described), "thinkthen_usage_error")
# A request R cannot write is an argument error, not a question error.
condition(tt_call(list(operation = "describe", x = NA_real_)), "thinkthen_usage_error", "usage.argument")
# A filter asked for its kept and failed rows that fails records raises R's failed condition with those rows.
failed <- condition(tt_call(list(operation = "ask", question = list(`function` = "filter", question = "Ready?"),
                                 kept_and_failed = TRUE, records = list("alpha", NULL)), client = described),
                    "thinkthen_failed", "record.missing")
stopifnot(length(failed$rows) == 1L, identical(failed$rows[[1]]$position, 2L))
tt_close(described)
condition(tt_call(list(operation = "describe"), client = described), "thinkthen_usage_error", "usage.closed")
cat("R general call passed\n")

# Feature: the layer starts no threads of its own; a read waits in short slices on R's thread.
threads <- function() {
  status <- "/proc/self/status"
  if (!file.exists(status)) return(NA_integer_)
  as.integer(sub("^Threads:\\s*", "", grep("^Threads:", readLines(status), value = TRUE)))
}
before <- threads()
for (i in 1:3) tt_call(list(operation = "describe"))
stopifnot(is.na(before) || identical(threads(), before))
cat("R layer threads checked\n")

# Feature: a value R cannot write as a record is a record error, raised by R itself.
record_stub <- tt_client(backend = "stub")
condition(tt_decide(structure("a", class = "x"), "Ready?", client = record_stub), "thinkthen_record_error", "record.invalid")
# Usage needs a real client; the private stub R uses to admit questions is never read.
condition(tt_usage(NULL), "thinkthen_usage_error", "usage.argument")
tt_close(record_stub)
cat("R record error and usage without a client passed\n")

# Feature: a saved details table is the library's saved rows, whatever R did to the table.
saver <- tt_client(backend = "stub")
texts <- c("é🙂\n 答🙂 ", "Ada knows Bea at Acme")
tools <- tt_toolbox(list(ready = tt_decide_question("Ready?"), team = tt_choose_question("Team?", c("billing", "shipping"))))
calls <- list(
  decide = list(question = list(`function` = "decide", question = "Ready?"), run = function(...) tt_decide(..., "Ready?")),
  choose = list(question = list(`function` = "choose", question = "Team?", choices = list("billing", "shipping")),
                run = function(...) tt_choose(..., "Team?", c("billing", "shipping"))),
  tag = list(question = list(`function` = "tag", question = "Tags?", labels = list("left", "right")),
             run = function(...) tt_tag(..., "Tags?", c("left", "right"))),
  score = list(question = list(`function` = "score", question = "How much?", levels = list("low", "high")),
               run = function(...) tt_score(..., "How much?", c("low", "high"))),
  rank = list(question = list(`function` = "rank", question = "How much?", levels = list("low", "high")),
              run = function(...) tt_rank(..., "How much?", c("low", "high"))),
  find = list(question = list(`function` = "find", question = "Which line?"), run = function(...) tt_find(..., "Which line?")),
  annotate = list(question = list(`function` = "annotate", questions = list(
      ready = list(`function` = "decide", question = "Ready?"),
      team = list(`function` = "choose", question = "Team?", choices = list("billing", "shipping")))),
    run = function(...) tt_annotate(..., tools)),
  recognize = list(question = list(`function` = "recognize", kinds = list("person")),
                   run = function(...) tt_recognize(..., "person")),
  relate = list(question = list(`function` = "relate", rules = list(list(source = "person", target = "person", relation = "knows"))),
                run = function(...) tt_relate(..., rule)))
read_saved <- function(path) lapply(readLines(path, encoding = "UTF-8"), jsonlite::fromJSON, simplifyVector = FALSE)
for (verb in names(calls)) {
  details <- calls[[verb]]$run(texts, details = TRUE, client = saver)
  called <- tt_call(list(operation = "ask", question = calls[[verb]]$question, records = as.list(texts)), client = saver)
  saved <- lapply(called, function(row) if (is.null(row$saved)) row else row$saved)
  path <- tempfile(fileext = ".jsonl")
  tt_details_write(details, path)
  stopifnot(identical(read_saved(path), saved))
  tt_details_write(details[c(2, 1), ], path)
  stopifnot(identical(read_saved(path), saved[c(2, 1)]))
  tt_details_write(details[2, ], path)
  stopifnot(identical(read_saved(path), saved[2]))
}
tt_close(saver)
cat("R saved details are the library's saved rows\n")

# Feature: an infinite or NaN bar, which JSON cannot carry, is the library's threshold refusal.
bar_stub <- tt_client(backend = "stub")
for (bar in list(Inf, -Inf, NaN, c(.2, Inf))) {
  condition(tt_decide(details = TRUE, "text", "Ready?", threshold = bar, client = bar_stub), "thinkthen_usage_error", "usage.threshold")
}
condition(tt_find(details = TRUE, "text", "Where?", threshold = NaN, client = bar_stub), "thinkthen_usage_error", "usage.threshold")
condition(tt_filter_question("Ready?", threshold = Inf), "thinkthen_usage_error", "usage.threshold")
tt_close(bar_stub)
cat("R nonfinite bars passed\n")
